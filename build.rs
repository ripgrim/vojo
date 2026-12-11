fn main() {
    let target = std::env::var("TARGET").unwrap();
    let (archive, setup) = match target.as_str() {
        "x86_64-pc-windows-msvc" => ("frida-core.lib", "scripts/setup-native.ps1"),
        "aarch64-apple-darwin" => ("libfrida-core.a", "scripts/setup-native.sh"),
        _ => panic!("Vojo supports Windows x64 and macOS arm64 only (target {target})"),
    };
    let dir = std::env::var("FRIDA_CORE_DEVKIT")
        .unwrap_or_else(|_| format!("{}/.native", std::env::var("CARGO_MANIFEST_DIR").unwrap()));
    assert!(
        std::path::Path::new(&dir).join(archive).is_file(),
        "Run {setup} first"
    );
    println!("cargo:rerun-if-env-changed=FRIDA_CORE_DEVKIT");
    println!("cargo:rustc-link-search=native={dir}");
    println!("cargo:rustc-link-lib=static=frida-core");
    if target == "x86_64-pc-windows-msvc" {
        for lib in [
            "dnsapi", "iphlpapi", "psapi", "winmm", "ws2_32", "advapi32", "crypt32", "gdi32",
            "kernel32", "ole32", "secur32", "shell32", "shlwapi", "user32", "setupapi", "bcrypt",
        ] {
            println!("cargo:rustc-link-lib={lib}");
        }
    } else {
        // As listed by frida-core-example.c in the 17.11.0 macos-arm64 devkit.
        for lib in ["bsm", "dl", "resolv", "m"] {
            println!("cargo:rustc-link-lib={lib}");
        }
        for framework in ["Foundation", "CoreFoundation", "AppKit"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
}
