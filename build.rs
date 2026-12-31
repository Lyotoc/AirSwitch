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
            println!("cargo:rustc-link-arg-bin=airswitch={}", res_obj.display());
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

    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        return; // webview2-com-sys links the static loader on MSVC.
    }

    // A sibling build script may not have run yet. Resolve Cargo's actual package
    // (including vendored sources) instead of guessing by scanning target/build.
    println!("cargo:rerun-if-changed=Cargo.lock");
    let metadata = Command::new(env::var_os("CARGO").unwrap())
        .args([
            "metadata",
            "--offline",
            "--format-version=1",
            "--filter-platform",
        ])
        .arg(env::var_os("TARGET").unwrap())
        .output()
        .expect("read Cargo metadata for WebView2");
    assert!(
        metadata.status.success(),
        "{}",
        String::from_utf8_lossy(&metadata.stderr)
    );
    let graph: serde_json::Value = serde_json::from_slice(&metadata.stdout).unwrap();
    let mut packages = graph["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["name"] == "webview2-com-sys");
    let manifest = packages.next().expect("missing webview2-com-sys")["manifest_path"]
        .as_str()
        .unwrap();
    assert!(
        packages.next().is_none(),
        "ambiguous WebView2 loader versions"
    );
    let dll = "WebView2Loader.dll";
    let source = Path::new(manifest).with_file_name(arch_dir).join(dll);
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let dest = out.ancestors().nth(3).unwrap().join(dll);
    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rerun-if-changed={}", dest.display());
    let bytes = fs::read(source).expect("read WebView2Loader.dll");
    if fs::read(&dest).ok().as_ref() != Some(&bytes) {
        fs::write(dest, bytes).expect("stage WebView2Loader.dll next to airswitch.exe");
    }
}
