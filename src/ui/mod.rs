pub mod pages;
pub mod theme;
pub mod tray;
pub mod widgets;

use std::sync::Arc;

use cpui::{App, AppControl, Color, IconName, Options, Style, Ui, Window};
use cpui_desktop::{SingleInstance, Tray, TrayEvent};
use cpui_notify::{Notification, Notifications};

use crate::config::basalt_config::{FileStamp, apply_model_to_basalt_json, atomic_write_text};
use crate::config::{AppConfig, ConnectionMode, ThemeMode};
use crate::engine::registry::load_cached_update;
use crate::engine::{
    EngineCommand, EnginePhase, EngineService, LogLevel, RemoteConnState, RemoteSyncRevs,
    ServiceSnapshot,
};
use crate::i18n::tr;
use crate::platform::{autostart, shell};
use crate::web::server::WebServerController;
use pages::basalt_cfg::{BasaltConfigPageState, ConfigPageAction};
use pages::chat::ChatPageState;
use pages::engines::{EnginesPageAction, EnginesPageState};
use pages::models::{ModelsPageAction, ModelsPageState};
use pages::overview::{OverviewAction, OverviewState};
use pages::runtime::{RuntimePageAction, RuntimePageState};
use pages::settings::{SettingsAction, SettingsPageState, to_cpui_appearance};
use theme::{FluentPalette, basalt_dark_theme, basalt_light_theme};
use tray::{TrayIconState, app_window_icon, build_tray_menu, sync_tray, tray_icon_for};
use widgets::console_log::{ConsoleLogAction, ConsoleLogState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Overview,
    Engines,
    Models,
    Runtime,
    BasaltConfig,
    Chat,
    Settings,
}

pub struct BasaltApp {
    instance: Option<SingleInstance>,
    tray: Option<Tray>,
    tray_initialized: bool,
    notifications: Option<Notifications>,
    notify_initialized: bool,

    service: Arc<EngineService>,
    web_server: WebServerController,
    app_config: AppConfig,
    settings_draft: AppConfig,
    settings_dirty: bool,
    settings_feedback: Option<(bool, String)>,
    settings_page_state: SettingsPageState,

    current_page: Page,
    overview_state: OverviewState,
    engines_state: EnginesPageState,
    models_state: ModelsPageState,
    runtime_state: RuntimePageState,
    config_page_state: BasaltConfigPageState,
    chat_state: ChatPageState,
    console_log_state: ConsoleLogState,
    show_log_panel: bool,

    last_tray_key: Option<(EnginePhase, String, bool, String)>,
    open_main_on_start: bool,
    pending_appearance: Option<ThemeMode>,
    last_app_cfg_rev: u64,
    last_engines_rev: u64,
    last_engines_dl_running: bool,
    last_basalt_cfg_stamp: Option<FileStamp>,
    last_rendered_page: Option<Page>,
    last_remote_conn: RemoteConnState,
    last_remote_sync_revs: Option<RemoteSyncRevs>,
    exiting_after_stop: bool,
    exit_ready_at: Option<std::time::Instant>,
}

impl BasaltApp {
    pub fn new(
        instance: Option<SingleInstance>,
        service: Arc<EngineService>,
        mut app_config: AppConfig,
        first_run: bool,
        start_minimized: bool,
    ) -> Self {
        app_config.autostart = autostart::is_enabled();
        let web_server = WebServerController::new(service.clone(), app_config.clone());
        let initial_page = if first_run
            && app_config.connection_mode == ConnectionMode::Local
            && (app_config.basalt_exe.trim().is_empty()
                || app_config.config_path.trim().is_empty())
        {
            Page::Settings
        } else {
            Page::Overview
        };
        let draft = app_config.clone();
        let mut engines_state = EnginesPageState::default();
        engines_state.downloader = service.engine_downloader();
        let initial_snap = service.snapshot();

        Self {
            instance,
            tray: None,
            tray_initialized: false,
            notifications: None,
            notify_initialized: false,
            service,
            web_server,
            app_config,
            settings_draft: draft,
            settings_dirty: false,
            settings_feedback: None,
            settings_page_state: SettingsPageState::default(),
            current_page: initial_page,
            overview_state: OverviewState::default(),
            engines_state,
            models_state: ModelsPageState::default(),
            runtime_state: RuntimePageState::default(),
            config_page_state: BasaltConfigPageState::default(),
            chat_state: ChatPageState::default(),
            console_log_state: ConsoleLogState::default(),
            show_log_panel: true,
            last_tray_key: None,
            open_main_on_start: !start_minimized,
            pending_appearance: None,
            last_app_cfg_rev: 0,
            last_engines_rev: 0,
            last_engines_dl_running: false,
            last_basalt_cfg_stamp: initial_snap.basalt_config.stamp,
            last_rendered_page: None,
            last_remote_conn: initial_snap.remote_conn,
            last_remote_sync_revs: None,
            exiting_after_stop: false,
            exit_ready_at: None,
        }
    }

