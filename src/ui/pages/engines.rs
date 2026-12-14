use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

use cpui::{FileDialog, IconName, Sizing, Style, Ui};

use crate::config::AppConfig;
use crate::engine::ServiceSnapshot;
use crate::engine::registry::{
    DownloadHandle, DownloadProgress, EngineInstall, MIRRORS, UpdateCache, check_github_update,
    extract_and_install_zip, load_cached_update, parse_version_tuple, pick_windows_asset,
    register_engine_dir, remove_engine, scan_engines,
};
use crate::i18n::tr;
use crate::platform::shell;
use crate::remote::RemoteHelperClient;
use crate::ui::theme::{FluentPalette, card_header, fluent_card, status_pill};
use crate::web::protocol::RemoteEnginesDto;

pub struct EnginesPageState {
    pub initialized: bool,
    pub engines: Vec<EngineInstall>,
    pub update_cache: UpdateCache,
    pub checking_update: bool,
    pub update_rx: Option<Receiver<UpdateCache>>,
    pub downloader: DownloadHandle,
    pub download_done_handled: bool,
    pub feedback: Option<(bool, String)>,
    pub pending_delete: Option<(PathBuf, String)>,
    pub remote_loaded: bool,
    pub remote_loading: bool,
    pub remote_repo_dir: String,
    pub remote_active_exe: String,
    pub remote_mirror: String,
    pub remote_include_prerelease: bool,
    pub remote_download: DownloadProgress,
    pub remote_rx: Option<Receiver<Result<RemoteEnginesDto, String>>>,
    pub remote_update_rx: Option<Receiver<Result<UpdateCache, String>>>,
    pub remote_op_rx: Option<Receiver<Result<String, String>>>,
}

impl Default for EnginesPageState {
    fn default() -> Self {
        Self {
            initialized: false,
            engines: Vec::new(),
            update_cache: load_cached_update(),
            checking_update: false,
            update_rx: None,
            downloader: DownloadHandle::new(),
            download_done_handled: false,
            feedback: None,
            pending_delete: None,
            remote_loaded: false,
            remote_loading: false,
            remote_repo_dir: String::new(),
            remote_active_exe: String::new(),
            remote_mirror: "direct".to_owned(),
            remote_include_prerelease: false,
            remote_download: DownloadProgress::default(),
            remote_rx: None,
            remote_update_rx: None,
            remote_op_rx: None,
        }
    }
}

impl EnginesPageState {
    pub fn refresh_list(&mut self, cfg: &AppConfig) {
        let repo = cfg.resolved_engine_repo_dir();
        let active = cfg.resolved_basalt_exe();
        self.engines = scan_engines(&repo, active.as_deref());
        self.initialized = true;
    }
}

pub enum EnginesPageAction {
    None,
    SwitchActiveEngine(PathBuf),
    UpdateRepoSettings {
        repo_dir: String,
        mirror: String,
        include_prerelease: bool,
    },
    EnginesCatalogChanged,
}

