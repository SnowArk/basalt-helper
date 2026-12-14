//! 本地 .basalt 模型库：目录扫描、表头校验、手动导入与登记管理（不联网下载）。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::AppConfig;
use crate::config::basalt_config::atomic_write_text;
use crate::model::packinfo::load_pack_info;

const REGISTRY_FILENAME: &str = "models.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredModelEntry {
    path: String,
    source: String,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct ModelRecord {
    pub path: PathBuf,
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

fn registry_path() -> PathBuf {
    AppConfig::app_dir().join(REGISTRY_FILENAME)
}

fn load_stored() -> Vec<StoredModelEntry> {
    let Ok(raw) = fs::read_to_string(registry_path()) else {
        return Vec::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_stored(items: &[StoredModelEntry]) -> Result<(), String> {
    let text = serde_json::to_string_pretty(items)
        .map_err(|e| format!("序列化模型登记表失败：{e}"))?;
    atomic_write_text(&registry_path(), &(text + "\n"))
        .map_err(|e| format!("写入模型登记表失败：{e}"))
}

fn canonical_key(p: &Path) -> String {
    fs::canonicalize(p)
        .unwrap_or_else(|_| p.to_path_buf())
        .to_string_lossy()
        .to_ascii_lowercase()
}

fn walk_basalt_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_basalt_files(&path, depth + 1, out);
        } else if path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("basalt"))
        {
            out.push(path);
        }
    }
}

pub fn inspect_model(path: &Path, source: &str) -> ModelRecord {
    let name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    if !path.is_file() {
        return ModelRecord {
            path: path.to_path_buf(),
            name,
            exists: false,
            valid: false,
            version: None,
            size_gib: 0.0,
            experts: 0,
            expert_format: String::new(),
            layers: 0,
            error: "文件不存在".to_owned(),
            source: source.to_owned(),
        };
    }

    match load_pack_info(path) {
        Ok(info) => ModelRecord {
            path: path.to_path_buf(),
            name: info.name,
            exists: true,
            valid: true,
            version: Some(info.version),
            size_gib: info.size_gib,
            experts: info.arch.experts,
            expert_format: info.expert_format,
            layers: info.arch.layers,
            error: String::new(),
            source: source.to_owned(),
        },
        Err(err) => {
            let size_gib = fs::metadata(path)
                .map(|m| m.len() as f64 / (1024.0 * 1024.0 * 1024.0))
                .unwrap_or(0.0);
            ModelRecord {
                path: path.to_path_buf(),
                name,
                exists: true,
                valid: false,
                version: None,
                size_gib,
                experts: 0,
                expert_format: String::new(),
                layers: 0,
                error: err,
                source: source.to_owned(),
            }
        }
    }
}

/// 合并已手动登记的模型与配置目录中扫描到的 .basalt 模型。
pub fn scan_models(model_dirs: &[String], active_config_model: Option<&str>) -> Vec<ModelRecord> {
    let mut seen = HashSet::new();
    let mut records = Vec::new();

    for entry in load_stored() {
        let p = PathBuf::from(&entry.path);
        let key = canonical_key(&p);
        if seen.insert(key) {
            records.push(inspect_model(&p, &entry.source));
        }
    }

    if let Some(active) = active_config_model
        && !active.trim().is_empty()
    {
        let p = PathBuf::from(active.trim());
        let key = canonical_key(&p);
        if seen.insert(key) {
            records.push(inspect_model(&p, "config"));
        }
    }

    for folder in model_dirs {
        let root = Path::new(folder.trim());
        if !root.is_dir() {
            continue;
        }
        let mut found = Vec::new();
        walk_basalt_files(root, 0, &mut found);
        for p in found {
            let key = canonical_key(&p);
            if seen.insert(key) {
                records.push(inspect_model(&p, "scan"));
            }
        }
    }

    records.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    records
}

pub fn import_model(path: &Path) -> Result<ModelRecord, String> {
    if !path.is_file() {
        return Err(format!("模型文件不存在：{}", path.display()));
    }
    if !path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("basalt"))
    {
        return Err("只支持导入 .basalt 格式的模型文件".to_owned());
    }
    let rec = inspect_model(path, "import");
    if !rec.valid {
        return Err(format!("模型文件校验失败：{}", rec.error));
    }

    let mut stored = load_stored();
    let key = canonical_key(path);
    if stored.iter().any(|e| canonical_key(Path::new(&e.path)) == key) {
        return Err("该模型已在本地列表中".to_owned());
    }
    stored.push(StoredModelEntry {
        path: path.to_string_lossy().into_owned(),
        source: "import".to_owned(),
    });
    save_stored(&stored)?;
    Ok(rec)
}

/// 仅从登记列表移除，不删除磁盘上的模型文件。
pub fn remove_from_registry(path: &Path) -> Result<(), String> {
    let key = canonical_key(path);
    let mut stored = load_stored();
    let before = stored.len();
    stored.retain(|e| canonical_key(Path::new(&e.path)) != key);
    if stored.len() != before {
        save_stored(&stored)?;
    }
    Ok(())
}