    fn begin_stop_then_exit(&mut self, app: Option<&mut AppControl<'_>>) {
        self.exiting_after_stop = true;
        self.exit_ready_at = None;
        self.current_page = Page::Overview;
        self.show_log_panel = true;
        if let Some(app) = app {
            self.open_or_focus_main(app);
        }
        self.service
            .logs()
            .push(LogLevel::Info, "准备退出管理工具，正在先停止托管的 Basalt 进程树...");
        self.service.send(EngineCommand::Stop);
    }

    /// 同步共享配置变更、远端版本修订号与切页自动刷新状态。
    fn sync_shared_and_pages(&mut self, snap: &ServiceSnapshot, mode: ConnectionMode) {
        let rev = self.service.app_config_rev();
        if rev != self.last_app_cfg_rev {
            self.last_app_cfg_rev = rev;
            let fresh = self.service.app_config();
            let appearance_changed = fresh.theme != self.app_config.theme;
            let web_changed = fresh.web_enabled != self.app_config.web_enabled
                || fresh.web_bind_lan != self.app_config.web_bind_lan
                || fresh.web_port != self.app_config.web_port
                || fresh.web_access_code != self.app_config.web_access_code;
            self.app_config = fresh.clone();
            if !self.settings_dirty {
                self.settings_draft = fresh;
            }
            if appearance_changed {
                self.pending_appearance = Some(self.app_config.theme);
            }
            if web_changed {
                self.web_server.apply_config(&self.app_config);
            }
            self.engines_state.initialized = false;
            self.models_state.initialized = false;
            self.runtime_state.initialized = false;
        }

        if mode != ConnectionMode::RemoteHelper {
            let erev = self.service.engines_rev();
            let dl_running = self.engines_state.downloader.snapshot().running;
            if erev != self.last_engines_rev || (self.last_engines_dl_running && !dl_running) {
                self.last_engines_rev = erev;
                self.engines_state.initialized = false;
                self.engines_state.update_cache = load_cached_update();
            }
            self.last_engines_dl_running = dl_running;

            if snap.basalt_config.stamp != self.last_basalt_cfg_stamp {
                self.last_basalt_cfg_stamp = snap.basalt_config.stamp.clone();
                self.models_state.initialized = false;
            }
        } else {
            if snap.remote_conn == RemoteConnState::Connected {
                if self.last_remote_conn != RemoteConnState::Connected {
                    self.engines_state.remote_loaded = false;
                    self.models_state.remote_loaded = false;
                    if !self.runtime_state.dirty {
                        self.runtime_state.remote_loaded = false;
                    }
                    if !self.config_page_state.dirty {
                        self.config_page_state.remote_loaded = false;
                    }
                }
                if let Some(prev) = self.last_remote_sync_revs {
                    if prev.basalt_config_hash != snap.sync_revs.basalt_config_hash {
                        self.models_state.remote_loaded = false;
                        if self.config_page_state.dirty {
                            self.config_page_state.disk_changed_while_dirty = true;
                        } else {
                            self.config_page_state.remote_loaded = false;
                        }
                    }
                    if prev.server_config_hash != snap.sync_revs.server_config_hash {
                        self.engines_state.remote_loaded = false;
                        self.models_state.remote_loaded = false;
                        if self.runtime_state.dirty {
                            self.runtime_state.external_changed_while_dirty = true;
                        } else {
                            self.runtime_state.remote_loaded = false;
                        }
                    }
                    if prev.engines_rev != snap.sync_revs.engines_rev
                        || (prev.engine_downloading && !snap.sync_revs.engine_downloading)
                        || (self.current_page == Page::Engines
                            && snap.sync_revs.engine_downloading
                            && !self.engines_state.remote_loading)
                    {
                        self.engines_state.remote_loaded = false;
                    }
                }
                self.last_remote_sync_revs = Some(snap.sync_revs);
            } else {
                self.last_remote_sync_revs = None;
            }
            self.last_remote_conn = snap.remote_conn;
        }

        if self.last_rendered_page != Some(self.current_page) {
            self.last_rendered_page = Some(self.current_page);
            match self.current_page {
                Page::Engines => {
                    if mode == ConnectionMode::RemoteHelper {
                        self.engines_state.remote_loaded = false;
                    } else {
                        self.engines_state.initialized = false;
                    }
                }
                Page::Models => {
                    if mode == ConnectionMode::RemoteHelper {
                        self.models_state.remote_loaded = false;
                    } else {
                        self.models_state.initialized = false;
                    }
                }
                Page::Runtime => {
                    if mode == ConnectionMode::RemoteHelper {
                        if !self.runtime_state.dirty {
                            self.runtime_state.remote_loaded = false;
                        }
                    } else {
                        self.runtime_state.initialized = false;
                    }
                }
                Page::BasaltConfig => {
                    if mode == ConnectionMode::RemoteHelper {
                        if !self.config_page_state.dirty {
                            self.config_page_state.remote_loaded = false;
                        }
                    } else {
                        self.service.send(EngineCommand::ReloadBasaltConfig);
                    }
                }
                _ => {}
            }
        }
    }

