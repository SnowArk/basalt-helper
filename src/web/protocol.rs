//! 远程 C/S 客户端与内嵌 Web 服务端共用的 JSON 传输协议结构。

use std::collections::VecDeque;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::config::AppConfig;
use crate::config::basalt_config::{BasaltConfigSnapshot, BasaltConfigSummary, BasaltModelEntry};
use crate::engine::client::{EngineGpuInfo, EngineRamInfo, EngineStatusResponse, HealthResponse};
use crate::engine::log_store::{LogEntry, LogLevel};
use crate::engine::registry::{DownloadProgress, EngineInstall, UpdateCache};
use crate::engine::{EnginePhase, RemoteConnState, RemoteSyncRevs, ServiceSnapshot};
use crate::model::library::ModelRecord;
use crate::model::planner::{MemoryPlan, build_plan_for_config};
use crate::telemetry::hardware::{GpuTelemetry, HardwareSnapshot, TelemetryHistory};
use crate::telemetry::{EngineMetricsSnapshot, ExpertsMap};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RemoteGpuDto {
    pub name: String,
    pub vram_used_mib: u64,
    pub vram_total_mib: u64,
    pub util_pct: u32,
    pub temp_c: u32,
    pub power_w: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RemoteHardwareDto {
    pub cpu_usage_pct: f32,
    pub cpu_cores: usize,
    pub ram_used_bytes: u64,
    pub ram_total_bytes: u64,
    pub ram_available_bytes: u64,
    pub disk_read_mbps: f64,
    pub disk_write_mbps: f64,
    pub disk_used_gib: f64,
    pub disk_total_gib: f64,
    pub net_down_mbps: f64,
    pub net_up_mbps: f64,
    pub gpus: Vec<RemoteGpuDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RemoteHistoryDto {
    pub cpu_pct: Vec<f32>,
    pub ram_pct: Vec<f32>,
    pub disk_mbps: Vec<f32>,
    pub net_mbps: Vec<f32>,
    pub gpu_util_pct: Vec<f32>,
    pub gpu_vram_pct: Vec<f32>,
    pub decode_tps: Vec<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RemoteExpertsMapDto {
    pub tier: Vec<u8>,
    pub routed: Vec<u32>,
    pub total: usize,
    pub window_s: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RemoteMetricsDto {
    pub decode_tps: f64,
    pub prefill_tps: f64,
    pub running: u64,
    pub waiting: u64,
    pub requests_total: u64,
    pub gen_tokens_total: u64,
    pub draft_ok: u64,
    pub draft_total: u64,
    pub prefix_hit_pct: f64,
    pub expert_slots: Option<u64>,
    pub expert_total: Option<u64>,
    pub max_context: Option<u64>,
    pub ttft_s: Option<f64>,
    pub state: String,
    pub experts_map: RemoteExpertsMapDto,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RemoteSnapshotDto {
    pub phase: String,
    pub managed_pid: Option<u32>,
    pub external_running: bool,
    pub started_at_unix: Option<i64>,
    pub api_base: String,
    pub api_key: String,
    pub model_name: String,
    pub model_path: String,
    pub kv: String,
    pub engine_version: String,
    pub idle_unload: Option<u64>,
    pub loaded: bool,
    pub loading: bool,
    pub load_percent: Option<f64>,
    pub uptime_s: Option<u64>,
    pub context_native: Option<u64>,
    pub elastic_kv_ceiling: Option<u64>,
    pub running_requests: u64,
    pub queued_requests: u64,
    pub decode_tps: Option<f64>,
    pub prefill_tps: Option<f64>,
    pub draft_offered: Option<u64>,
    pub draft_accepted: Option<u64>,
    pub config_path: Option<String>,
    pub config_error: Option<String>,
    pub hardware: RemoteHardwareDto,
    pub history: RemoteHistoryDto,
    pub metrics: Option<RemoteMetricsDto>,
    pub busy_message: Option<String>,
    pub last_error: Option<String>,
    pub last_release_note: Option<String>,
    #[serde(default)]
    pub memory_plan: Option<MemoryPlan>,
    #[serde(default)]
    pub memory_plan_error: Option<String>,
    #[serde(default)]
    pub basalt_config_hash: u64,
    #[serde(default)]
    pub server_config_hash: u64,
    #[serde(default)]
    pub engines_rev: u64,
    #[serde(default)]
    pub engine_downloading: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteLogLineDto {
    pub seq: u64,
    pub time: String,
    pub level: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RemoteBasaltConfigDto {
    pub path: Option<String>,
    pub raw_text: String,
    pub locked: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteEngineInstallDto {
    pub dir: String,
    pub exe_path: String,
    pub name: String,
    pub version: String,
    pub size_mb: u64,
    pub valid: bool,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RemoteDownloadDto {
    pub running: bool,
    pub phase: String,
    pub version: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub speed_bps: f64,
    pub message: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RemoteEnginesDto {
    pub repo_dir: String,
    pub active_exe: String,
    pub mirror: String,
    pub include_prerelease: bool,
    pub engines: Vec<RemoteEngineInstallDto>,
    pub update_cache: UpdateCache,
    pub download: RemoteDownloadDto,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteModelRecordDto {
    pub path: String,
    pub name: String,
    pub exists: bool,
    pub valid: bool,
    pub version: Option<u32>,
    pub size_gib: f64,
    pub experts: u64,
    pub expert_format: String,
    pub layers: u64,
    pub error: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RemoteModelsDto {
    pub model_dirs: Vec<String>,
    pub active_model_path: String,
    pub models: Vec<RemoteModelRecordDto>,
}

pub fn phase_to_wire(p: EnginePhase) -> &'static str {
    match p {
        EnginePhase::Stopped => "stopped",
        EnginePhase::Starting => "starting",
        EnginePhase::RunningUnloaded => "unloaded",
        EnginePhase::Loading => "loading",
        EnginePhase::RunningLoaded => "loaded",
        EnginePhase::Unloading => "unloading",
        EnginePhase::Stopping => "stopping",
    }
}

pub fn phase_from_wire(s: &str) -> EnginePhase {
    match s {
        "starting" => EnginePhase::Starting,
        "unloaded" => EnginePhase::RunningUnloaded,
        "loading" => EnginePhase::Loading,
        "loaded" => EnginePhase::RunningLoaded,
        "unloading" => EnginePhase::Unloading,
        "stopping" => EnginePhase::Stopping,
        _ => EnginePhase::Stopped,
    }
}

impl RemoteSnapshotDto {
    pub fn from_server_state(
        snap: &ServiceSnapshot,
        cfg: Option<&AppConfig>,
        engines_rev: u64,
        engine_downloading: bool,
    ) -> Self {
        let cfg_model = snap
            .basalt_config
            .summary
            .as_ref()
            .and_then(|s| s.primary_model());
        let model_name = snap
            .status
            .as_ref()
            .map(|s| s.model.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                snap.health
                    .as_ref()
                    .map(|h| h.model.clone())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| cfg_model.map(|m| m.display_name()))
            .unwrap_or_default();

        let hardware = RemoteHardwareDto {
            cpu_usage_pct: snap.hardware.cpu_usage_pct,
            cpu_cores: snap.hardware.cpu_cores,
            ram_used_bytes: snap.hardware.ram_used_bytes,
            ram_total_bytes: snap.hardware.ram_total_bytes,
            ram_available_bytes: snap.hardware.ram_available_bytes,
            disk_read_mbps: snap.hardware.disk_read_mbps,
            disk_write_mbps: snap.hardware.disk_write_mbps,
            disk_used_gib: snap.hardware.disk_used_gib,
            disk_total_gib: snap.hardware.disk_total_gib,
            net_down_mbps: snap.hardware.net_down_mbps,
            net_up_mbps: snap.hardware.net_up_mbps,
            gpus: snap
                .hardware
                .gpus
                .iter()
                .map(|g| RemoteGpuDto {
                    name: g.name.clone(),
                    vram_used_mib: g.vram_used_mib,
                    vram_total_mib: g.vram_total_mib,
                    util_pct: g.util_pct,
                    temp_c: g.temp_c,
                    power_w: g.power_w,
                })
                .collect(),
        };

        let history = RemoteHistoryDto {
            cpu_pct: snap.history.cpu_pct.iter().copied().collect(),
            ram_pct: snap.history.ram_pct.iter().copied().collect(),
            disk_mbps: snap.history.disk_mbps.iter().copied().collect(),
            net_mbps: snap.history.net_mbps.iter().copied().collect(),
            gpu_util_pct: snap.history.gpu_util_pct.iter().copied().collect(),
            gpu_vram_pct: snap.history.gpu_vram_pct.iter().copied().collect(),
            decode_tps: snap.history.decode_tps.iter().copied().collect(),
        };

        let metrics = snap.metrics.as_ref().map(|m| RemoteMetricsDto {
            decode_tps: m.decode_tps,
            prefill_tps: m.prefill_tps,
            running: m.running,
            waiting: m.waiting,
            requests_total: m.requests_total,
            gen_tokens_total: m.gen_tokens_total,
            draft_ok: m.draft_ok,
            draft_total: m.draft_total,
            prefix_hit_pct: m.prefix_hit_pct,
            expert_slots: m.expert_slots,
            expert_total: m.expert_total,
            max_context: m.max_context,
            ttft_s: m.ttft_s,
            state: m.state.clone(),
            experts_map: RemoteExpertsMapDto {
                tier: m.experts_map.tier.clone(),
                routed: m.experts_map.routed.clone(),
                total: m.experts_map.total,
                window_s: m.experts_map.window_s,
            },
        });

        let (memory_plan, memory_plan_error) = if let Some(existing) = &snap.remote_plan {
            match existing {
                Ok(plan) => (Some(plan.clone()), None),
                Err(err) => (None, Some(err.clone())),
            }
        } else if let Some(summary) = snap.basalt_config.summary.as_ref() {
            let eng_vram = snap
                .status
                .as_ref()
                .and_then(|s| s.gpu.as_ref())
                .and_then(|g| g.used_mib)
                .unwrap_or(0.0) as u64;
            match build_plan_for_config(summary, &snap.hardware, snap.phase.is_running(), eng_vram) {
                Ok(plan) => (Some(plan), None),
                Err(err) => (None, Some(err)),
            }
        } else {
            (None, None)
        };

        Self {
            phase: phase_to_wire(snap.phase).to_owned(),
            managed_pid: snap.managed_pid,
            external_running: snap.external_running,
            started_at_unix: snap.started_at_unix,
            api_base: snap.api_base.clone(),
            api_key: snap.api_key.clone(),
            model_name,
            model_path: cfg_model.map(|m| m.model.clone()).unwrap_or_default(),
            kv: cfg_model.map(|m| m.kv.clone()).unwrap_or_default(),
            engine_version: snap
                .status
                .as_ref()
                .map(|s| s.engine_version.clone())
                .unwrap_or_default(),
            idle_unload: snap
                .basalt_config
                .summary
                .as_ref()
                .and_then(|s| s.idle_unload),
            loaded: snap.health.as_ref().map(|h| h.loaded).unwrap_or(false),
            loading: snap.health.as_ref().map(|h| h.loading).unwrap_or(false),
            load_percent: snap.health.as_ref().and_then(|h| h.percent),
            uptime_s: snap.status.as_ref().and_then(|s| s.uptime_s),
            context_native: snap
                .status
                .as_ref()
                .and_then(|s| s.context_native)
                .or_else(|| snap.health.as_ref().and_then(|h| h.max_context))
                .or_else(|| cfg_model.and_then(|m| m.max_context)),
            elastic_kv_ceiling: snap.status.as_ref().and_then(|s| s.elastic_kv_ceiling),
            running_requests: snap
                .status
                .as_ref()
                .map(|s| s.running_requests)
                .unwrap_or(0),
            queued_requests: snap
                .status
                .as_ref()
                .map(|s| s.queued_requests)
                .unwrap_or(0),
            decode_tps: snap.status.as_ref().and_then(|s| s.decode_tps),
            prefill_tps: snap.status.as_ref().and_then(|s| s.prefill_tps),
            draft_offered: snap.status.as_ref().and_then(|s| s.draft_offered),
            draft_accepted: snap.status.as_ref().and_then(|s| s.draft_accepted),
            config_path: snap
                .basalt_config
                .path
                .as_ref()
                .map(|p| p.display().to_string()),
            config_error: snap.basalt_config.error.clone(),
            hardware,
            history,
            metrics,
            busy_message: snap.busy_message.clone(),
            last_error: snap.last_error.clone(),
            last_release_note: snap.last_release_note.clone(),
            memory_plan,
            memory_plan_error,
            basalt_config_hash: config_snapshot_hash(&snap.basalt_config),
            server_config_hash: cfg.map(app_config_sync_hash).unwrap_or(0),
            engines_rev,
            engine_downloading,
        }
    }

    /// 在原生 C/S 客户端侧还原为统一的 ServiceSnapshot，让全部 7 个原生页面直接复用。
    pub fn into_service_snapshot(self) -> ServiceSnapshot {
        let phase = phase_from_wire(&self.phase);
        let hardware = HardwareSnapshot {
            cpu_usage_pct: self.hardware.cpu_usage_pct,
            cpu_cores: self.hardware.cpu_cores,
            ram_used_bytes: self.hardware.ram_used_bytes,
            ram_total_bytes: self.hardware.ram_total_bytes,
            ram_available_bytes: self.hardware.ram_available_bytes,
            disk_read_mbps: self.hardware.disk_read_mbps,
            disk_write_mbps: self.hardware.disk_write_mbps,
            disk_used_gib: self.hardware.disk_used_gib,
            disk_total_gib: self.hardware.disk_total_gib,
            net_down_mbps: self.hardware.net_down_mbps,
            net_up_mbps: self.hardware.net_up_mbps,
            gpus: self
                .hardware
                .gpus
                .into_iter()
                .map(|g| GpuTelemetry {
                    name: g.name,
                    vram_used_mib: g.vram_used_mib,
                    vram_total_mib: g.vram_total_mib,
                    util_pct: g.util_pct,
                    temp_c: g.temp_c,
                    power_w: g.power_w,
                })
                .collect(),
        };

        let gpu_info = hardware.primary_gpu().map(|g| EngineGpuInfo {
            name: g.name.clone(),
            used_mib: Some(g.vram_used_mib as f64),
            total_mib: Some(g.vram_total_mib as f64),
            util_pct: Some(g.util_pct as f64),
            temp_c: Some(g.temp_c as f64),
            power_w: Some(g.power_w as f64),
        });
        let ram_info = (hardware.ram_total_bytes > 0).then(|| EngineRamInfo {
            used_gib: Some(hardware.ram_used_gib()),
            total_gib: Some(hardware.ram_total_gib()),
        });

        let health = if phase.is_running() {
            Some(HealthResponse {
                http_status: 200,
                status: "ok".to_owned(),
                loaded: self.loaded,
                loading: self.loading,
                percent: self.load_percent,
                model: self.model_name.clone(),
                max_context: self.context_native,
                api_key_required: !self.api_key.is_empty(),
            })
        } else {
            None
        };

        let status = Some(EngineStatusResponse {
            model: self.model_name.clone(),
            engine_version: self.engine_version.clone(),
            loaded: self.loaded,
            loading: self.loading,
            load_percent: self.load_percent,
            load_kind: String::new(),
            asleep: false,
            uptime_s: self.uptime_s,
            context_native: self.context_native,
            elastic_kv_ceiling: self.elastic_kv_ceiling,
            running_requests: self.running_requests,
            queued_requests: self.queued_requests,
            decode_tps: self.decode_tps,
            prefill_tps: self.prefill_tps,
            draft_offered: self.draft_offered,
            draft_accepted: self.draft_accepted,
            gpu: gpu_info,
            ram: ram_info,
        });

        let history = TelemetryHistory {
            cpu_pct: VecDeque::from(self.history.cpu_pct),
            ram_pct: VecDeque::from(self.history.ram_pct),
            disk_mbps: VecDeque::from(self.history.disk_mbps),
            net_mbps: VecDeque::from(self.history.net_mbps),
            gpu_util_pct: VecDeque::from(self.history.gpu_util_pct),
            gpu_vram_pct: VecDeque::from(self.history.gpu_vram_pct),
            decode_tps: VecDeque::from(self.history.decode_tps),
        };

        let metrics = self.metrics.map(|m| EngineMetricsSnapshot {
            decode_tps: m.decode_tps,
            prefill_tps: m.prefill_tps,
            running: m.running,
            waiting: m.waiting,
            requests_total: m.requests_total,
            gen_tokens_total: m.gen_tokens_total,
            draft_ok: m.draft_ok,
            draft_total: m.draft_total,
            prefix_hit_pct: m.prefix_hit_pct,
            expert_slots: m.expert_slots,
            expert_total: m.expert_total,
            max_context: m.max_context,
            ttft_s: m.ttft_s,
            state: m.state,
            experts_map: ExpertsMap {
                tier: m.experts_map.tier,
                routed: m.experts_map.routed,
                total: m.experts_map.total,
                window_s: m.experts_map.window_s,
            },
        });

        let summary = if self.config_error.is_none() {
            Some(BasaltConfigSummary {
                version: Some(2),
                server_host: "127.0.0.1".to_owned(),
                server_port: 8080,
                server_api_key: self.api_key.clone(),
                server_api_key_file: String::new(),
                idle_unload: self.idle_unload,
                vram_reserve_mib: None,
                ram_reserve_mib: None,
                kv_resident: None,
                expert_cache: "auto".to_owned(),
                models: vec![BasaltModelEntry {
                    model: self.model_path,
                    alias: self.model_name,
                    kv: self.kv,
                    max_context: self.context_native,
                    max_running: None,
                    gpu: String::new(),
                }],
            })
        } else {
            None
        };

        let remote_plan = if let Some(plan) = self.memory_plan {
            Some(Ok(plan))
        } else {
            self.memory_plan_error.map(Err)
        };

        ServiceSnapshot {
            phase,
            managed_pid: self.managed_pid,
            external_running: self.external_running,
            started_at_unix: self.started_at_unix,
            api_base: self.api_base,
            api_base_error: None,
            api_key: self.api_key,
            basalt_config: BasaltConfigSnapshot {
                path: self.config_path.map(PathBuf::from),
                stamp: None,
                raw_text: String::new(),
                summary,
                parse_error: None,
                error: self.config_error,
            },
            health,
            status,
            metrics,
            hardware,
            history,
            busy_message: self.busy_message,
            last_error: self.last_error,
            last_release_note: self.last_release_note,
            remote_plan,
            remote_conn: RemoteConnState::Connected,
            sync_revs: RemoteSyncRevs {
                basalt_config_hash: self.basalt_config_hash,
                server_config_hash: self.server_config_hash,
                engines_rev: self.engines_rev,
                engine_downloading: self.engine_downloading,
            },
        }
    }
}

fn fnv1a_update(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    }
    *hash ^= 0xff;
    *hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
}

fn config_snapshot_hash(cfg: &BasaltConfigSnapshot) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    if let Some(p) = &cfg.path {
        fnv1a_update(&mut h, p.to_string_lossy().as_bytes());
    }
    fnv1a_update(&mut h, cfg.raw_text.as_bytes());
    if let Some(err) = &cfg.error {
        fnv1a_update(&mut h, err.as_bytes());
    }
    h
}

fn app_config_sync_hash(cfg: &AppConfig) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for s in [
        cfg.basalt_exe.as_str(),
        cfg.work_dir.as_str(),
        cfg.config_path.as_str(),
        cfg.engine_repo_dir.as_str(),
        cfg.engine_mirror.as_str(),
        cfg.cuda_dir.as_str(),
        cfg.ffmpeg_dir.as_str(),
        cfg.uv_path.as_str(),
    ] {
        fnv1a_update(&mut h, s.as_bytes());
    }
    fnv1a_update(&mut h, &[u8::from(cfg.engine_include_prerelease)]);
    for d in &cfg.model_dirs {
        fnv1a_update(&mut h, d.as_bytes());
    }
    h
}

impl From<&LogEntry> for RemoteLogLineDto {
    fn from(e: &LogEntry) -> Self {
        let level = match e.level {
            LogLevel::Info => "info",
            LogLevel::Success => "success",
            LogLevel::Warn => "warn",
            LogLevel::Error => "error",
            LogLevel::Engine => "engine",
        };
        Self {
            seq: e.seq,
            time: e.time.clone(),
            level: level.to_owned(),
            text: e.text.clone(),
        }
    }
}

impl From<RemoteLogLineDto> for LogEntry {
    fn from(d: RemoteLogLineDto) -> Self {
        let level = match d.level.as_str() {
            "info" => LogLevel::Info,
            "success" => LogLevel::Success,
            "warn" => LogLevel::Warn,
            "error" => LogLevel::Error,
            _ => LogLevel::Engine,
        };
        Self {
            seq: d.seq,
            time: d.time,
            level,
            text: d.text,
        }
    }
}

impl From<&EngineInstall> for RemoteEngineInstallDto {
    fn from(e: &EngineInstall) -> Self {
        Self {
            dir: e.dir.display().to_string(),
            exe_path: e.exe_path.display().to_string(),
            name: e.name.clone(),
            version: e.version.clone(),
            size_mb: e.size_mb,
            valid: e.valid,
            error: e.error.clone(),
        }
    }
}

impl From<RemoteEngineInstallDto> for EngineInstall {
    fn from(d: RemoteEngineInstallDto) -> Self {
        Self {
            dir: PathBuf::from(d.dir),
            exe_path: PathBuf::from(d.exe_path),
            name: d.name,
            version: d.version,
            size_mb: d.size_mb,
            valid: d.valid,
            error: d.error,
        }
    }
}

impl From<&DownloadProgress> for RemoteDownloadDto {
    fn from(d: &DownloadProgress) -> Self {
        Self {
            running: d.running,
            phase: d.phase.clone(),
            version: d.version.clone(),
            done_bytes: d.done_bytes,
            total_bytes: d.total_bytes,
            speed_bps: d.speed_bps,
            message: d.message.clone(),
            error: d.error.clone(),
        }
    }
}

impl From<&ModelRecord> for RemoteModelRecordDto {
    fn from(m: &ModelRecord) -> Self {
        Self {
            path: m.path.display().to_string(),
            name: m.name.clone(),
            exists: m.exists,
            valid: m.valid,
            version: m.version,
            size_gib: m.size_gib,
            experts: m.experts,
            expert_format: m.expert_format.clone(),
            layers: m.layers,
            error: m.error.clone(),
            source: m.source.clone(),
        }
    }
}

impl From<RemoteModelRecordDto> for ModelRecord {
    fn from(d: RemoteModelRecordDto) -> Self {
        Self {
            path: PathBuf::from(d.path),
            name: d.name,
            exists: d.exists,
            valid: d.valid,
            version: d.version,
            size_gib: d.size_gib,
            experts: d.experts,
            expert_format: d.expert_format,
            layers: d.layers,
            error: d.error,
            source: d.source,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_sync_revs_detect_config_changes() {
        let mut snap = ServiceSnapshot::default();
        let mut cfg = AppConfig::default();

        let dto1 = RemoteSnapshotDto::from_server_state(&snap, Some(&cfg), 1, false);
        cfg.cuda_dir = "E:\\cuda13".to_owned();
        let dto2 = RemoteSnapshotDto::from_server_state(&snap, Some(&cfg), 2, true);
        assert_ne!(dto1.server_config_hash, dto2.server_config_hash);
        assert_eq!(dto2.engines_rev, 2);
        assert!(dto2.engine_downloading);

        snap.basalt_config.raw_text = "{\"version\":2}".to_owned();
        let dto3 = RemoteSnapshotDto::from_server_state(&snap, Some(&cfg), 2, false);
        assert_ne!(dto2.basalt_config_hash, dto3.basalt_config_hash);
        let cfg_hash = dto3.basalt_config_hash;

        let restored = dto3.into_service_snapshot();
        assert_eq!(restored.sync_revs.server_config_hash, dto2.server_config_hash);
        assert_eq!(restored.sync_revs.basalt_config_hash, cfg_hash);
        assert_eq!(restored.sync_revs.engines_rev, 2);
        assert!(!restored.sync_revs.engine_downloading);
    }
}
