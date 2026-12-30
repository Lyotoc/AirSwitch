use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/app-icon.ico");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    embed_windows_icon();
    copy_webview2_loader_dll();
}

fn embed_windows_icon() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let rc_path = manifest_dir.join("assets").join("app.rc");
    let ico_path = manifest_dir.join("assets").join("app-icon.ico");
    if !rc_path.is_file() || !ico_path.is_file() {
        return;
    }

    let Ok(out_dir) = env::var("OUT_DIR") else {
        return;
    };
    let res_obj = PathBuf::from(out_dir).join("app_icon.o");

    // Compile Windows resource script with GNU windres (MinGW-w64) when available
    let status = Command::new("windres")
        .arg(&rc_path)
        .arg("-O")
        .arg("coff")
        .arg("-o")
        .arg(&res_obj)
        .status();

    if let Ok(st) = status {
        if st.success() && res_obj.is_file() {
            println!(
                "cargo:rustc-link-arg-bin=airswitch={}",
                res_obj.display()
            );
        }
    }
}

fn copy_webview2_loader_dll() {
    let arch_dir = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x64",
        Ok("x86") => "x86",
        Ok("aarch64") => "arm64",
        _ => return,
    };

    // OUT_DIR is typically: <target_dir>/<profile>/build/<pkg>-<hash>/out
    let Ok(out_dir) = env::var("OUT_DIR") else {
        return;
    };
    let out_path = PathBuf::from(out_dir);
    let Some(profile_dir) = out_path
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
    else {
        return;
    };

    let build_dir = profile_dir.join("build");
    let Ok(entries) = fs::read_dir(&build_dir) else {
        return;
    };

    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with("webview2-com-sys-") {
            continue;
        }
        let candidate = entry
            .path()
            .join("out")
            .join(arch_dir)
            .join("WebView2Loader.dll");
        if candidate.is_file() {
            let dest = profile_dir.join("WebView2Loader.dll");
            let _ = fs::copy(&candidate, &dest);
            break;
        }
    }
}
