use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::basalt_config::{BasaltConfigSnapshot, atomic_write_text};

const APP_CONFIG_FILENAME: &str = "config.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionMode {
    #[default]
    Local,
    DirectBasalt,
    RemoteHelper,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub connection_mode: ConnectionMode,
    pub basalt_exe: String,
    pub config_path: String,
    pub work_dir: String,
    pub api_base: String,
    pub api_key: String,
    pub python_path: String,
    pub autostart: bool,
    pub auto_start_basalt: bool,
    pub minimize_to_tray_on_close: bool,
    pub notifications_enabled: bool,
    pub theme: ThemeMode,
    pub language: String,
    pub start_timeout_secs: u64,
    pub engine_repo_dir: String,
    pub engine_mirror: String,
    pub engine_include_prerelease: bool,
    pub model_dirs: Vec<String>,
    pub cuda_dir: String,
    pub ffmpeg_dir: String,
    pub uv_path: String,
    // 远程助手客户端（C/S 互连）配置
    pub remote_helper_url: String,
    pub remote_username: String,
    pub remote_password: String,
    // 局域网/Tailscale 内嵌管理服务端配置
    pub web_enabled: bool,
    pub web_bind_lan: bool,
    pub web_port: u16,
    pub web_access_code: String,
    pub web_username: String,
    pub web_password_hash: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            connection_mode: ConnectionMode::Local,
            basalt_exe: String::new(),
            config_path: String::new(),
            work_dir: String::new(),
            api_base: String::new(),
            api_key: String::new(),
            python_path: String::new(),
            autostart: false,
            auto_start_basalt: false,
            minimize_to_tray_on_close: true,
            notifications_enabled: true,
            theme: ThemeMode::System,
            language: "zh-CN".to_owned(),
            start_timeout_secs: 120,
            engine_repo_dir: String::new(),
            engine_mirror: "direct".to_owned(),
            engine_include_prerelease: false,
            model_dirs: Vec::new(),
            cuda_dir: String::new(),
            ffmpeg_dir: String::new(),
            uv_path: String::new(),
            remote_helper_url: String::new(),
            remote_username: "admin".to_owned(),
            remote_password: String::new(),
            web_enabled: false,
            web_bind_lan: false,
            web_port: 9876,
            web_access_code: String::new(),
            web_username: "admin".to_owned(),
            web_password_hash: String::new(),
        }
    }
}

impl AppConfig {
    pub fn app_dir() -> PathBuf {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub fn file_path() -> PathBuf {
        Self::app_dir().join(APP_CONFIG_FILENAME)
    }

    pub fn load_or_detect() -> (Self, bool) {
        let path = Self::file_path();
        if let Ok(raw) = fs::read_to_string(&path)
            && let Ok(mut cfg) = serde_json::from_str::<Self>(&raw)
        {
            cfg.fill_detected_defaults(&Self::app_dir());
            // 兼容旧配置：若填写了非本机 api_base 且未配置本机路径，自动识别为直连远程 Basalt 模式。
            if cfg.connection_mode == ConnectionMode::Local
                && cfg.basalt_exe.trim().is_empty()
                && cfg.config_path.trim().is_empty()
                && crate::engine::process::is_remote_api_base(&cfg.api_base)
            {
                cfg.connection_mode = ConnectionMode::DirectBasalt;
            }
            return (cfg, false);
        }
        let mut cfg = Self::default();
        cfg.fill_detected_defaults(&Self::app_dir());
        (cfg, true)
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::file_path();
        let text = serde_json::to_string_pretty(self)
            .map_err(|e| format!("序列化工具配置失败：{e}"))?;
        atomic_write_text(&path, &(text + "\n"))
            .map_err(|e| format!("写入 {} 失败：{e}", path.display()))
    }

    /// 首次运行或路径为空时，自动在同目录与常见子目录探测 basalt.exe 和 basalt_config.json。
    pub fn fill_detected_defaults(&mut self, base_dir: &Path) {
        if self.basalt_exe.trim().is_empty()
            && let Some(found) = detect_basalt_exe(base_dir)
        {
            self.basalt_exe = found.to_string_lossy().into_owned();
        }

        if self.work_dir.trim().is_empty()
            && !self.basalt_exe.trim().is_empty()
            && let Some(parent) = Path::new(self.basalt_exe.trim()).parent()
        {
            self.work_dir = parent.to_string_lossy().into_owned();
        }

        if self.config_path.trim().is_empty()
            && let Some(found) = detect_basalt_config(base_dir, &self.basalt_exe)
        {
            self.config_path = found.to_string_lossy().into_owned();
        }
    }

    pub fn resolved_basalt_exe(&self) -> Option<PathBuf> {
        let s = self.basalt_exe.trim();
        if s.is_empty() {
            return None;
        }
        let p = PathBuf::from(s);
        if p.is_absolute() {
            Some(p)
        } else {
            Some(Self::app_dir().join(p))
        }
    }

    pub fn resolved_config_path(&self) -> Option<PathBuf> {
        let s = self.config_path.trim();
        if s.is_empty() {
            return None;
        }
        let p = PathBuf::from(s);
        if p.is_absolute() {
            Some(p)
        } else {
            Some(Self::app_dir().join(p))
        }
    }

    pub fn resolved_work_dir(&self) -> PathBuf {
        let s = self.work_dir.trim();
        if !s.is_empty() {
            let p = PathBuf::from(s);
            return if p.is_absolute() {
                p
            } else {
                Self::app_dir().join(p)
            };
        }
        if let Some(exe) = self.resolved_basalt_exe()
            && let Some(parent) = exe.parent()
        {
            return parent.to_path_buf();
        }
        Self::app_dir()
    }

    pub fn resolved_engine_repo_dir(&self) -> PathBuf {
        let s = self.engine_repo_dir.trim();
        if s.is_empty() {
            return Self::app_dir().join("engines");
        }
        let p = PathBuf::from(s);
        if p.is_absolute() {
            p
        } else {
            Self::app_dir().join(p)
        }
    }

    /// 优先使用工具设置中的 api_base 覆盖值，否则从原生 basalt_config.json 读取。
    pub fn effective_api_base(&self, basalt_cfg: &BasaltConfigSnapshot) -> Result<String, String> {
        let override_base = self.api_base.trim().trim_end_matches('/');
        if !override_base.is_empty() {
            return Ok(override_base.to_owned());
        }
        if let Some(summary) = &basalt_cfg.summary {
            return Ok(summary.client_base_url());
        }
        if let Some(err) = &basalt_cfg.error {
            return Err(format!("无法从原生配置确定 API 地址：{err}"));
        }
        Err("未配置原生 basalt_config.json，也未填写 API 地址覆盖值".to_owned())
    }

    pub fn resolved_api_key_file(&self, basalt_cfg: &BasaltConfigSnapshot) -> Option<PathBuf> {
        let cfg_path = self.resolved_config_path();
        if let Some(summary) = &basalt_cfg.summary {
            let rel = summary.server_api_key_file.trim();
            if !rel.is_empty() {
                let p = PathBuf::from(rel);
                let abs = if p.is_absolute() {
                    p
                } else if let Some(dir) = cfg_path.as_deref().and_then(Path::parent) {
                    dir.join(p)
                } else {
                    Self::app_dir().join(p)
                };
                if abs.is_file() {
                    return Some(abs);
                }
            }
        }

        let mut candidates = Vec::new();
        if let Some(dir) = cfg_path.as_deref().and_then(Path::parent) {
            candidates.push(dir.join("api_key.txt"));
            candidates.push(dir.join("api-key.txt"));
        }
        let work_dir = self.resolved_work_dir();
        candidates.push(work_dir.join("api_key.txt"));
        candidates.push(work_dir.join("api-key.txt"));
        let app_dir = Self::app_dir();
        candidates.push(app_dir.join("api_key.txt"));
        candidates.into_iter().find(|p| p.is_file())
    }

    pub fn effective_api_key(&self, basalt_cfg: &BasaltConfigSnapshot) -> String {
        let k = self.api_key.trim();
        if !k.is_empty() {
            return k.to_owned();
        }
        if let Some(summary) = &basalt_cfg.summary {
            let inline = summary.server_api_key.trim();
            if !inline.is_empty() {
                return inline.to_owned();
            }
        }
        self.resolved_api_key_file(basalt_cfg)
            .as_deref()
            .and_then(read_api_key_file)
            .unwrap_or_default()
    }
}

pub fn read_api_key_file(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    for line in raw.trim_start_matches('\u{feff}').lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            return Some(trimmed.to_owned());
        }
    }
    None
}

