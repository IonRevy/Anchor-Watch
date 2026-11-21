fn main() {
    // Windows' own DLLs come from System32 only (LOAD_LIBRARY_SEARCH_SYSTEM32 for the
    // program's imports). Without this Windows looks beside the exe first, and a file
    // there with the name of one of them is loaded instead: a mod loader's `version.dll`
    // and `winhttp.dll` in a Downloads folder crashed the app at every start (2026-11-21).
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
    tauri_build::build()
}
