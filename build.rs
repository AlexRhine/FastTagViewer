use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/logo.ico");
    println!("cargo:rerun-if-changed=assets/logo_256.png");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let assets_dir = manifest_dir.join("assets");
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_env == "gnu" {
        let obj_path = out_dir.join("app_icon.o");
        let status = Command::new("windres")
            .current_dir(&assets_dir)
            .args([
                "-i",
                "app.rc",
                "-O",
                "coff",
                "-o",
                obj_path.to_str().expect("valid UTF-8 OUT_DIR"),
            ])
            .status()
            .expect("failed to execute windres (ensure MinGW windres is on PATH)");
        assert!(status.success(), "windres failed compiling assets/app.rc");
        println!("cargo:rustc-link-arg-bins={}", obj_path.display());
    } else if target_env == "msvc" {
        let res_path = out_dir.join("app_icon.res");
        let status = Command::new("rc.exe")
            .current_dir(&assets_dir)
            .args([
                "/fo",
                res_path.to_str().expect("valid UTF-8 OUT_DIR"),
                "app.rc",
            ])
            .status()
            .expect("failed to execute rc.exe");
        assert!(status.success(), "rc.exe failed compiling assets/app.rc");
        println!("cargo:rustc-link-arg-bins={}", res_path.display());
    }
}
