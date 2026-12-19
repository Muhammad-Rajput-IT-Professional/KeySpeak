use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=resources.rc");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=..\\assets\\icon.ico");
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let prefix = if arch == "aarch64" {
        "aarch64"
    } else {
        "x86_64"
    };
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("resources.o");
    let status = Command::new(format!("{prefix}-w64-mingw32-windres"))
        .args(["-i", "resources.rc", "-O", "coff", "-o"])
        .arg(&output)
        .status()
        .expect("LLVM-MinGW windres is required; run Build.ps1");
    assert!(status.success(), "Compiling Windows resources");
    println!("cargo:rustc-link-arg-bins={}", output.display());
}
