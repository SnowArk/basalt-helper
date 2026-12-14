use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let ico_path = out_dir.join("app.ico");
    let rc_path = out_dir.join("app.rc");
    let res_path = out_dir.join("app.res");

    let ico_bytes = build_multi_size_ico(&[16, 24, 32, 48, 64, 128, 256]);
    fs::write(&ico_path, ico_bytes).expect("write app.ico");

    let pkg_ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_owned());
    let (maj, min, pat) = parse_semver(&pkg_ver);
    let rc_content = format!(
        r#"#pragma code_page(65001)
1 ICON "app.ico"

1 VERSIONINFO
FILEVERSION {maj},{min},{pat},0
PRODUCTVERSION {maj},{min},{pat},0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "FileDescription", "Basalt Lightweight Manager"
            VALUE "FileVersion", "{pkg_ver}"
            VALUE "InternalName", "basalt-helper"
            VALUE "OriginalFilename", "basalt-helper.exe"
            VALUE "ProductName", "Basalt Helper"
            VALUE "ProductVersion", "{pkg_ver}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );
    fs::write(&rc_path, rc_content).expect("write app.rc");

    compile_windows_resource(&out_dir, &rc_path, &res_path);
    println!("cargo:rustc-link-arg-bins={}", res_path.display());
}

fn parse_semver(v: &str) -> (u16, u16, u16) {
    let mut parts = v.split('.').map(|s| {
        s.split('-').next().unwrap_or("0").parse::<u16>().unwrap_or(0)
    });
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(1),
        parts.next().unwrap_or(0),
    )
}

fn compile_windows_resource(out_dir: &Path, rc_path: &Path, res_path: &Path) {
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "gnu" {
        let status = Command::new("windres")
            .current_dir(out_dir)
            .args([
                "-O",
                "coff",
                rc_path.to_str().unwrap(),
                res_path.to_str().unwrap(),
            ])
            .status()
            .expect("invoke windres");
        assert!(status.success(), "windres failed");
        return;
    }

    let rc_exe = find_rc_exe().expect("Windows SDK rc.exe not found");
    let status = Command::new(&rc_exe)
        .current_dir(out_dir)
        .args(["/nologo", "/fo"])
        .arg(res_path)
        .arg(rc_path)
        .status()
        .expect("invoke rc.exe");
    assert!(status.success(), "rc.exe failed");
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(output) = Command::new("where.exe").arg("rc.exe").output()
        && output.status.success()
        && let Some(first) = String::from_utf8_lossy(&output.stdout).lines().next()
    {
        let p = PathBuf::from(first.trim());
        if p.is_file() {
            return Some(p);
        }
    }

    let arch_dir = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86") => "x86",
        Ok("aarch64") => "arm64",
        _ => "x64",
    };

    for root in [
        r"C:\Program Files (x86)\Windows Kits\10\bin",
        r"C:\Program Files\Windows Kits\10\bin",
    ] {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut candidates: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path().join(arch_dir).join("rc.exe"))
            .filter(|p| p.is_file())
            .collect();
        candidates.sort();
        if let Some(best) = candidates.pop() {
            return Some(best);
        }
    }

    None
}

fn build_multi_size_ico(sizes: &[usize]) -> Vec<u8> {
    let mut images = Vec::with_capacity(sizes.len());
    for &sz in sizes {
        images.push((sz, build_ico_dib(sz)));
    }

    let header_len = 6 + images.len() * 16;
    let mut out = Vec::new();
    // ICONDIR header: reserved=0, type=1(icon), count
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());

    let mut offset = header_len as u32;
    for (sz, dib) in &images {
        let dim = if *sz >= 256 { 0u8 } else { *sz as u8 };
        out.push(dim);
        out.push(dim);
        out.push(0);
        out.push(0);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(dib.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += dib.len() as u32;
    }

    for (_, dib) in images {
        out.extend_from_slice(&dib);
    }
    out
}

fn build_ico_dib(size: usize) -> Vec<u8> {
    let rgba = render_app_icon_rgba(size);
    let and_stride = ((size + 31) / 32) * 4;
    let xor_len = size * size * 4;
    let and_len = and_stride * size;
    let mut dib = Vec::with_capacity(40 + xor_len + and_len);

    // BITMAPINFOHEADER (biHeight = size * 2 for XOR + AND masks)
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&(size as i32).to_le_bytes());
    dib.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&(xor_len as u32).to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());

    // XOR mask: bottom-up BGRA
    for y in (0..size).rev() {
        for x in 0..size {
            let idx = (y * size + x) * 4;
            dib.push(rgba[idx + 2]);
            dib.push(rgba[idx + 1]);
            dib.push(rgba[idx]);
            dib.push(rgba[idx + 3]);
        }
    }

    // AND mask: bottom-up 1bpp mask (1 where fully transparent)
    for y in (0..size).rev() {
        let row_start = dib.len();
        dib.resize(row_start + and_stride, 0);
        for x in 0..size {
            let alpha = rgba[(y * size + x) * 4 + 3];
            if alpha == 0 {
                dib[row_start + (x / 8)] |= 1 << (7 - (x % 8));
            }
        }
    }

    dib
}

