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
    logs: Arc<LogStore>,
) -> Result<SpawnedBasalt, String> {
    if !exe_path.is_file() {
        return Err(format!("找不到 basalt.exe：{}", exe_path.display()));
    }
    if !config_path.is_file() {
        return Err(format!("找不到配置文件：{}", config_path.display()));
    }

    let mut cmd = Command::new(exe_path);
    cmd.arg("serve").arg("--config").arg(config_path);
    if !python_path.trim().is_empty() {
        cmd.arg("--python").arg(python_path.trim());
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

    let args_preview = if python_path.trim().is_empty() {
        format!(
            "\"{}\" serve --config \"{}\"",
            exe_path.display(),
            config_path.display()
        )
    } else {
        format!(
            "\"{}\" serve --config \"{}\" --python \"{}\"",
            exe_path.display(),
            config_path.display(),
            python_path.trim()
        )
    };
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

#[cfg(test)]
mod tests {
    use super::*;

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
