fn main() {
    println!("cargo:rerun-if-changed=native/windows_bridge.cpp");
    println!("cargo:rerun-if-changed=native/obtainium.rc");
    println!("cargo:rerun-if-changed=native/obtainium.manifest");
    println!("cargo:rerun-if-changed=native/obtainium.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    cc::Build::new()
        .cpp(true)
        .define("_WIN32_WINNT", "0x0A00")
        .define("WINVER", "0x0A00")
        .cpp_link_stdlib(None)
        .std("c++17")
        .flag_if_supported("-fno-exceptions")
        .flag_if_supported("-fno-rtti")
        .flag_if_supported("-Wno-cast-function-type")
        .file("native/windows_bridge.cpp")
        .compile("windows_bridge");
    println!("cargo:rustc-link-lib=ole32");
    // The isolated Material slice is compiled only for offline QA builds.
    println!("cargo:rerun-if-changed=qa/material-slice/painter.cpp");
    if std::env::var_os("CARGO_FEATURE_QA_FIXTURES").is_some() {
        cc::Build::new()
            .cpp(true)
            .define("UNICODE", None)
            .define("_UNICODE", None)
            .cpp_link_stdlib(None)
            .std("c++17")
            .flag_if_supported("-fno-exceptions")
            .flag_if_supported("-fno-rtti")
            .file("qa/material-slice/painter.cpp")
            .compile("material_slice");
        println!("cargo:rustc-link-lib=d2d1");
        println!("cargo:rustc-link-lib=dwrite");
    }

    embed_resource::compile("native/obtainium.rc", embed_resource::NONE)
        .manifest_required()
        .expect("embed Windows icon and manifest");
}
