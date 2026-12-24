use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU64, Ordering};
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

pub fn engine_log_file_path() -> PathBuf {
    AppConfig::app_dir().join("logs").join("basalt_engine.log")
}

fn open_shared_log_for_write(path: &Path) -> Result<fs::File, String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建引擎日志目录失败：{e}"))?;
    }
    let mut opts = fs::OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // 允许管理工具重启后继续共享读写该日志文件，避免子进程退出前锁死文件。
        opts.share_mode(0x0000_0001 | 0x0000_0002 | 0x0000_0004);
    }
    opts.open(path)
        .map_err(|e| format!("打开引擎日志文件 {} 失败：{e}", path.display()))
}

fn open_shared_log_for_read(path: &Path) -> std::io::Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(0x0000_0001 | 0x0000_0002 | 0x0000_0004);
    }
    opts.open(path)
}

/// 增量追踪引擎日志文件的新增输出并推送到控制台日志；当有新代次启动时旧线程自动退出。
pub fn start_engine_log_tail(
    log_path: PathBuf,
    start_from_end: bool,
    logs: Arc<LogStore>,
    tail_gen: Arc<AtomicU64>,
) {
    let my_gen = tail_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let initial_pos = if start_from_end {
        fs::metadata(&log_path).map(|m| m.len()).unwrap_or(0)
    } else {
        0
    };
    std::thread::Builder::new()
        .name("basalt-log-tail".to_owned())
        .spawn(move || {
            let mut pos = initial_pos;
            while tail_gen.load(Ordering::SeqCst) == my_gen {
                if let Ok(meta) = fs::metadata(&log_path) {
                    let len = meta.len();
                    if len < pos {
                        pos = 0;
                    }
                    if len > pos
                        && let Ok(mut file) = open_shared_log_for_read(&log_path)
                        && file.seek(SeekFrom::Start(pos)).is_ok()
                    {
                        let mut buf = Vec::new();
                        if file.read_to_end(&mut buf).is_ok()
                            && let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n')
                        {
                            let complete = &buf[..=last_nl];
                            pos += (last_nl + 1) as u64;
                            let text = String::from_utf8_lossy(complete);
                            for line in text.lines() {
                                let trimmed = line.trim_end_matches('\r').trim_end();
                                if !trimmed.is_empty() {
                                    logs.push_engine_line(trimmed);
                                }
                            }
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(150));
            }
        })
        .ok();
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_basalt(
    exe_path: &Path,
    config_path: &Path,
    work_dir: &Path,
    python_path: &str,
    api_key_file: Option<&Path>,
    extra_bin_dirs: &[PathBuf],
    engine_log_path: &Path,
    tail_gen: Arc<AtomicU64>,
    logs: Arc<LogStore>,
) -> Result<SpawnedBasalt, String> {
    if !exe_path.is_file() {
        return Err(format!("找不到 basalt.exe：{}", exe_path.display()));
    }
    if !config_path.is_file() {
        return Err(format!("找不到配置文件：{}", config_path.display()));
    }

    let stdout_file = open_shared_log_for_write(engine_log_path)?;
    let stderr_file = stdout_file
        .try_clone()
        .map_err(|e| format!("复制引擎日志文件句柄失败：{e}"))?;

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
    cmd.env("PYTHONUNBUFFERED", "1");
    cmd.current_dir(work_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file));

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

    let child = cmd
        .spawn()
        .map_err(|e| format!("拉起 Basalt 进程失败：{e}"))?;
    let pid = child.id();

    start_engine_log_tail(engine_log_path.to_path_buf(), false, logs, tail_gen);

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

/// 查找包含 pyproject.toml 的 Basalt 根目录，用于判断是否需要执行 uv sync。
pub fn find_uv_project_dir(
    exe_path: &Path,
    config_path: &Path,
    work_dir: &Path,
) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if !candidates.iter().any(|existing| existing == &p) {
            candidates.push(p);
        }
    };

    if let Some(exe_dir) = exe_path.parent() {
        if exe_dir
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
            && let Some(root) = exe_dir.parent()
        {
            push(root.to_path_buf());
        }
        push(exe_dir.to_path_buf());
    }
    push(work_dir.to_path_buf());
    if let Some(cfg_dir) = config_path.parent() {
        push(cfg_dir.to_path_buf());
    }

    candidates
        .into_iter()
        .find(|dir| dir.join("pyproject.toml").is_file())
}

fn spawn_uv_log_reader<R: Read + Send + 'static>(
    reader: R,
    logs: Arc<LogStore>,
    tail: Arc<Mutex<VecDeque<String>>>,
    is_stderr: bool,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf_reader = BufReader::new(reader);
        let mut raw_buf = Vec::new();
        loop {
            raw_buf.clear();
            match buf_reader.read_until(b'\n', &mut raw_buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let raw = String::from_utf8_lossy(&raw_buf);
                    let cleaned = raw
                        .trim_end_matches('\n')
                        .split('\r')
                        .map(str::trim)
                        .rfind(|s| !s.is_empty());
                    if let Some(text) = cleaned {
                        let low = text.to_ascii_lowercase();
                        let level = if is_stderr
                            && (low.starts_with("error:")
                                || low.contains("failed to ")
                                || low.contains("no such file"))
                        {
                            LogLevel::Error
                        } else if is_stderr && low.starts_with("warning:") {
                            LogLevel::Warn
                        } else {
                            LogLevel::Info
                        };
                        logs.push(level, format!("[uv] {text}"));
                        if let Ok(mut guard) = tail.lock() {
                            if guard.len() >= 8 {
                                guard.pop_front();
                            }
                            guard.push_back(text.to_owned());
                        }
                    }
                }
            }
        }
    })
}

