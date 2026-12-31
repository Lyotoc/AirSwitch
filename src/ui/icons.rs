//! Apple-aesthetic high-DPI supersampled SDF icon renderer for:
//! 1. Application Icon (macOS Sequoia squircle + studio-lit AirPods 4 pair)
//! 2. System Tray Icon (SF-Symbol-style anti-aliased AirPods 4 silhouette + taskbar-adaptive contrast + subtle status dot)

/// Signed distance to a continuous-curvature Apple superellipse (squircle).
fn sd_squircle(x: f32, y: f32, half_size: f32, power: f32) -> f32 {
    let ax = (x.abs() / half_size).max(1e-6);
    let ay = (y.abs() / half_size).max(1e-6);
    let lp = (ax.powf(power) + ay.powf(power)).powf(1.0 / power);
    (lp - 1.0) * half_size
}

/// Signed distance to a line segment capsule from `(ax, ay)` to `(bx, by)` with tapering radii `ra -> rb`.
#[allow(clippy::too_many_arguments)]
fn sd_tapered_capsule(
    px: f32,
    py: f32,
    ax: f32,
    ay: f32,
    bx: f32,
    by: f32,
    ra: f32,
    rb: f32,
) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let h = ((pax * bax + pay * bay) / (bax * bax + bay * bay)).clamp(0.0, 1.0);
    let dx = pax - bax * h;
    let dy = pay - bay * h;
    let r = ra + (rb - ra) * h;
    (dx * dx + dy * dy).sqrt() - r
}

/// Signed distance to a rotated ellipse centered at `(cx, cy)` with radii `(rx, ry)` and angle `theta` (radians).
fn sd_rotated_ellipse(px: f32, py: f32, cx: f32, cy: f32, rx: f32, ry: f32, theta: f32) -> f32 {
    let dx = px - cx;
    let dy = py - cy;
    let (s, c) = theta.sin_cos();
    let lx = dx * c + dy * s;
    let ly = -dx * s + dy * c;
    let nx = lx / rx;
    let ny = ly / ry;
    let len = (nx * nx + ny * ny).sqrt();
    (len - 1.0) * rx.min(ry)
}

/// Polynomial smooth minimum for organic Apple industrial curvature transitions.
fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = (k - (a - b).abs()).max(0.0) / k;
    a.min(b) - h * h * k * 0.25
}

/// Signed distance to a single sculpted AirPod 4 (`side = -1.0` for Left, `+1.0` for Right).
/// Normalized coordinates roughly fit within `[-0.85, 0.85]`.
fn sd_airpod_4(x: f32, y: f32, side: f32, scale: f32) -> f32 {
    // Mirror into Left-pod canonical space (mx < 0 is outer ear-side, mx > 0 is inner stem-side)
    let mx = if side < 0.0 { x / scale } else { -x / scale };
    let my = y / scale;

    // Sculpted ergonomic AirPods 4 head (angled softly inward)
    let head = sd_rotated_ellipse(mx, my, -0.31, -0.22, 0.225, 0.175, -0.26);
    // Short tapered AirPods 4 stem flowing organically from head
    let stem = sd_tapered_capsule(mx, my, -0.175, -0.17, -0.145, 0.42, 0.088, 0.068);
    smin(head, stem, 0.075) * scale
}

/// Acoustic speaker mesh oval cutout on the outer head of an AirPod 4.
fn sd_airpod_speaker(x: f32, y: f32, side: f32, scale: f32) -> f32 {
    let mx = if side < 0.0 { x / scale } else { -x / scale };
    let my = y / scale;
    sd_rotated_ellipse(mx, my, -0.405, -0.225, 0.048, 0.078, -0.15) * scale
}

/// Optical skin-detect upper vent on the AirPod 4 body.
fn sd_airpod_vent(x: f32, y: f32, side: f32, scale: f32) -> f32 {
    let mx = if side < 0.0 { x / scale } else { -x / scale };
    let my = y / scale;
    sd_tapered_capsule(mx, my, -0.175, -0.285, -0.170, -0.205, 0.024, 0.024) * scale
}

