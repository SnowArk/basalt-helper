use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::config::AppConfig;
use crate::engine::log_store::{LogLevel, LogStore};
use crate::platform::process_tree::{
    find_pid_listening_on_port, is_process_alive, stop_process_tree,
};

#[cfg(windows)]
use crate::platform::process_tree::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};

const STATE_FILENAME: &str = "basalt_helper.state.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PersistedRuntimeState {
    pub managed_pid: Option<u32>,
    pub started_at_unix: Option<i64>,
}

impl PersistedRuntimeState {
    fn path() -> PathBuf {
        AppConfig::app_dir().join(STATE_FILENAME)
    }

    pub fn load() -> Self {
        let Ok(raw) = fs::read_to_string(Self::path()) else {
            return Self::default();
        };
        let mut st: Self = serde_json::from_str(&raw).unwrap_or_default();
        if let Some(pid) = st.managed_pid
            && !is_process_alive(pid)
        {
            st.managed_pid = None;
            st.started_at_unix = None;
        }
        st
    }

    pub fn save(&self) {
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = fs::write(Self::path(), text);
        }
    }
}

pub struct SpawnedBasalt {
    pub child: Child,
    pub pid: u32,
}

pub fn spawn_basalt(
    exe_path: &Path,
    config_path: &Path,
    work_dir: &Path,
    python_path: &str,
    api_key_file: Option<&Path>,
    extra_bin_dirs: &[PathBuf],
    logs: Arc<LogStore>,
) -> Result<SpawnedBasalt, String> {
    if !exe_path.is_file() {
        return Err(format!("找不到 basalt.exe：{}", exe_path.display()));
    }
    if !config_path.is_file() {
        return Err(format!("找不到配置文件：{}", config_path.display()));
    }

    let mut cmd = Command::new(exe_path);
    let effective_python = resolve_python_exe(exe_path, config_path, work_dir, python_path);
    cmd.arg("serve").arg("--config").arg(config_path);
    if let Some(py) = &effective_python {
        cmd.arg("--python").arg(py);
    }
    if let Some(key_file) = api_key_file {
        cmd.arg("--api-key-file").arg(key_file);
    }
    let child_path = build_engine_path_env(exe_path, work_dir, extra_bin_dirs);
    if !child_path.is_empty() {
        cmd.env("PATH", &child_path);
    }
    cmd.current_dir(work_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }

    let mut args_preview = format!(
        "\"{}\" serve --config \"{}\"",
        exe_path.display(),
        config_path.display()
    );
    if let Some(py) = &effective_python {
        args_preview.push_str(&format!(" --python \"{}\"", py.display()));
    }
    if let Some(key_file) = api_key_file {
        args_preview.push_str(&format!(" --api-key-file \"{}\"", key_file.display()));
    }
    logs.push(LogLevel::Info, format!("启动命令：{args_preview}"));
    logs.push(LogLevel::Info, format!("工作目录：{}", work_dir.display()));

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("拉起 Basalt 进程失败：{e}"))?;
    let pid = child.id();

    if let Some(stdout) = child.stdout.take() {
        let log_clone = logs.clone();
        std::thread::Builder::new()
            .name("basalt-stdout".to_owned())
            .spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(Result::ok) {
                    let trimmed = line.trim_end();
                    if !trimmed.is_empty() {
                        log_clone.push_engine_line(trimmed);
                    }
                }
            })
            .ok();
    }

    if let Some(stderr) = child.stderr.take() {
        let log_clone = logs.clone();
        std::thread::Builder::new()
            .name("basalt-stderr".to_owned())
            .spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    let trimmed = line.trim_end();
                    if !trimmed.is_empty() {
                        log_clone.push_engine_line(trimmed);
                    }
                }
            })
            .ok();
    }

    Ok(SpawnedBasalt { child, pid })
}

pub fn stop_basalt_pid(pid: u32, logs: &LogStore) -> Result<(), String> {
    logs.push(LogLevel::Info, format!("正在停止引擎进程树（PID {pid}）..."));
    stop_process_tree(pid, Duration::from_secs(5))?;
    logs.push(LogLevel::Success, format!("引擎进程树（PID {pid}）已停止"));
    Ok(())
}

pub fn locate_external_pid(api_base: &str) -> Option<u32> {
    let port = parse_port_from_url(api_base)?;
    find_pid_listening_on_port(port)
}

