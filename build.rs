fn main() {
    assert_eq!(
        std::env::var("TARGET").unwrap(),
        "x86_64-pc-windows-msvc",
        "Vojo currently supports Windows x64 only"
    );
    let dir = std::env::var("FRIDA_CORE_DEVKIT")
        .unwrap_or_else(|_| format!("{}/.native", std::env::var("CARGO_MANIFEST_DIR").unwrap()));
    assert!(
        std::path::Path::new(&dir).join("frida-core.lib").is_file(),
        "Run scripts/setup-native.ps1 first"
    );
    println!("cargo:rerun-if-env-changed=FRIDA_CORE_DEVKIT");
    println!("cargo:rustc-link-search=native={dir}");
    println!("cargo:rustc-link-lib=static=frida-core");
    for lib in [
        "dnsapi", "iphlpapi", "psapi", "winmm", "ws2_32", "advapi32", "crypt32", "gdi32",
        "kernel32", "ole32", "secur32", "shell32", "shlwapi", "user32", "setupapi", "bcrypt",
    ] {
        println!("cargo:rustc-link-lib={lib}");
    }
}