fn detect_basalt_exe(base_dir: &Path) -> Option<PathBuf> {
    let direct = [
        base_dir.join("basalt.exe"),
        base_dir.join("bin").join("basalt.exe"),
    ];
    for p in direct {
        if p.is_file() {
            return Some(p);
        }
    }
    for dir in [base_dir.to_path_buf(), base_dir.join("runtime")] {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            for candidate in [path.join("basalt.exe"), path.join("bin").join("basalt.exe")] {
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn detect_basalt_config(base_dir: &Path, basalt_exe: &str) -> Option<PathBuf> {
    let mut candidates = vec![base_dir.join("basalt_config.json")];
    if !basalt_exe.trim().is_empty()
        && let Some(exe_dir) = Path::new(basalt_exe.trim()).parent()
    {
        candidates.push(exe_dir.join("basalt_config.json"));
        if let Some(parent) = exe_dir.parent() {
            candidates.push(parent.join("basalt_config.json"));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("basalt_helper_test_{name}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn detects_basalt_exe_and_config_in_subdirs() {
        let root = make_temp_dir("detect");
        let engine_dir = root.join("basalt-0.7.3").join("bin");
        fs::create_dir_all(&engine_dir).unwrap();
        fs::write(engine_dir.join("basalt.exe"), b"").unwrap();
        fs::write(root.join("basalt_config.json"), b"{}").unwrap();

        let mut cfg = AppConfig::default();
        cfg.fill_detected_defaults(&root);
        assert!(cfg.basalt_exe.ends_with("basalt.exe"));
        assert!(cfg.config_path.ends_with("basalt_config.json"));
        assert!(!cfg.work_dir.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolves_api_key_from_sibling_key_file() {
        let root = make_temp_dir("apikey");
        let cfg_file = root.join("basalt_config.json");
        let key_file = root.join("api_key.txt");
        fs::write(&cfg_file, r#"{"version":2,"server":{"host":"0.0.0.0","port":8080}}"#).unwrap();
        fs::write(&key_file, "\u{feff}# comment\nsk-test-123456\n").unwrap();

        let snap = BasaltConfigSnapshot::load(Some(cfg_file.clone()));
        let mut cfg = AppConfig::default();
        cfg.config_path = cfg_file.display().to_string();

        assert_eq!(cfg.resolved_api_key_file(&snap).as_deref(), Some(key_file.as_path()));
        assert_eq!(cfg.effective_api_key(&snap), "sk-test-123456");

        let _ = fs::remove_dir_all(&root);
    }
}
