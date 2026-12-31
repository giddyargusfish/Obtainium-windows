// Offline Direct2D/DirectWrite renderer used only by the material slice.
// It owns drawing resources, not UI state, the profile, or an app action.
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d2d1.h>
#include <dwrite.h>
#include <cstdint>
#include <cstdlib>
#include <new>

// MinGW emits this guard in abstract COM vtables. Normal calls are to the
// concrete overrides. Keep the fixture independent of a C++ runtime DLL.
#if defined(__MINGW32__)
extern "C" [[noreturn]] __attribute__((weak)) void __cxa_pure_virtual() { std::abort(); }
#endif

namespace {
template<class T> void release(T *&p) { if (p) { p->Release(); p = nullptr; } }
template<class T, class... Args> T* create(Args... args) {
    void* memory = std::malloc(sizeof(T));
    return memory ? new(memory) T(args...) : nullptr;
}
template<class T> void destroy(T* object) {
    if (object) { object->~T(); std::free(object); }
}

class FontFiles final : public IDWriteFontFileEnumerator {
    volatile LONG refs = 1;
    IDWriteFontFile* file;
    bool visited = false, has_current = false;
public:
    explicit FontFiles(IDWriteFontFile* source) : file(source) {}
    ~FontFiles() { release(file); }
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id, void** out) override {
        if (!out) return E_POINTER;
        *out = nullptr;
        if (id == __uuidof(IUnknown) || id == __uuidof(IDWriteFontFileEnumerator)) {
            *out = static_cast<IDWriteFontFileEnumerator*>(this); AddRef(); return S_OK;
        }
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return static_cast<ULONG>(InterlockedIncrement(&refs)); }
    ULONG STDMETHODCALLTYPE Release() override { ULONG n = static_cast<ULONG>(InterlockedDecrement(&refs)); if (!n) destroy(this); return n; }
    HRESULT STDMETHODCALLTYPE MoveNext(BOOL* current) override {
        if (!current) return E_POINTER;
        has_current = !visited;
        visited = true;
        *current = has_current ? TRUE : FALSE;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE GetCurrentFontFile(IDWriteFontFile** out) override {
        if (!out) return E_POINTER;
        *out = nullptr;
        if (!has_current) return E_FAIL;
        *out = file; file->AddRef(); return S_OK;
    }
};

class FontCollection final : public IDWriteFontCollectionLoader {
    volatile LONG refs = 1;
public:
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id, void** out) override {
        if (!out) return E_POINTER;
        *out = nullptr;
        if (id == __uuidof(IUnknown) || id == __uuidof(IDWriteFontCollectionLoader)) {
            *out = static_cast<IDWriteFontCollectionLoader*>(this); AddRef(); return S_OK;
        }
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return static_cast<ULONG>(InterlockedIncrement(&refs)); }
    ULONG STDMETHODCALLTYPE Release() override { ULONG n = static_cast<ULONG>(InterlockedDecrement(&refs)); if (!n) destroy(this); return n; }
    HRESULT STDMETHODCALLTYPE CreateEnumeratorFromKey(IDWriteFactory* factory, const void* key, UINT32 size, IDWriteFontFileEnumerator** out) override {
        if (!out) return E_POINTER;
        *out = nullptr;
        if (!factory || !key || !size || size > 32768u * sizeof(wchar_t) || size % sizeof(wchar_t)) return E_INVALIDARG;
        auto name = static_cast<const wchar_t*>(key);
        if (name[size / sizeof(wchar_t) - 1] != L'\0') return E_INVALIDARG;
        IDWriteFontFile* file = nullptr;
        HRESULT hr = factory->CreateFontFileReference(name, nullptr, &file);
        if (FAILED(hr)) return hr;
        auto files = create<FontFiles>(file);
        if (!files) { release(file); return E_OUTOFMEMORY; }
        *out = files;
        return S_OK;
    }
};

struct Command {
    std::uint32_t shape, rgb;
    float x, y, right, bottom, measure;
    const wchar_t* text;
    std::uint32_t length;
    const D2D1_POINT_2F* points;
};

