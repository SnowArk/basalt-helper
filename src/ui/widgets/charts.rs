//! Canvas 折线图与 MoE 专家热力图组件。

use cpui::{Color, Font, Rect, Sizing, Ui};

use crate::telemetry::ExpertsMap;

/// 绘制带网格线与动态刻度的实时折线图。
pub fn show_line_chart(
    ui: &mut Ui<'_>,
    values: &[f32],
    fixed_max: Option<f32>,
    unit: &str,
    stroke: Color,
    height: f32,
) {
    let series: Vec<f32> = values.to_vec();
    let unit_str = unit.to_owned();

    ui.canvas(Sizing::FILL, height).paint(move |p| {
        let (w, h) = p.size();
        if w <= 2.0 || h <= 2.0 {
            return;
        }
        let theme = p.theme();
        let dark = theme.is_dark();
        let bg = if dark {
            Color::hex(0x19191b)
        } else {
            Color::hex(0xf2f2f5)
        };
        let border_color = theme.border;
        let grid = border_color.alpha(0.85);
        let label_color = theme.muted_foreground;

        p.rounded(Rect::new(0.0, 0.0, w, h), 6.0, bg);
        p.line((0.5, 0.5), (w - 0.5, 0.5), 1.0, border_color);
        p.line((0.5, h - 0.5), (w - 0.5, h - 0.5), 1.0, border_color);

        let pad_x = 6.0;
        let pad_top = 14.0;
        let pad_bot = 6.0;
        let plot_w = (w - pad_x * 2.0).max(1.0);
        let plot_h = (h - pad_top - pad_bot).max(1.0);

        let max_val = match fixed_max {
            Some(m) => m.max(1.0),
            None => series
                .iter()
                .copied()
                .fold(1.0f32, f32::max)
                .max(1.0),
        };

        // 三条水平网格线（0%、50%、100%）
        for frac in [0.0f32, 0.5, 1.0] {
            let y = pad_top + plot_h * (1.0 - frac);
            p.line((pad_x, y), (pad_x + plot_w, y), 1.0, grid);
        }

        let max_label = if max_val >= 100.0 {
            format!("{max_val:.0}{unit_str}")
        } else {
            format!("{max_val:.1}{unit_str}")
        };
        p.text(Font::mono(10.0), (pad_x + 2.0, 2.0), &max_label, label_color);

        if series.len() < 2 {
            if let Some(&v) = series.first() {
                let norm = (v / max_val).clamp(0.0, 1.0);
                let y = pad_top + plot_h * (1.0 - norm);
                p.line((pad_x, y), (pad_x + plot_w, y), 1.8, stroke);
            }
            return;
        }

        let count = series.len();
        let step = plot_w / (count - 1) as f32;
        let fill_color = stroke.alpha(0.14);

        for i in 0..count - 1 {
            let v0 = (series[i] / max_val).clamp(0.0, 1.0);
            let v1 = (series[i + 1] / max_val).clamp(0.0, 1.0);
            let x0 = pad_x + i as f32 * step;
            let x1 = pad_x + (i + 1) as f32 * step;
            let y0 = pad_top + plot_h * (1.0 - v0);
            let y1 = pad_top + plot_h * (1.0 - v1);

            // 折线下方浅色填充柱条，增强视觉层次。
            let avg_y = (y0 + y1) * 0.5;
            let bar_h = (pad_top + plot_h - avg_y).max(0.0);
            if bar_h > 0.5 {
                p.rect(Rect::new(x0, avg_y, (x1 - x0).max(1.0), bar_h), fill_color);
            }
            p.line((x0, y0), (x1, y1), 2.0, stroke);
        }

        // 最新点高亮标记
        let last_v = (*series.last().unwrap_or(&0.0) / max_val).clamp(0.0, 1.0);
        let lx = pad_x + plot_w;
        let ly = pad_top + plot_h * (1.0 - last_v);
        p.rounded(Rect::new(lx - 3.0, ly - 3.0, 6.0, 6.0), 3.0, stroke);
    });
}