pub fn parse_port_from_url(url: &str) -> Option<u16> {
    let without_scheme = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url);
    let authority = without_scheme.split('/').next().unwrap_or("");
    let (_, port_str) = authority.rsplit_once(':')?;
    port_str.parse::<u16>().ok()
}

/// 判断目标 API 地址是否指向非本机远程服务。
pub fn is_remote_api_base(url: &str) -> bool {
    let without_scheme = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url);
    let authority = without_scheme
        .split('/')
        .next()
        .unwrap_or("")
        .trim();
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    !matches!(
        host.to_ascii_lowercase().as_str(),
        "" | "127.0.0.1" | "localhost" | "::1" | "0.0.0.0"
    )
}

pub fn build_engine_path_env(
    exe_path: &Path,
    work_dir: &Path,
    extra_bin_dirs: &[PathBuf],
) -> String {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push_if_dir = |p: &Path| {
        if p.is_dir() && !dirs.iter().any(|d| d == p) {
            dirs.push(p.to_path_buf());
        }
    };

    for dir in extra_bin_dirs {
        push_if_dir(dir);
    }
    if let Some(exe_dir) = exe_path.parent() {
        push_if_dir(exe_dir);
        let root = if exe_dir
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
        {
            exe_dir.parent().unwrap_or(exe_dir)
        } else {
            exe_dir
        };
        push_if_dir(root);
        push_if_dir(&root.join(".venv").join("Scripts"));
        push_if_dir(&exe_dir.join(".venv").join("Scripts"));
    }
    push_if_dir(work_dir);

    for (key, val) in std::env::vars_os() {
        let k = key.to_string_lossy().to_ascii_uppercase();
        if k == "CUDA_PATH" || k.starts_with("CUDA_PATH_V") {
            push_if_dir(&PathBuf::from(val).join("bin"));
        }
    }

    let existing = std::env::var_os("PATH").unwrap_or_default();
    let mut all: Vec<PathBuf> = dirs;
    all.extend(std::env::split_paths(&existing));
    std::env::join_paths(all)
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn resolve_python_exe(
    exe_path: &Path,
    config_path: &Path,
    work_dir: &Path,
    configured: &str,
) -> Option<PathBuf> {
    let explicit = configured.trim();
    if !explicit.is_empty() {
        return Some(PathBuf::from(explicit));
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(exe_dir) = exe_path.parent() {
        let root = if exe_dir
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
        {
            exe_dir.parent().unwrap_or(exe_dir)
        } else {
            exe_dir
        };
        candidates.push(root.join(".venv").join("Scripts").join("python.exe"));
        candidates.push(exe_dir.join(".venv").join("Scripts").join("python.exe"));
    }
    candidates.push(work_dir.join(".venv").join("Scripts").join("python.exe"));
    if let Some(cfg_dir) = config_path.parent() {
        candidates.push(cfg_dir.join(".venv").join("Scripts").join("python.exe"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepends_engine_bin_and_finds_venv_python() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("basalt_proc_test_{nanos}"));
        let bin = root.join("bin");
        let scripts = root.join(".venv").join("Scripts");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&scripts).unwrap();
        let exe = bin.join("basalt.exe");
        let py = scripts.join("python.exe");
        let cfg = root.join("basalt_config.json");
        fs::write(&exe, b"").unwrap();
        fs::write(&py, b"").unwrap();
        fs::write(&cfg, b"{}").unwrap();

        let path_env = build_engine_path_env(&exe, &root, &[]);
        let first = std::env::split_paths(&path_env).next().unwrap();
        assert_eq!(first, bin);

        let found_py = resolve_python_exe(&exe, &cfg, &root, "").unwrap();
        assert_eq!(found_py, py);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extracts_port_from_api_base() {
        assert_eq!(parse_port_from_url("http://127.0.0.1:8080"), Some(8080));
        assert_eq!(parse_port_from_url("http://localhost:8095/v1"), Some(8095));
        assert_eq!(parse_port_from_url("http://127.0.0.1"), None);
    }

    #[test]
    fn distinguishes_local_and_remote_api_bases() {
        assert!(!is_remote_api_base("http://127.0.0.1:8080"));
        assert!(!is_remote_api_base("http://localhost:8080"));
        assert!(!is_remote_api_base("http://[::1]:8080"));
        assert!(is_remote_api_base("http://basalt-server.local:8080"));
        assert!(is_remote_api_base("http://192.168.1.20:8080"));
    }
}
