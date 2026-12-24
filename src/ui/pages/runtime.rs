use std::path::Path;
use std::sync::mpsc::{self, Receiver};

use cpui::{FileDialog, IconName, Sizing, Style, Ui};

use crate::config::AppConfig;
use crate::engine::runtime::{
    CUDA_DOWNLOAD_URL, FFMPEG_DOWNLOAD_URL, RuntimeProbe, RuntimeReport, UV_DOWNLOAD_URL,
    UV_INSTALL_CMD_PS, UvProbe, inspect_runtimes,
};
use crate::i18n::tr;
use crate::platform::shell;
use crate::remote::RemoteHelperClient;
use crate::ui::theme::{FluentPalette, card_header, fluent_card, status_pill};

#[derive(Default)]
pub struct RuntimePageState {
    pub initialized: bool,
    pub report: RuntimeReport,
    pub cuda_draft: String,
    pub ffmpeg_draft: String,
    pub uv_draft: String,
    pub dirty: bool,
    pub external_changed_while_dirty: bool,
    pub feedback: Option<(bool, String)>,
    pub remote_loaded: bool,
    pub remote_loading: bool,
    pub remote_rx: Option<Receiver<Result<RuntimeReport, String>>>,
}

impl RuntimePageState {
    pub fn refresh_local(&mut self, cfg: &AppConfig) {
        self.report = inspect_runtimes(cfg);
        if !self.dirty {
            self.cuda_draft = cfg.cuda_dir.clone();
            self.ffmpeg_draft = cfg.ffmpeg_dir.clone();
            self.uv_draft = cfg.uv_path.clone();
            self.external_changed_while_dirty = false;
        } else if self.cuda_draft != cfg.cuda_dir
            || self.ffmpeg_draft != cfg.ffmpeg_dir
            || self.uv_draft != cfg.uv_path
        {
            self.external_changed_while_dirty = true;
        }
        self.initialized = true;
    }

    fn apply_remote(&mut self, rep: RuntimeReport) {
        self.cuda_draft = rep.cuda_dir.clone();
        self.ffmpeg_draft = rep.ffmpeg_dir.clone();
        self.uv_draft = rep.uv_path.clone();
        self.report = rep;
        self.dirty = false;
        self.external_changed_while_dirty = false;
        self.remote_loaded = true;
    }
}

pub enum RuntimePageAction {
    None,
    SaveRuntimeSettings {
        cuda_dir: String,
        ffmpeg_dir: String,
        uv_path: String,
    },
}

