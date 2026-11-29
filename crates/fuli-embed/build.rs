//! The prebuilt ONNX Runtime for macOS calls `__isPlatformVersionAtLeast` (clang's
//! availability check, from compiler-rt). rustc links for an older deployment target and
//! does not pull compiler-rt in, so link clang's `libclang_rt.osx.a` explicitly.

use std::process::Command;

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let dir = Command::new("xcrun")
        .args(["clang", "--print-runtime-dir"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    match dir {
        Some(dir)
            if std::path::Path::new(&dir)
                .join("libclang_rt.osx.a")
                .exists() =>
        {
            println!("cargo:rustc-link-search=native={dir}");
            println!("cargo:rustc-link-lib=static=clang_rt.osx");
        }
        _ => println!("cargo:warning=libclang_rt.osx.a not found; ONNX Runtime may fail to link"),
    }
}
