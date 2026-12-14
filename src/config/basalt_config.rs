use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStamp {
    pub modified: Option<SystemTime>,
    pub len: u64,
}

impl FileStamp {
    pub fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        Some(Self {
            modified: meta.modified().ok(),
            len: meta.len(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonErrorInfo {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl std::fmt::Display for JsonErrorInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "第 {} 行第 {} 列：{}",
            self.line, self.column, self.message
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BasaltModelEntry {
    pub model: String,
    pub alias: String,
    pub kv: String,
    pub max_context: Option<u64>,
    pub max_running: Option<u64>,
    pub gpu: String,
}

impl BasaltModelEntry {
    pub fn display_name(&self) -> String {
        if !self.alias.trim().is_empty() {
            return self.alias.clone();
        }
        Path::new(&self.model)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.model.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BasaltConfigSummary {
    pub version: Option<u64>,
    pub server_host: String,
    pub server_port: u16,
    pub server_api_key: String,
    pub server_api_key_file: String,
    pub idle_unload: Option<u64>,
    pub vram_reserve_mib: Option<u64>,
    pub ram_reserve_mib: Option<u64>,
    pub kv_resident: Option<u64>,
    pub expert_cache: String,
    pub models: Vec<BasaltModelEntry>,
}

impl BasaltConfigSummary {
    /// 客户端连接用地址：当配置监听 0.0.0.0 或 :: 时，本机访问自动使用 127.0.0.1。
    pub fn client_base_url(&self) -> String {
        let host = match self.server_host.trim() {
            "" | "0.0.0.0" | "::" | "[::]" => "127.0.0.1",
            other => other,
        };
        format!("http://{host}:{}", self.server_port)
    }

    pub fn primary_model(&self) -> Option<&BasaltModelEntry> {
        self.models.first()
    }
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct BasaltConfigSnapshot {
    pub path: Option<PathBuf>,
    pub stamp: Option<FileStamp>,
    pub raw_text: String,
    pub summary: Option<BasaltConfigSummary>,
    pub parse_error: Option<JsonErrorInfo>,
    pub error: Option<String>,
}

impl BasaltConfigSnapshot {
    pub fn load(path: Option<PathBuf>) -> Self {
        let Some(path) = path else {
            return Self {
                error: Some("尚未指定原生 basalt_config.json 路径".to_owned()),
                ..Self::default()
            };
        };
        let stamp = FileStamp::of(&path);
        let raw_text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) => {
                return Self {
                    path: Some(path.clone()),
                    stamp,
                    error: Some(format!("读取配置文件 {} 失败：{err}", path.display())),
                    ..Self::default()
                };
            }
        };

        match parse_basalt_config(&raw_text) {
            Ok(summary) => Self {
                path: Some(path),
                stamp,
                raw_text,
                summary: Some(summary),
                parse_error: None,
                error: None,
            },
            Err(err) => {
                let msg = format!("配置文件 JSON 解析失败（{err}）");
                Self {
                    path: Some(path),
                    stamp,
                    raw_text,
                    summary: None,
                    parse_error: Some(err),
                    error: Some(msg),
                }
            }
        }
    }

    pub fn needs_reload(&self, target_path: Option<&Path>) -> bool {
        if self.path.as_deref() != target_path {
            return true;
        }
        let Some(p) = target_path else {
            return false;
        };
        FileStamp::of(p) != self.stamp
    }
}

pub fn validate_json(text: &str) -> Result<Value, JsonErrorInfo> {
    let trimmed = text.trim_start_matches('\u{feff}');
    serde_json::from_str::<Value>(trimmed).map_err(|e| JsonErrorInfo {
        line: e.line(),
        column: e.column(),
        message: e.to_string(),
    })
}

pub fn format_json(text: &str) -> Result<String, JsonErrorInfo> {
    let value = validate_json(text)?;
    let pretty = serde_json::to_string_pretty(&value).map_err(|e| JsonErrorInfo {
        line: 1,
        column: 1,
        message: e.to_string(),
    })?;
    Ok(pretty + "\n")
}

pub fn parse_basalt_config(raw: &str) -> Result<BasaltConfigSummary, JsonErrorInfo> {
    let root = validate_json(raw)?;
    let Some(obj) = root.as_object() else {
        return Err(JsonErrorInfo {
            line: 1,
            column: 1,
            message: "顶层结构必须是 JSON 对象".to_owned(),
        });
    };

    let version = obj.get("version").and_then(Value::as_u64);
    let server = obj.get("server").and_then(Value::as_object);
    let engine = obj.get("engine").and_then(Value::as_object);

    let server_host = server
        .and_then(|s| s.get("host"))
        .and_then(Value::as_str)
        .unwrap_or("127.0.0.1")
        .to_owned();

    let server_port = match server.and_then(|s| s.get("port")) {
        Some(v) => match v.as_u64().and_then(|n| u16::try_from(n).ok()) {
            Some(port) if port > 0 => port,
            _ => {
                return Err(JsonErrorInfo {
                    line: 1,
                    column: 1,
                    message: "server.port 必须是 1-65535 的整数".to_owned(),
                });
            }
        },
        None => 8080,
    };

    let server_api_key = server
        .and_then(|s| s.get("api-key").or_else(|| s.get("api_key")))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let server_api_key_file = server
        .and_then(|s| s.get("api-key-file").or_else(|| s.get("api_key_file")))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();

    let idle_unload = engine
        .and_then(|e| e.get("idle-unload").or_else(|| e.get("idle_unload")))
        .or_else(|| {
            server.and_then(|s| s.get("idle-unload").or_else(|| s.get("idle_unload")))
        })
        .and_then(Value::as_u64);

    let vram_reserve_mib = engine
        .and_then(|e| {
            e.get("vram-reserve-mib")
                .or_else(|| e.get("vram_reserve_mib"))
        })
        .and_then(Value::as_u64);
    let ram_reserve_mib = engine
        .and_then(|e| e.get("ram-reserve-mib").or_else(|| e.get("ram_reserve_mib")))
        .and_then(Value::as_u64);
    let kv_resident = engine
        .and_then(|e| e.get("kv-resident").or_else(|| e.get("kv_resident")))
        .and_then(Value::as_u64);
    let expert_cache = engine
        .and_then(|e| e.get("expert-cache").or_else(|| e.get("expert_cache")))
        .map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        })
        .unwrap_or_else(|| "auto".to_owned());

    let mut models = Vec::new();
    if let Some(arr) = obj.get("models").and_then(Value::as_array) {
        for item in arr {
            if let Some(m) = item.as_object() {
                let model = m
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let alias = m
                    .get("alias")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let kv = m
                    .get("kv")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let max_context = m
                    .get("max-context")
                    .or_else(|| m.get("max_context"))
                    .and_then(Value::as_u64);
                let max_running = m
                    .get("max-running")
                    .or_else(|| m.get("max_running"))
                    .and_then(Value::as_u64);
                let gpu = match m.get("gpu") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Number(n)) => n.to_string(),
                    _ => String::new(),
                };
                models.push(BasaltModelEntry {
                    model,
                    alias,
                    kv,
                    max_context,
                    max_running,
                    gpu,
                });
            }
        }
    }

    Ok(BasaltConfigSummary {
        version,
        server_host,
        server_port,
        server_api_key,
        server_api_key_file,
        idle_unload,
        vram_reserve_mib,
        ram_reserve_mib,
        kv_resident,
        expert_cache,
        models,
    })
}

/// 仅更新原生配置中首个模型的 model 与 alias 字段，其余所有区块和字段完整保留。
pub fn apply_model_to_basalt_json(
    raw: &str,
    model_path: &str,
    alias: &str,
) -> Result<String, String> {
    let mut root = validate_json(raw).map_err(|e| format!("原生配置 JSON 语法错误（{e}）"))?;
    let Some(obj) = root.as_object_mut() else {
        return Err("原生配置顶层必须是 JSON 对象".to_owned());
    };
    let models = obj
        .entry("models".to_owned())
        .or_insert_with(|| Value::Array(Vec::new()));
    let Some(arr) = models.as_array_mut() else {
        return Err("原生配置的 models 字段不是数组".to_owned());
    };
    if arr.is_empty() {
        arr.push(serde_json::json!({
            "model": model_path,
            "alias": alias,
        }));
    } else if let Some(first) = arr[0].as_object_mut() {
        first.insert("model".to_owned(), Value::String(model_path.to_owned()));
        first.insert("alias".to_owned(), Value::String(alias.to_owned()));
    } else {
        return Err("原生配置的 models[0] 不是对象".to_owned());
    }
    serde_json::to_string_pretty(&root)
        .map(|s| s + "\n")
        .map_err(|e| format!("序列化更新后的配置失败：{e}"))
}

/// 将原样文本原子写入目标文件，避免中途崩溃损坏配置文件。
pub fn atomic_write_text(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    fs::write(&tmp, text.as_bytes())?;
    if fs::rename(&tmp, path).is_err() {
        // Windows 上目标文件已存在时 rename 会失败，先写入原文件再清理临时文件。
        let res = fs::write(path, text.as_bytes());
        let _ = fs::remove_file(&tmp);
        return res;
    }
    Ok(())
}

/// 根据行列号计算在文本中的字节范围，用于在编辑器中高亮出错位置。
pub fn line_col_byte_range(text: &str, line: usize, col: usize) -> Option<std::ops::Range<usize>> {
    if line == 0 || text.is_empty() {
        return None;
    }
    let mut cur_line = 1usize;
    let mut line_start = 0usize;
    for (idx, ch) in text.char_indices() {
        if cur_line == line {
            line_start = idx;
            break;
        }
        if ch == '\n' {
            cur_line += 1;
            line_start = idx + 1;
        }
    }
    if cur_line != line {
        return None;
    }
    let rest = &text[line_start..];
    let line_end = rest
        .find('\n')
        .map(|off| line_start + off)
        .unwrap_or(text.len());
    if line_start >= line_end {
        return Some(line_start.saturating_sub(1)..line_start.min(text.len()));
    }
    let target_col = col.saturating_sub(1);
    for (i, (off, ch)) in text[line_start..line_end].char_indices().enumerate() {
        let byte_at = line_start + off;
        if i >= target_col {
            let end = (byte_at + ch.len_utf8()).min(line_end);
            return Some(byte_at..end);
        }
    }
    Some(line_start..line_end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_v2_config_and_maps_wildcard_host() {
        let raw = r#"{
            "version": 2,
            "models": [
                {
                    "model": "D:/Models/Qwen4-35B-A3B.basalt",
                    "alias": "qwen4-35b",
                    "kv": "int8",
                    "max-context": 32768,
                    "custom-flag": "keep-me"
                }
            ],
            "engine": {
                "resident-experts": true,
                "idle-unload": 600
            },
            "server": {
                "host": "0.0.0.0",
                "port": 8095,
                "api-key": "secret-key"
            }
        }"#;
        let summary = parse_basalt_config(raw).unwrap();
        assert_eq!(summary.version, Some(2));
        assert_eq!(summary.server_port, 8095);
        assert_eq!(summary.client_base_url(), "http://127.0.0.1:8095");
        assert_eq!(summary.server_api_key, "secret-key");
        assert_eq!(summary.idle_unload, Some(600));
        let model = summary.primary_model().unwrap();
        assert_eq!(model.display_name(), "qwen4-35b");
        assert_eq!(model.kv, "int8");
        assert_eq!(model.max_context, Some(32768));
    }

    #[test]
    fn rejects_invalid_json_with_position() {
        let raw = "{\n  \"version\": 2,\n  \"server\": { \"port\": }\n}";
        let err = parse_basalt_config(raw).unwrap_err();
        assert_eq!(err.line, 3);
        assert!(err.column > 0);
        let range = line_col_byte_range(raw, err.line, err.column).unwrap();
        assert!(range.start < range.end);
    }

    #[test]
    fn format_json_preserves_unknown_fields() {
        let raw = r#"{"version":2,"engine":{"my-advanced-knob":42},"server":{"port":8080}}"#;
        let formatted = format_json(raw).unwrap();
        assert!(formatted.contains("\"my-advanced-knob\": 42"));
    }
}