class Painter {
public:
    HWND window = nullptr;
    ID2D1Factory* d2d = nullptr;
    IDWriteFactory* write = nullptr;
    FontCollection* loader = nullptr;
    IDWriteFontCollection* montserrat = nullptr;
    ID2D1HwndRenderTarget* surface = nullptr;
    ID2D1SolidColorBrush* brush = nullptr;
    bool registered = false;
    struct Format { float size = 0; bool center = false; IDWriteTextFormat* value = nullptr; };
    // Every distinct size and alignment the fixtures draw stays cached.
    Format formats[32];
    ~Painter() {
        release(brush); release(surface);
        for (auto& f : formats) release(f.value);
        release(montserrat);
        if (registered) write->UnregisterFontCollectionLoader(loader);
        release(loader); release(write); release(d2d);
    }
    HRESULT init(HWND hwnd, const wchar_t* font, UINT32 bytes) {
        window = hwnd;
        HRESULT hr = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, &d2d);
        if (FAILED(hr)) return hr;
        hr = DWriteCreateFactory(DWRITE_FACTORY_TYPE_ISOLATED, __uuidof(IDWriteFactory), reinterpret_cast<IUnknown**>(&write));
        if (FAILED(hr)) return hr;
        loader = create<FontCollection>();
        if (!loader) return E_OUTOFMEMORY;
        hr = write->RegisterFontCollectionLoader(loader);
        if (FAILED(hr)) return hr;
        registered = true;
        hr = write->CreateCustomFontCollection(loader, font, bytes, &montserrat);
        if (FAILED(hr)) return hr;
        UINT32 index = 0;
        BOOL exists = FALSE;
        hr = montserrat->FindFamilyName(L"Montserrat", &index, &exists);
        return SUCCEEDED(hr) && exists ? S_OK : E_FAIL;
    }
    HRESULT make_surface(D2D1_SIZE_U size, float dpi) {
        if (surface) {
            auto actual = surface->GetPixelSize();
            if (actual.width != size.width || actual.height != size.height) {
                HRESULT hr = surface->Resize(size);
                if (FAILED(hr)) { release(brush); release(surface); }
            }
        }
        if (!surface) {
            auto props = D2D1::RenderTargetProperties(D2D1_RENDER_TARGET_TYPE_DEFAULT,
                D2D1::PixelFormat(), dpi, dpi);
            HRESULT hr = d2d->CreateHwndRenderTarget(props, D2D1::HwndRenderTargetProperties(window, size), &surface);
            if (FAILED(hr)) return hr;
            hr = surface->CreateSolidColorBrush(D2D1::ColorF(0), &brush);
            if (FAILED(hr)) { release(surface); return hr; }
        }
        surface->SetDpi(dpi, dpi);
        return S_OK;
    }
    HRESULT format(float size, bool center, IDWriteTextFormat** out) {
        for (auto& f : formats) if (f.value && f.size == size && f.center == center) { *out = f.value; return S_OK; }
        for (auto& f : formats) if (!f.value) {
            HRESULT hr = write->CreateTextFormat(L"Montserrat", montserrat, DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, L"en-US", &f.value);
            if (FAILED(hr)) return hr;
            f.size = size;
            f.center = center;
            if (center) f.value->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            f.value->SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            f.value->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            *out = f.value;
            return S_OK;
        }
        return E_OUTOFMEMORY;
    }
    HRESULT paint(UINT32 width, UINT32 height, float dpi, DWORD ground, const Command* commands, UINT32 n) {
        HRESULT hr = make_surface(D2D1::SizeU(width, height), dpi);
        if (FAILED(hr)) return hr;
        surface->BeginDraw();
        surface->Clear(D2D1::ColorF(ground));
        UINT32 clips = 0;
        for (UINT32 i = 0; i < n; ++i) {
            const auto& c = commands[i];
            const auto box = D2D1::RectF(c.x, c.y, c.right, c.bottom);
            brush->SetColor(D2D1::ColorF(c.rgb));
            switch (c.shape) {
                case 0: surface->FillRectangle(box, brush); break;
                case 1: surface->FillRoundedRectangle(D2D1::RoundedRect(box,c.measure,c.measure),brush); break;
                case 2: surface->DrawLine(D2D1::Point2F(c.x,c.y), D2D1::Point2F(c.right,c.bottom),brush,c.measure); break;
                case 3:
                case 8: {
                    IDWriteTextFormat* txt = nullptr;
                    hr = format(c.measure, c.shape == 8, &txt);
                    if (SUCCEEDED(hr)) surface->DrawText(c.text,c.length,txt,box,brush,D2D1_DRAW_TEXT_OPTIONS_CLIP);
                    break;
                }
                case 4: surface->DrawRoundedRectangle(D2D1::RoundedRect(box,c.measure,c.measure),brush,1.0f); break;
                case 5: {
                    const float rx=(c.right-c.x)*0.5f, ry=(c.bottom-c.y)*0.5f;
                    surface->DrawEllipse(D2D1::Ellipse(D2D1::Point2F(c.x+rx,c.y+ry),rx,ry),brush,c.measure);
                    break;
                }
                case 6: {
                    if (!c.points || c.length < 3 || c.length > 128) { hr = E_INVALIDARG; break; }
                    ID2D1PathGeometry* geometry = nullptr;
                    ID2D1GeometrySink* sink = nullptr;
                    hr = d2d->CreatePathGeometry(&geometry);
                    if (SUCCEEDED(hr)) hr = geometry->Open(&sink);
                    if (SUCCEEDED(hr)) {
                        const auto at = [&](UINT32 j) { return D2D1::Point2F(c.x+c.points[j].x*c.measure, c.y+c.points[j].y*c.measure); };
                        sink->BeginFigure(at(0), D2D1_FIGURE_BEGIN_FILLED);
                        for (UINT32 j = 1; j < c.length; ++j) sink->AddLine(at(j));
                        sink->EndFigure(D2D1_FIGURE_END_CLOSED);
                        hr = sink->Close();
                    }
                    if (SUCCEEDED(hr)) surface->FillGeometry(geometry, brush);
                    release(sink); release(geometry);
                    break;
                }
                case 7:
                    brush->SetColor(D2D1::ColorF(c.rgb, c.measure));
                    surface->FillRectangle(box, brush);
                    break;
                case 9:
                    if (clips == 8) { hr = E_INVALIDARG; break; }
                    surface->PushAxisAlignedClip(box, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    ++clips;
                    break;
                case 10:
                    if (!clips) { hr = E_INVALIDARG; break; }
                    surface->PopAxisAlignedClip();
                    --clips;
                    break;
                default: hr = E_INVALIDARG;
            }
            if (FAILED(hr)) break;
        }
        if (clips && SUCCEEDED(hr)) hr = E_INVALIDARG;
        while (clips > 0) { surface->PopAxisAlignedClip(); --clips; }
        HRESULT end = surface->EndDraw();
        if (end == static_cast<HRESULT>(D2DERR_RECREATE_TARGET)) { release(brush); release(surface); }
        return FAILED(hr) ? hr : end;
    }
};
}

extern "C" HRESULT material_make(HWND window, const wchar_t* font, UINT32 bytes, Painter** out) {
    if (!window || !font || !out) return E_INVALIDARG;
    *out = nullptr;
    auto painter = create<Painter>();
    if (!painter) return E_OUTOFMEMORY;
    HRESULT hr = painter->init(window, font, bytes);
    if (FAILED(hr)) { destroy(painter); return hr; }
    *out = painter;
    return S_OK;
}
extern "C" HRESULT material_paint(Painter* painter, UINT32 width, UINT32 height, float dpi, DWORD ground, const Command* commands, UINT32 count) {
    if (!painter || !width || !height || !commands || count > 1024) return E_INVALIDARG;
    return painter->paint(width, height, dpi, ground, commands, count);
}
extern "C" void material_drop(Painter* p) { destroy(p); }