    fn main_window_options(&self) -> Options {
        Options::new(tr("app-title"))
            .size(1320.0, 820.0)
            .min_size(980.0, 620.0)
            .centered()
            .decorations(false)
            .themes(basalt_light_theme(), basalt_dark_theme())
            .appearance(to_cpui_appearance(self.app_config.theme))
            .icon(app_window_icon())
    }

    fn open_or_focus_main(&self, app: &mut AppControl<'_>) {
        if app.windows().contains(&Window::MAIN) {
            app.focus_window(Window::MAIN);
        } else {
            app.open_window(Window::MAIN, self.main_window_options());
        }
    }

    fn can_manage_proc(&self) -> bool {
        self.app_config.connection_mode != ConnectionMode::DirectBasalt
    }
}

impl App for BasaltApp {
    fn update(&mut self, app: &mut AppControl<'_>) {
        let waker = app.waker();
        self.service.bind_waker(waker.clone());

        // 1. 单实例二次启动激活：恢复/打开主窗口
        if let Some(instance) = &self.instance {
            instance.wake_with(waker.clone());
            let mut activated = false;
            for _act in instance.activations() {
                activated = true;
            }
            if activated {
                self.open_or_focus_main(app);
            }
        }

        // 2. 初始化系统托盘
        if !self.tray_initialized {
            self.tray_initialized = true;
            let snap = self.service.snapshot();
            let can_proc = self.can_manage_proc();
            match Tray::new("io.basalt.helper", &tray_icon_for(TrayIconState::from(snap.phase))) {
                Ok(tray) => {
                    tray.wake_with(waker.clone());
                    let _ = tray.set_tooltip(&format!("{} - {}", tr("app-title"), snap.phase.label()));
                    let _ = tray.set_menu(&build_tray_menu(snap.phase, can_proc));
                    self.tray = Some(tray);
                }
                Err(err) => {
                    self.service
                        .logs()
                        .push(LogLevel::Warn, format!("创建系统托盘失败，将直接显示窗口：{err}"));
                    self.open_main_on_start = true;
                }
            }
        }

        // 3. 初始化 Windows Toast 系统通知
        if !self.notify_initialized {
            self.notify_initialized = true;
            match Notifications::new(tr("app-title"), waker.clone()) {
                Ok(n) => self.notifications = Some(n),
                Err(err) => {
                    self.service
                        .logs()
                        .push(LogLevel::Warn, format!("初始化系统通知失败：{err}"));
                }
            }
        }

        // 4. 首次启动是否打开主窗口
        if self.open_main_on_start {
            self.open_main_on_start = false;
            self.open_or_focus_main(app);
        }
        self.service
            .set_window_open(app.windows().contains(&Window::MAIN));

        // 5. 处理托盘点击与右键菜单事件
        let tray_events: Vec<TrayEvent> = self.tray.iter().flat_map(Tray::events).collect();
        for ev in tray_events {
            match ev {
                TrayEvent::Clicked => self.open_or_focus_main(app),
                TrayEvent::Menu(id) => match id.as_str() {
                    "open" => self.open_or_focus_main(app),
                    "start" => self.service.send(EngineCommand::Start),
                    "stop" => self.service.send(EngineCommand::Stop),
                    "unload" => self.service.send(EngineCommand::UnloadModel),
                    "load" => self.service.send(EngineCommand::LoadModel),
                    "web" => {
                        let url = if self.app_config.connection_mode == ConnectionMode::RemoteHelper {
                            self.app_config.remote_helper_url.clone()
                        } else {
                            self.service.snapshot().api_base
                        };
                        if let Err(err) = shell::open_url(&url) {
                            self.service.logs().push(LogLevel::Error, err);
                        }
                    }
                    "quit" => {
                        if self.exiting_after_stop {
                            self.open_or_focus_main(app);
                        } else if self.service.has_alive_managed_process() {
                            self.begin_stop_then_exit(Some(app));
                        } else {
                            if let Some(n) = &self.notifications {
                                n.clear();
                            }
                            app.quit();
                            return;
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }

        // 6. 处理通知点击事件并推送后台通知
        if let Some(notifications) = &self.notifications {
            if !notifications.clicked().is_empty() {
                self.open_or_focus_main(app);
            }
            let pending = self.service.drain_notifications();
            if self.app_config.notifications_enabled {
                for ev in pending {
                    let note = Notification::new(&ev.title).body(&ev.body);
                    let _ = notifications.send(ev.key, note);
                }
            }
        } else {
            let _ = self.service.drain_notifications();
        }

        // 7. 同步托盘图标、提示文字与右键菜单，并在异步停机完成后自动退出
        let snap = self.service.snapshot();
        if self.exiting_after_stop {
            if snap.phase == EnginePhase::Stopped && snap.managed_pid.is_none() {
                if let Some(until) = self.exit_ready_at {
                    if std::time::Instant::now() >= until {
                        if let Some(n) = &self.notifications {
                            n.clear();
                        }
                        app.quit();
                        return;
                    }
                } else {
                    let wake_after = waker.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(320));
                        wake_after.wake();
                    });
                    self.exit_ready_at =
                        Some(std::time::Instant::now() + std::time::Duration::from_millis(300));
                }
            } else if snap.phase != EnginePhase::Stopping && snap.last_error.is_some() {
                // 若停机失败，保留主窗口展示具体错误，取消自动退出。
                self.exiting_after_stop = false;
                self.exit_ready_at = None;
            }
        }
        let model_name = snap
            .status
            .as_ref()
            .map(|s| s.model.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                snap.basalt_config
                    .summary
                    .as_ref()
                    .and_then(|s| s.primary_model())
                    .map(|m| m.display_name())
            })
            .unwrap_or_default();

        let can_proc = self.can_manage_proc();
        let tray_key = (
            snap.phase,
            model_name.clone(),
            can_proc,
            self.app_config.language.clone(),
        );
        if self.last_tray_key.as_ref() != Some(&tray_key) {
            if let Some(tray) = &self.tray {
                sync_tray(tray, snap.phase, &model_name, can_proc);
            }
            self.last_tray_key = Some(tray_key);
        }
    }