fn render_app_icon_rgba(size: usize) -> Vec<u8> {
    let bg = [58u8, 36, 24, 255];
    let border = [242u8, 139, 80, 255];
    let mut pixels = vec![0u8; size * size * 4];
    let s = size as f32;
    let pad = s * 0.0625;
    let w = s - pad * 2.0;
    let r = s * 0.22;
    let bw = (s * 0.055).max(1.2);
    let cube_r = s * 0.30;
    let cx = s * 0.5;
    let cy = s * 0.5;

    const SS: usize = 4;
    let sub_offsets = [0.125f32, 0.375, 0.625, 0.875];
    let inv_samples = 1.0 / (SS * SS) as f32;

    for y in 0..size {
        for x in 0..size {
            let mut acc = [0.0f32; 4];
            for &oy in &sub_offsets {
                for &ox in &sub_offsets {
                    let px = x as f32 + ox;
                    let py = y as f32 + oy;
                    let c = sample_basalt_pixel(px, py, s, pad, w, r, bw, cx, cy, cube_r, bg, border);
                    let a = c[3] as f32 / 255.0;
                    acc[0] += c[0] as f32 * a;
                    acc[1] += c[1] as f32 * a;
                    acc[2] += c[2] as f32 * a;
                    acc[3] += c[3] as f32;
                }
            }
            let out_a = (acc[3] * inv_samples).round().clamp(0.0, 255.0);
            let idx = (y * size + x) * 4;
            if out_a <= 0.5 {
                pixels[idx..idx + 4].copy_from_slice(&[0, 0, 0, 0]);
            } else {
                let norm = out_a / 255.0 * (SS * SS) as f32;
                let r_ch = (acc[0] / norm).round().clamp(0.0, 255.0) as u8;
                let g_ch = (acc[1] / norm).round().clamp(0.0, 255.0) as u8;
                let b_ch = (acc[2] / norm).round().clamp(0.0, 255.0) as u8;
                pixels[idx..idx + 4].copy_from_slice(&[r_ch, g_ch, b_ch, out_a as u8]);
            }
        }
    }

    pixels
}

#[allow(clippy::too_many_arguments)]
fn sample_basalt_pixel(
    px: f32,
    py: f32,
    size: f32,
    pad: f32,
    w: f32,
    r: f32,
    bw: f32,
    cx: f32,
    cy: f32,
    cube_r: f32,
    bg: [u8; 4],
    border: [u8; 4],
) -> [u8; 4] {
    let mut color = [0, 0, 0, 0];
    if in_rounded_rect(px, py, pad, pad, w, w, r) {
        let in_inner = in_rounded_rect(
            px,
            py,
            pad + bw,
            pad + bw,
            w - bw * 2.0,
            w - bw * 2.0,
            (r - bw).max(1.0),
        );
        color = if in_inner { bg } else { border };

        let dx = px - cx;
        let dy = py - cy;
        let sqrt3 = 1.732_050_8_f32;
        let hex_h = cube_r * sqrt3 * 0.5;
        let in_hex = dx.abs() <= hex_h && (0.5 * dx.abs() + (sqrt3 * 0.5) * dy.abs()) <= hex_h;
        if in_hex {
            let line_w = (size * 0.032).max(0.9);
            let edge_d = (hex_h - dx.abs())
                .min((hex_h - (0.5 * dx.abs() + (sqrt3 * 0.5) * dy.abs())) * 1.15);
            let y_arm_d = if dy <= 0.0 {
                let d_ur = point_seg_dist(dx, dy, 0.0, 0.0, hex_h, -cube_r * 0.5);
                let d_ul = point_seg_dist(dx, dy, 0.0, 0.0, -hex_h, -cube_r * 0.5);
                d_ur.min(d_ul)
            } else {
                point_seg_dist(dx, dy, 0.0, 0.0, 0.0, cube_r)
            };

            if edge_d <= line_w || y_arm_d <= line_w {
                color = [255, 226, 208, 255];
            } else if dy < -0.5 * dx.abs() {
                color = [255, 212, 188, 255];
            } else if dx < 0.0 {
                color = [242, 139, 80, 255];
            } else {
                color = [194, 96, 44, 255];
            }
        }
    }
    color
}

fn point_seg_dist(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let wx = px - ax;
    let wy = py - ay;
    let len2 = vx * vx + vy * vy;
    if len2 <= 1e-6 {
        return (wx * wx + wy * wy).sqrt();
    }
    let t = ((wx * vx + wy * vy) / len2).clamp(0.0, 1.0);
    let cx = ax + vx * t;
    let cy = ay + vy * t;
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

fn in_rounded_rect(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32, r: f32) -> bool {
    if px < x || py < y || px > x + w || py > y + h {
        return false;
    }
    let rx = (px - (x + r)).min(0.0) + (px - (x + w - r)).max(0.0);
    let ry = (py - (y + r)).min(0.0) + (py - (y + h - r)).max(0.0);
    rx * rx + ry * ry <= r * r
}
