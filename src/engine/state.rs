use std::path::Path;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use cpui::Waker;

use crate::config::{AppConfig, BasaltConfigSnapshot, ConnectionMode};
use crate::engine::client::{BasaltClient, EngineStatusResponse, HealthResponse};
use crate::engine::log_store::{LogEntry, LogLevel, LogStore};
use crate::engine::process::{
    PersistedRuntimeState, engine_log_file_path, find_uv_project_dir, is_remote_api_base,
    locate_external_pid, run_uv_sync, spawn_basalt, start_engine_log_tail, stop_basalt_pid,
};
use crate::engine::registry::DownloadHandle;
use crate::model::planner::MemoryPlan;
use crate::platform::process_tree::is_process_alive;
use crate::remote::RemoteHelperClient;
use crate::telemetry::{
    EngineMetricsSnapshot, HardwareMonitor, HardwareSnapshot, TelemetryHistory,
    parse_metrics_response,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnginePhase {
    Stopped,
    Starting,
    RunningUnloaded,
    Loading,
    RunningLoaded,
    Unloading,
    Stopping,
}

impl EnginePhase {
    pub fn label(self) -> String {
        let key = match self {
            EnginePhase::Stopped => "phase-stopped",
            EnginePhase::Starting => "phase-starting",
            EnginePhase::RunningUnloaded => "phase-unloaded",
            EnginePhase::Loading => "phase-loading",
            EnginePhase::RunningLoaded => "phase-loaded",
            EnginePhase::Unloading => "phase-unloading",
            EnginePhase::Stopping => "phase-stopping",
        };
        crate::i18n::tr(key)
    }

    pub fn is_running(self) -> bool {
        !matches!(self, EnginePhase::Stopped)
    }

    pub fn is_transitioning(self) -> bool {
        matches!(
            self,
            EnginePhase::Starting
                | EnginePhase::Loading
                | EnginePhase::Unloading
                | EnginePhase::Stopping
        )
    }
}

#[derive(Debug, Clone)]
pub struct NotifyEvent {
    pub key: &'static str,
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RemoteConnState {
    #[default]
    Connecting,
    Connected,
    Disconnected,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RemoteSyncRevs {
    pub basalt_config_hash: u64,
    pub server_config_hash: u64,
    pub engines_rev: u64,
    pub engine_downloading: bool,
}

#[derive(Debug, Clone)]
pub struct ServiceSnapshot {
    pub phase: EnginePhase,
    pub managed_pid: Option<u32>,
    pub external_running: bool,
    pub started_at_unix: Option<i64>,
    pub api_base: String,
    pub api_base_error: Option<String>,
    pub api_key: String,
    pub basalt_config: BasaltConfigSnapshot,
    pub health: Option<HealthResponse>,
    pub status: Option<EngineStatusResponse>,
    pub metrics: Option<EngineMetricsSnapshot>,
    pub hardware: HardwareSnapshot,
    pub history: TelemetryHistory,
    pub busy_message: Option<String>,
    pub last_error: Option<String>,
    pub last_release_note: Option<String>,
    pub remote_plan: Option<Result<MemoryPlan, String>>,
    pub remote_conn: RemoteConnState,
    pub sync_revs: RemoteSyncRevs,
}

impl Default for ServiceSnapshot {
    fn default() -> Self {
        Self {
            phase: EnginePhase::Stopped,
            managed_pid: None,
            external_running: false,
            started_at_unix: None,
            api_base: "http://127.0.0.1:8080".to_owned(),
            api_base_error: None,
            api_key: String::new(),
            basalt_config: BasaltConfigSnapshot::default(),
            health: None,
            status: None,
            metrics: None,
            hardware: HardwareSnapshot::default(),
            history: TelemetryHistory::default(),
            busy_message: None,
            last_error: None,
            last_release_note: None,
            remote_plan: None,
            remote_conn: RemoteConnState::Connecting,
            sync_revs: RemoteSyncRevs::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum EngineCommand {
    Start,
    Stop,
    Restart,
    UnloadModel,
    LoadModel,
    UpdateAppConfig(AppConfig),
    ReloadBasaltConfig,
}

pub struct EngineService {
    snapshot: Arc<RwLock<ServiceSnapshot>>,
    remote_logs: Arc<RwLock<Vec<LogEntry>>>,
    remote_client: Arc<RwLock<Option<RemoteHelperClient>>>,
    app_cfg: Arc<RwLock<AppConfig>>,
    app_cfg_rev: Arc<AtomicU64>,
    engines_rev: Arc<AtomicU64>,
    cmd_seq: Arc<AtomicU64>,
    fast_poll_until: Arc<Mutex<Option<Instant>>>,
    engine_downloader: DownloadHandle,
    logs: Arc<LogStore>,
    cmd_tx: Sender<EngineCommand>,
    notify_rx: Mutex<Receiver<NotifyEvent>>,
    window_open: Arc<AtomicBool>,
    waker_slot: Arc<Mutex<Option<Waker>>>,
}

impl EngineService {
    pub fn start(initial_config: AppConfig, logs: Arc<LogStore>) -> Self {
        let persisted = PersistedRuntimeState::load();
        let basalt_cfg = BasaltConfigSnapshot::load(initial_config.resolved_config_path());
        let (api_base, api_base_error) = match initial_config.effective_api_base(&basalt_cfg) {
            Ok(url) => (url, None),
            Err(err) => ("http://127.0.0.1:8080".to_owned(), Some(err)),
        };
        let api_key = initial_config.effective_api_key(&basalt_cfg);

        let init_remote = build_remote_client(&initial_config);
        let initial_conn = match initial_config.connection_mode {
            ConnectionMode::Local => RemoteConnState::Connected,
            ConnectionMode::DirectBasalt => {
                if api_base_error.is_none() {
                    RemoteConnState::Connecting
                } else {
                    RemoteConnState::Disconnected
                }
            }
            ConnectionMode::RemoteHelper => {
                if init_remote.is_some() {
                    RemoteConnState::Connecting
                } else {
                    RemoteConnState::Disconnected
                }
            }
        };

        let initial_snap = ServiceSnapshot {
            managed_pid: persisted.managed_pid,
            started_at_unix: persisted.started_at_unix,
            api_base,
            api_base_error,
            api_key,
            basalt_config: basalt_cfg,
            remote_conn: initial_conn,
            ..ServiceSnapshot::default()
        };

        let snapshot = Arc::new(RwLock::new(initial_snap));
        let remote_logs: Arc<RwLock<Vec<LogEntry>>> = Arc::new(RwLock::new(Vec::new()));
        let remote_client: Arc<RwLock<Option<RemoteHelperClient>>> =
            Arc::new(RwLock::new(init_remote));
        let app_cfg = Arc::new(RwLock::new(initial_config.clone()));
        let app_cfg_rev = Arc::new(AtomicU64::new(0));
        let engines_rev = Arc::new(AtomicU64::new(0));
        let cmd_seq = Arc::new(AtomicU64::new(0));
        let fast_poll_until: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
        let engine_downloader = DownloadHandle::new();
        let child_handle: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let op_in_flight = Arc::new(AtomicBool::new(false));
        let window_open = Arc::new(AtomicBool::new(false));
        let waker_slot: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
        let engine_log_tail_gen = Arc::new(AtomicU64::new(0));

        if persisted.managed_pid.is_some()
            && initial_config.connection_mode == ConnectionMode::Local
        {
            start_engine_log_tail(
                engine_log_file_path(),
                true,
                logs.clone(),
                engine_log_tail_gen.clone(),
            );
        }

        let (cmd_tx, cmd_rx) = mpsc::channel::<EngineCommand>();
        let (notify_tx, notify_rx) = mpsc::channel::<NotifyEvent>();

        // 后台命令执行线程
        {
            let snapshot = snapshot.clone();
            let remote_logs = remote_logs.clone();
            let remote_client = remote_client.clone();
            let app_cfg = app_cfg.clone();
            let cmd_seq = cmd_seq.clone();
            let logs = logs.clone();
            let child_handle = child_handle.clone();
            let op_in_flight = op_in_flight.clone();
            let waker_slot = waker_slot.clone();
            let notify_tx = notify_tx.clone();
            let engine_log_tail_gen = engine_log_tail_gen.clone();
            std::thread::Builder::new()
                .name("basalt-worker".to_owned())
                .spawn(move || {
                    worker_loop(
                        cmd_rx,
                        snapshot,
                        remote_logs,
                        remote_client,
                        app_cfg,
                        cmd_seq,
                        logs,
                        child_handle,
                        op_in_flight,
                        waker_slot,
                        notify_tx,
                        engine_log_tail_gen,
                    );
                })
                .expect("spawn basalt-worker");
        }

        // 后台状态与硬件轮询线程
        {
            let snapshot = snapshot.clone();
            let remote_logs = remote_logs.clone();
            let remote_client = remote_client.clone();
            let app_cfg = app_cfg.clone();
            let cmd_seq = cmd_seq.clone();
            let fast_poll_until = fast_poll_until.clone();
            let logs = logs.clone();
            let child_handle = child_handle.clone();
            let op_in_flight = op_in_flight.clone();
            let window_open = window_open.clone();
            let waker_slot = waker_slot.clone();
            std::thread::Builder::new()
                .name("basalt-poller".to_owned())
                .spawn(move || {
                    poller_loop(
                        snapshot,
                        remote_logs,
                        remote_client,
                        app_cfg,
                        cmd_seq,
                        fast_poll_until,
                        logs,
                        child_handle,
                        op_in_flight,
                        window_open,
                        waker_slot,
                    );
                })
                .expect("spawn basalt-poller");
        }

        if initial_config.auto_start_basalt
            && initial_config.connection_mode == ConnectionMode::Local
        {
            let _ = cmd_tx.send(EngineCommand::Start);
        }

        Self {
            snapshot,
            remote_logs,
            remote_client,
            app_cfg,
            app_cfg_rev,
            engines_rev,
            cmd_seq,
            fast_poll_until,
            engine_downloader,
            logs,
            cmd_tx,
            notify_rx: Mutex::new(notify_rx),
            window_open,
            waker_slot,
        }
    }

    pub fn app_config(&self) -> AppConfig {
        self.app_cfg
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn app_config_arc(&self) -> Arc<RwLock<AppConfig>> {
        self.app_cfg.clone()
    }

    pub fn app_config_rev(&self) -> u64 {
        self.app_cfg_rev.load(Ordering::SeqCst)
    }

    pub fn apply_app_config(&self, next: AppConfig) -> u64 {
        if let Ok(mut g) = self.app_cfg.write() {
            *g = next.clone();
        }
        let rev = self.app_cfg_rev.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.cmd_tx.send(EngineCommand::UpdateAppConfig(next));
        wake_ui(&self.waker_slot);
        rev
    }

    pub fn engines_rev(&self) -> u64 {
        self.engines_rev.load(Ordering::SeqCst)
    }

    pub fn bump_engines_rev(&self) -> u64 {
        let rev = self.engines_rev.fetch_add(1, Ordering::SeqCst) + 1;
        wake_ui(&self.waker_slot);
        rev
    }

    pub fn engine_downloader(&self) -> DownloadHandle {
        self.engine_downloader.clone()
    }

    pub fn waker(&self) -> Option<Waker> {
        self.waker_slot.lock().ok().and_then(|g| g.clone())
    }

    pub fn remote_client(&self) -> Option<RemoteHelperClient> {
        self.remote_client.read().ok().and_then(|g| g.clone())
    }

    pub fn effective_logs(&self, mode: ConnectionMode) -> Vec<LogEntry> {
        if mode == ConnectionMode::RemoteHelper {
            self.remote_logs
                .read()
                .map(|g| g.clone())
                .unwrap_or_default()
        } else {
            self.logs.snapshot().1
        }
    }

    pub fn clear_effective_logs(&self, mode: ConnectionMode) {
        if mode == ConnectionMode::RemoteHelper {
            if let Some(rc) = self.remote_client() {
                std::thread::spawn(move || {
                    let _ = rc.clear_logs();
                });
            }
            if let Ok(mut g) = self.remote_logs.write() {
                g.clear();
            }
        } else {
            self.logs.clear();
        }
    }

    pub fn bind_waker(&self, waker: Waker) {
        if let Ok(mut guard) = self.waker_slot.lock() {
            *guard = Some(waker);
        }
    }

    pub fn set_window_open(&self, open: bool) {
        self.window_open.store(open, Ordering::Relaxed);
    }

    pub fn send(&self, cmd: EngineCommand) {
        match &cmd {
            EngineCommand::Start
            | EngineCommand::Stop
            | EngineCommand::Restart
            | EngineCommand::UnloadModel
            | EngineCommand::LoadModel => {
                self.cmd_seq.fetch_add(1, Ordering::SeqCst);
                if let Ok(mut u) = self.fast_poll_until.lock() {
                    *u = Some(Instant::now() + Duration::from_secs(10));
                }
                let (next_phase, busy_msg, log_msg) = match cmd {
                    EngineCommand::Start => (
                        EnginePhase::Starting,
                        "正在启动 Basalt 引擎...",
                        "已发出启动指令，正在启动 Basalt 引擎...",
                    ),
                    EngineCommand::Stop => (
                        EnginePhase::Stopping,
                        "正在停止 Basalt 进程...",
                        "已发出停止指令，正在停止 Basalt 进程...",
                    ),
                    EngineCommand::Restart => (
                        EnginePhase::Starting,
                        "正在重启 Basalt 引擎...",
                        "已发出重启指令，正在重启 Basalt 引擎...",
                    ),
                    EngineCommand::UnloadModel => (
                        EnginePhase::Unloading,
                        "正在请求卸载模型...",
                        "已发出卸载模型指令，请稍候...",
                    ),
                    EngineCommand::LoadModel => (
                        EnginePhase::Loading,
                        "正在请求加载模型...",
                        "已发出加载模型指令，请稍候...",
                    ),
                    _ => unreachable!(),
                };
                if let Ok(mut g) = self.snapshot.write() {
                    g.phase = next_phase;
                    g.busy_message = Some(busy_msg.to_owned());
                    g.last_error = None;
                    g.last_release_note = None;
                }
                let is_remote = self
                    .app_cfg
                    .read()
                    .map(|c| c.connection_mode == ConnectionMode::RemoteHelper)
                    .unwrap_or(false);
                if is_remote {
                    if let Ok(mut lg) = self.remote_logs.write() {
                        let next_seq = lg.last().map(|e| e.seq + 1).unwrap_or(1);
                        lg.push(LogEntry {
                            seq: next_seq,
                            time: chrono::Local::now().format("%H:%M:%S").to_string(),
                            level: LogLevel::Info,
                            text: log_msg.to_owned(),
                        });
                    }
                } else {
                    self.logs.push(LogLevel::Info, log_msg);
                }
                wake_ui(&self.waker_slot);
            }
            _ => {}
        }
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn snapshot(&self) -> ServiceSnapshot {
        self.snapshot
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn logs(&self) -> &Arc<LogStore> {
        &self.logs
    }

    pub fn drain_notifications(&self) -> Vec<NotifyEvent> {
        let Ok(rx) = self.notify_rx.lock() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            out.push(ev);
        }
        out
    }

    /// 判断本机当前是否有存活的托管 Basalt 进程（仅本地模式返回 true，远程模式绝不触发远端停机）。
    pub fn has_alive_managed_process(&self) -> bool {
        let mode = self
            .app_cfg
            .read()
            .map(|c| c.connection_mode)
            .unwrap_or(ConnectionMode::Local);
        if mode != ConnectionMode::Local {
            return false;
        }
        self.snapshot
            .read()
            .ok()
            .and_then(|s| s.managed_pid)
            .is_some_and(is_process_alive)
    }
}

fn wake_ui(slot: &Arc<Mutex<Option<Waker>>>) {
    if let Ok(guard) = slot.lock()
        && let Some(waker) = guard.as_ref()
    {
        waker.wake();
    }
}

fn push_notify(
    tx: &Sender<NotifyEvent>,
    waker: &Arc<Mutex<Option<Waker>>>,
    key: &'static str,
    title: impl Into<String>,
    body: impl Into<String>,
) {
    let _ = tx.send(NotifyEvent {
        key,
        title: title.into(),
        body: body.into(),
    });
    wake_ui(waker);
}

fn refresh_basalt_config_if_needed(
    cfg: &AppConfig,
    snapshot: &Arc<RwLock<ServiceSnapshot>>,
    force: bool,
) -> (BasaltConfigSnapshot, Result<String, String>, String) {
    let target = cfg.resolved_config_path();
    let needs = force
        || snapshot
            .read()
            .map(|s| s.basalt_config.needs_reload(target.as_deref()))
            .unwrap_or(true);
    let basalt_cfg = if needs {
        BasaltConfigSnapshot::load(target)
    } else {
        snapshot
            .read()
            .map(|s| s.basalt_config.clone())
            .unwrap_or_default()
    };
    let api_base = cfg.effective_api_base(&basalt_cfg);
    let api_key = cfg.effective_api_key(&basalt_cfg);
    let key_changed = snapshot
        .read()
        .map(|s| s.api_key != api_key)
        .unwrap_or(false);
    if (needs || key_changed)
        && let Ok(mut guard) = snapshot.write()
    {
        if needs {
            guard.basalt_config = basalt_cfg.clone();
            match &api_base {
                Ok(url) => {
                    guard.api_base = url.clone();
                    guard.api_base_error = None;
                }
                Err(err) => {
                    guard.api_base_error = Some(err.clone());
                }
            }
        }
        guard.api_key = api_key.clone();
    }
    (basalt_cfg, api_base, api_key)
}

fn build_remote_client(cfg: &AppConfig) -> Option<RemoteHelperClient> {
    if cfg.connection_mode == ConnectionMode::RemoteHelper
        && !cfg.remote_helper_url.trim().is_empty()
    {
        Some(RemoteHelperClient::new(
            &cfg.remote_helper_url,
            &cfg.remote_username,
            &cfg.remote_password,
        ))
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn worker_loop(
    cmd_rx: Receiver<EngineCommand>,
    snapshot: Arc<RwLock<ServiceSnapshot>>,
    remote_logs: Arc<RwLock<Vec<LogEntry>>>,
    remote_client: Arc<RwLock<Option<RemoteHelperClient>>>,
    app_cfg: Arc<RwLock<AppConfig>>,
    cmd_seq: Arc<AtomicU64>,
    logs: Arc<LogStore>,
    child_handle: Arc<Mutex<Option<Child>>>,
    op_in_flight: Arc<AtomicBool>,
    waker_slot: Arc<Mutex<Option<Waker>>>,
    notify_tx: Sender<NotifyEvent>,
    engine_log_tail_gen: Arc<AtomicU64>,
) {
    let mut hw = HardwareMonitor::new();
    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            EngineCommand::UpdateAppConfig(new_cfg) => {
                if let Ok(mut guard) = app_cfg.write() {
                    *guard = new_cfg.clone();
                }
                let next_remote = build_remote_client(&new_cfg);
                let next_conn = match new_cfg.connection_mode {
                    ConnectionMode::Local => RemoteConnState::Connected,
                    ConnectionMode::DirectBasalt => {
                        if !new_cfg.api_base.trim().is_empty() {
                            RemoteConnState::Connecting
                        } else {
                            RemoteConnState::Disconnected
                        }
                    }
                    ConnectionMode::RemoteHelper => {
                        if next_remote.is_some() {
                            RemoteConnState::Connecting
                        } else {
                            RemoteConnState::Disconnected
                        }
                    }
                };
                if let Ok(mut rc) = remote_client.write() {
                    *rc = next_remote;
                }
                if let Ok(mut lg) = remote_logs.write() {
                    lg.clear();
                }
                if let Ok(mut g) = snapshot.write() {
                    g.remote_conn = next_conn;
                    if next_conn == RemoteConnState::Connecting {
                        g.last_error = None;
                    }
                }
                if new_cfg.connection_mode != ConnectionMode::RemoteHelper {
                    let _ = refresh_basalt_config_if_needed(&new_cfg, &snapshot, true);
                }
                wake_ui(&waker_slot);
            }
            EngineCommand::ReloadBasaltConfig => {
                let cfg = app_cfg.read().map(|g| g.clone()).unwrap_or_default();
                if cfg.connection_mode != ConnectionMode::RemoteHelper {
                    let _ = refresh_basalt_config_if_needed(&cfg, &snapshot, true);
                }
                wake_ui(&waker_slot);
            }
            EngineCommand::Start
            | EngineCommand::Stop
            | EngineCommand::Restart
            | EngineCommand::UnloadModel
            | EngineCommand::LoadModel => {
                let mode = app_cfg
                    .read()
                    .map(|g| g.connection_mode)
                    .unwrap_or(ConnectionMode::Local);
                if mode == ConnectionMode::RemoteHelper {
                    let action_name = match cmd {
                        EngineCommand::Start => "start",
                        EngineCommand::Stop => "stop",
                        EngineCommand::Restart => "restart",
                        EngineCommand::UnloadModel => "unload",
                        EngineCommand::LoadModel => "load",
                        _ => "",
                    };
                    if let Some(rc) = remote_client.read().ok().and_then(|g| g.clone()) {
                        let seq_before = cmd_seq.load(Ordering::SeqCst);
                        match rc.engine_action(action_name) {
                            Ok(()) => {
                                std::thread::sleep(Duration::from_millis(120));
                                if cmd_seq.load(Ordering::SeqCst) == seq_before
                                    && let Ok(dto) = rc.fetch_snapshot()
                                {
                                    let mut next_snap = dto.into_service_snapshot();
                                    next_snap.remote_conn = RemoteConnState::Connected;
                                    if let Ok(mut g) = snapshot.write() {
                                        *g = next_snap;
                                    }
                                }
                                if let Ok(lines) = rc.fetch_logs()
                                    && let Ok(mut lg) = remote_logs.write()
                                {
                                    *lg = lines;
                                }
                            }
                            Err(err) => {
                                if let Ok(mut g) = snapshot.write() {
                                    g.phase = EnginePhase::Stopped;
                                }
                                set_error(&snapshot, err.clone());
                                push_notify(
                                    &notify_tx,
                                    &waker_slot,
                                    "remote-op-err",
                                    "远程操作失败",
                                    err,
                                );
                            }
                        }
                    } else {
                        if let Ok(mut g) = snapshot.write() {
                            g.phase = EnginePhase::Stopped;
                        }
                        set_error(&snapshot, "尚未配置远程助手服务地址".to_owned());
                    }
                    wake_ui(&waker_slot);
                    continue;
                }

                op_in_flight.store(true, Ordering::SeqCst);
                match cmd {
                    EngineCommand::Start => handle_start(
                        &snapshot,
                        &app_cfg,
                        &logs,
                        &child_handle,
                        &waker_slot,
                        &notify_tx,
                        &engine_log_tail_gen,
                    ),
                    EngineCommand::Stop => {
                        let _ = handle_stop(
                            &snapshot,
                            &app_cfg,
                            &logs,
                            &child_handle,
                            &mut hw,
                            &waker_slot,
                            &notify_tx,
                            false,
                        );
                    }
                    EngineCommand::Restart => {
                        if handle_stop(
                            &snapshot,
                            &app_cfg,
                            &logs,
                            &child_handle,
                            &mut hw,
                            &waker_slot,
                            &notify_tx,
                            true,
                        ) {
                            std::thread::sleep(Duration::from_millis(400));
                            handle_start(
                                &snapshot,
                                &app_cfg,
                                &logs,
                                &child_handle,
                                &waker_slot,
                                &notify_tx,
                                &engine_log_tail_gen,
                            );
                        }
                    }
                    EngineCommand::UnloadModel => handle_unload(
                        &snapshot,
                        &app_cfg,
                        &logs,
                        &mut hw,
                        &waker_slot,
                        &notify_tx,
                    ),
                    EngineCommand::LoadModel => {
                        handle_load(&snapshot, &app_cfg, &logs, &waker_slot, &notify_tx)
                    }
                    _ => {}
                }
                op_in_flight.store(false, Ordering::SeqCst);
                wake_ui(&waker_slot);
            }
        }
    }
}

fn set_error(snapshot: &Arc<RwLock<ServiceSnapshot>>, msg: String) {
    if let Ok(mut g) = snapshot.write() {
        g.last_error = Some(msg);
        g.busy_message = None;
    }
}

fn handle_start(
    snapshot: &Arc<RwLock<ServiceSnapshot>>,
    app_cfg: &Arc<RwLock<AppConfig>>,
    logs: &Arc<LogStore>,
    child_handle: &Arc<Mutex<Option<Child>>>,
    waker_slot: &Arc<Mutex<Option<Waker>>>,
    notify_tx: &Sender<NotifyEvent>,
    engine_log_tail_gen: &Arc<AtomicU64>,
) {
    let cfg = app_cfg.read().map(|g| g.clone()).unwrap_or_default();
    let (basalt_cfg, api_base_res, api_key) = refresh_basalt_config_if_needed(&cfg, snapshot, true);

    if let Some(err) = &basalt_cfg.error {
        let msg = format!("无法启动：{err}");
        logs.push(LogLevel::Error, &msg);
        if let Ok(mut g) = snapshot.write() {
            g.phase = EnginePhase::Stopped;
        }
        set_error(snapshot, msg.clone());
        push_notify(notify_tx, waker_slot, "start-failed", "Basalt 启动失败", msg);
        return;
    }

    let api_base = match api_base_res {
        Ok(u) => u,
        Err(err) => {
            logs.push(LogLevel::Error, &err);
            if let Ok(mut g) = snapshot.write() {
                g.phase = EnginePhase::Stopped;
            }
            set_error(snapshot, err.clone());
            push_notify(notify_tx, waker_slot, "start-failed", "Basalt 启动失败", err);
            return;
        }
    };

    // 检查是否已在运行。
    let client = BasaltClient::new(&api_base, &api_key);
    if let Ok(h) = client.health() {
        let msg = format!("目标地址 {api_base} 上已有 Basalt 在运行");
        logs.push(LogLevel::Warn, &msg);
        if let Ok(mut g) = snapshot.write() {
            g.phase = phase_from_health(&h);
            g.health = Some(h);
            g.busy_message = None;
            g.last_error = Some(msg);
        }
        return;
    }

    let Some(exe) = cfg.resolved_basalt_exe() else {
        let msg = "尚未配置 basalt.exe 路径，请先到「设置」页填写".to_owned();
        logs.push(LogLevel::Error, &msg);
        if let Ok(mut g) = snapshot.write() {
            g.phase = EnginePhase::Stopped;
        }
        set_error(snapshot, msg.clone());
        push_notify(notify_tx, waker_slot, "start-failed", "Basalt 启动失败", msg);
        return;
    };
    let Some(cfg_path) = cfg.resolved_config_path() else {
        let msg = "尚未配置原生 basalt_config.json 路径".to_owned();
        logs.push(LogLevel::Error, &msg);
        if let Ok(mut g) = snapshot.write() {
            g.phase = EnginePhase::Stopped;
        }
        set_error(snapshot, msg.clone());
        push_notify(notify_tx, waker_slot, "start-failed", "Basalt 启动失败", msg);
        return;
    };
    let work_dir = cfg.resolved_work_dir();

    if let Ok(mut g) = snapshot.write() {
        g.phase = EnginePhase::Starting;
        g.busy_message = Some("正在拉起 Basalt 进程...".to_owned());
        g.last_error = None;
        g.last_release_note = None;
    }
    wake_ui(waker_slot);

    let runtime_report = crate::engine::runtime::inspect_runtimes(&cfg);
    if !runtime_report.cuda.ready {
        logs.push(
            LogLevel::Warn,
            "未检测到 CUDA 13 运行库（如 cublasLt64_13.dll），可在「运行环境」页配置或下载",
        );
    } else {
        logs.push(
            LogLevel::Info,
            format!("已注入 CUDA 运行库路径：{}", runtime_report.cuda.resolved_bin_dir),
        );
    }
    if !runtime_report.ffmpeg.ready {
        logs.push(
            LogLevel::Warn,
            "未检测到 FFmpeg 共享运行库（avcodec/avformat/avutil），可在「运行环境」页配置或下载",
        );
    } else {
        logs.push(
            LogLevel::Info,
            format!("已注入 FFmpeg 运行库路径：{}", runtime_report.ffmpeg.resolved_bin_dir),
        );
    }
    let mut extra_bins = crate::engine::runtime::collect_bin_dirs(&runtime_report);
    if let Some(uv_dir) = crate::engine::runtime::collect_uv_bin_dir(&runtime_report)
        && !extra_bins.iter().any(|existing| existing == &uv_dir)
    {
        extra_bins.push(uv_dir);
    }

    if let Some(project_dir) = find_uv_project_dir(&exe, &cfg_path, &work_dir) {
        if !runtime_report.uv.ready {
            let msg = format!(
                "未检测到 uv 工具，无法在 {} 执行 uv sync。新版 Basalt 需要 uv 管理 Python 环境，请先安装 uv（{}）或在「运行环境」页手动指定路径。",
                project_dir.display(),
                crate::engine::runtime::UV_DOWNLOAD_URL
            );
            logs.push(LogLevel::Error, &msg);
            if let Ok(mut g) = snapshot.write() {
                g.phase = EnginePhase::Stopped;
                g.busy_message = None;
                g.last_error = Some(msg.clone());
            }
            push_notify(notify_tx, waker_slot, "start-failed", "Basalt 启动失败", msg);
            return;
        }

        if let Ok(mut g) = snapshot.write() {
            g.phase = EnginePhase::Starting;
            g.busy_message = Some("正在执行 uv sync 同步 Python 环境...".to_owned());
        }
        wake_ui(waker_slot);

        let uv_exe = Path::new(&runtime_report.uv.resolved_exe);
        if let Err(err) = run_uv_sync(uv_exe, &project_dir, &extra_bins, logs.clone()) {
            logs.push(LogLevel::Error, &err);
            if let Ok(mut g) = snapshot.write() {
                g.phase = EnginePhase::Stopped;
                g.busy_message = None;
                g.last_error = Some(err.clone());
            }
            push_notify(notify_tx, waker_slot, "start-failed", "uv sync 失败", err);
            return;
        }

        if let Ok(mut g) = snapshot.write() {
            g.busy_message = Some("正在拉起 Basalt 进程...".to_owned());
        }
        wake_ui(waker_slot);
    } else if !runtime_report.uv.ready {
        logs.push(
            LogLevel::Warn,
            "未检测到 uv 工具；当前目录未发现 pyproject.toml，跳过 uv sync。若升级到新版 Basalt，请提前安装 uv",
        );
    } else {
        logs.push(
            LogLevel::Info,
            format!(
                "已检测到 uv（{}），当前目录未发现 pyproject.toml，跳过 uv sync",
                runtime_report.uv.version_hint
            ),
        );
    }

    let has_inline_key = basalt_cfg
        .summary
        .as_ref()
        .is_some_and(|s| !s.server_api_key.trim().is_empty());
    let api_key_file = if has_inline_key {
        None
    } else {
        cfg.resolved_api_key_file(&basalt_cfg)
    };

    let eng_log = engine_log_file_path();
    let spawned = match spawn_basalt(
        &exe,
        &cfg_path,
        &work_dir,
        &cfg.python_path,
        api_key_file.as_deref(),
        &extra_bins,
        &eng_log,
        engine_log_tail_gen.clone(),
        logs.clone(),
    ) {
        Ok(s) => s,
        Err(err) => {
            logs.push(LogLevel::Error, &err);
            if let Ok(mut g) = snapshot.write() {
                g.phase = EnginePhase::Stopped;
                g.busy_message = None;
                g.last_error = Some(err.clone());
            }
            push_notify(notify_tx, waker_slot, "start-failed", "Basalt 启动失败", err);
            return;
        }
    };

    let pid = spawned.pid;
    let started_at = Utc::now().timestamp();
    if let Ok(mut ch) = child_handle.lock() {
        *ch = Some(spawned.child);
    }
    PersistedRuntimeState {
        managed_pid: Some(pid),
        started_at_unix: Some(started_at),
    }
    .save();

    if let Ok(mut g) = snapshot.write() {
        g.managed_pid = Some(pid);
        g.external_running = false;
        g.started_at_unix = Some(started_at);
        g.busy_message = Some("正在等待 Basalt API 就绪...".to_owned());
    }
    wake_ui(waker_slot);

    // 轮询 /health 直至就绪、进程提前退出或超时。
    let timeout = Duration::from_secs(cfg.start_timeout_secs.max(15));
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !is_process_alive(pid) {
            let exit_code = child_handle
                .lock()
                .ok()
                .and_then(|mut g| g.as_mut().and_then(|c| c.try_wait().ok().flatten()))
                .and_then(|s| s.code());
            let msg = if exit_code == Some(-1073741515_i32) {
                format!(
                    "Basalt 启动失败（{}，错误码 0xC0000135）：缺少 CUDA 13 等运行库 DLL（如 cublasLt64_13.dll）。请注意 GitHub 官方包默认不含 CUDA 运行库；若已有附带 DLL 的完整运行目录，请在「设置」或「引擎管理」中改指该目录下的 bin\\basalt.exe。",
                    exe.display()
                )
            } else {
                format!("Basalt 进程（PID {pid}）在启动阶段提前退出，请查看日志")
            };
            logs.push(LogLevel::Error, &msg);
            PersistedRuntimeState::default().save();
            if let Ok(mut g) = snapshot.write() {
                g.phase = EnginePhase::Stopped;
                g.managed_pid = None;
                g.started_at_unix = None;
                g.busy_message = None;
                g.last_error = Some(msg.clone());
            }
            push_notify(notify_tx, waker_slot, "start-failed", "Basalt 启动失败", msg);
            return;
        }

        if let Ok(health) = client.health() {
            let status = client.status().ok();
            let phase = phase_from_health(&health);
            let done = matches!(
                phase,
                EnginePhase::RunningLoaded | EnginePhase::RunningUnloaded
            ) && health.http_status == 200;

            if let Ok(mut g) = snapshot.write() {
                g.health = Some(health.clone());
                if status.is_some() {
                    g.status = status;
                }
                g.phase = phase;
                if done {
                    g.busy_message = None;
                } else if let Some(pct) = health.percent {
                    g.busy_message = Some(format!("正在加载模型（{pct:.0}%）..."));
                } else {
                    g.busy_message = Some("引擎已响应，等待模型加载完成...".to_owned());
                }
            }
            wake_ui(waker_slot);

            if done {
                let model_name = if health.model.is_empty() {
                    "默认模型".to_owned()
                } else {
                    health.model.clone()
                };
                let body = if health.loaded {
                    format!("模型 {model_name} 已加载就绪（{api_base}）")
                } else {
                    format!("服务已启动，当前模型处于卸载状态（{api_base}）")
                };
                logs.push(LogLevel::Success, &body);
                push_notify(notify_tx, waker_slot, "start-ok", "Basalt 已启动", body);
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }

    let msg = format!("等待 Basalt 就绪超时（{} 秒），请查看控制台日志", timeout.as_secs());
    logs.push(LogLevel::Error, &msg);
    if let Ok(mut g) = snapshot.write() {
        g.busy_message = None;
        g.last_error = Some(msg.clone());
    }
    push_notify(notify_tx, waker_slot, "start-timeout", "Basalt 启动超时", msg);
}

#[allow(clippy::too_many_arguments)]
fn handle_stop(
    snapshot: &Arc<RwLock<ServiceSnapshot>>,
    app_cfg: &Arc<RwLock<AppConfig>>,
    logs: &Arc<LogStore>,
    child_handle: &Arc<Mutex<Option<Child>>>,
    hw: &mut HardwareMonitor,
    waker_slot: &Arc<Mutex<Option<Waker>>>,
    notify_tx: &Sender<NotifyEvent>,
    is_restart: bool,
) -> bool {
    let before = hw.sample(false);
    let cfg = app_cfg.read().map(|g| g.clone()).unwrap_or_default();
    let (_basalt_cfg, api_base_res, _api_key) = refresh_basalt_config_if_needed(&cfg, snapshot, false);

    let (managed_pid, api_base) = snapshot
        .read()
        .map(|g| (g.managed_pid, g.api_base.clone()))
        .unwrap_or((None, "http://127.0.0.1:8080".to_owned()));
    let effective_base = api_base_res.unwrap_or(api_base);

    let target_pid = managed_pid
        .filter(|&pid| is_process_alive(pid))
        .or_else(|| locate_external_pid(&effective_base));

    let Some(pid) = target_pid else {
        if let Ok(mut g) = snapshot.write() {
            g.managed_pid = None;
            g.external_running = false;
            g.started_at_unix = None;
            g.health = None;
            g.status = None;
            if is_restart {
                g.phase = EnginePhase::Starting;
                g.busy_message = Some("未发现旧进程，正在启动 Basalt 引擎...".to_owned());
            } else {
                g.phase = EnginePhase::Stopped;
                g.busy_message = None;
            }
        }
        PersistedRuntimeState::default().save();
        logs.push(LogLevel::Info, "未发现运行中的 Basalt 进程");
        wake_ui(waker_slot);
        return true;
    };

    if let Ok(mut g) = snapshot.write() {
        g.phase = EnginePhase::Stopping;
        g.busy_message = Some(if is_restart {
            format!("正在停止旧 Basalt 进程树（PID {pid}）以重启...")
        } else {
            format!("正在停止 Basalt 进程树（PID {pid}）...")
        });
        g.last_error = None;
    }
    wake_ui(waker_slot);

    if let Err(err) = stop_basalt_pid(pid, logs) {
        logs.push(LogLevel::Error, &err);
        set_error(snapshot, err.clone());
        push_notify(notify_tx, waker_slot, "stop-failed", "停止 Basalt 失败", err);
        return false;
    }

    if let Ok(mut ch) = child_handle.lock()
        && let Some(mut c) = ch.take()
    {
        let _ = c.try_wait();
    }
    PersistedRuntimeState::default().save();

    std::thread::sleep(Duration::from_millis(600));
    let after = hw.sample(false);
    let release_note = format_release_delta(&before, &after);

    if let Ok(mut g) = snapshot.write() {
        g.managed_pid = None;
        g.external_running = false;
        g.started_at_unix = None;
        g.health = None;
        g.status = None;
        g.hardware = after;
        if is_restart {
            g.phase = EnginePhase::Starting;
            g.busy_message = Some("旧进程已停止，正在重新启动 Basalt...".to_owned());
            g.last_release_note = None;
        } else {
            g.phase = EnginePhase::Stopped;
            g.busy_message = None;
            g.last_release_note = release_note.clone();
        }
    }
    wake_ui(waker_slot);

    let body = release_note
        .map(|n| format!("Basalt 已停止（{n}）"))
        .unwrap_or_else(|| "Basalt 进程已停止".to_owned());
    logs.push(LogLevel::Success, &body);
    if !is_restart {
        push_notify(notify_tx, waker_slot, "stop-ok", "Basalt 已停止", body);
    }
    true
}

fn handle_unload(
    snapshot: &Arc<RwLock<ServiceSnapshot>>,
    app_cfg: &Arc<RwLock<AppConfig>>,
    logs: &Arc<LogStore>,
    hw: &mut HardwareMonitor,
    waker_slot: &Arc<Mutex<Option<Waker>>>,
    notify_tx: &Sender<NotifyEvent>,
) {
    let before = hw.sample(false);
    let cfg = app_cfg.read().map(|g| g.clone()).unwrap_or_default();
    let (_basalt_cfg, api_base_res, api_key) = refresh_basalt_config_if_needed(&cfg, snapshot, false);
    let api_base = match api_base_res {
        Ok(u) => u,
        Err(err) => {
            set_error(snapshot, err);
            return;
        }
    };

    let is_remote = is_remote_api_base(&api_base);
    let before_status = snapshot.read().ok().and_then(|g| g.status.clone());
    if let Ok(mut g) = snapshot.write() {
        g.phase = EnginePhase::Unloading;
        g.busy_message = Some("正在卸载模型并释放显存/内存...".to_owned());
        g.last_error = None;
        g.last_release_note = None;
    }
    wake_ui(waker_slot);

    logs.push(LogLevel::Info, format!("请求卸载模型：POST {api_base}/v1/unload"));
    let client = BasaltClient::new(&api_base, &api_key);
    match client.unload(None) {
        Ok(st) => {
            std::thread::sleep(Duration::from_millis(600));
            let after = hw.sample(false);
            let health = client.health().ok();
            let fresh_st = client.status().ok().unwrap_or(st);
            let release_note = if is_remote {
                format_remote_release_delta(before_status.as_ref(), &fresh_st)
            } else {
                format_release_delta(&before, &after)
            };

            if let Ok(mut g) = snapshot.write() {
                g.status = Some(fresh_st);
                g.health = health;
                g.phase = EnginePhase::RunningUnloaded;
                g.hardware = after;
                g.busy_message = None;
                g.last_release_note = release_note.clone();
            }

            let body = release_note
                .map(|n| format!("模型已卸载，服务进程保持运行（{n}）"))
                .unwrap_or_else(|| "模型已卸载，服务进程保持运行".to_owned());
            logs.push(LogLevel::Success, &body);
            push_notify(notify_tx, waker_slot, "unload-ok", "模型卸载完成", body);
        }
        Err(err) => {
            logs.push(LogLevel::Error, &err);
            let health = client.health().ok();
            if let Ok(mut g) = snapshot.write() {
                g.phase = health
                    .as_ref()
                    .map(phase_from_health)
                    .unwrap_or(EnginePhase::Stopped);
                g.health = health;
                g.busy_message = None;
                g.last_error = Some(err.clone());
            }
            push_notify(notify_tx, waker_slot, "unload-failed", "卸载模型失败", err);
        }
    }
}

fn handle_load(
    snapshot: &Arc<RwLock<ServiceSnapshot>>,
    app_cfg: &Arc<RwLock<AppConfig>>,
    logs: &Arc<LogStore>,
    waker_slot: &Arc<Mutex<Option<Waker>>>,
    notify_tx: &Sender<NotifyEvent>,
) {
    let cfg = app_cfg.read().map(|g| g.clone()).unwrap_or_default();
    let (_basalt_cfg, api_base_res, api_key) = refresh_basalt_config_if_needed(&cfg, snapshot, false);
    let api_base = match api_base_res {
        Ok(u) => u,
        Err(err) => {
            set_error(snapshot, err);
            return;
        }
    };

    if let Ok(mut g) = snapshot.write() {
        g.phase = EnginePhase::Loading;
        g.busy_message = Some("正在重新加载模型权重...".to_owned());
        g.last_error = None;
        g.last_release_note = None;
    }
    wake_ui(waker_slot);

    logs.push(LogLevel::Info, format!("请求加载模型：POST {api_base}/v1/load"));

    // POST /v1/load 为同步阻塞接口，放到独立线程执行，同时这里每 500ms 轮询 /health 刷新进度。
    let base_clone = api_base.clone();
    let key_clone = api_key.clone();
    let (done_tx, done_rx) = mpsc::channel::<Result<EngineStatusResponse, String>>();
    std::thread::Builder::new()
        .name("basalt-load-req".to_owned())
        .spawn(move || {
            let client = BasaltClient::new(&base_clone, &key_clone);
            let _ = done_tx.send(client.load(None));
        })
        .ok();

    let client = BasaltClient::new(&api_base, &api_key);
    let result = loop {
        if let Ok(res) = done_rx.recv_timeout(Duration::from_millis(500)) {
            break res;
        }
        if let Ok(h) = client.health() {
            if let Ok(mut g) = snapshot.write() {
                if let Some(pct) = h.percent {
                    g.busy_message = Some(format!("正在加载模型权重（{pct:.0}%）..."));
                }
                g.health = Some(h);
            }
            wake_ui(waker_slot);
        }
    };

    match result {
        Ok(st) => {
            let health = client.health().ok();
            let model_name = if !st.model.is_empty() {
                st.model.clone()
            } else {
                "当前模型".to_owned()
            };
            if let Ok(mut g) = snapshot.write() {
                g.status = Some(st);
                g.health = health;
                g.phase = EnginePhase::RunningLoaded;
                g.busy_message = None;
            }
            let body = format!("模型 {model_name} 已重新加载就绪");
            logs.push(LogLevel::Success, &body);
            push_notify(notify_tx, waker_slot, "load-ok", "模型加载完成", body);
        }
        Err(err) => {
            logs.push(LogLevel::Error, &err);
            let health = client.health().ok();
            if let Ok(mut g) = snapshot.write() {
                g.phase = health
                    .as_ref()
                    .map(phase_from_health)
                    .unwrap_or(EnginePhase::Stopped);
                g.health = health;
                g.busy_message = None;
                g.last_error = Some(err.clone());
            }
            push_notify(notify_tx, waker_slot, "load-failed", "加载模型失败", err);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn poller_loop(
    snapshot: Arc<RwLock<ServiceSnapshot>>,
    remote_logs: Arc<RwLock<Vec<LogEntry>>>,
    remote_client: Arc<RwLock<Option<RemoteHelperClient>>>,
    app_cfg: Arc<RwLock<AppConfig>>,
    cmd_seq: Arc<AtomicU64>,
    fast_poll_until: Arc<Mutex<Option<Instant>>>,
    logs: Arc<LogStore>,
    child_handle: Arc<Mutex<Option<Child>>>,
    op_in_flight: Arc<AtomicBool>,
    window_open: Arc<AtomicBool>,
    waker_slot: Arc<Mutex<Option<Waker>>>,
) {
    let mut hw = HardwareMonitor::new();
    let mut last_phase = EnginePhase::Stopped;
    let mut last_cfg_err: Option<String> = None;

    loop {
        let cfg = app_cfg.read().map(|g| g.clone()).unwrap_or_default();
        let win_open = window_open.load(Ordering::Relaxed);

        // 远程助手 C/S 客户端模式：直接从远端 basalt-helper 服务端同步全量状态、硬件与日志。
        if cfg.connection_mode == ConnectionMode::RemoteHelper {
            let rc_opt = remote_client.read().ok().and_then(|g| g.clone());
            let poll_seq = cmd_seq.load(Ordering::SeqCst);
            let mut transitioning = false;
            match rc_opt {
                Some(rc) => match rc.fetch_snapshot() {
                    Ok(dto) => {
                        let mut next_snap = dto.into_service_snapshot();
                        next_snap.remote_conn = RemoteConnState::Connected;
                        let cur_phase = next_snap.phase;
                        transitioning = cur_phase.is_transitioning();
                        if poll_seq == cmd_seq.load(Ordering::SeqCst)
                            && let Ok(mut g) = snapshot.write()
                        {
                            *g = next_snap;
                        }
                        let need_logs = win_open
                            || remote_logs.read().map(|g| g.is_empty()).unwrap_or(true);
                        let mut logs_updated = false;
                        if need_logs
                            && let Ok(lines) = rc.fetch_logs()
                            && poll_seq == cmd_seq.load(Ordering::SeqCst)
                            && let Ok(mut lg) = remote_logs.write()
                        {
                            logs_updated = lg.len() != lines.len()
                                || lg.last().map(|e| e.seq) != lines.last().map(|e| e.seq);
                            *lg = lines;
                        }
                        let win_now = window_open.load(Ordering::Relaxed);
                        if cur_phase != last_phase || logs_updated || win_open || win_now {
                            last_phase = cur_phase;
                            wake_ui(&waker_slot);
                        }
                    }
                    Err(err) => {
                        if poll_seq == cmd_seq.load(Ordering::SeqCst)
                            && let Ok(mut g) = snapshot.write()
                        {
                            g.phase = EnginePhase::Stopped;
                            g.last_error = Some(err);
                            g.busy_message = None;
                            g.remote_conn = RemoteConnState::Disconnected;
                        }
                        wake_ui(&waker_slot);
                    }
                },
                None => {
                    if let Ok(mut g) = snapshot.write() {
                        g.phase = EnginePhase::Stopped;
                        g.last_error = Some("请在「设置」页填写远程助手服务地址与凭据".to_owned());
                        g.remote_conn = RemoteConnState::Disconnected;
                    }
                }
            }
            let fast_active = fast_poll_until
                .lock()
                .ok()
                .and_then(|g| *g)
                .is_some_and(|until| Instant::now() < until);
            let sleep_ms = if transitioning || fast_active {
                400
            } else if win_open {
                1500
            } else {
                3000
            };
            std::thread::sleep(Duration::from_millis(sleep_ms));
            continue;
        }

        let (basalt_cfg, api_base_res, api_key) =
            refresh_basalt_config_if_needed(&cfg, &snapshot, false);

        // 回收已退出的托管子进程句柄。
        if let Ok(mut ch) = child_handle.lock()
            && let Some(child) = ch.as_mut()
            && let Ok(Some(exit_status)) = child.try_wait()
        {
            if exit_status.code() == Some(-1073741515_i32) {
                logs.push(
                    LogLevel::Error,
                    "托管 Basalt 进程因缺少运行库 DLL 退出（0xC0000135），请检查 CUDA Toolkit 安装与 PATH",
                );
            } else {
                logs.push(
                    if exit_status.success() {
                        LogLevel::Info
                    } else {
                        LogLevel::Warn
                    },
                    format!("托管 Basalt 进程已退出（{exit_status}）"),
                );
            }
            *ch = None;
            PersistedRuntimeState::default().save();
            if let Ok(mut g) = snapshot.write() {
                g.managed_pid = None;
                g.started_at_unix = None;
            }
        }

        let hw_snap = hw.sample(win_open);
        let is_busy = op_in_flight.load(Ordering::SeqCst);

        if !is_busy {
            let (health_opt, status_opt, metrics_opt) = match &api_base_res {
                Ok(base) => {
                    let client = BasaltClient::new(base, &api_key);
                    match client.health() {
                        Ok(h) => {
                            let s = client.status().ok();
                            let m = if win_open {
                                client
                                    .metrics_raw()
                                    .ok()
                                    .map(|raw| parse_metrics_response(&raw, s.as_ref()))
                            } else {
                                None
                            };
                            (Some(h), s, m)
                        }
                        Err(_) => (None, None, None),
                    }
                }
                Err(_) => (None, None, None),
            };

            let is_remote = api_base_res
                .as_deref()
                .map(is_remote_api_base)
                .unwrap_or(false);

            if let Ok(mut g) = snapshot.write() {
                if win_open {
                    let (ram_pct, gpu_util, gpu_vram) = if is_remote {
                        let r_pct = status_opt
                            .as_ref()
                            .and_then(|s| s.ram.as_ref())
                            .and_then(|r| match (r.used_gib, r.total_gib) {
                                (Some(u), Some(t)) if t > 0.0 => Some((u * 100.0 / t) as f32),
                                _ => None,
                            })
                            .unwrap_or(0.0);
                        let g_util = status_opt
                            .as_ref()
                            .and_then(|s| s.gpu.as_ref())
                            .and_then(|gpu| gpu.util_pct)
                            .unwrap_or(0.0) as f32;
                        let g_vram = status_opt
                            .as_ref()
                            .and_then(|s| s.gpu.as_ref())
                            .and_then(|gpu| match (gpu.used_mib, gpu.total_mib) {
                                (Some(u), Some(t)) if t > 0.0 => Some((u * 100.0 / t) as f32),
                                _ => None,
                            })
                            .unwrap_or(0.0);
                        (r_pct, g_util, g_vram)
                    } else {
                        let g_util = hw_snap.primary_gpu().map(|g| g.util_pct as f32).unwrap_or(0.0);
                        let g_vram = hw_snap.primary_gpu().map(|g| g.vram_pct()).unwrap_or(0.0);
                        (hw_snap.ram_pct(), g_util, g_vram)
                    };
                    let disk_total = (hw_snap.disk_read_mbps + hw_snap.disk_write_mbps) as f32;
                    let net_total = (hw_snap.net_down_mbps + hw_snap.net_up_mbps) as f32;
                    let decode = metrics_opt
                        .as_ref()
                        .map(|m| m.decode_tps as f32)
                        .filter(|&v| v > 0.0);
                    g.history.push_sample(
                        hw_snap.cpu_usage_pct,
                        ram_pct,
                        disk_total,
                        net_total,
                        gpu_util,
                        gpu_vram,
                        decode,
                    );
                }

                g.hardware = hw_snap;
                // 校验已登记的托管 PID 是否仍然存活。
                if let Some(pid) = g.managed_pid
                    && !is_process_alive(pid)
                {
                    g.managed_pid = None;
                    g.started_at_unix = None;
                    PersistedRuntimeState::default().save();
                }

                match health_opt {
                    Some(h) => {
                        g.phase = phase_from_health(&h);
                        g.external_running = g.managed_pid.is_none();
                        g.health = Some(h);
                        g.status = status_opt;
                        if metrics_opt.is_some() {
                            g.metrics = metrics_opt;
                        }
                        g.remote_conn = RemoteConnState::Connected;
                    }
                    None => {
                        g.phase = EnginePhase::Stopped;
                        g.external_running = false;
                        g.health = None;
                        g.status = None;
                        g.metrics = None;
                        g.remote_conn = if cfg.connection_mode == ConnectionMode::Local {
                            RemoteConnState::Connected
                        } else {
                            RemoteConnState::Disconnected
                        };
                    }
                }
            }
        } else if let Ok(mut g) = snapshot.write() {
            g.hardware = hw_snap;
        }

        let current_phase = snapshot
            .read()
            .map(|g| g.phase)
            .unwrap_or(EnginePhase::Stopped);
        let cfg_err_changed = basalt_cfg.error != last_cfg_err;
        if current_phase != last_phase || cfg_err_changed || window_open.load(Ordering::Relaxed) {
            last_phase = current_phase;
            last_cfg_err = basalt_cfg.error.clone();
            wake_ui(&waker_slot);
        }

        // 窗口打开时每 1.5 秒刷新，纯托盘后台时降频至 3 秒以节省资源。
        let sleep_ms = if window_open.load(Ordering::Relaxed) || is_busy {
            1500
        } else {
            3000
        };
        std::thread::sleep(Duration::from_millis(sleep_ms));
    }
}

fn phase_from_health(h: &HealthResponse) -> EnginePhase {
    if h.status.eq_ignore_ascii_case("starting") {
        return EnginePhase::Starting;
    }
    if h.loading {
        return EnginePhase::Loading;
    }
    if h.loaded {
        EnginePhase::RunningLoaded
    } else {
        EnginePhase::RunningUnloaded
    }
}

fn format_release_delta(before: &HardwareSnapshot, after: &HardwareSnapshot) -> Option<String> {
    let mut parts = Vec::new();
    if let (Some(g0), Some(g1)) = (before.primary_gpu(), after.primary_gpu()) {
        let diff_mib = g0.vram_used_mib.saturating_sub(g1.vram_used_mib);
        if diff_mib >= 128 {
            parts.push(format!("显存释放 {:.2} GiB", diff_mib as f64 / 1024.0));
        }
    }
    let ram_diff = before.ram_used_bytes.saturating_sub(after.ram_used_bytes);
    if ram_diff >= 128 * 1024 * 1024 {
        parts.push(format!(
            "内存释放 {:.2} GiB",
            ram_diff as f64 / (1024.0 * 1024.0 * 1024.0)
        ));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("，"))
    }
}

fn format_remote_release_delta(
    before: Option<&EngineStatusResponse>,
    after: &EngineStatusResponse,
) -> Option<String> {
    let before = before?;
    let mut parts = Vec::new();
    if let (Some(g0), Some(g1)) = (&before.gpu, &after.gpu)
        && let (Some(u0), Some(u1)) = (g0.used_mib, g1.used_mib)
        && u0 - u1 >= 128.0
    {
        parts.push(format!("显存释放 {:.2} GiB", (u0 - u1) / 1024.0));
    }
    if let (Some(r0), Some(r1)) = (&before.ram, &after.ram)
        && let (Some(u0), Some(u1)) = (r0.used_gib, r1.used_gib)
        && u0 - u1 >= 0.12
    {
        parts.push(format!("内存释放 {:.2} GiB", u0 - u1));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("，"))
    }
}