    fn close_requested(&mut self, _window: Window) -> bool {
        if !self.app_config.minimize_to_tray_on_close {
            if self.exiting_after_stop {
                return false;
            }
            if self.service.has_alive_managed_process() {
                self.begin_stop_then_exit(None);
                return false;
            }
            std::process::exit(0);
        }
        true
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.service.set_window_open(true);
        if let Some(mode) = self.pending_appearance.take() {
            ui.set_appearance(to_cpui_appearance(mode));
        }

        let mode = self.app_config.connection_mode;
        let show_host_pages = mode != ConnectionMode::DirectBasalt;
        if !show_host_pages
            && matches!(
                self.current_page,
                Page::Engines | Page::Models | Page::Runtime | Page::BasaltConfig
            )
        {
            self.current_page = Page::Overview;
        }

        let snap = self.service.snapshot();
        self.sync_shared_and_pages(&snap, mode);
        let mode = self.app_config.connection_mode;
        let show_host_pages = mode != ConnectionMode::DirectBasalt;
        if !show_host_pages
            && matches!(
                self.current_page,
                Page::Engines | Page::Models | Page::Runtime | Page::BasaltConfig
            )
        {
            self.current_page = Page::Overview;
        }
        let logs = self.service.effective_logs(mode);
        let log_dir = self.service.logs().log_path();
        let remote_client = if mode == ConnectionMode::RemoteHelper {
            self.service.remote_client()
        } else {
            None
        };
        let theme = ui.theme();
        let pal = FluentPalette::from_theme(&theme);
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
            .or_else(|| {
                snap.basalt_config
                    .summary
                    .as_ref()
                    .and_then(|s| s.primary_model())
                    .map(|m| m.display_name())
            })
            .unwrap_or_else(|| "未配置".to_owned());
        let phase_dot = phase_dot_color(snap.phase, &pal);

        ui.container(Style::row().fill().bg(theme.background)).children(|ui| {
            // 左侧 Fluent 导航栏
            ui.container(
                Style::column()
                    .w(204)
                    .h_fill()
                    .bg(theme.background)
                    .p(14)
                    .gap(6),
            )
            .children(|ui| {
                // 品牌标识与运行状态胶囊（顶部可拖拽窗口）
                ui.column()
                    .w_fill()
                    .gap(10)
                    .pb(8)
                    .drag_window()
                    .children(|ui| {
                        ui.row().items_center().gap(10).children(|ui| {
                            ui.container(
                                Style::row()
                                    .w(36)
                                    .h(36)
                                    .items_center()
                                    .justify_center()
                                    .bg(pal.primary_container)
                                    .border(1.0, pal.primary)
                                    .rounded(8),
                            )
                            .children(|ui| {
                                let cube_color = pal.on_primary_container;
                                ui.canvas(20, 20).paint(move |p| {
                                    let r = 8.0f32;
                                    let cx = 10.0f32;
                                    let cy = 10.0f32;
                                    let dx = r * 0.866_025_4;
                                    let dy = r * 0.5;
                                    let top = (cx, cy - r);
                                    let ur = (cx + dx, cy - dy);
                                    let lr = (cx + dx, cy + dy);
                                    let bot = (cx, cy + r);
                                    let ll = (cx - dx, cy + dy);
                                    let ul = (cx - dx, cy - dy);
                                    let c = (cx, cy);
                                    for (a, b) in [
                                        (top, ur),
                                        (ur, lr),
                                        (lr, bot),
                                        (bot, ll),
                                        (ll, ul),
                                        (ul, top),
                                        (c, ul),
                                        (c, ur),
                                        (c, bot),
                                    ] {
                                        p.line(a, b, 1.5, cube_color);
                                    }
                                });
                            });
                            ui.column().gap(1).children(|ui| {
                                ui.heading(tr("app-brand"));
                                ui.text("轻量管理工具").text_sm().muted();
                            });
                        });

                        ui.container(
                            Style::row()
                                .w_fill()
                                .items_center()
                                .gap(8)
                                .px(10)
                                .py(6)
                                .bg(pal.card)
                                .border(1.0, pal.border)
                                .rounded(6),
                        )
                        .children(|ui| {
                            ui.container(
                                Style::default().w(7).h(7).bg(phase_dot).rounded(9999),
                            );
                            ui.text(snap.phase.label()).text_sm().truncate();
                        });
                    });

                ui.row().items_center().gap(8).px(6).pt(6).pb(4).children(|ui| {
                    ui.container(
                        Style::default()
                            .w(4)
                            .h(14)
                            .bg(pal.primary)
                            .rounded(9999),
                    );
                    ui.text(tr("nav-label")).text_sm().font_semibold();
                });

                ui.sidebar_item(&mut self.current_page, Page::Overview, tr("nav-overview"))
                    .icon(IconName::Home);
                if show_host_pages {
                    ui.sidebar_item(&mut self.current_page, Page::Engines, tr("nav-engines"))
                        .icon(IconName::Server);
                    ui.sidebar_item(&mut self.current_page, Page::Models, tr("nav-models"))
                        .icon(IconName::Layers);
                    ui.sidebar_item(&mut self.current_page, Page::Runtime, tr("nav-runtime"))
                        .icon(IconName::Cpu);
                    ui.sidebar_item(&mut self.current_page, Page::BasaltConfig, tr("nav-config"))
                        .icon(IconName::FileJson);
                }

                ui.container(Style::default().w_fill().h(1).my(4).bg(pal.border));

                ui.sidebar_item(&mut self.current_page, Page::Chat, tr("nav-chat"))
                    .icon(IconName::MessageSquare);
                ui.sidebar_item(&mut self.current_page, Page::Settings, tr("nav-settings"))
                    .icon(IconName::Settings);

                ui.spacer();
                ui.container(Style::default().w_fill().h(1).bg(pal.border));
                ui.row().w_fill().justify_center().pt(6).children(|ui| {
                    ui.text(format!("v{}", env!("CARGO_PKG_VERSION")))
                        .mono()
                        .text_sm()
                        .muted();
                });
            });

            // 右侧主工作区列（顶部全局栏 + 内嵌圆角工作区）
            ui.container(Style::column().fill().bg(theme.background)).children(|ui| {
                // 全局标题栏与快捷操作栏（支持拖动窗口）
                ui.row()
                    .w_fill()
                    .min_h(50)
                    .pl(20)
                    .pr(10)
                    .py(8)
                    .items_center()
                    .gap(10)
                    .drag_window()
                    .children(|ui| {
                        let (mode_label, mode_icon) = match mode {
                            ConnectionMode::Local => (tr("mode-local"), IconName::Cpu),
                            ConnectionMode::DirectBasalt => (tr("mode-direct"), IconName::Globe),
                            ConnectionMode::RemoteHelper => {
                                (tr("badge-remote-helper"), IconName::Server)
                            }
                        };
                        let mode_bg = if mode == ConnectionMode::Local {
                            pal.card
                        } else {
                            pal.primary_container
                        };
                        let mode_fg = if mode == ConnectionMode::Local {
                            theme.foreground
                        } else {
                            pal.on_primary_container
                        };
                        let mode_bd = if mode == ConnectionMode::Local {
                            pal.border
                        } else {
                            pal.primary
                        };
                        ui.container(
                            Style::row()
                                .items_center()
                                .gap(6)
                                .px(10)
                                .py(4)
                                .bg(mode_bg)
                                .border(1.0, mode_bd)
                                .rounded(9999)
                                .layout_priority(2.0),
                        )
                        .children(|ui| {
                            ui.icon(mode_icon).size(13).text_color(mode_fg);
                            ui.text(mode_label)
                                .text_sm()
                                .font_medium()
                                .text_color(mode_fg)
                                .truncate();
                        });

                        if mode != ConnectionMode::Local {
                            let (conn_dot, conn_bg, conn_fg, conn_bd, conn_label) =
                                match snap.remote_conn {
                                    RemoteConnState::Connecting => (
                                        pal.warning,
                                        pal.warning_container,
                                        pal.on_warning_container,
                                        pal.warning,
                                        tr("remote-connecting"),
                                    ),
                                    RemoteConnState::Connected => (
                                        pal.success,
                                        pal.success_container,
                                        pal.on_success_container,
                                        pal.success,
                                        tr("remote-connected"),
                                    ),
                                    RemoteConnState::Disconnected => (
                                        pal.error,
                                        pal.error_container,
                                        pal.on_error_container,
                                        pal.error,
                                        tr("remote-disconnected"),
                                    ),
                                };
                            ui.container(
                                Style::row()
                                    .items_center()
                                    .gap(6)
                                    .px(10)
                                    .py(4)
                                    .bg(conn_bg)
                                    .border(1.0, conn_bd)
                                    .rounded(9999)
                                    .layout_priority(2.0),
                            )
                            .children(|ui| {
                                ui.container(
                                    Style::default().w(7).h(7).bg(conn_dot).rounded(9999),
                                );
                                ui.text(conn_label)
                                    .text_sm()
                                    .font_medium()
                                    .text_color(conn_fg)
                                    .truncate();
                            });
                        }

                        let web_status_top = self.web_server.status();
                        if web_status_top.running {
                            let clients = self.web_server.auth().active_clients();
                            let client_cnt = clients.len();
                            let (_, pill_resp) = ui
                                .container(
                                    Style::row()
                                        .items_center()
                                        .gap(6)
                                        .px(10)
                                        .py(4)
                                        .bg(pal.success_container)
                                        .border(1.0, pal.success)
                                        .rounded(9999)
                                        .layout_priority(1.0),
                                )
                                .children_with_response(|ui| {
                                    ui.container(
                                        Style::default().w(7).h(7).bg(pal.success).rounded(9999),
                                    );
                                    ui.icon(IconName::Globe)
                                        .size(13)
                                        .text_color(pal.on_success_container);
                                    ui.text(format_args!(
                                        "已启动远程管理服务 · {client_cnt} 个客户端连接"
                                    ))
                                    .text_sm()
                                    .font_medium()
                                    .text_color(pal.on_success_container)
                                    .truncate();
                                });
                            let tip = if clients.is_empty() {
                                "远程管理服务运行中，当前暂无活跃客户端连接".to_owned()
                            } else {
                                let mut lines = vec![format!("已连接客户端（{client_cnt}）：")];
                                for (idx, c) in clients.iter().enumerate() {
                                    lines.push(format!(
                                        "{}. {}（{} · {} 秒前活跃）",
                                        idx + 1,
                                        c.ip,
                                        c.kind,
                                        c.idle_secs
                                    ));
                                }
                                lines.join("\n")
                            };
                            ui.tooltip(&pill_resp, tip);
                        }

                        ui.container(
                            Style::row()
                                .items_center()
                                .gap(8)
                                .px(10)
                                .py(4)
                                .bg(pal.card)
                                .border(1.0, pal.border)
                                .rounded(6)
                                .layout_priority(-1.0),
                        )
                        .children(|ui| {
                            ui.text(format_args!("当前模型: {active_model}"))
                                .mono()
                                .text_sm()
                                .truncate();
                            ui.container(Style::default().w(1).h(12).bg(pal.border));
                            ui.text(&snap.api_base).mono().text_sm().muted().truncate();
                        });

                        ui.spacer();

                        match snap.phase {
                            EnginePhase::RunningLoaded => {
                                if ui
                                    .button(tr("btn-unload-quick"))
                                    .small()
                                    .outline()
                                    .icon(IconName::UploadLine)
                                    .clicked()
                                {
                                    self.service.send(EngineCommand::UnloadModel);
                                }
                            }
                            EnginePhase::RunningUnloaded => {
                                if ui
                                    .button(tr("btn-load-quick"))
                                    .small()
                                    .primary()
                                    .icon(IconName::DownloadLine)
                                    .clicked()
                                {
                                    self.service.send(EngineCommand::LoadModel);
                                }
                            }
                            EnginePhase::Stopped => {
                                if ui
                                    .button(tr("btn-start"))
                                    .small()
                                    .primary()
                                    .icon(IconName::Play)
                                    .disabled(!show_host_pages || snap.basalt_config.error.is_some())
                                    .clicked()
                                {
                                    self.service.send(EngineCommand::Start);
                                }
                            }
                            _ => {
                                ui.button(snap.phase.label())
                                    .small()
                                    .outline()
                                    .loading(true);
                            }
                        }

                        let log_btn = ui
                            .button("日志")
                            .small()
                            .icon(IconName::Terminal)
                            .tooltip(if self.show_log_panel {
                                "收起右侧控制台日志"
                            } else {
                                "展开右侧控制台日志"
                            });
                        let log_resp = if self.show_log_panel {
                            log_btn.outline()
                        } else {
                            log_btn.ghost()
                        };
                        if log_resp.clicked() {
                            self.show_log_panel = !self.show_log_panel;
                        }

                        ui.container(Style::default().w(1).h(18).mx(4).bg(pal.border));

                        if ui
                            .button("最小化")
                            .small()
                            .ghost()
                            .icon(IconName::Minus)
                            .icon_only()
                            .tooltip("最小化")
                            .clicked()
                        {
                            ui.minimize_window();
                        }
                        let max_now = ui.window_maximized();
                        if ui
                            .button(if max_now { "还原" } else { "最大化" })
                            .small()
                            .ghost()
                            .icon(if max_now {
                                IconName::WindowRestore
                            } else {
                                IconName::WindowMaximize
                            })
                            .icon_only()
                            .tooltip(if max_now { "还原" } else { "最大化" })
                            .clicked()
                        {
                            ui.set_window_maximized(!max_now);
                        }
                        if ui
                            .button("关闭")
                            .small()
                            .ghost()
                            .icon(IconName::Close)
                            .icon_only()
                            .tooltip("关闭窗口")
                            .clicked()
                        {
                            ui.close_window();
                        }
                    });

                // 主工作区与右侧常驻控制台日志双栏区域
                let workspace_style = if self.show_log_panel {
                    Style::column()
                        .fill()
                        .bg(pal.workspace)
                        .border(1.0, pal.border)
                        .rounded_tl(12)
                        .rounded_tr(12)
                } else {
                    Style::column()
                        .fill()
                        .bg(pal.workspace)
                        .border(1.0, pal.border)
                        .rounded_tl(12)
                };
                ui.row().fill().gap(6).children(|ui| {
                    // 内嵌圆角工作区画布
                    ui.container(workspace_style)
                    .children(|ui| match self.current_page {
                        Page::Overview => {
                            match pages::overview::show(
                                ui,
                                &mut self.overview_state,
                                &self.app_config,
                                &snap,
                            ) {
                                OverviewAction::None => {}
                                OverviewAction::OpenConfigPage => {
                                    self.current_page = Page::BasaltConfig;
                                }
                                OverviewAction::OpenSettingsPage => {
                                    self.current_page = Page::Settings;
                                }
                                OverviewAction::SendCommand(cmd) => self.service.send(cmd),
                            }
                        }
                    Page::Engines => {
                        match pages::engines::show(
                            ui,
                            &mut self.engines_state,
                            &mut self.app_config,
                            &snap,
                            remote_client.as_ref(),
                        ) {
                            EnginesPageAction::None => {}
                            EnginesPageAction::SwitchActiveEngine(exe) => {
                                self.app_config.basalt_exe = exe.to_string_lossy().into_owned();
                                if let Some(parent) = exe.parent() {
                                    self.app_config.work_dir =
                                        parent.to_string_lossy().into_owned();
                                }
                                self.settings_draft = self.app_config.clone();
                                if let Err(err) = self.app_config.save() {
                                    self.engines_state.feedback = Some((false, err));
                                } else {
                                    self.web_server.apply_config(&self.app_config);
                                    self.last_app_cfg_rev =
                                        self.service.apply_app_config(self.app_config.clone());
                                    self.last_engines_rev = self.service.bump_engines_rev();
                                    self.engines_state.feedback = Some((
                                        true,
                                        format!("已切换当前引擎为 {}", exe.display()),
                                    ));
                                    ui.toast("已切换当前引擎");
                                }
                            }
                            EnginesPageAction::UpdateRepoSettings {
                                repo_dir,
                                mirror,
                                include_prerelease,
                            } => {
                                self.app_config.engine_repo_dir = repo_dir;
                                self.app_config.engine_mirror = mirror;
                                self.app_config.engine_include_prerelease = include_prerelease;
                                self.settings_draft = self.app_config.clone();
                                let _ = self.app_config.save();
                                self.web_server.apply_config(&self.app_config);
                                self.last_app_cfg_rev =
                                    self.service.apply_app_config(self.app_config.clone());
                                self.last_engines_rev = self.service.bump_engines_rev();
                            }
                            EnginesPageAction::EnginesCatalogChanged => {
                                self.last_engines_rev = self.service.bump_engines_rev();
                            }
                        }
                    }
                    Page::Models => {
                        match pages::models::show(
                            ui,
                            &mut self.models_state,
                            &mut self.app_config,
                            &snap,
                            remote_client.as_ref(),
                        ) {
                            ModelsPageAction::None => {}
                            ModelsPageAction::SaveModelDirs(dirs) => {
                                self.app_config.model_dirs = dirs;
                                self.settings_draft = self.app_config.clone();
                                let _ = self.app_config.save();
                                self.web_server.apply_config(&self.app_config);
                                self.last_app_cfg_rev =
                                    self.service.apply_app_config(self.app_config.clone());
                                self.last_engines_rev = self.service.bump_engines_rev();
                            }
                            ModelsPageAction::UseModelInConfig { model_path, alias } => {
                                if let Some(cfg_path) = &snap.basalt_config.path {
                                    match apply_model_to_basalt_json(
                                        &snap.basalt_config.raw_text,
                                        &model_path,
                                        &alias,
                                    )
                                    .and_then(|updated| {
                                        atomic_write_text(cfg_path, &updated)
                                            .map_err(|e| format!("写回原生配置失败：{e}"))
                                    }) {
                                        Ok(()) => {
                                            self.service.send(EngineCommand::ReloadBasaltConfig);
                                            self.current_page = Page::BasaltConfig;
                                            ui.toast(format!("已在原生配置中选用模型 {alias}"));
                                        }
                                        Err(err) => {
                                            self.models_state.feedback = Some((false, err));
                                        }
                                    }
                                } else {
                                    self.models_state.feedback = Some((
                                        false,
                                        "尚未指定原生 basalt_config.json，请先到「设置」页配置"
                                            .to_owned(),
                                    ));
                                }
                            }
                            ModelsPageAction::RemoteModelApplied => {
                                self.config_page_state.remote_loaded = false;
                                self.current_page = Page::BasaltConfig;
                            }
                            ModelsPageAction::ModelsRegistryChanged => {
                                self.last_engines_rev = self.service.bump_engines_rev();
                            }
                        }
                    }
                    Page::Runtime => {
                        match pages::runtime::show(
                            ui,
                            &mut self.runtime_state,
                            &mut self.app_config,
                            remote_client.as_ref(),
                        ) {
                            RuntimePageAction::None => {}
                            RuntimePageAction::SaveRuntimeSettings {
                                cuda_dir,
                                ffmpeg_dir,
                                uv_path,
                            } => {
                                self.app_config.cuda_dir = cuda_dir;
                                self.app_config.ffmpeg_dir = ffmpeg_dir;
                                self.app_config.uv_path = uv_path;
                                self.settings_draft = self.app_config.clone();
                                if let Err(err) = self.app_config.save() {
                                    self.runtime_state.feedback = Some((false, err));
                                } else {
                                    self.web_server.apply_config(&self.app_config);
                                    self.last_app_cfg_rev =
                                        self.service.apply_app_config(self.app_config.clone());
                                    self.runtime_state.refresh_local(&self.app_config);
                                    ui.toast("运行环境设置已保存");
                                }
                            }
                        }
                    }
                    Page::BasaltConfig => {
                        match pages::basalt_cfg::show(
                            ui,
                            &mut self.config_page_state,
                            &snap,
                            remote_client.as_ref(),
                        ) {
                            ConfigPageAction::None => {}
                            ConfigPageAction::OpenSettingsPage => {
                                self.current_page = Page::Settings;
                            }
                            ConfigPageAction::SendCommand(cmd) => self.service.send(cmd),
                            ConfigPageAction::RemoteSaved => {
                                self.models_state.remote_loaded = false;
                            }
                        }
                    }
                    Page::Chat => {
                        pages::chat::show(ui, &mut self.chat_state, &snap, remote_client.as_ref());
                    }
                    Page::Settings => {
                        let web_status = self.web_server.status();
                        let locked_cnt = self.web_server.auth().locked_ips().len();
                        match pages::settings::show(
                            ui,
                            &mut self.settings_page_state,
                            &mut self.settings_draft,
                            &snap,
                            &web_status,
                            locked_cnt,
                            &mut self.settings_dirty,
                            &mut self.settings_feedback,
                        ) {
                            SettingsAction::None => {}
                            SettingsAction::ThemeChanged(mode) => {
                                self.app_config.theme = mode;
                            }
                            SettingsAction::LanguageChanged(lang) => {
                                self.app_config.language = lang;
                                self.last_tray_key = None;
                            }
                            SettingsAction::UnlockAllIps => {
                                let n = self.web_server.auth().clear_all_failures();
                                self.settings_feedback =
                                    Some((true, format!("已解除 {n} 条 IP 登录锁定记录")));
                            }
                            SettingsAction::DropAllSessions => {
                                self.web_server.auth().drop_all_sessions();
                                self.settings_feedback =
                                    Some((true, "已踢出全部远程 Web / C/S 会话".to_owned()));
                            }
                            SettingsAction::SaveConfig(new_cfg) => {
                                let autostart_res = if new_cfg.autostart != autostart::is_enabled()
                                {
                                    autostart::set_enabled(new_cfg.autostart)
                                } else {
                                    Ok(())
                                };
                                match autostart_res.and_then(|()| new_cfg.save()) {
                                    Ok(()) => {
                                        self.app_config = new_cfg.clone();
                                        self.settings_draft = new_cfg.clone();
                                        self.settings_dirty = false;
                                        self.web_server.apply_config(&new_cfg);
                                        self.config_page_state.remote_loaded = false;
                                        self.engines_state.remote_loaded = false;
                                        self.models_state.remote_loaded = false;
                                        self.runtime_state.remote_loaded = false;
                                        self.engines_state.initialized = false;
                                        self.models_state.initialized = false;
                                        self.runtime_state.initialized = false;
                                        self.last_remote_sync_revs = None;
                                        self.last_remote_conn = RemoteConnState::Connecting;
                                        self.last_tray_key = None;
                                        self.settings_feedback = Some((
                                            true,
                                            format!(
                                                "已保存至 {}",
                                                AppConfig::file_path().display()
                                            ),
                                        ));
                                        self.last_app_cfg_rev =
                                            self.service.apply_app_config(new_cfg);
                                        ui.toast("设置已保存");
                                    }
                                    Err(err) => {
                                        self.settings_feedback = Some((false, err));
                                    }
                                }
                            }
                        }
                    }
                    });

                    // 右侧常驻控制台日志面板（可从顶栏收起/展开）
                    if self.show_log_panel {
                        match widgets::console_log::show_panel(
                            ui,
                            &mut self.console_log_state,
                            &logs,
                            &log_dir,
                            mode == ConnectionMode::RemoteHelper,
                            snap.remote_conn,
                        ) {
                            ConsoleLogAction::None => {}
                            ConsoleLogAction::ClearLogs => self.service.clear_effective_logs(mode),
                        }
                    }
                });
            });
        });
    }
}

fn phase_dot_color(phase: EnginePhase, pal: &theme::FluentPalette) -> Color {
    match phase {
        EnginePhase::RunningLoaded => pal.success,
        EnginePhase::RunningUnloaded
        | EnginePhase::Starting
        | EnginePhase::Loading
        | EnginePhase::Unloading => pal.warning,
        EnginePhase::Stopping => pal.error,
        EnginePhase::Stopped => pal.outline,
    }
}
