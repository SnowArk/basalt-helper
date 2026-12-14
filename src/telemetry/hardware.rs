use std::collections::VecDeque;
use std::time::Instant;

use nvml_wrapper::Nvml;
use sysinfo::{
    CpuRefreshKind, Disks, MemoryRefreshKind, Networks, ProcessRefreshKind, ProcessesToUpdate,
    RefreshKind, System,
};

const MAX_HISTORY_POINTS: usize = 90;

#[derive(Debug, Clone, Default)]
pub struct GpuTelemetry {
    pub name: String,
    pub vram_used_mib: u64,
    pub vram_total_mib: u64,
    pub util_pct: u32,
    pub temp_c: u32,
    pub power_w: f32,
}

impl GpuTelemetry {
    pub fn vram_pct(&self) -> f32 {
        if self.vram_total_mib > 0 {
            (self.vram_used_mib as f32 * 100.0 / self.vram_total_mib as f32).clamp(0.0, 100.0)
        } else {
            0.0
        }
    }
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct HardwareSnapshot {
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
    pub gpus: Vec<GpuTelemetry>,
}

impl HardwareSnapshot {
    pub fn ram_used_gib(&self) -> f64 {
        self.ram_used_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
    }

    pub fn ram_total_gib(&self) -> f64 {
        self.ram_total_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
    }

    pub fn ram_pct(&self) -> f32 {
        if self.ram_total_bytes > 0 {
            (self.ram_used_bytes as f32 * 100.0 / self.ram_total_bytes as f32).clamp(0.0, 100.0)
        } else {
            0.0
        }
    }

    pub fn primary_gpu(&self) -> Option<&GpuTelemetry> {
        self.gpus.first()
    }
}

#[derive(Debug, Clone, Default)]
pub struct TelemetryHistory {
    pub cpu_pct: VecDeque<f32>,
    pub ram_pct: VecDeque<f32>,
    pub disk_mbps: VecDeque<f32>,
    pub net_mbps: VecDeque<f32>,
    pub gpu_util_pct: VecDeque<f32>,
    pub gpu_vram_pct: VecDeque<f32>,
    pub decode_tps: VecDeque<f32>,
}

impl TelemetryHistory {
    pub fn push_sample(
        &mut self,
        cpu_pct: f32,
        ram_pct: f32,
        disk_mbps: f32,
        net_mbps: f32,
        gpu_util_pct: f32,
        gpu_vram_pct: f32,
        decode_tps: Option<f32>,
    ) {
        push_ring(&mut self.cpu_pct, cpu_pct.clamp(0.0, 100.0));
        push_ring(&mut self.ram_pct, ram_pct.clamp(0.0, 100.0));
        push_ring(&mut self.disk_mbps, disk_mbps.max(0.0));
        push_ring(&mut self.net_mbps, net_mbps.max(0.0));
        push_ring(&mut self.gpu_util_pct, gpu_util_pct.clamp(0.0, 100.0));
        push_ring(&mut self.gpu_vram_pct, gpu_vram_pct.clamp(0.0, 100.0));
        if let Some(tps) = decode_tps {
            push_ring(&mut self.decode_tps, tps.max(0.0));
        }
    }
}

fn push_ring(q: &mut VecDeque<f32>, val: f32) {
    if q.len() >= MAX_HISTORY_POINTS {
        q.pop_front();
    }
    q.push_back(val);
}

pub struct HardwareMonitor {
    sys: System,
    disks: Disks,
    networks: Networks,
    nvml: Option<Nvml>,
    last_sample_at: Option<Instant>,
}

impl HardwareMonitor {
    pub fn new() -> Self {
        let sys = System::new_with_specifics(
            RefreshKind::nothing()
                .with_memory(MemoryRefreshKind::everything())
                .with_cpu(CpuRefreshKind::nothing().with_cpu_usage()),
        );
        let disks = Disks::new_with_refreshed_list();
        let networks = Networks::new_with_refreshed_list();
        // 动态加载 nvml.dll；无 NVIDIA 驱动时静默跳过，不报错。
        let nvml = Nvml::init().ok();
        Self {
            sys,
            disks,
            networks,
            nvml,
            last_sample_at: None,
        }
    }

