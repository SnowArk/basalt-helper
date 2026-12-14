use chrono::Utc;
use cpui::{Color, IconName, Style, Tone, Ui};

use crate::config::basalt_config::FileStamp;
use crate::config::{AppConfig, ConnectionMode};
use crate::engine::process::is_remote_api_base;
use crate::engine::{EngineCommand, EnginePhase, RemoteConnState, ServiceSnapshot};
use crate::i18n::tr;
use crate::model::planner::{MemoryPlan, PlanLevel, TierPlan, build_plan_for_config};
use crate::platform::shell;
use crate::ui::theme::{FluentPalette, card_header, fluent_card, hairline_kv_row, status_pill};
use crate::ui::widgets::charts::{show_expert_heatmap, show_line_chart};

#[derive(Default)]
pub struct OverviewState {
    pub show_api_key: bool,
    pub plan_cache_key: Option<(Option<FileStamp>, bool)>,
    pub cached_plan: Option<Result<MemoryPlan, String>>,
}

pub enum OverviewAction {
    None,
    OpenConfigPage,
    OpenSettingsPage,
    SendCommand(EngineCommand),
}

pub fn show(
    ui: &mut Ui<'_>,
    state: &mut OverviewState,
    app_cfg: &AppConfig,
    snap: &ServiceSnapshot,
) -> OverviewAction {
    let mut action = OverviewAction::None;
    let theme = ui.theme();
    let pal = FluentPalette::from_theme(&theme);
    let is_remote_helper = app_cfg.connection_mode == ConnectionMode::RemoteHelper;
    let is_direct_remote = app_cfg.connection_mode == ConnectionMode::DirectBasalt
        || (!is_remote_helper && is_remote_api_base(&snap.api_base));

    if is_remote_helper {
        state.cached_plan = snap.remote_plan.clone();
    } else if is_direct_remote {
        state.cached_plan = None;
    } else {
        let plan_key = (snap.basalt_config.stamp.clone(), snap.phase.is_running());
        if state.plan_cache_key.as_ref() != Some(&plan_key) {
            state.plan_cache_key = Some(plan_key);
            state.cached_plan = snap.basalt_config.summary.as_ref().map(|summary| {
                let eng_vram = snap
                    .status
                    .as_ref()
                    .and_then(|s| s.gpu.as_ref())
                    .and_then(|g| g.used_mib)
                    .unwrap_or(0.0) as u64;
                build_plan_for_config(summary, &snap.hardware, snap.phase.is_running(), eng_vram)
            });
        }
    }

    let hw = &snap.hardware;
    let hist = &snap.history;
    let cpu_series: Vec<f32> = hist.cpu_pct.iter().copied().collect();
    let ram_series: Vec<f32> = hist.ram_pct.iter().copied().collect();
    let disk_series: Vec<f32> = hist.disk_mbps.iter().copied().collect();
    let net_series: Vec<f32> = hist.net_mbps.iter().copied().collect();
    let gpu_u_series: Vec<f32> = hist.gpu_util_pct.iter().copied().collect();
    let gpu_v_series: Vec<f32> = hist.gpu_vram_pct.iter().copied().collect();
    let decode_series: Vec<f32> = hist.decode_tps.iter().copied().collect();

    let cfg_model = snap
        .basalt_config
        .summary
        .as_ref()
        .and_then(|s| s.primary_model());
    let active_model = snap
        .status
        .as_ref()
        .map(|s| s.model.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            snap.health
                .as_ref()
                .map(|h| h.model.as_str())
                .filter(|s| !s.is_empty())
        })
        .map(str::to_owned)
        .or_else(|| cfg_model.map(|m| m.display_name()))
        .unwrap_or_else(|| "未配置".to_owned());

    ui.scroll().both_axes().fill().children(|ui| {
        ui.column().w_fill().p(24).gap(20).children(|ui| {
            // 页面标题与状态摘要
            ui.row().w_fill().flex_wrap().items_center().gap(10).children(|ui| {
                ui.title(tr("nav-overview"));
                let (dot, bg, fg, bd) = phase_pill_colors(snap.phase, &pal, &theme);
                status_pill(ui, Some(dot), &snap.phase.label(), bg, fg, bd);

                if !is_remote_helper && !is_direct_remote && snap.external_running {
                    status_pill(
                        ui,
                        None,
                        &tr("badge-external"),
                        pal.warning_container,
                        pal.on_warning_container,
                        pal.warning,
                    );
                }

                if let Some(busy) = &snap.busy_message {
                    ui.spinner().size(15.0);
                    ui.text(busy).text_sm().muted();
                }

                ui.spacer();

                if let Some(idle_s) = snap
                    .basalt_config
                    .summary
                    .as_ref()
                    .and_then(|s| s.idle_unload)
                {
                    ui.text(format_args!("空闲自动卸载: {idle_s} 秒"))
                        .mono()
                        .text_sm()
                        .muted();
                }
            });

            let show_cfg_error = snap.basalt_config.error.is_some()
                && !(is_direct_remote && snap.basalt_config.path.is_none())
                && !(is_remote_helper && snap.remote_conn != RemoteConnState::Connected);
            if show_cfg_error && let Some(cfg_err) = &snap.basalt_config.error {
                ui.column().w_fill().gap(10).children(|ui| {
                    ui.alert(cfg_err).title("原生配置异常").danger();
                    ui.row().gap(10).children(|ui| {
                        if ui.button("检查 Basalt 配置").outline().clicked() {
                            action = OverviewAction::OpenConfigPage;
                        }
                        if ui.button("前往设置路径").ghost().clicked() {
                            action = OverviewAction::OpenSettingsPage;
                        }
                    });
                });
            }

            if let Some(err) = &snap.last_error {
                if (is_remote_helper || is_direct_remote)
                    && snap.remote_conn == RemoteConnState::Disconnected
                {
                    ui.column().w_fill().gap(8).children(|ui| {
                        ui.alert(err).title("远程主机未连接").warning();
                        ui.row().gap(10).children(|ui| {
                            if ui.button("检查连接设置").outline().clicked() {
                                action = OverviewAction::OpenSettingsPage;
                            }
                        });
                    });
                } else {
                    ui.alert(err).title("操作失败").danger();
                }
            }

            if let Some(note) = &snap.last_release_note {
                ui.alert(note).title("资源已释放").success();
            }

            // 第一排：模型接口与控制（最顶上，合并启停与加载/卸载按钮）
            fluent_card(ui, &pal).w_fill().p(20).gap(14).children(|ui| {
                ui.row().w_fill().flex_wrap().items_center().gap(10).children(|ui| {
                    card_header(ui, &pal, IconName::Terminal, &tr("section-api-control"));
                    ui.spacer();
                    ui.container(
                        Style::row()
                            .flex_wrap()
                            .items_center()
                            .gap(8)
                            .px(10)
                            .py(4)
                            .bg(pal.well)
                            .border(1.0, pal.border)
                            .rounded(8),
                    )
                    .children(|ui| {
                        ui.text("API 地址").text_sm().muted();
                        ui.text(&snap.api_base)
                            .mono()
                            .text_sm()
                            .text_color(pal.primary)
                            .truncate();
                        if ui
                            .button(tr("btn-copy"))
                            .small()
                            .ghost()
                            .icon(IconName::Copy)
                            .clicked()
                        {
                            ui.copy_text(&snap.api_base);
                            ui.toast("已复制 API 地址");
                        }
                        ui.container(Style::default().w(1).h(12).bg(pal.border));
                        if !snap.api_key.is_empty() {
                            let shown_key = if state.show_api_key {
                                snap.api_key.as_str()
                            } else {
                                "••••••••"
                            };
                            ui.text(format_args!("Key: {shown_key}"))
                                .mono()
                                .text_sm()
                                .muted();
                            if ui
                                .button(if state.show_api_key { "隐藏" } else { "显示" })
                                .small()
                                .ghost()
                                .clicked()
                            {
                                state.show_api_key = !state.show_api_key;
                            }
                            if ui
                                .button(tr("btn-copy"))
                                .small()
                                .ghost()
                                .icon(IconName::Copy)
                                .clicked()
                            {
                                ui.copy_text(&snap.api_key);
                                ui.toast("已复制 API Key");
                            }
                        } else if snap.health.as_ref().is_some_and(|h| h.api_key_required) {
                            ui.text("Key: 服务端已启用鉴权（未填写）")
                                .text_sm()
                                .text_color(pal.warning);
                            if ui.button("去设置").small().ghost().clicked() {
                                action = OverviewAction::OpenSettingsPage;
                            }
                        } else {
                            ui.text("Key: 未配置").text_sm().muted();
                        }
                    });
                });

                let running = snap.phase.is_running();
                let busy = snap.phase.is_transitioning();
                let can_manage_proc = !is_direct_remote;
                let can_start =
                    can_manage_proc && !running && !busy && snap.basalt_config.error.is_none();
                let can_stop = can_manage_proc && running && !busy;

                ui.row().w_fill().flex_wrap().items_center().gap(10).children(|ui| {
                    match snap.phase {
                        EnginePhase::Stopped => {
                            if ui
                                .button(tr("btn-start"))
                                .primary()
                                .icon(IconName::Play)
                                .disabled(!can_start)
                                .tooltip(if is_direct_remote {
                                    "直连远程 Basalt 不支持启停进程，请在远端开启 Basalt 助手服务后连接"
                                } else {
                                    "按原生配置启动 Basalt 引擎"
                                })
                                .clicked()
                            {
                                action = OverviewAction::SendCommand(EngineCommand::Start);
                            }
                        }
                        EnginePhase::Starting => {
                            ui.button(tr("btn-start"))
                                .primary()
                                .icon(IconName::Play)
                                .loading(true)
                                .disabled(true);
                        }
                        EnginePhase::Stopping => {
                            ui.button(tr("btn-stop"))
                                .danger()
                                .icon(IconName::Stop)
                                .loading(true)
                                .disabled(true);
                        }
                        _ => {
                            if ui
                                .button(tr("btn-stop"))
                                .danger()
                                .icon(IconName::Stop)
                                .disabled(!can_stop)
                                .tooltip(if is_direct_remote {
                                    "直连远程 Basalt 不支持停止进程，请在远端开启 Basalt 助手服务后连接"
                                } else {
                                    "停止 Basalt 进程树"
                                })
                                .clicked()
                            {
                                action = OverviewAction::SendCommand(EngineCommand::Stop);
                            }
                        }
                    }

                    if ui
                        .button(tr("btn-restart"))
                        .outline()
                        .icon(IconName::Refresh)
                        .disabled(!can_stop)
                        .clicked()
                    {
                        action = OverviewAction::SendCommand(EngineCommand::Restart);
                    }

                    ui.container(Style::default().w(1).h(20).mx(4).bg(pal.border));

                    match snap.phase {
                        EnginePhase::RunningLoaded => {
                            if ui
                                .button(tr("btn-unload"))
                                .outline()
                                .icon(IconName::UploadLine)
                                .tooltip("释放模型占用的显存与内存，保留 Basalt 服务进程")
                                .clicked()
                            {
                                action = OverviewAction::SendCommand(EngineCommand::UnloadModel);
                            }
                        }
                        EnginePhase::Unloading => {
                            ui.button(tr("btn-unload"))
                                .outline()
                                .icon(IconName::UploadLine)
                                .loading(true)
                                .disabled(true);
                        }
                        EnginePhase::Loading => {
                            ui.button(tr("btn-load"))
                                .primary()
                                .icon(IconName::DownloadLine)
                                .loading(true)
                                .disabled(true);
                        }
                        EnginePhase::RunningUnloaded => {
                            if ui
                                .button(tr("btn-load"))
                                .primary()
                                .icon(IconName::DownloadLine)
                                .tooltip("重新加载模型权重至显存/内存")
                                .clicked()
                            {
                                action = OverviewAction::SendCommand(EngineCommand::LoadModel);
                            }
                        }
                        EnginePhase::Stopped | EnginePhase::Starting | EnginePhase::Stopping => {
                            ui.button(tr("btn-load"))
                                .outline()
                                .icon(IconName::DownloadLine)
                                .disabled(true)
                                .tooltip("启动 Basalt 引擎后可控制模型加载与卸载");
                        }
                    }

                    ui.spacer();

                    if ui
                        .button(tr("btn-web-console"))
                        .ghost()
                        .icon(IconName::ExternalLink)
                        .disabled(!running)
                        .clicked()
                    {
                        if let Err(err) = shell::open_url(&snap.api_base) {
                            ui.toast(err);
                        }
                    }
                });
            });

            let content_w = ui.available_width();
            let pair_cols: u32 = if content_w >= 640.0 { 2 } else { 1 };
            let chart_cols: u32 = if content_w >= 720.0 {
                3
            } else if content_w >= 440.0 {
                2
            } else {
                1
            };

            // 第二排：引擎与模型 + 显存与内存
            ui.grid_cols(pair_cols).items_stretch().gap(16).children(|ui| {
                fluent_card(ui, &pal).w_fill().p(20).gap(12).children(|ui| {
                    ui.row().w_fill().flex_wrap().items_center().gap(8).children(|ui| {
                        card_header(ui, &pal, IconName::Server, &tr("section-engine-model"));
                        ui.spacer();
                        ui.container(
                            Style::row()
                                .items_center()
                                .px(8)
                                .py(3)
                                .bg(pal.card_low)
                                .border(1.0, pal.border)
                                .rounded(6),
                        )
                        .children(|ui| {
                            ui.text(&active_model)
                                .mono()
                                .text_sm()
                                .text_color(pal.primary)
                                .truncate();
                        });
                    });

                    let version = snap
                        .status
                        .as_ref()
                        .map(|s| s.engine_version.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("-");
                    let pid_text = snap
                        .managed_pid
                        .map(|p| p.to_string())
                        .unwrap_or_else(|| {
                            if snap.external_running {
                                "外部进程".to_owned()
                            } else {
                                "-".to_owned()
                            }
                        });
                    let uptime_text = format_uptime(snap);
                    let kv_text = cfg_model
                        .map(|m| if m.kv.is_empty() { "默认" } else { m.kv.as_str() })
                        .unwrap_or("-");
                    let ctx_text = format_context(snap);
                    let has_model_file = cfg_model.is_some_and(|m| !m.model.is_empty());

                    ui.column().w_fill().gap(0).children(|ui| {
                        hairline_kv_row(ui, &pal, "当前模型", &active_model, true, true);
                        hairline_kv_row(
                            ui,
                            &pal,
                            "引擎版本 / PID",
                            &format!("{version} / {pid_text}"),
                            true,
                            true,
                        );
                        hairline_kv_row(ui, &pal, "运行时长", &uptime_text, true, true);
                        hairline_kv_row(
                            ui,
                            &pal,
                            "上下文 / KV",
                            &format!("{ctx_text} / {kv_text}"),
                            true,
                            has_model_file,
                        );
                        if let Some(m) = cfg_model
                            && !m.model.is_empty()
                        {
                            hairline_kv_row(ui, &pal, "模型文件", &m.model, true, false);
                        }
                    });
                });

                fluent_card(ui, &pal).w_fill().p(20).gap(14).children(|ui| {
                    card_header(ui, &pal, IconName::Cpu, &tr("section-vram-ram"));

                    let remote_gpu = snap.status.as_ref().and_then(|s| s.gpu.as_ref());
                    let remote_ram = snap.status.as_ref().and_then(|s| s.ram.as_ref());

                    ui.column().w_fill().gap(10).children(|ui| {
                        if is_direct_remote {
                            if let Some(gpu) = remote_gpu {
                                let used_g = gpu.used_mib.unwrap_or(0.0) / 1024.0;
                                let total_g = gpu.total_mib.unwrap_or(0.0) / 1024.0;
                                let ratio = if total_g > 0.0 {
                                    (used_g / total_g).clamp(0.0, 1.0)
                                } else {
                                    0.0
                                };
                                let mut extra = String::new();
                                if let Some(u) = gpu.util_pct {
                                    extra.push_str(&format!(" · {:.0}%", u));
                                }
                                if let Some(t) = gpu.temp_c {
                                    extra.push_str(&format!(" · {:.0}°C", t));
                                }
                                if let Some(w) = gpu.power_w {
                                    extra.push_str(&format!(" · {:.0}W", w));
                                }
                                progress_row(
                                    ui,
                                    &gpu.name,
                                    &format!("{used_g:.2} / {total_g:.2} GiB{extra}"),
                                    ratio,
                                    None,
                                );
                            } else {
                                ui.text("未获取到远程服务端显卡数据").text_sm().muted();
                            }

                            if let Some(ram) = remote_ram
                                && let (Some(used), Some(total)) = (ram.used_gib, ram.total_gib)
                            {
                                let ratio = if total > 0.0 {
                                    (used / total).clamp(0.0, 1.0)
                                } else {
                                    0.0
                                };
                                progress_row(
                                    ui,
                                    "服务端内存",
                                    &format!("{used:.2} / {total:.2} GiB"),
                                    ratio,
                                    Some(pal.tertiary),
                                );
                            } else {
                                ui.text("未获取到远程服务端内存数据").text_sm().muted();
                            }
                        } else {
                            if let Some(gpu) = hw.primary_gpu() {
                                let used_g = gpu.vram_used_mib as f64 / 1024.0;
                                let total_g = gpu.vram_total_mib as f64 / 1024.0;
                                let ratio = if gpu.vram_total_mib > 0 {
                                    (gpu.vram_used_mib as f64 / gpu.vram_total_mib as f64)
                                        .clamp(0.0, 1.0)
                                } else {
                                    0.0
                                };
                                progress_row(
                                    ui,
                                    &gpu.name,
                                    &format!(
                                        "{used_g:.2} / {total_g:.2} GiB · {}% · {}°C · {:.0}W",
                                        gpu.util_pct, gpu.temp_c, gpu.power_w
                                    ),
                                    ratio,
                                    None,
                                );
                            } else if let Some(gpu) = remote_gpu {
                                let used_g = gpu.used_mib.unwrap_or(0.0) / 1024.0;
                                let total_g = gpu.total_mib.unwrap_or(0.0) / 1024.0;
                                let ratio = if total_g > 0.0 {
                                    (used_g / total_g).clamp(0.0, 1.0)
                                } else {
                                    0.0
                                };
                                progress_row(
                                    ui,
                                    &gpu.name,
                                    &format!("{used_g:.2} / {total_g:.2} GiB"),
                                    ratio,
                                    None,
                                );
                            } else {
                                ui.text("未检测到 NVIDIA 显卡（NVML 不可用）")
                                    .text_sm()
                                    .muted();
                            }

                            let ram_used = hw.ram_used_gib();
                            let ram_total = hw.ram_total_gib();
                            let ram_ratio = if ram_total > 0.0 {
                                (ram_used / ram_total).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            progress_row(
                                ui,
                                if is_remote_helper {
                                    "远端系统内存"
                                } else {
                                    "系统内存"
                                },
                                &format!("{ram_used:.2} / {ram_total:.2} GiB"),
                                ram_ratio,
                                Some(pal.tertiary),
                            );
                        }
                    });

                    ui.spacer();

                    let (dec_pre_val, draft_queue_val) = if let Some(st) = &snap.status {
                        let dec = st
                            .decode_tps
                            .map(|v| format!("{v:.1} tok/s"))
                            .unwrap_or_else(|| "-".to_owned());
                        let pre = st
                            .prefill_tps
                            .map(|v| format!("{v:.1} tok/s"))
                            .unwrap_or_else(|| "-".to_owned());
                        let draft = match (st.draft_accepted, st.draft_offered) {
                            (Some(ok), Some(all)) if all > 0 => {
                                format!("{:.1}% ({ok}/{all})", ok as f64 * 100.0 / all as f64)
                            }
                            _ => "-".to_owned(),
                        };
                        (
                            format!("{dec} / {pre}"),
                            format!(
                                "{draft} / 运行 {} 排队 {}",
                                st.running_requests, st.queued_requests
                            ),
                        )
                    } else {
                        ("- / -".to_owned(), "- / 运行 0 排队 0".to_owned())
                    };

                    let tile_cols: u32 = if ui.available_width() >= 280.0 { 2 } else { 1 };
                    ui.grid_cols(tile_cols).items_stretch().gap(12).children(|ui| {
                        inset_stat_tile(ui, &pal, "解码 / 预填充", &dec_pre_val);
                        inset_stat_tile(ui, &pal, "草稿命中 / 队列", &draft_queue_val);
                    });
                });
            });

            // 第三排：引擎侧指标 + 占用预估（小模块）
            ui.grid_cols(pair_cols).items_stretch().gap(16).children(|ui| {
                fluent_card(ui, &pal).w_fill().p(20).gap(12).children(|ui| {
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        card_header(ui, &pal, IconName::Zap, &tr("section-engine-metrics"));
                        ui.spacer();
                        if let Some(m) = &snap.metrics
                            && !m.state.is_empty()
                        {
                            ui.badge(format_args!("引擎态：{}", m.state));
                        }
                    });

                    if let Some(m) = &snap.metrics {
                        ui.row().w_fill().items_stretch().gap(10).children(|ui| {
                            inset_stat_tile(ui, &pal, "解码速度", &format!("{:.1} tok/s", m.decode_tps));
                            inset_stat_tile(ui, &pal, "预填充速度", &format!("{:.1} tok/s", m.prefill_tps));
                        });
                        ui.row().w_fill().items_stretch().gap(10).children(|ui| {
                            inset_stat_tile(
                                ui,
                                &pal,
                                "草稿命中率",
                                &m.draft_hit_pct()
                                    .map(|p| format!("{p:.1}% ({}/{})", m.draft_ok, m.draft_total))
                                    .unwrap_or_else(|| "-".to_owned()),
                            );
                            inset_stat_tile(
                                ui,
                                &pal,
                                "前缀缓存 / 首字延迟",
                                &format!(
                                    "{:.1}% · {}",
                                    m.prefix_hit_pct,
                                    m.ttft_s
                                        .map(|v| format!("{v:.2}s"))
                                        .unwrap_or_else(|| "-".to_owned())
                                ),
                            );
                        });
                        ui.row().w_fill().items_stretch().gap(10).children(|ui| {
                            inset_stat_tile(
                                ui,
                                &pal,
                                "当前槽位 / 请求累计",
                                &format!(
                                    "运行 {} 排队 {} · {} 次",
                                    m.running, m.waiting, m.requests_total
                                ),
                            );
                            inset_stat_tile(
                                ui,
                                &pal,
                                "显存专家槽位",
                                &match (m.expert_slots, m.expert_total) {
                                    (Some(s), Some(t)) if t > 0 => {
                                        format!("{s} / {t} ({:.1}%)", s as f64 * 100.0 / t as f64)
                                    }
                                    (Some(s), _) => format!("{s}"),
                                    _ => "-".to_owned(),
                                },
                            );
                        });

                        if !decode_series.is_empty() {
                            ui.text("解码速率趋势（tok/s）").text_sm().muted();
                            show_line_chart(
                                ui,
                                &decode_series,
                                None,
                                " t/s",
                                pal.success,
                                68.0,
                            );
                        }
                    } else {
                        ui.text("引擎未运行或尚未采集到 /metrics 数据。")
                            .text_sm()
                            .muted();
                    }
                });

                fluent_card(ui, &pal).w_fill().p(20).gap(10).children(|ui| {
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        card_header(ui, &pal, IconName::Layers, &tr("section-planner"));
                        ui.spacer();
                        if ui
                            .button("重算")
                            .small()
                            .outline()
                            .icon(IconName::Refresh)
                            .clicked()
                        {
                            state.plan_cache_key = None;
                        }
                    });

                    match &state.cached_plan {
                        Some(Ok(plan)) => {
                            let tone = match plan.level {
                                PlanLevel::Ok => Tone::Success,
                                PlanLevel::Warn => Tone::Warning,
                                PlanLevel::Fail => Tone::Danger,
                            };
                            ui.row().w_fill().flex_wrap().items_center().gap(8).children(|ui| {
                                ui.badge(&plan.title).tone(tone);
                                ui.text(format_args!(
                                    "{} ({:.2} GiB · {} ctx · {})",
                                    plan.model_name, plan.model_size_gib, plan.ctx, plan.kv_type
                                ))
                                .mono()
                                .text_sm()
                                .muted()
                                .truncate();
                            });
                            ui.text(&plan.message).text_sm();

                            show_tier_bar(ui, &pal, &plan.gpu_tier, None);
                            show_tier_bar(ui, &pal, &plan.ram_tier, Some(pal.tertiary));
                            show_tier_bar(ui, &pal, &plan.disk_tier, Some(pal.warning));

                            for tip in &plan.tips {
                                ui.text(format_args!("· {tip}")).text_sm().muted();
                            }
                        }
                        Some(Err(err)) => {
                            ui.text(format_args!("无法计算占用预估：{err}"))
                                .text_sm()
                                .muted();
                        }
                        None => {
                            let empty_msg = if is_remote_helper {
                                "等待远程（软件模式）服务端返回占用预估（若远端为旧版本程序，同步升级后即可自动计算并显示）。"
                            } else if is_direct_remote {
                                "远程（API模式）下无法访问远端 .basalt 文件，请在远端启用助手服务以查看分层占用预估。"
                            } else {
                                "指向有效的原生 basalt_config.json 及本地 .basalt 模型后自动估算显存、内存与读盘占用。"
                            };
                            ui.text(empty_msg).text_sm().muted();
                        }
                    }
                });
            });

            // 第四排：MoE 专家分布图（大模块全宽展示）
            fluent_card(ui, &pal).w_fill().p(20).gap(12).children(|ui| {
                card_header(ui, &pal, IconName::Modules, &tr("section-expert-map"));
                let empty_map = crate::telemetry::ExpertsMap::default();
                let map_ref = snap
                    .metrics
                    .as_ref()
                    .map(|m| &m.experts_map)
                    .unwrap_or(&empty_map);
                show_expert_heatmap(ui, map_ref, snap.phase.is_running());
            });

            // 第五排：负载心跳图（六项折线图，最后展示）
            ui.grid_cols(chart_cols).gap(14).children(|ui| {
                metric_chart_card(
                    ui,
                    &pal,
                    "CPU 负载",
                    &format!("{:.1}%", hw.cpu_usage_pct),
                    &format!(
                        "{} 逻辑核心（{}）",
                        hw.cpu_cores,
                        if is_remote_helper { "远端服务端" } else { "本机" }
                    ),
                    &cpu_series,
                    Some(100.0),
                    "%",
                    pal.primary,
                );

                let (ram_val, ram_sub) = if is_direct_remote {
                    match snap.status.as_ref().and_then(|s| s.ram.as_ref()) {
                        Some(r) => match (r.used_gib, r.total_gib) {
                            (Some(u), Some(t)) if t > 0.0 => (
                                format!("{:.1}%", u * 100.0 / t),
                                format!("{u:.1} / {t:.1} GiB（服务端）"),
                            ),
                            _ => ("-".to_owned(), "暂无服务端内存数据".to_owned()),
                        },
                        None => ("-".to_owned(), "未连接远程服务".to_owned()),
                    }
                } else {
                    (
                        format!("{:.1}%", hw.ram_pct()),
                        format!("{:.1} / {:.1} GiB", hw.ram_used_gib(), hw.ram_total_gib()),
                    )
                };
                metric_chart_card(
                    ui,
                    &pal,
                    if is_direct_remote || is_remote_helper {
                        "服务端内存"
                    } else {
                        "系统内存"
                    },
                    &ram_val,
                    &ram_sub,
                    &ram_series,
                    Some(100.0),
                    "%",
                    pal.tertiary,
                );

                let disk_sum = hw.disk_read_mbps + hw.disk_write_mbps;
                metric_chart_card(
                    ui,
                    &pal,
                    "磁盘吞吐",
                    &format!("{disk_sum:.1} MB/s"),
                    &format!(
                        "读 {:.1} · 写 {:.1} MB/s · 已用 {:.0}/{:.0}G",
                        hw.disk_read_mbps, hw.disk_write_mbps, hw.disk_used_gib, hw.disk_total_gib
                    ),
                    &disk_series,
                    None,
                    " MB/s",
                    pal.warning,
                );

                let net_sum = hw.net_down_mbps + hw.net_up_mbps;
                metric_chart_card(
                    ui,
                    &pal,
                    "网络吞吐",
                    &format!("{net_sum:.2} MB/s"),
                    &format!("↓ {:.2} · ↑ {:.2} MB/s", hw.net_down_mbps, hw.net_up_mbps),
                    &net_series,
                    None,
                    " MB/s",
                    pal.tertiary,
                );

                let (gpu_u_val, gpu_u_sub) = if is_direct_remote {
                    match snap.status.as_ref().and_then(|s| s.gpu.as_ref()) {
                        Some(g) => (
                            g.util_pct
                                .map(|v| format!("{v:.0}%"))
                                .unwrap_or_else(|| "-".to_owned()),
                            format!(
                                "{} · {}°C · {:.0}W",
                                g.name,
                                g.temp_c.unwrap_or(0.0),
                                g.power_w.unwrap_or(0.0)
                            ),
                        ),
                        None => ("-".to_owned(), "未连接远程服务".to_owned()),
                    }
                } else if let Some(g) = hw.primary_gpu() {
                    (
                        format!("{}%", g.util_pct),
                        format!("{} · {}°C · {:.0}W", g.name, g.temp_c, g.power_w),
                    )
                } else {
                    ("-".to_owned(), "未检测到 NVIDIA GPU".to_owned())
                };
                metric_chart_card(
                    ui,
                    &pal,
                    "GPU 负载",
                    &gpu_u_val,
                    &gpu_u_sub,
                    &gpu_u_series,
                    Some(100.0),
                    "%",
                    pal.success,
                );

                let (gpu_v_val, gpu_v_sub) = if is_direct_remote {
                    match snap.status.as_ref().and_then(|s| s.gpu.as_ref()) {
                        Some(g) => match (g.used_mib, g.total_mib) {
                            (Some(u), Some(t)) if t > 0.0 => (
                                format!("{:.1}%", u * 100.0 / t),
                                format!("{:.2} / {:.2} GiB（服务端）", u / 1024.0, t / 1024.0),
                            ),
                            _ => ("-".to_owned(), "暂无显存数据".to_owned()),
                        },
                        None => ("-".to_owned(), "未连接远程服务".to_owned()),
                    }
                } else if let Some(g) = hw.primary_gpu() {
                    (
                        format!("{:.1}%", g.vram_pct()),
                        format!(
                            "{:.2} / {:.2} GiB",
                            g.vram_used_mib as f64 / 1024.0,
                            g.vram_total_mib as f64 / 1024.0
                        ),
                    )
                } else {
                    ("-".to_owned(), "未检测到 NVIDIA GPU".to_owned())
                };
                metric_chart_card(
                    ui,
                    &pal,
                    "GPU 显存",
                    &gpu_v_val,
                    &gpu_v_sub,
                    &gpu_v_series,
                    Some(100.0),
                    "%",
                    pal.error,
                );
            });
        });
    });

    action
}