fn blend_over(dst: [f32; 4], src: [f32; 4]) -> [f32; 4] {
    let a = src[3].clamp(0.0, 1.0);
    let out_a = a + dst[3] * (1.0 - a);
    if out_a <= 1e-6 {
        return [0.0; 4];
    }
    let r = (src[0] * a + dst[0] * dst[3] * (1.0 - a)) / out_a;
    let g = (src[1] * a + dst[1] * dst[3] * (1.0 - a)) / out_a;
    let b = (src[2] * a + dst[2] * dst[3] * (1.0 - a)) / out_a;
    [r, g, b, out_a]
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Render the Apple-style macOS Sequoia App Icon as straight RGBA bytes (`size * size * 4`).
/// Uses 4x4 supersampling (16 samples/pixel) for razor-sharp curves at all resolutions.
pub fn render_app_icon_rgba(size: u32) -> Vec<u8> {
    let s = size as usize;
    let mut out = vec![0u8; s * s * 4];
    let aa = 2.2 / (size as f32).max(16.0);
    const SUB: usize = 4;

    for py in 0..s {
        for px in 0..s {
            let mut acc = [0.0f32; 4];
            for sy in 0..SUB {
                for sx in 0..SUB {
                    let fx = (px as f32 + (sx as f32 + 0.5) / SUB as f32) / size as f32;
                    let fy = (py as f32 + (sy as f32 + 0.5) / SUB as f32) / size as f32;
                    let x = fx * 2.0 - 1.0;
                    let y = fy * 2.0 - 1.0;

                    let sample = sample_app_icon(x, y, aa);
                    // Premultiply for accurate box-filter downsampling
                    acc[0] += sample[0] * sample[3];
                    acc[1] += sample[1] * sample[3];
                    acc[2] += sample[2] * sample[3];
                    acc[3] += sample[3];
                }
            }
            let n = (SUB * SUB) as f32;
            let a = (acc[3] / n).clamp(0.0, 1.0);
            let idx = (py * s + px) * 4;
            if a > 1e-5 {
                out[idx] = ((acc[0] / acc[3]).clamp(0.0, 1.0) * 255.0).round() as u8;
                out[idx + 1] = ((acc[1] / acc[3]).clamp(0.0, 1.0) * 255.0).round() as u8;
                out[idx + 2] = ((acc[2] / acc[3]).clamp(0.0, 1.0) * 255.0).round() as u8;
                out[idx + 3] = (a * 255.0).round() as u8;
            }
        }
    }
    out
}

fn sample_app_icon(x: f32, y: f32, aa: f32) -> [f32; 4] {
    let mut col = [0.0f32; 4];

    // 1. Tight, clean studio shadow beneath the Apple squircle
    let d_shadow = sd_squircle(x, y - 0.025, 0.90, 4.8);
    if d_shadow < 0.085 {
        let sh_a = (1.0 - smoothstep(-0.02, 0.08, d_shadow)) * 0.26;
        col = blend_over(col, [0.0, 0.0, 0.0, sh_a]);
    }

    // 2. macOS Sequoia Dark Space Titanium Squircle Base
    let d_sq = sd_squircle(x, y, 0.90, 4.8);
    let sq_mask = 1.0 - smoothstep(-aa, aa, d_sq);
    if sq_mask > 0.0 {
        let t = ((y + 0.88) / 1.76).clamp(0.0, 1.0);
        // Deep Apple Titanium / Obsidian vertical gradient
        let mut r = 0.185 * (1.0 - t) + 0.068 * t;
        let mut g = 0.205 * (1.0 - t) + 0.076 * t;
        let mut b = 0.252 * (1.0 - t) + 0.100 * t;

        // Subtle studio radial blue-cyan aura behind the AirPods
        let dist_aura = (x * x + (y + 0.12) * (y + 0.12)).sqrt();
        let aura = (1.0 - smoothstep(0.0, 0.85, dist_aura)) * 0.28;
        r += 0.04 * aura;
        g += 0.44 * aura;
        b += 0.96 * aura;

        // Subtle emerald whisper near the lower-center for Apple audio vibrancy
        let dist_g = (x * x + (y - 0.45) * (y - 0.45)).sqrt();
        let green_aura = (1.0 - smoothstep(0.0, 0.72, dist_g)) * 0.10;
        g += 0.78 * green_aura;
        b += 0.35 * green_aura;

        // Crisp specular inner rim along the squircle edge (brighter on top edge)
        let rim = smoothstep(-0.045, -0.008, d_sq) * (1.0 - smoothstep(-0.008, aa, d_sq));
        let top_bias = (1.0 - t).powf(1.4) * 0.24 + 0.05;
        r += rim * top_bias;
        g += rim * top_bias;
        b += rim * (top_bias * 1.06);

        col = blend_over(col, [r.min(1.0), g.min(1.0), b.min(1.0), sq_mask]);
    }

    // 3. Soft studio shadow behind the twin AirPods 4
    let pod_scale = 1.02;
    let d_pod_sh =
        sd_airpod_4(x, y - 0.055, -1.0, pod_scale).min(sd_airpod_4(x, y - 0.055, 1.0, pod_scale));
    if d_pod_sh < 0.16 && sq_mask > 0.0 {
        let psh = (1.0 - smoothstep(-0.03, 0.14, d_pod_sh)) * 0.42 * sq_mask;
        col = blend_over(col, [0.0, 0.01, 0.04, psh]);
    }

    // 4. Sculpted Pearlescent AirPods 4 Pair
    for side in [-1.0f32, 1.0f32] {
        let d_pod = sd_airpod_4(x, y, side, pod_scale);
        let pod_mask = 1.0 - smoothstep(-aa, aa, d_pod);
        if pod_mask > 0.0 {
            // Studio 3D lighting gradient (bright pearlescent top-left to cool silver contour)
            let hl = ((-y * 0.55 - x * side * 0.28 + 0.52).clamp(0.0, 1.0)).powf(0.85);
            let edge_shade = smoothstep(-0.14, 0.0, d_pod) * 0.14;
            let mut pr = (0.83 + 0.17 * hl - edge_shade).clamp(0.0, 1.0);
            let mut pg = (0.85 + 0.15 * hl - edge_shade).clamp(0.0, 1.0);
            let mut pb = (0.89 + 0.11 * hl - edge_shade * 0.8).clamp(0.0, 1.0);

            // Metallic chrome charging cap at bottom tip of the stem
            if y > 0.39 * pod_scale {
                let cap_t = smoothstep(0.39 * pod_scale, 0.42 * pod_scale, y);
                let sheen = 0.66 + 0.24 * (1.0 - ((x.abs() - 0.15).abs() * 14.0).clamp(0.0, 1.0));
                pr = pr * (1.0 - cap_t) + sheen * cap_t;
                pg = pg * (1.0 - cap_t) + (sheen * 1.02) * cap_t;
                pb = pb * (1.0 - cap_t) + (sheen * 1.08) * cap_t;
            }

            // Acoustic speaker mesh dot
            let d_spk = sd_airpod_speaker(x, y, side, pod_scale);
            let spk_mask = 1.0 - smoothstep(-aa, aa, d_spk);
            if spk_mask > 0.0 {
                pr = pr * (1.0 - spk_mask) + 0.11 * spk_mask;
                pg = pg * (1.0 - spk_mask) + 0.12 * spk_mask;
                pb = pb * (1.0 - spk_mask) + 0.15 * spk_mask;
            }

            // Optical skin-detect vent on upper stem
            let d_vent = sd_airpod_vent(x, y, side, pod_scale);
            let vent_mask = (1.0 - smoothstep(-aa, aa, d_vent)) * 0.72;
            if vent_mask > 0.0 {
                pr = pr * (1.0 - vent_mask) + 0.16 * vent_mask;
                pg = pg * (1.0 - vent_mask) + 0.18 * vent_mask;
                pb = pb * (1.0 - vent_mask) + 0.22 * vent_mask;
            }

            col = blend_over(col, [pr, pg, pb, pod_mask]);
        }
    }

    col
}

/// Render an authentic macOS Menu Bar / SF-Symbol style System Tray Icon (`size * size * 4` RGBA).
///
/// - Clean monochrome AirPods 4 silhouette with zero clunky square background.
/// - Adapts automatically to Windows Light (`#1D1D1F`) vs Dark (`#F5F5F7`) taskbar.
/// - When connected: full opacity + subtle Apple status/battery dot in the bottom-right corner
///   (Green > 30%, Amber 16–30%, Coral Red <= 15%).
/// - When disconnected: understated translucent silhouette.
pub fn render_tray_icon_rgba(
    size: u32,
    connected: bool,
    battery_pct: Option<u8>,
    light_taskbar: bool,
) -> Vec<u8> {
    let s = size as usize;
    let mut out = vec![0u8; s * s * 4];
    let aa = 2.4 / (size as f32).max(16.0);
    const SUB: usize = 4;

    let (fg_r, fg_g, fg_b) = if light_taskbar {
        (0.114f32, 0.114f32, 0.122f32) // Apple #1D1D1F on light taskbar
    } else {
        (0.961f32, 0.961f32, 0.969f32) // Apple #F5F5F7 on dark taskbar
    };
    let silhouette_alpha = if connected {
        0.98
    } else if light_taskbar {
        0.46
    } else {
        0.50
    };

    let dot_rgb = match battery_pct {
        Some(p) if p <= 15 => [1.0, 0.271, 0.227], // Apple Coral Red #FF453A
        Some(p) if p <= 30 => [1.0, 0.624, 0.039], // Apple Amber #FF9F0A
        _ => [0.188, 0.820, 0.345],                // Apple Green #30D158
    };

    let pod_scale = 1.40;
    let y_shift = -0.04;
    let dot_cx = 0.64;
    let dot_cy = 0.62;
    let dot_r = 0.21;
    let dot_cutout_r = 0.31;

    for py in 0..s {
        for px in 0..s {
            let mut acc = [0.0f32; 4];
            for sy in 0..SUB {
                for sx in 0..SUB {
                    let fx = (px as f32 + (sx as f32 + 0.5) / SUB as f32) / size as f32;
                    let fy = (py as f32 + (sy as f32 + 0.5) / SUB as f32) / size as f32;
                    let x = fx * 2.0 - 1.0;
                    let y = fy * 2.0 - 1.0;

                    let mut c = [0.0f32; 4];

                    let d_left = sd_airpod_4(x, y - y_shift, -1.0, pod_scale);
                    let d_right = sd_airpod_4(x, y - y_shift, 1.0, pod_scale);
                    let d_pods = d_left.min(d_right);

                    // Crisp speaker cutout inside each bud head (keeps silhouette unmistakably AirPods)
                    let d_spk = sd_airpod_speaker(x, y - y_shift, -1.0, pod_scale)
                        .min(sd_airpod_speaker(x, y - y_shift, 1.0, pod_scale));
                    let d_shape = d_pods.max(-d_spk);

                    let mut mask = 1.0 - smoothstep(-aa, aa, d_shape);

                    // Clean knockout ring around the connected status dot so it never blurs into the right stem
                    if connected {
                        let dist_dot = ((x - dot_cx).powi(2) + (y - dot_cy).powi(2)).sqrt();
                        let cutout = smoothstep(dot_cutout_r - aa, dot_cutout_r + aa, dist_dot);
                        mask *= cutout;
                    }

                    if mask > 0.0 {
                        c = blend_over(c, [fg_r, fg_g, fg_b, mask * silhouette_alpha]);
                    }

                    if connected {
                        let dist_dot = ((x - dot_cx).powi(2) + (y - dot_cy).powi(2)).sqrt();
                        let dot_mask = 1.0 - smoothstep(dot_r - aa, dot_r + aa, dist_dot);
                        if dot_mask > 0.0 {
                            c = blend_over(c, [dot_rgb[0], dot_rgb[1], dot_rgb[2], dot_mask]);
                        }
                    }

                    acc[0] += c[0] * c[3];
                    acc[1] += c[1] * c[3];
                    acc[2] += c[2] * c[3];
                    acc[3] += c[3];
                }
            }

            let n = (SUB * SUB) as f32;
            let a = (acc[3] / n).clamp(0.0, 1.0);
            let idx = (py * s + px) * 4;
            if a > 1e-5 {
                out[idx] = ((acc[0] / acc[3]).clamp(0.0, 1.0) * 255.0).round() as u8;
                out[idx + 1] = ((acc[1] / acc[3]).clamp(0.0, 1.0) * 255.0).round() as u8;
                out[idx + 2] = ((acc[2] / acc[3]).clamp(0.0, 1.0) * 255.0).round() as u8;
                out[idx + 3] = (a * 255.0).round() as u8;
            }
        }
    }

    out
}

/// Detect whether the Windows Taskbar currently uses Light Theme (`SystemUsesLightTheme == 1`).
/// Read-only registry check; defaults to dark taskbar (`false`) on error or non-Windows.
#[cfg(windows)]
pub fn is_windows_taskbar_light() -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };

    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let value: Vec<u16> = "SystemUsesLightTheme"
        .encode_utf16()
        .chain(Some(0))
        .collect();

    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut data: u32 = 0;
        let mut size: u32 = std::mem::size_of::<u32>() as u32;
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(value.as_ptr()),
            None,
            None,
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        ok && data == 1
    }
}

