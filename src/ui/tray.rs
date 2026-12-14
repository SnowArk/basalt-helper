use cpui::Bitmap;
use cpui_desktop::{Tray, TrayItem, TrayMenu};

use crate::engine::EnginePhase;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayIconState {
    Stopped,
    Loaded,
    Unloaded,
    Busy,
}

impl From<EnginePhase> for TrayIconState {
    fn from(phase: EnginePhase) -> Self {
        match phase {
            EnginePhase::Stopped => TrayIconState::Stopped,
            EnginePhase::RunningLoaded => TrayIconState::Loaded,
            EnginePhase::RunningUnloaded => TrayIconState::Unloaded,
            EnginePhase::Starting
            | EnginePhase::Loading
            | EnginePhase::Unloading
            | EnginePhase::Stopping => TrayIconState::Busy,
        }
    }
}

pub fn app_window_icon() -> Bitmap {
    // 64×64 4x 超采样生成 Fluent 深暖棕底 + 暖琥珀橙边框 + 三面立体玄武岩晶体图标。
    render_basalt_icon(64, [58, 36, 24, 255], [242, 139, 80, 255], [0, 0, 0, 0], false)
}

pub fn tray_icon_for(state: TrayIconState) -> Bitmap {
    let (bg, border, dot) = match state {
        TrayIconState::Stopped => (
            [36, 36, 36, 255],
            [102, 102, 102, 255],
            [161, 161, 161, 255],
        ),
        TrayIconState::Loaded => (
            [22, 43, 25, 255],
            [76, 175, 80, 255],
            [76, 175, 80, 255],
        ),
        TrayIconState::Unloaded => (
            [51, 38, 20, 255],
            [230, 162, 60, 255],
            [230, 162, 60, 255],
        ),
        TrayIconState::Busy => (
            [58, 36, 24, 255],
            [242, 139, 80, 255],
            [124, 196, 250, 255],
        ),
    };
    render_basalt_icon(32, bg, border, dot, true)
}

fn render_basalt_icon(
    size: usize,
    bg: [u8; 4],
    border: [u8; 4],
    dot: [u8; 4],
    with_dot: bool,
) -> Bitmap {
    let mut pixels = vec![0u8; size * size * 4];
    let s = size as f32;
    let pad = s * 0.0625;
    let w = s - pad * 2.0;
    let r = s * 0.22;
    let bw = (s * 0.055).max(1.2);
    let cube_r = s * 0.30;
    let cx = s * 0.5;
    let cy = s * 0.5;

    // 4×4 超采样抗锯齿，保证 Windows 任务栏与高分屏托盘边缘平滑。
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
                    let c = sample_basalt_pixel(
                        px,
                        py,
                        s,
                        pad,
                        w,
                        r,
                        bw,
                        cx,
                        cy,
                        cube_r,
                        bg,
                        border,
                        dot,
                        with_dot,
                    );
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

    Bitmap::from_rgba(size as u32, size as u32, pixels).expect("icon bitmap")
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
    dot: [u8; 4],
    with_dot: bool,
) -> [u8; 4] {
    let mut color = [0, 0, 0, 0];

    let in_outer = in_rounded_rect(px, py, pad, pad, w, w, r);
    if in_outer {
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

        // 居中正六边形三面等距立方体（玄武岩晶体标识）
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
                // 顶面高光（浅暖橙）
                color = [255, 212, 188, 255];
            } else if dx < 0.0 {
                // 左侧面（主琥珀橙）
                color = [242, 139, 80, 255];
            } else {
                // 右侧面（深琥珀阴影）
                color = [194, 96, 44, 255];
            }
        }
    }

    if with_dot {
        let dc_x = size * 0.77;
        let dc_y = size * 0.77;
        let r_ring = size * 0.20;
        let r_dot = size * 0.14;
        let ddx = px - dc_x;
        let ddy = py - dc_y;
        let dist2 = ddx * ddx + ddy * ddy;
        if dist2 <= r_ring * r_ring {
            color = [23, 23, 23, 255];
        }
        if dist2 <= r_dot * r_dot {
            color = dot;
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

pub fn build_tray_menu(phase: EnginePhase, can_manage_proc: bool) -> TrayMenu {
    let running = phase.is_running();
    let busy = phase.is_transitioning();
    let can_start = can_manage_proc && !running && !busy;
    let can_stop = can_manage_proc && running && !busy;
    let can_unload = phase == EnginePhase::RunningLoaded;
    let can_load = phase == EnginePhase::RunningUnloaded;

    TrayMenu::new()
        .item(TrayItem::new("open", crate::i18n::tr("tray-open")))
        .separator()
        .item(TrayItem::new("start", crate::i18n::tr("tray-start")).disabled(!can_start))
        .item(TrayItem::new("stop", crate::i18n::tr("tray-stop")).disabled(!can_stop))
        .separator()
        .item(TrayItem::new("unload", crate::i18n::tr("tray-unload")).disabled(!can_unload))
        .item(TrayItem::new("load", crate::i18n::tr("tray-load")).disabled(!can_load))
        .separator()
        .item(TrayItem::new("web", crate::i18n::tr("tray-web")).disabled(!running))
        .separator()
        .item(TrayItem::new("quit", crate::i18n::tr("tray-quit")))
}

pub fn sync_tray(tray: &Tray, phase: EnginePhase, model_name: &str, can_manage_proc: bool) {
    let state = TrayIconState::from(phase);
    let _ = tray.set_icon(&tray_icon_for(state));
    let app_title = crate::i18n::tr("app-title");
    let tip = if model_name.is_empty() {
        format!("{app_title} - {}", phase.label())
    } else {
        format!("{app_title} - {} ({model_name})", phase.label())
    };
    let _ = tray.set_tooltip(&tip);
    let _ = tray.set_menu(&build_tray_menu(phase, can_manage_proc));
}