pub fn show(
    ui: &mut Ui<'_>,
    state: &mut EnginesPageState,
    cfg: &mut AppConfig,
    snap: &ServiceSnapshot,
    remote_client: Option<&RemoteHelperClient>,
) -> EnginesPageAction {
    let is_remote_helper = remote_client.is_some();

    if let Some(rx) = &state.remote_rx
        && let Ok(res) = rx.try_recv()
    {
        state.remote_loading = false;
        state.remote_rx = None;
        match res {
            Ok(dto) => {
                state.remote_loaded = true;
                state.remote_repo_dir = dto.repo_dir;
                state.remote_active_exe = dto.active_exe;
                state.remote_mirror = if dto.mirror.is_empty() {
                    "direct".to_owned()
                } else {
                    dto.mirror
                };
                state.remote_include_prerelease = dto.include_prerelease;
                state.engines = dto.engines.into_iter().map(EngineInstall::from).collect();
                state.update_cache = dto.update_cache;
                state.remote_download = DownloadProgress {
                    running: dto.download.running,
                    phase: dto.download.phase,
                    version: dto.download.version,
                    done_bytes: dto.download.done_bytes,
                    total_bytes: dto.download.total_bytes,
                    speed_bps: dto.download.speed_bps,
                    message: dto.download.message,
                    error: dto.download.error,
                    installed_exe: None,
                };
            }
            Err(err) => state.feedback = Some((false, err)),
        }
    }
    if let Some(rx) = &state.remote_update_rx
        && let Ok(res) = rx.try_recv()
    {
        state.remote_update_rx = None;
        state.checking_update = false;
        match res {
            Ok(cache) => {
                state.update_cache = cache;
                if state.update_cache.error.is_empty() {
                    let msg = match &state.update_cache.latest {
                        Some(rel) if !rel.version.is_empty() => {
                            format!("已在远端完成 GitHub 更新检查（最新 v{}）", rel.version)
                        }
                        _ => "已在远端完成 GitHub 更新检查".to_owned(),
                    };
                    state.feedback = Some((true, msg));
                } else {
                    // 检查失败的详情直接在下方版本卡片内显示，不弹成功横幅。
                    state.feedback = None;
                }
            }
            Err(err) => state.feedback = Some((false, err)),
        }
    }
    if let Some(rx) = &state.remote_op_rx
        && let Ok(res) = rx.try_recv()
    {
        state.remote_op_rx = None;
        state.checking_update = false;
        match res {
            Ok(msg) => {
                state.feedback = Some((true, msg));
                if let Some(rc) = remote_client {
                    trigger_remote_engines(state, rc, ui.waker());
                }
            }
            Err(err) => state.feedback = Some((false, err)),
        }
    }

    if let Some(rc) = remote_client {
        if !state.remote_loaded && !state.remote_loading {
            trigger_remote_engines(state, rc, ui.waker());
        }
    } else {
        state.remote_loaded = false;
        if !state.initialized {
            state.refresh_list(cfg);
        }
    }

    // 接收后台检查更新结果
    if let Some(rx) = &state.update_rx
        && let Ok(cache) = rx.try_recv()
    {
        state.update_cache = cache;
        state.checking_update = false;
        state.update_rx = None;
        return EnginesPageAction::EnginesCatalogChanged;
    }

    // 接收文件/目录选择结果
    if let Some(paths) = ui.file_dialog_result("pick-engine-repo")
        && let Some(p) = paths.first()
    {
        cfg.engine_repo_dir = p.to_string_lossy().into_owned();
        state.refresh_list(cfg);
        return EnginesPageAction::UpdateRepoSettings {
            repo_dir: cfg.engine_repo_dir.clone(),
            mirror: cfg.engine_mirror.clone(),
            include_prerelease: cfg.engine_include_prerelease,
        };
    }

    if let Some(paths) = ui.file_dialog_result("import-engine-zip")
        && let Some(p) = paths.first()
    {
        let repo = cfg.resolved_engine_repo_dir();
        let name = p
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ver = crate::engine::registry::format_version(parse_version_tuple(&name));
        match extract_and_install_zip(p, &ver, &repo) {
            Ok(inst) => {
                register_engine_dir(&inst.dir);
                state.feedback = Some((true, format!("已导入安装 Basalt v{}", inst.version)));
                state.refresh_list(cfg);
                if cfg.basalt_exe.trim().is_empty() {
                    return EnginesPageAction::SwitchActiveEngine(inst.exe_path);
                }
                return EnginesPageAction::EnginesCatalogChanged;
            }
            Err(err) => {
                state.feedback = Some((false, format!("导入压缩包失败：{err}")));
            }
        }
    }

    let dl = if is_remote_helper {
        state.remote_download.clone()
    } else {
        state.downloader.snapshot()
    };
    if !is_remote_helper && !dl.running && dl.phase == "done" && !state.download_done_handled {
        state.download_done_handled = true;
        state.feedback = Some((true, dl.message.clone()));
        state.refresh_list(cfg);
        if cfg.basalt_exe.trim().is_empty()
            && let Some(exe) = dl.installed_exe.clone()
        {
            return EnginesPageAction::SwitchActiveEngine(exe);
        }
        return EnginesPageAction::EnginesCatalogChanged;
    }

    let mut action = EnginesPageAction::None;
    let theme = ui.theme();
    let pal = FluentPalette::from_theme(&theme);
    let engine_running = snap.phase.is_running();
    let active_exe = if is_remote_helper {
        (!state.remote_active_exe.is_empty()).then(|| PathBuf::from(&state.remote_active_exe))
    } else {
        cfg.resolved_basalt_exe()
    };

    ui.scroll().both_axes().fill().children(|ui| {
        ui.column().w_fill().p(24).gap(20).children(|ui| {
            // 标题栏
            ui.row().w_fill().flex_wrap().items_center().gap(10).children(|ui| {
                ui.title(tr("nav-engines"));
                status_pill(
                    ui,
                    None,
                    &format!("已发现 {} 个版本", state.engines.len()),
                    pal.card_high,
                    theme.muted_foreground,
                    pal.border,
                );
                ui.spacer();
                if !is_remote_helper
                    && ui
                        .button("导入本地 ZIP")
                        .outline()
                        .icon(IconName::FileArchive)
                        .disabled(dl.running)
                        .clicked()
                {
                    ui.show_file_dialog(
                        "import-engine-zip",
                        FileDialog::open_file().filter("Basalt 压缩包", &["zip"]),
                    );
                }
                if ui
                    .button("重新扫描")
                    .outline()
                    .icon(IconName::Refresh)
                    .loading(state.remote_loading)
                    .clicked()
                {
                    if let Some(rc) = remote_client {
                        trigger_remote_engines(state, rc, ui.waker());
                    } else {
                        state.refresh_list(cfg);
                    }
                }
            });

            if let Some((ok, msg)) = &state.feedback {
                if *ok {
                    ui.alert(msg).title("引擎管理").success();
                } else {
                    ui.alert(msg).title("操作失败").danger();
                }
            }

            // 仓库目录与下载镜像配置卡片
            fluent_card(ui, &pal).w_fill().p(20).gap(14).children(|ui| {
                card_header(ui, &pal, IconName::Package, "引擎仓库与更新来源");

                ui.container(
                    Style::row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .gap(10)
                        .p(10)
                        .bg(pal.card_low)
                        .border(1.0, pal.border)
                        .rounded(8),
                )
                .children(|ui| {
                    ui.text("仓库目录").text_sm().muted().w(Sizing::Fixed(72.0));
                    let repo_display = if is_remote_helper {
                        state.remote_repo_dir.clone()
                    } else {
                        cfg.resolved_engine_repo_dir().display().to_string()
                    };
                    ui.text(&repo_display).mono().text_sm().truncate();
                    ui.spacer();
                    if !is_remote_helper {
                        if ui.button("更改目录…").small().outline().clicked() {
                            ui.show_file_dialog("pick-engine-repo", FileDialog::open_folder());
                        }
                        if ui
                            .button("打开目录")
                            .small()
                            .ghost()
                            .icon(IconName::FolderOpen)
                            .clicked()
                        {
                            let repo = cfg.resolved_engine_repo_dir();
                            let _ = std::fs::create_dir_all(&repo);
                            let _ = shell::open_folder(&repo);
                        }
                    }
                });

                ui.row().w_fill().flex_wrap().items_center().gap(12).children(|ui| {
                    ui.text("下载镜像").text_sm().muted().w(Sizing::Fixed(72.0));
                    let mirror_opts: Vec<(String, &'static str)> = MIRRORS
                        .iter()
                        .map(|(id, label, _)| ((*id).to_owned(), *label))
                        .collect();
                    let mut mirror = if is_remote_helper {
                        state.remote_mirror.clone()
                    } else {
                        cfg.engine_mirror.clone()
                    };
                    if ui.select(&mut mirror, &mirror_opts).w(180).changed() {
                        if let Some(rc) = remote_client {
                            state.remote_mirror = mirror.clone();
                            let pre = state.remote_include_prerelease;
                            let client = rc.clone();
                            let waker = ui.waker();
                            let (tx, rx) = mpsc::channel();
                            std::thread::spawn(move || {
                                let _ = tx.send(
                                    client
                                        .save_engine_settings(&mirror, pre)
                                        .map(|()| "已同步远端下载镜像设置".to_owned()),
                                );
                                waker.wake();
                            });
                            state.remote_op_rx = Some(rx);
                        } else {
                            cfg.engine_mirror = mirror;
                            action = EnginesPageAction::UpdateRepoSettings {
                                repo_dir: cfg.engine_repo_dir.clone(),
                                mirror: cfg.engine_mirror.clone(),
                                include_prerelease: cfg.engine_include_prerelease,
                            };
                        }
                    }

                    let mut include_pre = if is_remote_helper {
                        state.remote_include_prerelease
                    } else {
                        cfg.engine_include_prerelease
                    };
                    if ui.checkbox(&mut include_pre, "包含预发布版本").changed() {
                        if let Some(rc) = remote_client {
                            state.remote_include_prerelease = include_pre;
                            let mirror_now = state.remote_mirror.clone();
                            let client = rc.clone();
                            let waker = ui.waker();
                            let (tx, rx) = mpsc::channel();
                            std::thread::spawn(move || {
                                let _ = tx.send(
                                    client
                                        .save_engine_settings(&mirror_now, include_pre)
                                        .map(|()| "已同步远端预发布开关".to_owned()),
                                );
                                waker.wake();
                            });
                            state.remote_op_rx = Some(rx);
                        } else {
                            cfg.engine_include_prerelease = include_pre;
                            action = EnginesPageAction::UpdateRepoSettings {
                                repo_dir: cfg.engine_repo_dir.clone(),
                                mirror: cfg.engine_mirror.clone(),
                                include_prerelease: cfg.engine_include_prerelease,
                            };
                        }
                    }

                    ui.spacer();

                    if ui
                        .button("检查 GitHub 更新")
                        .primary()
                        .icon(IconName::Globe)
                        .loading(state.checking_update)
                        .disabled(state.checking_update)
                        .clicked()
                    {
                        state.feedback = None;
                        if let Some(rc) = remote_client {
                            let client = rc.clone();
                            let waker = ui.waker();
                            let pre = state.remote_include_prerelease;
                            let (tx, rx) = mpsc::channel();
                            std::thread::spawn(move || {
                                let res = client.check_engine_update(pre);
                                let _ = tx.send(res);
                                waker.wake();
                            });
                            state.checking_update = true;
                            state.remote_update_rx = Some(rx);
                        } else {
                            let (tx, rx) = mpsc::channel();
                            let waker = ui.waker();
                            let pre = cfg.engine_include_prerelease;
                            std::thread::spawn(move || {
                                let res = check_github_update(pre);
                                let _ = tx.send(res);
                                waker.wake();
                            });
                            state.checking_update = true;
                            state.update_rx = Some(rx);
                        }
                    }
                });
            });

            // 远程最新版本与下载安装卡片
            fluent_card(ui, &pal).w_fill().p(20).gap(12).children(|ui| {
                ui.row().w_fill().flex_wrap().items_center().gap(8).children(|ui| {
                    card_header(ui, &pal, IconName::Tag, "GitHub 最新版本");
                    ui.spacer();
                    if !state.update_cache.checked_at.is_empty() {
                        ui.text(format_args!("上次检查: {}", state.update_cache.checked_at))
                            .mono()
                            .text_sm()
                            .muted()
                            .truncate();
                    }
                });

                if !state.update_cache.error.is_empty() {
                    ui.alert(&state.update_cache.error)
                        .title("检查更新异常")
                        .warning();
                }

                if let Some(latest) = &state.update_cache.latest {
                    let asset = pick_windows_asset(&state.update_cache).cloned();
                    ui.row().w_fill().flex_wrap().items_center().gap(10).children(|ui| {
                        ui.badge(format_args!("v{}", latest.version)).primary();
                        if latest.prerelease {
                            ui.badge("预发布").warning();
                        }
                        if !latest.published_at.is_empty() {
                            ui.text(format_args!(
                                "发布时间：{}",
                                latest.published_at.chars().take(10).collect::<String>()
                            ))
                            .text_sm()
                            .muted()
                            .truncate();
                        }
                        ui.spacer();
                        if ui
                            .button("查看发布说明")
                            .small()
                            .ghost()
                            .icon(IconName::ExternalLink)
                            .clicked()
                        {
                            let _ = shell::open_url(&latest.html_url);
                        }
                        if let Some(asset) = asset {
                            let size_mb = asset.size as f64 / (1024.0 * 1024.0);
                            if dl.running {
                                if ui.button("取消下载").small().danger().clicked() {
                                    if let Some(rc) = remote_client {
                                        let client = rc.clone();
                                        let waker = ui.waker();
                                        let (tx, rx) = mpsc::channel();
                                        std::thread::spawn(move || {
                                            let _ = tx.send(
                                                client
                                                    .cancel_engine_download()
                                                    .map(|()| "已请求取消远端下载".to_owned()),
                                            );
                                            waker.wake();
                                        });
                                        state.remote_op_rx = Some(rx);
                                    } else {
                                        state.downloader.cancel();
                                    }
                                }
                            } else if ui
                                .button(if asset.size > 0 {
                                    format!("下载并安装（{size_mb:.1} MB）")
                                } else {
                                    "下载并安装".to_owned()
                                })
                                .small()
                                .primary()
                                .icon(IconName::DownloadLine)
                                .clicked()
                            {
                                if let Some(rc) = remote_client {
                                    let client = rc.clone();
                                    let waker = ui.waker();
                                    let mirror = state.remote_mirror.clone();
                                    let (tx, rx) = mpsc::channel();
                                    std::thread::spawn(move || {
                                        let _ = tx.send(
                                            client
                                                .start_engine_download(&mirror)
                                                .map(|()| "已触发远端下载安装任务，请稍后点刷新查看进度".to_owned()),
                                        );
                                        waker.wake();
                                    });
                                    state.remote_op_rx = Some(rx);
                                } else {
                                    state.download_done_handled = false;
                                    state.feedback = None;
                                    let repo = cfg.resolved_engine_repo_dir();
                                    if let Err(err) = state.downloader.start_download(
                                        repo,
                                        asset,
                                        latest.version.clone(),
                                        cfg.engine_mirror.clone(),
                                        Some(ui.waker()),
                                    ) {
                                        state.feedback = Some((false, err));
                                    }
                                }
                            }
                        } else {
                            ui.text("该版本未提供 Windows ZIP 安装包").text_sm().muted();
                        }
                    });

                    if !latest.notes.trim().is_empty() {
                        let preview: String = latest
                            .notes
                            .lines()
                            .take(4)
                            .collect::<Vec<_>>()
                            .join("\n");
                        ui.text(preview).text_sm().muted();
                    }
                } else {
                    ui.text("点击「检查 GitHub 更新」获取 jesdga95/basalt 最新发布版本。")
                        .text_sm()
                        .muted();
                }

                // 下载进度条
                if dl.running || !dl.error.is_empty() {
                    ui.separator();
                    if dl.running {
                        let ratio = if dl.total_bytes > 0 {
                            (dl.done_bytes as f64 / dl.total_bytes as f64).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let speed_mb = dl.speed_bps / (1024.0 * 1024.0);
                        ui.row().w_fill().children(|ui| {
                            ui.text(&dl.message).text_sm();
                            ui.spacer();
                            ui.text(format_args!(
                                "{:.1} / {:.1} MB · {:.2} MB/s",
                                dl.done_bytes as f64 / (1024.0 * 1024.0),
                                dl.total_bytes as f64 / (1024.0 * 1024.0),
                                speed_mb
                            ))
                            .text_sm()
                            .muted();
                        });
                        ui.progress(ratio).w_fill();
                    } else if !dl.error.is_empty() {
                        ui.alert(&dl.error).title("下载安装失败").danger();
                    }
                }
            });

            // 已安装引擎版本列表
            fluent_card(ui, &pal).w_fill().p(20).gap(14).children(|ui| {
                card_header(ui, &pal, IconName::HardDrive, "本地引擎版本");
                if engine_running {
                    ui.text("引擎正在运行，请先停止后再切换或删除当前版本。")
                        .text_sm()
                        .muted();
                }

                if state.engines.is_empty() {
                    ui.container(
                        Style::column()
                            .w_fill()
                            .min_h(160)
                            .items_center()
                            .justify_center()
                            .gap(10)
                            .p(24)
                            .bg(pal.card_low)
                            .border(1.0, pal.border)
                            .rounded(12),
                    )
                    .children(|ui| {
                        ui.icon(IconName::HardDrive)
                            .size(32)
                            .text_color(theme.muted_foreground);
                        ui.text("暂未发现本地 Basalt 引擎，可点击上方检查更新下载或导入 ZIP 包。")
                            .font_semibold();
                    });
                } else {
                    for inst in &state.engines {
                        let is_active = active_exe
                            .as_deref()
                            .is_some_and(|a| same_path(a, &inst.exe_path));

                        ui.key(inst.dir.display().to_string(), |ui| {
                            ui.container(
                                Style::column()
                                    .w_fill()
                                    .p(14)
                                    .gap(8)
                                    .bg(pal.card_low)
                                    .border(1.0, if is_active { pal.success } else { pal.border })
                                    .rounded(10),
                            )
                            .children(|ui| {
                                ui.row().w_fill().flex_wrap().items_center().gap(8).children(|ui| {
                                    ui.text(&inst.name).font_semibold().truncate();
                                    if !inst.version.is_empty() {
                                        status_pill(
                                            ui,
                                            None,
                                            &format!("v{}", inst.version),
                                            if inst.valid {
                                                pal.primary_container
                                            } else {
                                                pal.warning_container
                                            },
                                            if inst.valid {
                                                pal.on_primary_container
                                            } else {
                                                pal.on_warning_container
                                            },
                                            if inst.valid { pal.primary } else { pal.warning },
                                        );
                                    }
                                    if is_active {
                                        status_pill(
                                            ui,
                                            Some(pal.success),
                                            "当前使用",
                                            pal.success_container,
                                            pal.on_success_container,
                                            pal.success,
                                        );
                                    }
                                    ui.text(format_args!("{} MB", inst.size_mb))
                                        .mono()
                                        .text_sm()
                                        .muted();
                                    ui.spacer();

                                    if !is_active && inst.valid {
                                        if ui
                                            .button("切换使用")
                                            .small()
                                            .primary()
                                            .disabled(engine_running)
                                            .clicked()
                                        {
                                            if let Some(rc) = remote_client {
                                                let client = rc.clone();
                                                let exe_s = inst.exe_path.display().to_string();
                                                let waker = ui.waker();
                                                let (tx, rx) = mpsc::channel();
                                                std::thread::spawn(move || {
                                                    let _ = tx.send(
                                                        client
                                                            .switch_engine(&exe_s)
                                                            .map(|()| "已切换远端当前引擎版本".to_owned()),
                                                    );
                                                    waker.wake();
                                                });
                                                state.remote_op_rx = Some(rx);
                                            } else {
                                                action = EnginesPageAction::SwitchActiveEngine(
                                                    inst.exe_path.clone(),
                                                );
                                            }
                                        }
                                    }
                                    if !is_remote_helper
                                        && ui
                                            .button("打开目录")
                                            .small()
                                            .ghost()
                                            .icon(IconName::FolderOpen)
                                            .clicked()
                                    {
                                        let _ = shell::open_folder(&inst.dir);
                                    }
                                    if !is_active {
                                        if ui
                                            .button("删除")
                                            .small()
                                            .danger()
                                            .icon(IconName::Trash)
                                            .clicked()
                                        {
                                            state.pending_delete =
                                                Some((inst.dir.clone(), inst.name.clone()));
                                            ui.open_dialog("confirm-delete-engine");
                                        }
                                    }
                                });
                                ui.text(inst.exe_path.display().to_string())
                                    .mono()
                                    .text_sm()
                                    .muted();
                                if !inst.error.is_empty() {
                                    let danger = ui.theme().danger;
                                    ui.text(&inst.error).text_sm().text_color(danger);
                                }
                            });
                        });
                    }
                }
            });
        });
    });

    // 删除确认对话窗
    let confirm_desc = state
        .pending_delete
        .as_ref()
        .map(|(p, name)| format!("将从列表移除并删除仓库中的引擎目录「{name}」（{}）。", p.display()))
        .unwrap_or_default();
    if ui
        .alert_dialog("confirm-delete-engine", "确认删除旧版本引擎？")
        .description(confirm_desc)
        .confirm("删除文件")
        .danger()
        .confirmed()
        && let Some((dir, _)) = state.pending_delete.take()
    {
        if let Some(rc) = remote_client {
            let client = rc.clone();
            let dir_s = dir.display().to_string();
            let waker = ui.waker();
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(client.delete_engine(&dir_s));
                waker.wake();
            });
            state.remote_op_rx = Some(rx);
        } else {
            let repo = cfg.resolved_engine_repo_dir();
            match remove_engine(&dir, &repo, true) {
                Ok(msg) => {
                    state.feedback = Some((true, msg));
                    state.refresh_list(cfg);
                    action = EnginesPageAction::EnginesCatalogChanged;
                }
                Err(err) => {
                    state.feedback = Some((false, err));
                }
            }
        }
    }

    action
}

fn trigger_remote_engines(
    state: &mut EnginesPageState,
    rc: &RemoteHelperClient,
    waker: cpui::Waker,
) {
    let client = rc.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(client.fetch_engines());
        waker.wake();
    });
    state.remote_loading = true;
    state.remote_rx = Some(rx);
}

fn same_path(a: &Path, b: &Path) -> bool {
    let ca = std::fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = std::fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    ca.to_string_lossy()
        .eq_ignore_ascii_case(&cb.to_string_lossy())
}