#[cfg(not(windows))]
pub fn is_windows_taskbar_light() -> bool {
    false
}

/// Encode multiple square RGBA bitmaps into a standard Windows `.ico` binary (32-bit BGRA DIB frames).
pub fn encode_multi_size_ico(sizes: &[u32]) -> Vec<u8> {
    let mut frames: Vec<(u32, Vec<u8>)> = Vec::with_capacity(sizes.len());
    for &sz in sizes {
        let rgba = render_app_icon_rgba(sz);
        frames.push((sz, encode_dib_frame(&rgba, sz)));
    }

    let count = frames.len() as u16;
    let header_size = 6 + 16 * frames.len();
    let mut out = Vec::new();
    // ICONDIR header: reserved=0, type=1 (icon), count
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());

    let mut offset = header_size as u32;
    for (sz, data) in &frames {
        let dim = if *sz >= 256 { 0u8 } else { *sz as u8 };
        out.push(dim); // width
        out.push(dim); // height
        out.push(0); // color palette
        out.push(0); // reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // color planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }

    for (_, data) in frames {
        out.extend_from_slice(&data);
    }

    out
}

fn encode_dib_frame(rgba: &[u8], size: u32) -> Vec<u8> {
    let s = size as usize;
    let xor_len = s * s * 4;
    let mask_row_bytes = s.div_ceil(32) * 4;
    let and_len = mask_row_bytes * s;
    let mut buf = Vec::with_capacity(40 + xor_len + and_len);

    // BITMAPINFOHEADER (40 bytes); height is doubled for XOR + AND masks in ICO format
    buf.extend_from_slice(&40u32.to_le_bytes());
    buf.extend_from_slice(&(size as i32).to_le_bytes());
    buf.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // planes
    buf.extend_from_slice(&32u16.to_le_bytes()); // bpp
    buf.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    buf.extend_from_slice(&((xor_len + and_len) as u32).to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());

    // Bottom-up BGRA pixels
    for y in (0..s).rev() {
        for x in 0..s {
            let idx = (y * s + x) * 4;
            buf.push(rgba[idx + 2]); // B
            buf.push(rgba[idx + 1]); // G
            buf.push(rgba[idx]); // R
            buf.push(rgba[idx + 3]); // A
        }
    }

    // Bottom-up 1-bit AND mask (1 = transparent pixel for legacy fallback)
    for y in (0..s).rev() {
        let mut row = vec![0u8; mask_row_bytes];
        for x in 0..s {
            let alpha = rgba[(y * s + x) * 4 + 3];
            if alpha == 0 {
                row[x / 8] |= 1 << (7 - (x % 8));
            }
        }
        buf.extend_from_slice(&row);
    }

    buf
}
