#include <windows.h>
#include <shobjidl.h>
#include <netlistmgr.h>
#include <initializer_list>

namespace {
constexpr USHORT kX86 = 0x014c;
constexpr USHORT kX64 = 0x8664;
constexpr USHORT kArm64 = 0xaa64;

// Mark the payload before giving it to Windows Attachment Services. Never
// use an alternate launcher or remove this provenance on a policy refusal.
bool MarkDownloaded(const wchar_t* path) {
  wchar_t stream[32768] = {};
  const size_t length = lstrlenW(path);
  if (length == 0 || length > 32740) return false;
  lstrcpyW(stream, path);
  lstrcatW(stream, L":Zone.Identifier");
  const HANDLE zone = CreateFileW(stream, GENERIC_WRITE, 0, nullptr,
                                 CREATE_NEW, FILE_ATTRIBUTE_NORMAL, nullptr);
  if (zone == INVALID_HANDLE_VALUE) return false;
  constexpr char kZone[] = "[ZoneTransfer]\r\nZoneId=3\r\n";
  DWORD written = 0;
  const bool ok = WriteFile(zone, kZone, sizeof(kZone) - 1, &written, nullptr) &&
                  written == sizeof(kZone) - 1 && FlushFileBuffers(zone);
  CloseHandle(zone);
  return ok;
}
}  // namespace

extern "C" void obtainium_device(DWORD* info) {
  using Process2 = BOOL(WINAPI*)(HANDLE, USHORT*, USHORT*);
  using Guest = HRESULT(WINAPI*)(USHORT, BOOL*);
  using Attributes = HRESULT(WINAPI*)(USHORT, DWORD*);
  using Version = LONG(WINAPI*)(OSVERSIONINFOW*);
  const HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
  const auto process2 = reinterpret_cast<Process2>(GetProcAddress(kernel, "IsWow64Process2"));
  const auto guest = reinterpret_cast<Guest>(GetProcAddress(kernel, "IsWow64GuestMachineSupported"));
  const auto attributes = reinterpret_cast<Attributes>(GetProcAddress(kernel, "GetMachineTypeAttributes"));
  const auto version = reinterpret_cast<Version>(GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "RtlGetVersion"));
  USHORT process = 0, host = 0;
  if (process2 && process2(GetCurrentProcess(), &process, &host)) {
    info[0] = host;
    info[1] = process ? process : host;
    if (host == kX64 || host == kArm64) {
      for (const auto candidate : {kX86, kX64}) {
        if (candidate == host) continue;
        BOOL supported = FALSE;
        DWORD flags = 0;
        const bool allowed = attributes
            ? attributes(candidate, &flags) == S_OK && (flags & 1) != 0
            : guest && guest(candidate, &supported) == S_OK && supported;
        if (allowed) info[2] |= candidate == kX86 ? 1 : 2;
      }
    }
  }
  // GetNativeSystemInfo can report an emulated architecture on ARM64. When
  // IsWow64Process2 was unavailable we intentionally keep the host unknown.
  OSVERSIONINFOW os = {};
  os.dwOSVersionInfoSize = sizeof(os);
  if (version && version(&os) == 0) {
    info[3] = os.dwMajorVersion;
    info[4] = os.dwMinorVersion;
    info[5] = os.dwBuildNumber;
  }
}

extern "C" int obtainium_open_attachment(HWND owner, const wchar_t* path,
                                         const wchar_t* source) {
  if (!MarkDownloaded(path)) return 1;
  const HRESULT init = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
  if (FAILED(init)) return 1;
  const CLSID attachment_service = {0x4125dd96, 0xe03a, 0x4103,
      {0x8f, 0x70, 0xe0, 0x59, 0x7d, 0x80, 0x3b, 0x9c}};
  const IID attachment_iid = {0x73db1241, 0x1e85, 0x4581,
      {0x8e, 0x4f, 0xa8, 0x1e, 0x1d, 0x0f, 0x8c, 0x57}};
  IAttachmentExecute* action = nullptr;
  int result = 1;
  if (SUCCEEDED(CoCreateInstance(attachment_service, nullptr, CLSCTX_INPROC_SERVER,
          attachment_iid, reinterpret_cast<void**>(&action)))) {
    const GUID client = {0x464fa207, 0xfb4c, 0x4054,
        {0x8e, 0xc4, 0xfa, 0x4b, 0x47, 0x51, 0x5f, 0x45}};
    if (SUCCEEDED(action->SetClientGuid(client)) &&
        SUCCEEDED(action->SetLocalPath(path)) &&
        SUCCEEDED(action->SetSource(source))) {
      const HRESULT policy = action->CheckPolicy();
      if (policy == S_OK || policy == S_FALSE) {
        // This owns the ordinary OS prompts, trust validation and launch.
        result = action->Execute(owner, L"open", nullptr) == S_OK ? 0 : 3;
      } else {
        result = 2;
      }
    }
    action->Release();
  }
  CoUninitialize();
  return result;
}

// Only query the OS's existing local state. No network probe, subscription,
// task registration or credentials. Call from a dedicated worker thread.
extern "C" void obtainium_guard_sample(DWORD* sample) {
  constexpr DWORD kUnknown = 0xffffffff;
  sample[0] = sample[1] = sample[2] = kUnknown;
  SYSTEM_POWER_STATUS power = {};
  if (GetSystemPowerStatus(&power)) sample[0] = power.ACLineStatus;

  const HRESULT init = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  if (FAILED(init)) return;
  INetworkListManager* manager = nullptr;
  const HRESULT opened = CoCreateInstance(__uuidof(NetworkListManager), nullptr,
      CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER, __uuidof(INetworkListManager),
      reinterpret_cast<void**>(&manager));
  if (opened == S_OK && manager) {
    NLM_CONNECTIVITY before = NLM_CONNECTIVITY_DISCONNECTED;
    if (manager->GetConnectivity(&before) == S_OK) {
      const DWORD internet = NLM_CONNECTIVITY_IPV4_INTERNET | NLM_CONNECTIVITY_IPV6_INTERNET;
      if ((static_cast<DWORD>(before) & internet) != 0) {
        INetworkCostManager* cost_manager = nullptr;
        DWORD cost = kUnknown;
        if (manager->QueryInterface(__uuidof(INetworkCostManager),
            reinterpret_cast<void**>(&cost_manager)) == S_OK && cost_manager) {
          if (cost_manager->GetCost(&cost, nullptr) != S_OK) cost = kUnknown;
          cost_manager->Release();
        }
        NLM_CONNECTIVITY after = NLM_CONNECTIVITY_DISCONNECTED;
        if (manager->GetConnectivity(&after) == S_OK && after == before) {
          sample[1] = static_cast<DWORD>(after);
          sample[2] = cost;
        }
      } else {
        sample[1] = static_cast<DWORD>(before);
      }
    }
    manager->Release();
  }
  CoUninitialize();
}
