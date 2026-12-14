//! 显存 / 内存 / 硬盘三层占用预估（按当前原生 basalt_config.json 与实时硬件余量计算）。

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::basalt_config::BasaltConfigSummary;
use crate::model::packinfo::{PackInfo, estimate_kv_gib, load_pack_info};
use crate::telemetry::HardwareSnapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlanLevel {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TierPart {
    pub label: String,
    pub gib: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TierPlan {
    pub label: String,
    pub used_gib: f64,
    pub total_gib: f64,
    pub parts: Vec<TierPart>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct MemoryPlan {
    pub model_name: String,
    pub model_size_gib: f64,
    pub expert_count: u64,
    pub experts_gpu: u64,
    pub experts_ram: u64,
    pub experts_disk: u64,
    pub ctx: u64,
    pub kv_type: String,
    pub gpu_tier: TierPlan,
    pub ram_tier: TierPlan,
    pub disk_tier: TierPlan,
    pub level: PlanLevel,
    pub title: String,
    pub message: String,
    pub tips: Vec<String>,
}

pub fn build_plan_for_config(
    cfg: &BasaltConfigSummary,
    hw: &HardwareSnapshot,
    engine_running: bool,
    engine_vram_mib: u64,
) -> Result<MemoryPlan, String> {
    let model = cfg
        .primary_model()
        .ok_or_else(|| "原生配置中未配置模型条目".to_owned())?;
    if model.model.trim().is_empty() {
        return Err("原生配置中未填写模型文件路径".to_owned());
    }
    let path = Path::new(model.model.trim());
    let pack = load_pack_info(path)?;
    Ok(compute_plan(&pack, cfg, hw, engine_running, engine_vram_mib))
}

pub fn compute_plan(
    pack: &PackInfo,
    cfg: &BasaltConfigSummary,
    hw: &HardwareSnapshot,
    engine_running: bool,
    engine_vram_mib: u64,
) -> MemoryPlan {
    let model_cfg = cfg.primary_model();
    let ctx = model_cfg.and_then(|m| m.max_context).unwrap_or(8192).max(1);
    let kv_type = model_cfg
        .map(|m| m.kv.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("int8")
        .to_owned();
    let vram_reserve_mib = cfg.vram_reserve_mib.unwrap_or(700) as f64;
    let ram_reserve_mib = cfg.ram_reserve_mib.unwrap_or(2048) as f64;
    let kv_resident = cfg.kv_resident.unwrap_or(0);

    let n_experts = pack.arch.experts.max(1);
    let per_expert_gib = pack.experts_gib / n_experts as f64;
    let fixed_gib = pack.fixed_gib;

    let kv_total = estimate_kv_gib(&pack.arch, ctx, &kv_type);
    let resident_cells = if kv_resident > 0 {
        kv_resident.min(ctx)
    } else {
        0
    };
    let kv_vram = if resident_cells > 0 {
        estimate_kv_gib(&pack.arch, resident_cells, &kv_type)
    } else {
        kv_total
    };
    let kv_ram = (kv_total - kv_vram).max(0.0);

    let (vram_total_mib, vram_used_mib) = hw
        .primary_gpu()
        .map(|g| (g.vram_total_mib as f64, g.vram_used_mib as f64))
        .unwrap_or((0.0, 0.0));

    let vram_other_mib = if engine_running && engine_vram_mib == 0 {
        700.0
    } else {
        (vram_used_mib - engine_vram_mib as f64).max(700.0)
    };
    // 引擎需要为 CUDA 计算图和临时缓冲预留约 1.5 GiB 显存。
    let graph_mib = 1536.0;
    let vram_total_gib = vram_total_mib / 1024.0;
    let vram_free_budget =
        (vram_total_gib - vram_other_mib / 1024.0 - vram_reserve_mib / 1024.0 - graph_mib / 1024.0)
            .max(0.0);

    let ram_total_gib = hw.ram_total_gib();
    let ram_avail_gib = hw.ram_available_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let ram_budget = (ram_avail_gib - ram_reserve_mib / 1024.0 - 1.0 - kv_ram).max(0.0);

    let room_for_experts = vram_free_budget - fixed_gib - kv_vram;
    let mut experts_gpu = if room_for_experts <= 0.0 || per_expert_gib <= 0.0 {
        0
    } else {
        ((room_for_experts / per_expert_gib).floor() as u64).min(n_experts)
    };

    let requested_cache = cfg.expert_cache.trim().parse::<u64>().ok();
    if let Some(cap) = requested_cache {
        experts_gpu = experts_gpu.min(cap);
    }

    let remaining = n_experts.saturating_sub(experts_gpu);
    let experts_ram = if per_expert_gib > 0.0 {
        ((ram_budget / per_expert_gib).floor() as u64).min(remaining)
    } else {
        remaining
    };
    let experts_disk = n_experts
        .saturating_sub(experts_gpu)
        .saturating_sub(experts_ram);

    let gpu_used = fixed_gib + experts_gpu as f64 * per_expert_gib + kv_vram;
    let ram_used = experts_ram as f64 * per_expert_gib + kv_ram + ram_reserve_mib / 1024.0;
    let disk_used = experts_disk as f64 * per_expert_gib + pack.ple_gib;

    let mut tips = Vec::new();
    if engine_running {
        tips.push("引擎当前正在运行，以上为按现行配置重新加载时的估算值".to_owned());
    }

    let (level, title, message) = if vram_total_mib <= 0.0 {
        (
            PlanLevel::Warn,
            "未检测到 NVIDIA 显存容量".to_owned(),
            "未能通过 NVML 获取显卡显存大小，仅展示模型体积与系统内存估算".to_owned(),
        )
    } else if experts_gpu == 0 && fixed_gib + kv_vram > vram_free_budget {
        tips.push("降低 max-context 或将 KV 精度改为 int8 / nvfp4".to_owned());
        tips.push("关闭占用显存的程序后重试".to_owned());
        (
            PlanLevel::Fail,
            "显存不足以容纳固定权重与 KV".to_owned(),
            format!(
                "需要 {:.2} GiB（固定权重 {:.2} + KV {:.2}），可用显存预算仅 {:.2} GiB",
                fixed_gib + kv_vram,
                fixed_gib,
                kv_vram,
                vram_free_budget
            ),
        )
    } else if experts_disk > 0 {
        tips.push(format!(
            "可调小 ram-reserve-mib（当前 {:.0} MiB）或关闭占用内存的程序",
            ram_reserve_mib
        ));
        tips.push(format!(
            "适当减小上下文（当前 {ctx}）可腾出显存放更多专家"
        ));
        (
            PlanLevel::Warn,
            format!("{experts_disk} 个专家需留在硬盘按需读取"),
            format!(
                "显存放 {experts_gpu} 个、内存放 {experts_ram} 个，其余 {experts_disk} 个（约 {:.2} GiB）需读盘",
                experts_disk as f64 * per_expert_gib
            ),
        )
    } else {
        (
            PlanLevel::Ok,
            "全部专家均可驻留显存与内存".to_owned(),
            format!("显存 {experts_gpu} 个、内存 {experts_ram} 个，推理时无需从硬盘读取专家权重"),
        )
    };

    if let Some(cap) = requested_cache
        && cap > experts_gpu
    {
        tips.push(format!(
            "配置的 expert-cache={cap} 超出显存可容纳上限 {experts_gpu} 个，按 {experts_gpu} 个估算"
        ));
    }

    let kv_label = if resident_cells > 0 {
        format!("KV（{kv_type} · 驻留 {resident_cells} / {ctx}）")
    } else {
        format!("KV（{kv_type} · {ctx} ctx）")
    };

    let gpu_tier = TierPlan {
        label: "显卡显存".to_owned(),
        used_gib: gpu_used,
        total_gib: vram_total_gib,
        parts: vec![
            TierPart {
                label: "固定权重".to_owned(),
                gib: fixed_gib,
            },
            TierPart {
                label: format!("专家缓存（{experts_gpu} 个）"),
                gib: experts_gpu as f64 * per_expert_gib,
            },
            TierPart {
                label: kv_label,
                gib: kv_vram,
            },
            TierPart {
                label: "其它程序与计算图".to_owned(),
                gib: (vram_other_mib + graph_mib) / 1024.0,
            },
        ],
    };

    let ram_tier = TierPlan {
        label: "系统内存".to_owned(),
        used_gib: ram_used,
        total_gib: ram_total_gib,
        parts: vec![
            TierPart {
                label: format!("常驻专家（{experts_ram} 个）"),
                gib: experts_ram as f64 * per_expert_gib,
            },
            TierPart {
                label: "KV 内存部分".to_owned(),
                gib: kv_ram,
            },
            TierPart {
                label: "系统预留".to_owned(),
                gib: ram_reserve_mib / 1024.0,
            },
        ],
    };

    let disk_tier = TierPlan {
        label: "硬盘按需读".to_owned(),
        used_gib: disk_used,
        total_gib: pack.size_gib,
        parts: vec![
            TierPart {
                label: format!("留在文件的专家（{experts_disk} 个）"),
                gib: experts_disk as f64 * per_expert_gib,
            },
            TierPart {
                label: "PLE / GGUF 流式段".to_owned(),
                gib: pack.ple_gib,
            },
        ],
    };

    MemoryPlan {
        model_name: pack.name.clone(),
        model_size_gib: pack.size_gib,
        expert_count: n_experts,
        experts_gpu,
        experts_ram,
        experts_disk,
        ctx,
        kv_type,
        gpu_tier,
        ram_tier,
        disk_tier,
        level,
        title,
        message,
        tips,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::basalt_config::BasaltModelEntry;
    use crate::model::packinfo::tests::write_synthetic_basalt;
    use crate::telemetry::hardware::GpuTelemetry;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn plans_35b_model_on_16gb_gpu_and_48gb_ram() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("test_plan_{nanos}.basalt"));
        write_synthetic_basalt(&path);
        let pack = load_pack_info(&path).unwrap();

        let cfg = BasaltConfigSummary {
            version: Some(2),
            server_host: "127.0.0.1".to_owned(),
            server_port: 8080,
            server_api_key: String::new(),
            server_api_key_file: String::new(),
            idle_unload: Some(600),
            vram_reserve_mib: Some(700),
            ram_reserve_mib: Some(2048),
            kv_resident: None,
            expert_cache: "auto".to_owned(),
            models: vec![BasaltModelEntry {
                model: path.to_string_lossy().into_owned(),
                alias: "qwen4-35b".to_owned(),
                kv: "int8".to_owned(),
                max_context: Some(32768),
                max_running: Some(1),
                gpu: "0".to_owned(),
            }],
        };

        let hw = HardwareSnapshot {
            ram_used_bytes: 12 * 1024 * 1024 * 1024,
            ram_total_bytes: 48 * 1024 * 1024 * 1024,
            ram_available_bytes: 36 * 1024 * 1024 * 1024,
            gpus: vec![GpuTelemetry {
                name: "RTX 5070 Ti".to_owned(),
                vram_used_mib: 900,
                vram_total_mib: 16384,
                util_pct: 5,
                temp_c: 40,
                power_w: 22.0,
            }],
            ..HardwareSnapshot::default()
        };

        let plan = compute_plan(&pack, &cfg, &hw, false, 0);
        assert_eq!(plan.level, PlanLevel::Ok);
        assert_eq!(plan.experts_disk, 0);
        assert!(plan.experts_gpu > 100);
        assert_eq!(plan.experts_gpu + plan.experts_ram, 256);

        let _ = std::fs::remove_file(&path);
    }
}