pub fn show(
    ui: &mut Ui<'_>,
    state: &mut RuntimePageState,
    cfg: &mut AppConfig,
    remote_client: Option<&RemoteHelperClient>,
) -> RuntimePageAction {
    let is_remote_helper = remote_client.is_some();

    if let Some(rx) = &state.remote_rx
        && let Ok(res) = rx.try_recv()
    {
        state.remote_loading = false;
        state.remote_rx = None;
        match res {
            Ok(rep) => state.apply_remote(rep),
            Err(err) => {
                state.remote_loaded = true;
                state.feedback = Some((false, err));
            }
        }
    }

    if let Some(rc) = remote_client {
        if !state.remote_loaded && !state.remote_loading {
            trigger_remote_fetch(state, rc, ui.waker());
        }
    } else {
        state.remote_loaded = false;
        if !state.initialized {
            state.refresh_local(cfg);
        }
    }

    if !is_remote_helper
        && let Some(paths) = ui.file_dialog_result("pick-cuda-dir")
        && let Some(p) = paths.first()
    {
        state.cuda_draft = p.to_string_lossy().into_owned();
        state.dirty = true;
    }
    if !is_remote_helper
        && let Some(paths) = ui.file_dialog_result("pick-ffmpeg-dir")
        && let Some(p) = paths.first()
    {
        state.ffmpeg_draft = p.to_string_lossy().into_owned();
        state.dirty = true;
    }
    if !is_remote_helper
        && let Some(paths) = ui.file_dialog_result("pick-uv-exe")
        && let Some(p) = paths.first()
    {
        state.uv_draft = p.to_string_lossy().into_owned();
        state.dirty = true;
    }

    let mut action = RuntimePageAction::None;
    let theme = ui.theme();
    let pal = FluentPalette::from_theme(&theme);
    let all_ready = state.report.cuda.ready && state.report.ffmpeg.ready && state.report.uv.ready;

    ui.scroll().both_axes().fill().children(|ui| {
        ui.column().w_fill().p(24).gap(20).children(|ui| {
            // 顶部标题与操作栏
            ui.row().w_fill().flex_wrap().items_center().gap(10).children(|ui| {
                ui.title(tr("nav-runtime"));
                if all_ready {
                    status_pill(
                        ui,
                        Some(pal.success),
                        "运行库就绪",
                        pal.success_container,
                        pal.on_success_container,
                        pal.success,
                    );
                } else {
                    status_pill(
                        ui,
                        Some(pal.warning),
                        "缺少运行库",
                        pal.warning_container,
                        pal.on_warning_container,
                        pal.warning,
                    );
                }
                if state.dirty {
                    status_pill(
                        ui,
                        Some(pal.primary),
                        "有未保存修改",
                        pal.primary_container,
                        pal.on_primary_container,
                        pal.primary,
                    );
                }
                ui.spacer();
                if ui
                    .button("重新探测")
                    .outline()
                    .icon(IconName::Refresh)
                    .loading(state.remote_loading)
                    .clicked()
                {
                    state.feedback = None;
                    if let Some(rc) = remote_client {
                        trigger_remote_fetch(state, rc, ui.waker());
                    } else {
                        state.refresh_local(cfg);
                    }
                }
                if ui
                    .button("保存并应用")
                    .primary()
                    .icon(IconName::Save)
                    .disabled(state.remote_loading)
                    .clicked()
                {
                    let cuda_dir = state.cuda_draft.trim().to_owned();
                    let ffmpeg_dir = state.ffmpeg_draft.trim().to_owned();
                    let uv_path = state.uv_draft.trim().to_owned();
                    if let Some(rc) = remote_client {
                        trigger_remote_save(state, rc, cuda_dir, ffmpeg_dir, uv_path, ui.waker());
                        state.feedback = Some((true, "正在同步运行环境设置到远端...".to_owned()));
                    } else {
                        state.dirty = false;
                        state.external_changed_while_dirty = false;
                        state.feedback = Some((true, "运行环境设置已保存，将在启动 Basalt 时自动应用".to_owned()));
                        action = RuntimePageAction::SaveRuntimeSettings {
                            cuda_dir,
                            ffmpeg_dir,
                            uv_path,
                        };
                    }
                }
            });

            if state.external_changed_while_dirty {
                ui.column().w_fill().gap(10).children(|ui| {
                    ui.alert("运行环境目录配置已在另一端更新，当前页面存在未保存修改。")
                        .title("检测到外部修改了运行环境设置")
                        .warning();
                    if ui.button("放弃当前修改并加载最新版").outline().clicked() {
                        state.dirty = false;
                        state.external_changed_while_dirty = false;
                        if let Some(rc) = remote_client {
                            trigger_remote_fetch(state, rc, ui.waker());
                        } else {
                            state.refresh_local(cfg);
                        }
                    }
                });
            }

            if let Some((ok, msg)) = &state.feedback {
                if *ok {
                    ui.alert(msg).title("运行环境").success();
                } else {
                    ui.alert(msg).title("操作失败").danger();
                }
            }

            // 模块 1：CUDA 管理模块
            render_runtime_card(
                ui,
                &pal,
                &theme,
                is_remote_helper,
                "CUDA 13 运行库管理",
                IconName::Cpu,
                &mut state.cuda_draft,
                &state.report.cuda,
                &mut state.dirty,
                "pick-cuda-dir",
                "未填写则自动探测项目根目录 / runtime / cuda13 / CUDA_PATH",
                "未检测到 CUDA 13 运行库（缺少 cublasLt64_13.dll 等关键文件）。Basalt 推理引擎依赖 CUDA 13 动态库才能运行，请下载安装 CUDA 13 或选择本地便携版 cuda13 目录。",
                "前往下载 CUDA 13",
                CUDA_DOWNLOAD_URL,
            );

            // 模块 2：FFmpeg 管理模块
            render_runtime_card(
                ui,
                &pal,
                &theme,
                is_remote_helper,
                "FFmpeg 运行库管理",
                IconName::Package,
                &mut state.ffmpeg_draft,
                &state.report.ffmpeg,
                &mut state.dirty,
                "pick-ffmpeg-dir",
                "未填写则自动探测项目根目录 / runtime / ffmpeg / 系统 PATH",
                "未检测到 FFmpeg 共享运行库（缺少 avcodec-*.dll / avformat-*.dll / avutil-*.dll）。多模态与部分版本 Basalt 需要 FFmpeg Shared DLL，请下载 Shared 构建包或选择本地 ffmpeg 目录。",
                "前往下载 FFmpeg (Shared)",
                FFMPEG_DOWNLOAD_URL,
            );
            // 模块 3：uv 工具管理模块
            render_uv_card(
                ui,
                &pal,
                is_remote_helper,
                &mut state.uv_draft,
                &state.report.uv,
                &mut state.dirty,
            );
        });
    });

    action
}

