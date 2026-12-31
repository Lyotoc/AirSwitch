use std::fs;
use std::path::Path;

use airswitch::ui::icons::{encode_multi_size_ico, render_app_icon_rgba, render_tray_icon_rgba};

fn main() -> anyhow::Result<()> {
    let assets_dir = Path::new("assets");
    fs::create_dir_all(assets_dir)?;

    let ico = encode_multi_size_ico(&[16, 24, 32, 48, 64, 128, 256]);
    fs::write(assets_dir.join("app-icon.ico"), &ico)?;
    println!("Generated assets/app-icon.ico ({} bytes)", ico.len());

    // Optional preview export when an output directory is passed as arg 1
    if let Some(preview_dir) = std::env::args().nth(1) {
        let dir = Path::new(&preview_dir);
        fs::create_dir_all(dir)?;

        write_tga(
            dir.join("app_icon_256.tga"),
            &render_app_icon_rgba(256),
            256,
        )?;
        write_tga(
            dir.join("tray_dark_connected.tga"),
            &render_tray_icon_rgba(128, true, Some(90), false),
            128,
        )?;
        write_tga(
            dir.join("tray_dark_disconnected.tga"),
            &render_tray_icon_rgba(128, false, None, false),
            128,
        )?;
        write_tga(
            dir.join("tray_light_connected.tga"),
            &render_tray_icon_rgba(128, true, Some(25), true),
            128,
        )?;
    }

    Ok(())
}

fn write_tga(path: impl AsRef<Path>, rgba: &[u8], size: u32) -> anyhow::Result<()> {
    let mut header = [0u8; 18];
    header[2] = 2; // uncompressed true-color
    header[12..14].copy_from_slice(&(size as u16).to_le_bytes());
    header[14..16].copy_from_slice(&(size as u16).to_le_bytes());
    header[16] = 32; // 32bpp BGRA
    header[17] = 0x28; // top-left origin + 8 alpha bits

    let mut data = Vec::with_capacity(18 + rgba.len());
    data.extend_from_slice(&header);
    for px in rgba.as_chunks::<4>().0 {
        data.push(px[2]);
        data.push(px[1]);
        data.push(px[0]);
        data.push(px[3]);
    }
    fs::write(path, data)?;
    Ok(())
}
