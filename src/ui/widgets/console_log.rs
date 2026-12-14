//! 右侧常驻控制台日志面板组件。

use std::path::Path;

use cpui::{Color, IconName, Style, Ui};

use crate::engine::{LogEntry, LogLevel, RemoteConnState};
use crate::i18n::tr;
use crate::platform::shell;
use crate::ui::theme::{FluentPalette, card_header};

#[derive(Default)]
pub struct ConsoleLogState {
    pub filter: String,
    pub errors_only: bool,
}

pub enum ConsoleLogAction {
    None,
    ClearLogs,
}

pub fn show_panel(
    ui: &mut Ui<'_>,
    state: &mut ConsoleLogState,
    logs: &[LogEntry],
    log_dir: &Path,
    is_remote_helper: bool,
    remote_conn: RemoteConnState,
) -> ConsoleLogAction {
    let mut action = ConsoleLogAction::None;
    let theme = ui.theme();
    let pal = FluentPalette::from_theme(&theme);

    let needle = state.filter.trim().to_ascii_lowercase();
    let filtered: Vec<&LogEntry> = logs
        .iter()
        .filter(|entry| {
            if state.errors_only && !matches!(entry.level, LogLevel::Warn | LogLevel::Error) {
                return false;
            }
            if !needle.is_empty() && !entry.text.to_ascii_lowercase().contains(&needle) {
                return false;
            }
            true
        })
        .collect();

    ui.container(
        Style::column()
            .w(300)
            .h_fill()
            .bg(pal.card_low)
            .border(1.0, pal.border)
            .rounded_tl(12)
            .p(14)
            .gap(10)
            .layout_priority(2.0),
    )
    .children(|ui| {
        // 顶部标题与快捷按钮
        ui.row().w_fill().items_center().gap(6).children(|ui| {
            card_header(ui, &pal, IconName::Terminal, &tr("section-console-log"));
            ui.spacer();
            if ui
                .button(tr("btn-copy"))
                .small()
                .ghost()
                .icon(IconName::Copy)
                .icon_only()
                .tooltip("复制全部筛选结果")
                .disabled(filtered.is_empty())
                .clicked()
            {
                let joined = filtered
                    .iter()
                    .map(|e| format!("{}  {}", e.time, e.text))
                    .collect::<Vec<_>>()
                    .join("\n");
                ui.copy_text(&joined);
                ui.toast(format!("已复制 {} 行日志", filtered.len()));
            }
            if !is_remote_helper
                && ui
                    .button("日志目录")
                    .small()
                    .ghost()
                    .icon(IconName::FolderOpen)
                    .icon_only()
                    .tooltip("打开本地日志目录")
                    .clicked()
            {
                if let Err(err) = shell::open_folder(log_dir) {
                    ui.toast(err);
                }
            }
            if ui
                .button(tr("btn-clear"))
                .small()
                .ghost()
                .icon(IconName::Trash)
                .icon_only()
                .tooltip("清空日志")
                .clicked()
            {
                action = ConsoleLogAction::ClearLogs;
            }
        });

        // 关键字过滤输入框
        ui.text_input(&mut state.filter)
            .placeholder("筛选日志关键字...")
            .small()
            .w_fill()
            .icon(IconName::Search)
            .clearable();

        // 筛选开关
        ui.row().w_fill().items_center().gap(8).children(|ui| {
            ui.checkbox(&mut state.errors_only, "仅看告警/错误");
        });

        // 日志滚动正文区域（合并为同一富文本段落以支持跨行、跨条目拖拽选区与复制）
        ui.container(
            Style::column()
                .fill()
                .bg(pal.well)
                .border(1.0, pal.border)
                .rounded(8)
                .p(8),
        )
        .children(|ui| {
            if filtered.is_empty() {
                ui.empty("暂无日志输出");
            } else {
                let tail_start = filtered.len().saturating_sub(300);
                ui.scroll()
                    .fill()
                    .stick_to_end()
                    .children(|ui| {
                        ui.column().w_fill().gap(8).px(4).children(|ui| {
                            if tail_start > 0 {
                                ui.text(format_args!(
                                    "仅展示最近 300 条（共 {} 条），可点击顶部复制查看全部",
                                    filtered.len()
                                ))
                                .text_sm()
                                .muted();
                            }
                            ui.rich_text::<()>(|rt| {
                                let slice = &filtered[tail_start..];
                                for (idx, entry) in slice.iter().enumerate() {
                                    if idx > 0 {
                                        rt.text("\n\n").mono();
                                    }
                                    let color = log_level_color(entry.level, &pal, &theme);
                                    rt.text(&entry.time)
                                        .mono()
                                        .text_color(theme.muted_foreground);
                                    rt.text("\n").mono();
                                    rt.text(&entry.text).mono().text_color(color);
                                }
                            })
                            .text_sm()
                            .w_fill()
                            .selectable();
                        });
                    });
            }
        });

        // 底部数量统计与同步状态
        ui.row().w_fill().items_center().pt(2).children(|ui| {
            let count_label = if filtered.len() == logs.len() {
                format!("{} 条日志", logs.len())
            } else {
                format!("{}/{} 条日志", filtered.len(), logs.len())
            };
            ui.text(count_label).mono().text_sm().muted();
            ui.spacer();
            let (dot_color, sync_label) = if is_remote_helper {
                match remote_conn {
                    RemoteConnState::Connecting => (pal.warning, "连接远端中..."),
                    RemoteConnState::Connected => (pal.success, "远端实时同步"),
                    RemoteConnState::Disconnected => (pal.error, "远端未连接"),
                }
            } else {
                (pal.success, "实时同步")
            };
            ui.row().items_center().gap(6).children(|ui| {
                ui.container(Style::default().w(6).h(6).bg(dot_color).rounded(9999));
                ui.text(sync_label).text_sm().text_color(dot_color);
            });
        });
    });

    action
}

fn log_level_color(level: LogLevel, pal: &FluentPalette, theme: &cpui::Theme) -> Color {
    match level {
        LogLevel::Error => pal.error,
        LogLevel::Warn => pal.warning,
        LogLevel::Success => pal.success,
        LogLevel::Info => pal.tertiary,
        LogLevel::Engine => theme.foreground,
    }
}
