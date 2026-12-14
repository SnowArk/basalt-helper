//! 读取 .basalt 打包文件头（BASALTMF）、section 表与 meta 架构参数。

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::Value;

pub const MAGIC: &[u8; 8] = b"BASALTMF";
pub const SUPPORTED_VERSION: u32 = 2;
const HEADER_SIZE: usize = 64;
const ENTRY_SIZE: usize = 128;
const HEADER_READ_BYTES: usize = 64 * 1024;
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

const FIXED_PARTS: &[&str] = &[
    "dense",
    "dense_i8",
    "head_i8",
    "hc_fp8",
    "dflash2",
    "mtp/dense",
    "mtp/experts",
];

const TINY_PARTS: &[&str] = &[
    "dense.index",
    "mtp/dense.index",
    "mtp/draft_vocab",
    "experts.layout",
    "tokenizer/merges.txt",
    "tokenizer/token_type.json",
    "tokenizer/tokenizer.json",
    "tokenizer/vocab.json",
];

#[derive(Debug, Clone)]
pub struct PackSection {
    pub name: String,
    pub offset: u64,
    pub size: u64,
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct ModelArch {
    pub arch: String,
    pub layers: u64,
    pub attention_layers: u64,
    pub experts: u64,
    pub experts_used: u64,
    pub kv_heads: u64,
    pub value_len: u64,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct PackInfo {
    pub path: String,
    pub name: String,
    pub version: u32,
    pub total_bytes: u64,
    pub size_gib: f64,
    pub fixed_gib: f64,
    pub experts_gib: f64,
    pub ple_gib: f64,
    pub per_expert_mib: f64,
    pub expert_format: String,
    pub arch: ModelArch,
    pub section_names: Vec<String>,
}

pub fn load_pack_info(path: &Path) -> Result<PackInfo, String> {
    let mut file = File::open(path).map_err(|e| format!("无法打开模型文件：{e}"))?;
    let file_len = file
        .metadata()
        .map(|m| m.len())
        .map_err(|e| format!("无法读取文件信息：{e}"))?;

    let mut head = vec![0u8; HEADER_READ_BYTES.min(file_len as usize)];
    file.read_exact(&mut head)
        .map_err(|e| format!("读取模型文件头失败：{e}"))?;

    if head.len() < HEADER_SIZE {
        return Err("文件过短，不是有效的 .basalt 模型".to_owned());
    }
    if &head[0..8] != MAGIC {
        return Err("不是 Basalt 模型文件（缺少 BASALTMF 文件头）".to_owned());
    }

    let version = u32::from_le_bytes(head[8..12].try_into().unwrap());
    let count = u32::from_le_bytes(head[12..16].try_into().unwrap()) as usize;
    let total_bytes = u64::from_le_bytes(head[16..24].try_into().unwrap());

    if version != SUPPORTED_VERSION {
        return Err(format!(
            "文件格式版本为 {version}，当前引擎仅支持版本 {SUPPORTED_VERSION}"
        ));
    }

    let max_entries = count.min(511);
    let mut sections: Vec<PackSection> = Vec::with_capacity(max_entries);
    for i in 0..max_entries {
        let base = HEADER_SIZE + i * ENTRY_SIZE;
        if base + ENTRY_SIZE > head.len() {
            break;
        }
        let name_bytes = &head[base..base + 64];
        let end = name_bytes.iter().position(|&b| b == 0).unwrap_or(64);
        let name = String::from_utf8_lossy(&name_bytes[..end]).into_owned();
        if name.is_empty() {
            continue;
        }
        let offset = u64::from_le_bytes(head[base + 64..base + 72].try_into().unwrap());
        let size = u64::from_le_bytes(head[base + 72..base + 80].try_into().unwrap());
        sections.push(PackSection { name, offset, size });
    }

    let map: HashMap<&str, &PackSection> = sections
        .iter()
        .map(|s| (s.name.as_str(), s))
        .collect();

    let meta: Value = map
        .get("meta")
        .and_then(|sec| read_meta_json(&mut file, sec).ok())
        .unwrap_or(Value::Null);
    let kv = meta.get("gguf_kv").and_then(Value::as_object);

    let gib_of = |name: &str| -> f64 {
        map.get(name)
            .map(|s| s.size as f64 / GIB)
            .unwrap_or(0.0)
    };

    let fixed: f64 = FIXED_PARTS.iter().map(|n| gib_of(n)).sum();
    let tiny: f64 = TINY_PARTS.iter().map(|n| gib_of(n)).sum();
    let experts_gib = gib_of("experts");
    let ple_gib = gib_of("gguf");
    let effective_total = if total_bytes > 0 { total_bytes } else { file_len };
    let size_gib = effective_total as f64 / GIB;

    let layers = kv
        .and_then(|k| k.get("qwen4exp.block_count").or_else(|| k.get("general.block_count")))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let experts = kv
        .and_then(|k| k.get("qwen4exp.expert_count"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let experts_used = kv
        .and_then(|k| k.get("qwen4exp.expert_used_count"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let kv_heads = kv
        .and_then(|k| k.get("qwen4exp.attention.head_count_kv"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let value_len = kv
        .and_then(|k| k.get("qwen4exp.attention.value_length"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let arch_name = kv
        .and_then(|k| k.get("general.architecture"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let attention_layers = kv
        .and_then(|k| k.get("qwen4exp.attention.recurrent_layers"))
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter(|v| v.as_bool() == Some(false)).count() as u64)
        .filter(|&n| n > 0)
        .unwrap_or(layers);

    let expert_format = meta
        .get("checkpoint")
        .and_then(|c| c.get("experts"))
        .and_then(|e| e.get("format"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();

    let per_expert_mib = if experts > 0 {
        experts_gib * 1024.0 / experts as f64
    } else {
        0.0
    };

    let name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    Ok(PackInfo {
        path: path.to_string_lossy().into_owned(),
        name,
        version,
        total_bytes: effective_total,
        size_gib,
        fixed_gib: fixed + tiny,
        experts_gib,
        ple_gib,
        per_expert_mib,
        expert_format,
        arch: ModelArch {
            arch: arch_name,
            layers,
            attention_layers,
            experts,
            experts_used,
            kv_heads,
            value_len,
        },
        section_names: sections.into_iter().map(|s| s.name).collect(),
    })
}

fn read_meta_json(file: &mut File, sec: &PackSection) -> Result<Value, String> {
    if sec.size == 0 || sec.size > 16 * 1024 * 1024 {
        return Err("meta section 大小异常".to_owned());
    }
    file.seek(SeekFrom::Start(sec.offset))
        .map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; sec.size as usize];
    file.read_exact(&mut buf).map_err(|e| e.to_string())?;
    serde_json::from_slice(&buf).map_err(|e| e.to_string())
}

/// 估算 KV 缓存显存/内存占用（只计算全注意力层，混合模型中的 SSM 层不按 token 存 KV）。
pub fn estimate_kv_gib(arch: &ModelArch, ctx: u64, kv_type: &str) -> f64 {
    let layers = if arch.attention_layers > 0 {
        arch.attention_layers
    } else {
        arch.layers
    };
    if layers == 0 || arch.kv_heads == 0 || arch.value_len == 0 {
        return 0.0;
    }
    let per_value = match kv_type.to_ascii_lowercase().as_str() {
        "fp16" => 2.0,
        "int8" => 1.0625,
        "nvfp4" | "q4_0" => 0.5625,
        "k8v4" => 0.7969,
        "k8v5" => 0.7070,
        "fp8" => 0.6,
        _ => 1.0625,
    };
    let tokens = ctx.max(1) as f64;
    tokens * layers as f64 * arch.kv_heads as f64 * arch.value_len as f64 * 2.0 * per_value / GIB
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    pub(crate) fn write_synthetic_basalt(path: &Path) {
        let meta = serde_json::json!({
            "format": "basalt-v2",
            "checkpoint": { "experts": { "format": "nvfp4" } },
            "gguf_kv": {
                "general.architecture": "qwen4exp",
                "qwen4exp.block_count": 40,
                "qwen4exp.expert_count": 256,
                "qwen4exp.expert_used_count": 8,
                "qwen4exp.attention.head_count_kv": 4,
                "qwen4exp.attention.value_length": 256,
                "qwen4exp.attention.recurrent_layers": [false, true, true, true, false, true, true, true, false, true]
            }
        });
        let meta_bytes = serde_json::to_vec(&meta).unwrap();
        let meta_offset: u64 = 4096;

        let mut header = vec![0u8; meta_offset as usize];
        header[0..8].copy_from_slice(MAGIC);
        header[8..12].copy_from_slice(&2u32.to_le_bytes());
        header[12..16].copy_from_slice(&3u32.to_le_bytes());
        let total: u64 = 20 * 1024 * 1024 * 1024;
        header[16..24].copy_from_slice(&total.to_le_bytes());

        let entries: [(&str, u64, u64); 3] = [
            ("dense", 0, 3 * 1024 * 1024 * 1024),
            ("experts", 0, 16 * 1024 * 1024 * 1024),
            ("meta", meta_offset, meta_bytes.len() as u64),
        ];
        for (i, (name, off, sz)) in entries.iter().enumerate() {
            let base = HEADER_SIZE + i * ENTRY_SIZE;
            header[base..base + name.len()].copy_from_slice(name.as_bytes());
            header[base + 64..base + 72].copy_from_slice(&off.to_le_bytes());
            header[base + 72..base + 80].copy_from_slice(&sz.to_le_bytes());
        }

        let mut f = File::create(path).unwrap();
        f.write_all(&header).unwrap();
        f.write_all(&meta_bytes).unwrap();
    }

    #[test]
    fn parses_synthetic_basalt_pack_header_and_meta() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("test_pack_{nanos}.basalt"));
        write_synthetic_basalt(&path);

        let info = load_pack_info(&path).unwrap();
        assert_eq!(info.version, 2);
        assert_eq!(info.arch.experts, 256);
        assert_eq!(info.arch.attention_layers, 3);
        assert_eq!(info.expert_format, "nvfp4");
        assert!((info.fixed_gib - 3.0).abs() < 0.01);
        assert!((info.experts_gib - 16.0).abs() < 0.01);
        assert!(estimate_kv_gib(&info.arch, 32768, "int8") > 0.0);

        let _ = std::fs::remove_file(&path);
    }
}