/// 绘制 MoE 专家分布热力图：蓝=显存，青=Peer，灰=内存，琥珀=SSD，亮=最近 window_s 秒命中。
pub fn show_expert_heatmap(ui: &mut Ui<'_>, map: &ExpertsMap, engine_running: bool) {
    let tier_colors = [
        Color::hex(0x3b82f6), // 0: 显存（蓝）
        Color::hex(0x06b6d4), // 1: Peer（青）
        Color::hex(0x64748b), // 2: 内存（灰）
        Color::hex(0xf59e0b), // 3: SSD（琥珀）
    ];
    let tier_names = ["显存", "Peer", "内存", "SSD"];

    if map.tier.is_empty() {
        let msg = if engine_running {
            "引擎暂未上报专家分布数据，发起一次推理请求或加载模型后将在此显示。"
        } else {
            "引擎未运行：启动并加载模型后，这里会按格展示每个专家所在层级（显存/内存/SSD）与命中热度。"
        };
        ui.text(msg).text_sm().muted();
        return;
    }

    let mut counts = [0usize; 4];
    for &t in &map.tier {
        counts[(t as usize).min(3)] += 1;
    }
    let hot_count = map.routed.iter().filter(|&&v| v > 0).count();
    let shown = map.tier.len();
    let total = map.total.max(shown);

    // 图例栏
    ui.row().w_fill().items_center().gap(14).children(|ui| {
        for i in 0..4 {
            if counts[i] == 0 {
                continue;
            }
            let c = tier_colors[i];
            ui.row().items_center().gap(6).children(|ui| {
                ui.canvas(10, 10).paint(move |p| {
                    p.rounded(Rect::new(0.0, 0.0, 10.0, 10.0), 2.0, c);
                });
                ui.text(format_args!("{} {}", tier_names[i], counts[i]))
                    .text_sm();
            });
        }
        ui.spacer();
        ui.text(format_args!("采样 {shown} / {total} 个专家"))
            .text_sm()
            .muted();
    });

    // 热力图主体 Canvas
    let tiers = map.tier.clone();
    let routed = map.routed.clone();
    ui.canvas(Sizing::FILL, 220.0).paint(move |p| {
        let (w, h) = p.size();
        if w <= 4.0 || h <= 4.0 || tiers.is_empty() {
            return;
        }
        let theme = p.theme();
        let bg = if theme.is_dark() {
            Color::hex(0x19191b)
        } else {
            Color::hex(0xf2f2f5)
        };
        p.rounded(Rect::new(0.0, 0.0, w, h), 6.0, bg);

        let pad = 6.0;
        let inner_w = (w - pad * 2.0).max(1.0);
        let inner_h = (h - pad * 2.0).max(1.0);
        let n = tiers.len();

        let mut best_cols = n;
        let mut best_rows = 1usize;
        let mut best_cell = 0.0f32;
        for r in 4..=72usize {
            let c = n.div_ceil(r);
            let sz = (inner_w / c as f32).min(inner_h / r as f32);
            if sz > best_cell {
                best_cols = c;
                best_rows = r;
                best_cell = sz;
            }
        }
        let cell = best_cell.min(26.0).max(2.0);
        let gap = if cell > 8.0 {
            1.5
        } else if cell > 5.0 {
            1.0
        } else {
            0.5
        };
        let grid_w = best_cols as f32 * cell;
        let grid_h = best_rows as f32 * cell;
        let ox = pad + (inner_w - grid_w) * 0.5;
        let oy = pad + (inner_h - grid_h) * 0.5;
        let draw_sz = (cell - gap).max(1.0);
        let amber = tier_colors[3];

        for (i, &t_raw) in tiers.iter().enumerate() {
            let t = (t_raw as usize).min(3);
            let hot = routed.get(i).copied().unwrap_or(0) > 0;
            let col = i % best_cols;
            let row = i / best_cols;
            let x = ox + col as f32 * cell;
            let y = oy + row as f32 * cell;

            let alpha = if hot {
                1.0
            } else if t == 0 {
                0.82
            } else {
                0.42
            };
            p.rect(Rect::new(x, y, draw_sz, draw_sz), tier_colors[t].alpha(alpha));

            // 最近命中的专家如果落在内存或 SSD，用琥珀色边框提示跨层读取。
            if hot && t >= 2 && draw_sz >= 3.0 {
                p.line((x, y), (x + draw_sz, y), 1.0, amber);
                p.line((x, y + draw_sz), (x + draw_sz, y + draw_sz), 1.0, amber);
                p.line((x, y), (x, y + draw_sz), 1.0, amber);
                p.line((x + draw_sz, y), (x + draw_sz, y + draw_sz), 1.0, amber);
            }
        }
    });

    ui.text(format_args!(
        "每格代表 1 个专家；高亮表示最近 {:.0} 秒内被路由命中（共 {hot_count} 个），琥珀色描边表示命中位于内存或 SSD。",
        map.window_s.max(1.0)
    ))
    .text_sm()
    .muted();
}