    pub fn sample(&mut self, detailed: bool) -> HardwareSnapshot {
        let now = Instant::now();
        let dt = self
            .last_sample_at
            .map(|t| now.duration_since(t).as_secs_f64())
            .unwrap_or(1.5)
            .max(0.2);
        self.last_sample_at = Some(now);

        self.sys.refresh_memory();
        let total = self.sys.total_memory();
        let available = self.sys.available_memory();
        let used = total.saturating_sub(available);

        let mut cpu_usage_pct = 0.0f32;
        let mut cpu_cores = self.sys.cpus().len();
        let mut disk_read_mbps = 0.0f64;
        let mut disk_write_mbps = 0.0f64;
        let mut disk_used_gib = 0.0f64;
        let mut disk_total_gib = 0.0f64;
        let mut net_down_mbps = 0.0f64;
        let mut net_up_mbps = 0.0f64;

        if detailed {
            self.sys.refresh_cpu_usage();
            cpu_usage_pct = self.sys.global_cpu_usage();
            cpu_cores = self.sys.cpus().len();

            // 磁盘空间与进程级磁盘吞吐汇总
            self.disks.refresh(false);
            let mut d_total = 0u64;
            let mut d_avail = 0u64;
            for d in self.disks.list() {
                d_total = d_total.saturating_add(d.total_space());
                d_avail = d_avail.saturating_add(d.available_space());
            }
            disk_total_gib = d_total as f64 / (1024.0 * 1024.0 * 1024.0);
            disk_used_gib = d_total.saturating_sub(d_avail) as f64 / (1024.0 * 1024.0 * 1024.0);

            self.sys.refresh_processes_specifics(
                ProcessesToUpdate::All,
                false,
                ProcessRefreshKind::nothing().with_disk_usage(),
            );
            let mut read_b = 0u64;
            let mut write_b = 0u64;
            for proc_item in self.sys.processes().values() {
                let io = proc_item.disk_usage();
                read_b = read_b.saturating_add(io.read_bytes);
                write_b = write_b.saturating_add(io.written_bytes);
            }
            disk_read_mbps = read_b as f64 / dt / (1024.0 * 1024.0);
            disk_write_mbps = write_b as f64 / dt / (1024.0 * 1024.0);

            // 网络接口吞吐汇总
            self.networks.refresh(false);
            let mut rx_b = 0u64;
            let mut tx_b = 0u64;
            for (_name, net) in self.networks.list() {
                rx_b = rx_b.saturating_add(net.received());
                tx_b = tx_b.saturating_add(net.transmitted());
            }
            net_down_mbps = rx_b as f64 / dt / (1024.0 * 1024.0);
            net_up_mbps = tx_b as f64 / dt / (1024.0 * 1024.0);
        }

        let mut gpus = Vec::new();
        if let Some(nvml) = &self.nvml
            && let Ok(count) = nvml.device_count()
        {
            for idx in 0..count {
                if let Ok(dev) = nvml.device_by_index(idx) {
                    let name = dev.name().unwrap_or_else(|_| format!("GPU {idx}"));
                    let (used_mib, total_mib) = dev
                        .memory_info()
                        .map(|m| (m.used / (1024 * 1024), m.total / (1024 * 1024)))
                        .unwrap_or((0, 0));
                    let util_pct = dev.utilization_rates().map(|u| u.gpu).unwrap_or(0);
                    let temp_c = dev
                        .temperature(nvml_wrapper::enum_wrappers::device::TemperatureSensor::Gpu)
                        .unwrap_or(0);
                    let power_w = dev.power_usage().map(|mw| mw as f32 / 1000.0).unwrap_or(0.0);
                    gpus.push(GpuTelemetry {
                        name,
                        vram_used_mib: used_mib,
                        vram_total_mib: total_mib,
                        util_pct,
                        temp_c,
                        power_w,
                    });
                }
            }
        }

        HardwareSnapshot {
            cpu_usage_pct,
            cpu_cores,
            ram_used_bytes: used,
            ram_total_bytes: total,
            ram_available_bytes: available,
            disk_read_mbps,
            disk_write_mbps,
            disk_used_gib,
            disk_total_gib,
            net_down_mbps,
            net_up_mbps,
            gpus,
        }
    }
}