/// 在指定 Basalt 项目目录执行 uv sync，确保本地虚拟环境与依赖已就绪。
pub fn run_uv_sync(
    uv_exe: &Path,
    project_dir: &Path,
    extra_bin_dirs: &[PathBuf],
    logs: Arc<LogStore>,
) -> Result<(), String> {
    if !uv_exe.is_file() {
        return Err(format!("找不到 uv 可执行文件：{}", uv_exe.display()));
    }
    if !project_dir.join("pyproject.toml").is_file() {
        return Err(format!(
            "目录 {} 中未找到 pyproject.toml",
            project_dir.display()
        ));
    }

    let mut path_dirs: Vec<PathBuf> = Vec::new();
    if let Some(uv_dir) = uv_exe.parent()
        && uv_dir.is_dir()
    {
        path_dirs.push(uv_dir.to_path_buf());
    }
    for dir in extra_bin_dirs {
        if dir.is_dir() && !path_dirs.iter().any(|existing| existing == dir) {
            path_dirs.push(dir.clone());
        }
    }
    if let Some(existing) = std::env::var_os("PATH") {
        path_dirs.extend(std::env::split_paths(&existing));
    }
    let child_path = std::env::join_paths(path_dirs)
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    logs.push(
        LogLevel::Info,
        format!(
            "执行依赖同步：\"{}\" sync（目录：{}）",
            uv_exe.display(),
            project_dir.display()
        ),
    );

    let mut cmd = Command::new(uv_exe);
    cmd.arg("sync")
        .current_dir(project_dir)
        .env("NO_COLOR", "1")
        .env("UV_NO_PROGRESS", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if !child_path.is_empty() {
        cmd.env("PATH", &child_path);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 uv sync 失败（{}）：{e}", uv_exe.display()))?;

    let tail: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
    let stdout_handle = child
        .stdout
        .take()
        .map(|out| spawn_uv_log_reader(out, logs.clone(), tail.clone(), false));
    let stderr_handle = child
        .stderr
        .take()
        .map(|err| spawn_uv_log_reader(err, logs.clone(), tail.clone(), true));

    let status = child
        .wait()
        .map_err(|e| format!("等待 uv sync 结束失败：{e}"))?;

    if let Some(h) = stdout_handle {
        let _ = h.join();
    }
    if let Some(h) = stderr_handle {
        let _ = h.join();
    }

    if status.success() {
        logs.push(LogLevel::Success, "uv sync 执行完成，Python 环境已就绪");
        Ok(())
    } else {
        let tail_text = tail
            .lock()
            .map(|g| g.iter().cloned().collect::<Vec<_>>().join(" | "))
            .unwrap_or_default();
        let code_desc = status
            .code()
            .map(|c| format!("退出码 {c}"))
            .unwrap_or_else(|| "被信号终止".to_owned());
        if tail_text.is_empty() {
            Err(format!("uv sync 执行失败（{code_desc}），请查看控制台日志"))
        } else {
            Err(format!("uv sync 执行失败（{code_desc}）：{tail_text}"))
        }
    }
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

    #[test]
    fn tails_shared_engine_log_file_lines() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("basalt_tail_test_{nanos}"));
        let ui_log = root.join("ui.log");
        let eng_log = root.join("engine.log");
        let store = Arc::new(LogStore::new(ui_log));
        let tail_gen = Arc::new(AtomicU64::new(0));

        {
            use std::io::Write;
            let mut f = open_shared_log_for_write(&eng_log).unwrap();
            start_engine_log_tail(eng_log.clone(), false, store.clone(), tail_gen.clone());
            writeln!(f, "[server] loading model weights").unwrap();
            f.flush().unwrap();
            std::thread::sleep(Duration::from_millis(300));
        }

        tail_gen.fetch_add(1, Ordering::SeqCst);
        let (_, entries) = store.snapshot();
        assert!(entries.iter().any(|e| e.text.contains("[server] loading model weights")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn finds_uv_project_dir_above_bin() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("basalt_uv_proj_{nanos}"));
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("basalt.exe");
        let cfg = root.join("basalt_config.json");
        fs::write(&exe, b"").unwrap();
        fs::write(&cfg, b"{}").unwrap();

        assert_eq!(find_uv_project_dir(&exe, &cfg, &bin), None);

        fs::write(root.join("pyproject.toml"), b"[project]\nname = \"basalt\"\n").unwrap();
        assert_eq!(find_uv_project_dir(&exe, &cfg, &bin), Some(root.clone()));

        let _ = fs::remove_dir_all(&root);
    }
}
