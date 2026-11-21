//! Links Visual C++'s runtime into the program, so it starts on a PC that has no Visual
//! C++ Redistributable (the app does the same, through tauri-build). The universal C
//! runtime stays a DLL: every Windows 10 has it.

fn main() {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    for lib in ["msvcrt", "libvcruntimed", "vcruntime", "vcruntimed", "libcmtd", "msvcrtd", "libucrt", "libucrtd"] {
        println!("cargo:rustc-link-arg-bins=/NODEFAULTLIB:{lib}.lib");
    }
    // Windows' own DLLs come from System32 only, never from beside the exe (the app's
    // build says why).
    println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    for lib in ["libcmt", "libvcruntime", "ucrt"] {
        println!("cargo:rustc-link-arg-bins=/DEFAULTLIB:{lib}.lib");
    }
}