fn progress_row(
    ui: &mut Ui<'_>,
    label: &str,
    readout: &str,
    ratio: f64,
    bar_color: Option<Color>,
) {
    ui.column().w_fill().gap(5).children(|ui| {
        ui.row().w_fill().flex_wrap().items_center().gap(6).children(|ui| {
            ui.text(label).text_sm().font_semibold().truncate();
            ui.spacer();
            ui.text(readout).mono().text_sm().truncate();
        });
        if let Some(color) = bar_color {
            let custom = ui.theme().with_accent(color);
            ui.with_theme(custom, |ui| {
                ui.progress(ratio).w_fill();
            });
        } else {
            ui.progress(ratio).w_fill();
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn metric_chart_card(
    ui: &mut Ui<'_>,
    pal: &FluentPalette,
    title: &str,
    headline: &str,
    subtitle: &str,
    values: &[f32],
    fixed_max: Option<f32>,
    unit: &str,
    color: Color,
) {
    fluent_card(ui, pal).w_fill().p(16).gap(10).children(|ui| {
        ui.row().w_fill().items_center().children(|ui| {
            ui.text(title).text_sm().font_semibold();
            ui.spacer();
            ui.text(headline).mono().font_bold().text_color(color);
        });
        show_line_chart(ui, values, fixed_max, unit, color, 88.0);
        ui.text(subtitle).text_sm().muted().truncate();
    });
}

fn inset_stat_tile(ui: &mut Ui<'_>, pal: &FluentPalette, label: &str, value: &str) {
    ui.container(
        Style::column()
            .w_fill()
            .p(12)
            .gap(4)
            .bg(pal.card_low)
            .border(1.0, pal.border)
            .rounded(8),
    )
    .children(|ui| {
        ui.text(label).text_sm().muted();
        ui.text(value).mono().font_semibold().truncate();
    });
}

fn show_tier_bar(ui: &mut Ui<'_>, _pal: &FluentPalette, tier: &TierPlan, bar_color: Option<Color>) {
    let ratio = if tier.total_gib > 0.0 {
        (tier.used_gib / tier.total_gib).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let summary: String = tier
        .parts
        .iter()
        .filter(|p| p.gib >= 0.01)
        .map(|p| format!("{} {:.2}G", p.label, p.gib))
        .collect::<Vec<_>>()
        .join(" · ");

    ui.column().w_fill().gap(4).children(|ui| {
        ui.row().w_fill().children(|ui| {
            ui.text(&tier.label).text_sm().font_semibold();
            ui.spacer();
            ui.text(format_args!(
                "{:.2} / {:.1} GiB",
                tier.used_gib, tier.total_gib
            ))
            .mono()
            .text_sm()
            .muted();
        });
        if let Some(color) = bar_color {
            let custom = ui.theme().with_accent(color);
            ui.with_theme(custom, |ui| {
                ui.progress(ratio).w_fill();
            });
        } else {
            ui.progress(ratio).w_fill();
        }
        if !summary.is_empty() {
            ui.text(summary).text_sm().muted();
        }
    });
}

fn phase_pill_colors(
    phase: EnginePhase,
    pal: &FluentPalette,
    theme: &cpui::Theme,
) -> (Color, Color, Color, Color) {
    match phase {
        EnginePhase::Stopped => (
            pal.outline,
            pal.card_high,
            theme.muted_foreground,
            pal.border,
        ),
        EnginePhase::RunningLoaded => (
            pal.success,
            pal.success_container,
            pal.on_success_container,
            pal.success,
        ),
        EnginePhase::RunningUnloaded => (
            pal.warning,
            pal.warning_container,
            pal.on_warning_container,
            pal.warning,
        ),
        EnginePhase::Starting
        | EnginePhase::Loading
        | EnginePhase::Unloading => (
            pal.primary,
            pal.primary_container,
            pal.on_primary_container,
            pal.primary,
        ),
        EnginePhase::Stopping => (
            pal.error,
            pal.error_container,
            pal.on_error_container,
            pal.error,
        ),
    }
}

fn format_uptime(snap: &ServiceSnapshot) -> String {
    let secs = snap
        .status
        .as_ref()
        .and_then(|s| s.uptime_s)
        .or_else(|| {
            if snap.phase.is_running() {
                snap.started_at_unix
                    .map(|s| (Utc::now().timestamp() - s).max(0) as u64)
            } else {
                None
            }
        });
    let Some(secs) = secs else {
        return "-".to_owned();
    };
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h} 小时 {m} 分 {s} 秒")
    } else if m > 0 {
        format!("{m} 分 {s} 秒")
    } else {
        format!("{s} 秒")
    }
}

fn format_context(snap: &ServiceSnapshot) -> String {
    if let Some(st) = &snap.status
        && let Some(native) = st.context_native
    {
        if let Some(ceiling) = st.elastic_kv_ceiling {
            return format!("{native}（弹性上限 {ceiling}）");
        }
        return format!("{native}");
    }
    if let Some(h) = &snap.health
        && let Some(ctx) = h.max_context
    {
        return format!("{ctx}");
    }
    if let Some(m) = snap
        .basalt_config
        .summary
        .as_ref()
        .and_then(|s| s.primary_model())
        && let Some(ctx) = m.max_context
    {
        return format!("{ctx}");
    }
    "-".to_owned()
}