fn render_uv_card(
    ui: &mut Ui<'_>,
    pal: &FluentPalette,
    is_remote_helper: bool,
    draft_path: &mut String,
    probe: &UvProbe,
    dirty: &mut bool,
) {
    fluent_card(ui, pal).w_fill().p(20).gap(14).children(|ui| {
        ui.row().w_fill().flex_wrap().items_center().gap(10).children(|ui| {
            card_header(ui, pal, IconName::Terminal, "uv 工具（Python 环境管理）");
            if probe.ready {
                status_pill(
                    ui,
                    Some(pal.success),
                    if probe.version_hint.is_empty() {
                        "已安装"
                    } else {
                        &probe.version_hint
                    },
                    pal.success_container,
                    pal.on_success_container,
                    pal.success,
                );
            } else {
                status_pill(
                    ui,
                    Some(pal.warning),
                    "未检测到",
                    pal.warning_container,
                    pal.on_warning_container,
                    pal.warning,
                );
            }
            ui.spacer();
            if !probe.ready
                && ui
                    .button("前往安装 uv")
                    .small()
                    .primary()
                    .icon(IconName::ExternalLink)
                    .clicked()
            {
                let _ = shell::open_url(UV_DOWNLOAD_URL);
            }
        });

        if !probe.ready {
            ui.alert("新版 Basalt 使用 uv 管理 Python 环境，启动引擎前会自动在引擎目录执行 uv sync。请先安装 uv，或手动指定 uv.exe 路径。")
                .title("缺少 uv 工具")
                .warning();
            ui.container(
                Style::row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .gap(8)
                    .px(12)
                    .py(8)
                    .bg(pal.well)
                    .border(1.0, pal.border)
                    .rounded(8),
            )
            .children(|ui| {
                ui.text("PowerShell 安装命令").text_sm().muted();
                ui.text(UV_INSTALL_CMD_PS)
                    .mono()
                    .text_sm()
                    .text_color(pal.primary)
                    .truncate();
                ui.spacer();
                if ui
                    .button(tr("btn-copy"))
                    .small()
                    .ghost()
                    .icon(IconName::Copy)
                    .clicked()
                {
                    ui.copy_text(UV_INSTALL_CMD_PS);
                    ui.toast("已复制 uv 安装命令");
                }
            });
        }

        ui.field("指定路径（可选）")
            .description("留空则自动探测项目目录、系统 PATH 及常见安装位置；也可填写 uv.exe 或其所在目录。")
            .children(|ui| {
                ui.row().w_fill().flex_wrap().items_center().gap(8).children(|ui| {
                    if ui
                        .text_input(draft_path)
                        .mono()
                        .placeholder("未填写则自动探测 uv.exe")
                        .w_fill()
                        .changed()
                    {
                        *dirty = true;
                    }
                    if !is_remote_helper
                        && ui
                            .button("浏览…")
                            .small()
                            .outline()
                            .icon(IconName::FolderOpen)
                            .clicked()
                    {
                        ui.show_file_dialog(
                            "pick-uv-exe",
                            FileDialog::open_file().filter("可执行文件", &["exe"]),
                        );
                    }
                    if !draft_path.trim().is_empty()
                        && ui.button("恢复自动探测").small().ghost().clicked()
                    {
                        draft_path.clear();
                        *dirty = true;
                    }
                    if !is_remote_helper && !probe.resolved_exe.is_empty() {
                        let p = Path::new(&probe.resolved_exe);
                        if p.exists()
                            && ui
                                .button("打开目录")
                                .small()
                                .ghost()
                                .icon(IconName::ExternalLink)
                                .clicked()
                        {
                            let _ = shell::open_folder(p);
                        }
                    }
                });
            });

        ui.container(
            Style::column()
                .w_fill()
                .p(12)
                .gap(8)
                .bg(pal.card_low)
                .border(1.0, pal.border)
                .rounded(8),
        )
        .children(|ui| {
            ui.row().w_fill().flex_wrap().items_center().gap(8).children(|ui| {
                ui.text("识别来源").text_sm().muted().w(Sizing::Fixed(80.0));
                ui.text(&probe.source).text_sm().truncate();
            });
            ui.row().w_fill().flex_wrap().items_center().gap(8).children(|ui| {
                ui.text("生效路径").text_sm().muted().w(Sizing::Fixed(80.0));
                if probe.resolved_exe.is_empty() {
                    ui.text("-").mono().text_sm().muted();
                } else {
                    ui.text(&probe.resolved_exe)
                        .mono()
                        .text_sm()
                        .text_color(pal.primary)
                        .truncate();
                }
            });
            ui.row().w_fill().flex_wrap().items_center().gap(8).children(|ui| {
                ui.text("版本信息").text_sm().muted().w(Sizing::Fixed(80.0));
                if probe.version_hint.is_empty() {
                    ui.text("-").mono().text_sm().muted();
                } else {
                    ui.text(&probe.version_hint).mono().text_sm();
                }
            });
            if !probe.missing_items.is_empty() {
                ui.row().w_fill().flex_wrap().items_center().gap(6).children(|ui| {
                    ui.text("缺失文件").text_sm().muted().w(Sizing::Fixed(80.0));
                    for m in &probe.missing_items {
                        status_pill(
                            ui,
                            None,
                            m,
                            pal.error_container,
                            pal.on_error_container,
                            pal.error,
                        );
                    }
                });
            }
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn render_runtime_card(
    ui: &mut Ui<'_>,
    pal: &FluentPalette,
    theme: &cpui::Theme,
    is_remote_helper: bool,
    title: &str,
    icon: IconName,
    draft_dir: &mut String,
    probe: &RuntimeProbe,
    dirty: &mut bool,
    dialog_id: &str,
    placeholder: &str,
    missing_tip: &str,
    download_btn_label: &str,
    download_url: &str,
) {
    fluent_card(ui, pal).w_fill().p(20).gap(14).children(|ui| {
        ui.row().w_fill().flex_wrap().items_center().gap(10).children(|ui| {
            card_header(ui, pal, icon, title);
            if probe.ready {
                status_pill(
                    ui,
                    Some(pal.success),
                    if probe.version_hint.is_empty() {
                        "已就绪"
                    } else {
                        &probe.version_hint
                    },
                    pal.success_container,
                    pal.on_success_container,
                    pal.success,
                );
            } else {
                status_pill(
                    ui,
                    Some(pal.warning),
                    "未就绪",
                    pal.warning_container,
                    pal.on_warning_container,
                    pal.warning,
                );
            }
            ui.spacer();
            if !probe.ready
                && ui
                    .button(download_btn_label)
                    .small()
                    .primary()
                    .icon(IconName::ExternalLink)
                    .clicked()
            {
                let _ = shell::open_url(download_url);
            }
        });

        if !probe.ready {
            ui.alert(missing_tip).title("缺少运行库依赖").warning();
        }

        // 目录输入与选择按钮
        ui.field("指定目录（可选）")
            .description("可填写包含 DLL 的文件夹或其上一级目录（例如包含 bin\\ 的 cuda13 / ffmpeg 文件夹）。")
            .children(|ui| {
                ui.row().w_fill().flex_wrap().items_center().gap(8).children(|ui| {
                    if ui
                        .text_input(draft_dir)
                        .mono()
                        .placeholder(placeholder)
                        .w_fill()
                        .changed()
                    {
                        *dirty = true;
                    }
                    if !is_remote_helper
                        && ui
                            .button("浏览…")
                            .small()
                            .outline()
                            .icon(IconName::FolderOpen)
                            .clicked()
                    {
                        ui.show_file_dialog(dialog_id, FileDialog::open_folder());
                    }
                    if !draft_dir.trim().is_empty()
                        && ui.button("恢复自动探测").small().ghost().clicked()
                    {
                        draft_dir.clear();
                        *dirty = true;
                    }
                    if !is_remote_helper && !probe.resolved_bin_dir.is_empty() {
                        let p = Path::new(&probe.resolved_bin_dir);
                        if p.is_dir()
                            && ui
                                .button("打开目录")
                                .small()
                                .ghost()
                                .icon(IconName::ExternalLink)
                                .clicked()
                        {
                            let _ = shell::open_folder(p);
                        }
                    }
                });
            });

        // 探测详情区块
        ui.container(
            Style::column()
                .w_fill()
                .p(12)
                .gap(8)
                .bg(pal.card_low)
                .border(1.0, pal.border)
                .rounded(8),
        )
        .children(|ui| {
            ui.row().w_fill().flex_wrap().items_center().gap(8).children(|ui| {
                ui.text("识别来源").text_sm().muted().w(Sizing::Fixed(80.0));
                ui.text(&probe.source).text_sm().truncate();
            });
            ui.row().w_fill().flex_wrap().items_center().gap(8).children(|ui| {
                ui.text("生效路径").text_sm().muted().w(Sizing::Fixed(80.0));
                if probe.resolved_bin_dir.is_empty() {
                    ui.text("-").mono().text_sm().muted();
                } else {
                    ui.text(&probe.resolved_bin_dir)
                        .mono()
                        .text_sm()
                        .text_color(pal.primary)
                        .truncate();
                }
            });
            ui.row().w_fill().flex_wrap().items_center().gap(6).children(|ui| {
                ui.text("已检出 DLL").text_sm().muted().w(Sizing::Fixed(80.0));
                if probe.found_dlls.is_empty() {
                    ui.text("无").text_sm().muted();
                } else {
                    for dll in &probe.found_dlls {
                        status_pill(
                            ui,
                            None,
                            dll,
                            pal.card_high,
                            theme.foreground,
                            pal.border,
                        );
                    }
                }
            });
            if !probe.missing_items.is_empty() {
                ui.row().w_fill().flex_wrap().items_center().gap(6).children(|ui| {
                    ui.text("缺失文件").text_sm().muted().w(Sizing::Fixed(80.0));
                    for m in &probe.missing_items {
                        status_pill(
                            ui,
                            None,
                            m,
                            pal.error_container,
                            pal.on_error_container,
                            pal.error,
                        );
                    }
                });
            }
        });
    });
}

fn trigger_remote_fetch(
    state: &mut RuntimePageState,
    rc: &RemoteHelperClient,
    waker: cpui::Waker,
) {
    let client = rc.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(client.fetch_runtimes());
        waker.wake();
    });
    state.remote_loading = true;
    state.remote_rx = Some(rx);
}

fn trigger_remote_save(
    state: &mut RuntimePageState,
    rc: &RemoteHelperClient,
    cuda_dir: String,
    ffmpeg_dir: String,
    uv_path: String,
    waker: cpui::Waker,
) {
    let client = rc.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(client.save_runtimes(&cuda_dir, &ffmpeg_dir, &uv_path));
        waker.wake();
    });
    state.remote_loading = true;
    state.remote_rx = Some(rx);
}
