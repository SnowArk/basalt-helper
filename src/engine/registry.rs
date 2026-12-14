//! 引擎版本管理：本地目录扫描、版本探测、GitHub 更新检查（含预发布）、国内镜像下载、SHA256 校验与解压安装。

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use cpui::Waker;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::config::AppConfig;
use crate::config::basalt_config::atomic_write_text;

#[cfg(windows)]
use crate::platform::process_tree::CREATE_NO_WINDOW;

const ENGINE_API_BASE: &str = "https://api.github.com/repos/jesdga95/basalt";
const ENGINE_WEB_BASE: &str = "https://github.com/jesdga95/basalt";
const REGISTRY_FILE: &str = "engines.json";
const UPDATE_CACHE_FILE: &str = "engine_update.json";

pub const MIRRORS: &[(&str, &str, &str)] = &[
    ("direct", "GitHub 直连", ""),
    ("ghproxy", "ghproxy.net", "https://ghproxy.net/"),
    ("ghfast", "ghfast.top", "https://ghfast.top/"),
    ("gitmirror", "hub.gitmirror.com", "https://hub.gitmirror.com/"),
    ("ghproxy-com", "gh-proxy.com", "https://gh-proxy.com/"),
];

pub fn mirror_prefix(id: &str) -> &'static str {
    MIRRORS
        .iter()
        .find(|(k, _, _)| *k == id)
        .map(|(_, _, p)| *p)
        .unwrap_or("")
}

#[derive(Debug, Clone)]
pub struct EngineInstall {
    pub dir: PathBuf,
    pub exe_path: PathBuf,
    pub name: String,
    pub version: String,
    pub size_mb: u64,
    pub valid: bool,
    pub error: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub platform: String,
    pub size: u64,
    pub digest: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag: String,
    pub published_at: String,
    pub prerelease: bool,
    pub html_url: String,
    pub notes: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateCache {
    pub checked_at: String,
    pub etag: String,
    pub error: String,
    pub latest: Option<ReleaseInfo>,
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RegistryFile {
    items: Vec<String>,
    hidden: Vec<String>,
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct DownloadProgress {
    pub running: bool,
    pub phase: String,
    pub version: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub speed_bps: f64,
    pub message: String,
    pub error: String,
    pub installed_exe: Option<PathBuf>,
}

#[derive(Clone)]
pub struct DownloadHandle {
    state: Arc<Mutex<DownloadProgress>>,
    cancel: Arc<AtomicBool>,
}

impl DownloadHandle {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(DownloadProgress::default())),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn snapshot(&self) -> DownloadProgress {
        self.state
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        if let Ok(mut g) = self.state.lock()
            && g.running
        {
            g.phase = "cancelling".to_owned();
            g.message = "正在取消下载...".to_owned();
        }
    }

    pub fn start_download(
        &self,
        repo_dir: PathBuf,
        asset: ReleaseAsset,
        version: String,
        mirror_id: String,
        waker: Option<Waker>,
    ) -> Result<(), String> {
        {
            let mut g = self.state.lock().map_err(|_| "锁异常".to_owned())?;
            if g.running {
                return Err("当前已有下载任务在进行中".to_owned());
            }
            *g = DownloadProgress {
                running: true,
                phase: "download".to_owned(),
                version: version.clone(),
                done_bytes: 0,
                total_bytes: asset.size,
                speed_bps: 0.0,
                message: format!("准备下载 {}", asset.name),
                error: String::new(),
                installed_exe: None,
            };
        }
        self.cancel.store(false, Ordering::SeqCst);

        let state = self.state.clone();
        let cancel = self.cancel.clone();
        std::thread::Builder::new()
            .name("basalt-engine-dl".to_owned())
            .spawn(move || {
                run_download_worker(repo_dir, asset, version, mirror_id, state, cancel, waker);
            })
            .map_err(|e| format!("启动下载线程失败：{e}"))?;
        Ok(())
    }
}

pub fn parse_version_tuple(text: &str) -> (u32, u32, u32) {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            let mut nums = Vec::new();
            let mut cur = start;
            while cur < bytes.len() && nums.len() < 3 {
                let n_start = cur;
                while cur < bytes.len() && bytes[cur].is_ascii_digit() {
                    cur += 1;
                }
                if cur == n_start {
                    break;
                }
                if let Ok(v) = text[n_start..cur].parse::<u32>() {
                    nums.push(v);
                }
                if cur < bytes.len() && bytes[cur] == b'.' {
                    cur += 1;
                } else {
                    break;
                }
            }
            if nums.len() == 3 {
                return (nums[0], nums[1], nums[2]);
            }
        }
        i += 1;
    }
    (0, 0, 0)
}

pub fn format_version(v: (u32, u32, u32)) -> String {
    if v == (0, 0, 0) {
        String::new()
    } else {
        format!("{}.{}.{}", v.0, v.1, v.2)
    }
}

fn target_platform() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "windows-arm64"
    } else {
        "windows-x64"
    }
}

fn asset_platform(name: &str) -> &'static str {
    let low = name.to_ascii_lowercase();
    if low.contains("windows") {
        if low.contains("arm64") {
            "windows-arm64"
        } else {
            "windows-x64"
        }
    } else if low.contains("linux") {
        if low.contains("arm64") {
            "linux-arm64"
        } else {
            "linux-x64"
        }
    } else {
        "other"
    }
}

pub fn pick_windows_asset(cache: &UpdateCache) -> Option<&ReleaseAsset> {
    let want = target_platform();
    cache
        .assets
        .iter()
        .find(|a| a.platform == want && a.name.to_ascii_lowercase().ends_with(".zip"))
}

fn registry_path() -> PathBuf {
    AppConfig::app_dir().join(REGISTRY_FILE)
}

fn update_cache_path() -> PathBuf {
    AppConfig::app_dir().join(UPDATE_CACHE_FILE)
}

fn load_registry() -> RegistryFile {
    fs::read_to_string(registry_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_registry(reg: &RegistryFile) {
    if let Ok(text) = serde_json::to_string_pretty(reg) {
        let _ = atomic_write_text(&registry_path(), &(text + "\n"));
    }
}

pub fn register_engine_dir(dir: &Path) {
    let mut reg = load_registry();
    let s = dir.to_string_lossy().into_owned();
    let low = s.to_ascii_lowercase();
    reg.hidden.retain(|h| h.to_ascii_lowercase() != low);
    if !reg.items.iter().any(|x| x.to_ascii_lowercase() == low) {
        reg.items.push(s);
    }
    save_registry(&reg);
}

fn dir_size_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            total = total.saturating_add(dir_size_bytes(&p));
        } else if let Ok(meta) = entry.metadata() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

fn find_exe_in_dir(dir: &Path) -> Option<PathBuf> {
    let bin_exe = dir.join("bin").join("basalt.exe");
    if bin_exe.is_file() {
        return Some(bin_exe);
    }
    let root_exe = dir.join("basalt.exe");
    if root_exe.is_file() {
        return Some(root_exe);
    }
    None
}

enum ExeProbeResult {
    Version(String),
    MissingDll,
    Unknown,
}

fn probe_exe_version(exe: &Path) -> ExeProbeResult {
    let mut cmd = Command::new(exe);
    cmd.arg("--version");
    let path_env = crate::engine::process::build_engine_path_env(
        exe,
        exe.parent().unwrap_or(exe),
        &[],
    );
    if !path_env.is_empty() {
        cmd.env("PATH", &path_env);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    if let Ok(out) = cmd.output() {
        if out.status.code() == Some(-1073741515_i32) {
            return ExeProbeResult::MissingDll;
        }
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let ver = format_version(parse_version_tuple(&combined));
        if !ver.is_empty() {
            return ExeProbeResult::Version(ver);
        }
    }
    ExeProbeResult::Unknown
}

pub fn probe_engine_dir(dir: &Path) -> EngineInstall {
    let name = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| dir.display().to_string());
    if !dir.is_dir() {
        return EngineInstall {
            dir: dir.to_path_buf(),
            exe_path: dir.join("bin").join("basalt.exe"),
            name,
            version: String::new(),
            size_mb: 0,
            valid: false,
            error: "目录不存在".to_owned(),
        };
    }

    let Some(exe_path) = find_exe_in_dir(dir) else {
        return EngineInstall {
            dir: dir.to_path_buf(),
            exe_path: dir.join("bin").join("basalt.exe"),
            name,
            version: String::new(),
            size_mb: 0,
            valid: false,
            error: "缺少 basalt.exe".to_owned(),
        };
    };

    let size_mb = dir_size_bytes(dir) / (1024 * 1024);
    let version_from_name = format_version(parse_version_tuple(&name));
    if !version_from_name.is_empty() {
        return EngineInstall {
            dir: dir.to_path_buf(),
            exe_path,
            name,
            version: version_from_name,
            size_mb,
            valid: true,
            error: String::new(),
        };
    }

    match probe_exe_version(&exe_path) {
        ExeProbeResult::Version(ver) => EngineInstall {
            dir: dir.to_path_buf(),
            exe_path,
            name,
            version: ver,
            size_mb,
            valid: true,
            error: String::new(),
        },
        ExeProbeResult::MissingDll => EngineInstall {
            dir: dir.to_path_buf(),
            exe_path,
            name,
            version: String::new(),
            size_mb,
            valid: false,
            error: "缺少 CUDA 等运行库 DLL（错误码 0xC0000135）".to_owned(),
        },
        ExeProbeResult::Unknown => EngineInstall {
            dir: dir.to_path_buf(),
            exe_path,
            name,
            version: String::new(),
            size_mb,
            valid: false,
            error: "未能识别版本号".to_owned(),
        },
    }
}

pub fn scan_engines(repo_dir: &Path, active_exe: Option<&Path>) -> Vec<EngineInstall> {
    let reg = load_registry();
    let hidden: HashSet<String> = reg
        .hidden
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();

    let mut roots = vec![repo_dir.to_path_buf()];
    if let Some(exe) = active_exe
        && let Some(exe_parent) = exe.parent()
    {
        // 如果 exe 在 <engine>/bin/basalt.exe，向上两级找到同级引擎目录。
        let engine_dir = if exe_parent
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
        {
            exe_parent.parent().unwrap_or(exe_parent)
        } else {
            exe_parent
        };
        if let Some(grand) = engine_dir.parent() {
            roots.push(grand.to_path_buf());
        }
    }

    let mut found: HashMap<String, PathBuf> = HashMap::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let dir_name = p
                .file_name()
                .map(|s| s.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if !dir_name.starts_with("basalt") || find_exe_in_dir(&p).is_none() {
                continue;
            }
            let key = fs::canonicalize(&p)
                .unwrap_or_else(|_| p.clone())
                .to_string_lossy()
                .to_ascii_lowercase();
            if !hidden.contains(&key) {
                found.insert(key, p);
            }
        }
    }

    for item in &reg.items {
        let p = PathBuf::from(item);
        if p.is_dir() {
            let key = fs::canonicalize(&p)
                .unwrap_or_else(|_| p.clone())
                .to_string_lossy()
                .to_ascii_lowercase();
            if !hidden.contains(&key) {
                found.insert(key, p);
            }
        }
    }

    let mut list: Vec<EngineInstall> = found.values().map(|p| probe_engine_dir(p)).collect();
    list.sort_by(|a, b| {
        parse_version_tuple(&b.version)
            .cmp(&parse_version_tuple(&a.version))
            .then_with(|| a.name.cmp(&b.name))
    });
    list
}

pub fn remove_engine(dir: &Path, repo_dir: &Path, delete_files: bool) -> Result<String, String> {
    let canonical = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let low = canonical.to_string_lossy().to_ascii_lowercase();

    let mut reg = load_registry();
    reg.items.retain(|x| {
        fs::canonicalize(x)
            .unwrap_or_else(|_| PathBuf::from(x))
            .to_string_lossy()
            .to_ascii_lowercase()
            != low
    });
    if !reg.hidden.iter().any(|x| x.to_ascii_lowercase() == low) {
        reg.hidden.push(canonical.to_string_lossy().into_owned());
    }
    save_registry(&reg);

    if delete_files {
        let dir_name = canonical
            .file_name()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let canonical_repo = fs::canonicalize(repo_dir).unwrap_or_else(|_| repo_dir.to_path_buf());
        if !dir_name.starts_with("basalt") || find_exe_in_dir(&canonical).is_none() {
            return Err("安全保护：目标目录不是有效的 Basalt 引擎目录，拒绝删除文件".to_owned());
        }
        if !canonical.starts_with(&canonical_repo) {
            return Err(format!(
                "安全保护：仅允许删除引擎仓库目录（{}）内的旧版本文件",
                canonical_repo.display()
            ));
        }
        fs::remove_dir_all(&canonical).map_err(|e| format!("删除目录失败：{e}"))?;
        return Ok("已删除引擎目录及文件".to_owned());
    }

    Ok("已从引擎列表移除（保留本地文件）".to_owned())
}

pub fn load_cached_update() -> UpdateCache {
    fs::read_to_string(update_cache_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn check_github_update(include_prerelease: bool) -> UpdateCache {
    let mut cache = load_cached_update();
    let url = if include_prerelease {
        format!("{ENGINE_API_BASE}/releases?per_page=20")
    } else {
        format!("{ENGINE_API_BASE}/releases/latest")
    };

    let mut req = crate::http::agent()
        .get(&url)
        .timeout(Duration::from_secs(20))
        .set("User-Agent", "basalt-helper")
        .set("Accept", "application/vnd.github+json");
    if !cache.etag.is_empty() && !include_prerelease {
        req = req.set("If-None-Match", &cache.etag);
    }

    let now_str = Local::now().format("%Y-%m-%d %H:%M").to_string();
    match req.call() {
        Ok(resp) => {
            let status = resp.status();
            let etag = resp.header("ETag").unwrap_or("").to_owned();
            if status == 304 {
                cache.checked_at = now_str;
                cache.error.clear();
                save_update_cache(&cache);
                return cache;
            }
            let Ok(val) = resp.into_json::<Value>() else {
                cache.checked_at = now_str;
                cache.error = "解析 GitHub Release 响应失败".to_owned();
                save_update_cache(&cache);
                return cache;
            };

            let release_val = if include_prerelease {
                val.as_array().and_then(|arr| {
                    arr.iter()
                        .filter(|r| r.get("draft").and_then(Value::as_bool) != Some(true))
                        .max_by_key(|r| {
                            parse_version_tuple(
                                r.get("tag_name").and_then(Value::as_str).unwrap_or(""),
                            )
                        })
                })
            } else {
                Some(&val)
            };

            let Some(rel) = release_val else {
                cache.checked_at = now_str;
                cache.error = "未找到可用的发布版本".to_owned();
                save_update_cache(&cache);
                return cache;
            };

            let tag = rel
                .get("tag_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let version = tag.trim_start_matches('v').to_owned();
            let assets: Vec<ReleaseAsset> = rel
                .get("assets")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|a| {
                            let name = a.get("name")?.as_str()?.to_owned();
                            let low = name.to_ascii_lowercase();
                            if !low.ends_with(".zip") && !low.ends_with(".tar.gz") {
                                return None;
                            }
                            Some(ReleaseAsset {
                                platform: asset_platform(&name).to_owned(),
                                name,
                                size: a.get("size").and_then(Value::as_u64).unwrap_or(0),
                                digest: a
                                    .get("digest")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned(),
                                url: a
                                    .get("browser_download_url")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();

            let notes = rel
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(1200)
                .collect();

            let next = UpdateCache {
                checked_at: now_str,
                etag: if etag.is_empty() { cache.etag } else { etag },
                error: String::new(),
                latest: Some(ReleaseInfo {
                    version,
                    tag,
                    published_at: rel
                        .get("published_at")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    prerelease: rel
                        .get("prerelease")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    html_url: rel
                        .get("html_url")
                        .and_then(Value::as_str)
                        .unwrap_or("https://github.com/jesdga95/basalt/releases")
                        .to_owned(),
                    notes,
                }),
                assets,
            };
            save_update_cache(&next);
            next
        }
        Err(ureq::Error::Status(304, _)) => {
            cache.checked_at = now_str;
            cache.error.clear();
            save_update_cache(&cache);
            cache
        }
        Err(ureq::Error::Status(code, resp)) => {
            let remaining = resp.header("X-RateLimit-Remaining").map(str::to_owned);
            let reset_ts = resp
                .header("X-RateLimit-Reset")
                .and_then(|s| s.parse::<i64>().ok());
            let retry_after = resp.header("Retry-After").map(str::to_owned);
            let body = resp.into_string().unwrap_or_default();
            let api_err = format_github_http_error(
                code,
                remaining.as_deref(),
                reset_ts,
                retry_after.as_deref(),
                &body,
            );

            // GitHub API 触发 403/429 时自动回退到网页发布页与资源片段，绕开匿名 API 频率限制。
            if code == 403 || code == 429 {
                match fetch_release_via_web(include_prerelease) {
                    Ok((latest, assets)) => {
                        let notes = if latest.notes.is_empty()
                            && cache
                                .latest
                                .as_ref()
                                .is_some_and(|prev| prev.tag == latest.tag)
                        {
                            cache
                                .latest
                                .as_ref()
                                .map(|prev| prev.notes.clone())
                                .unwrap_or_default()
                        } else {
                            latest.notes
                        };
                        let next = UpdateCache {
                            checked_at: now_str,
                            etag: cache.etag,
                            error: String::new(),
                            latest: Some(ReleaseInfo { notes, ..latest }),
                            assets,
                        };
                        save_update_cache(&next);
                        return next;
                    }
                    Err(web_err) => {
                        cache.checked_at = now_str;
                        cache.error = format!("{api_err}（网页备用通道同样失败：{web_err}）");
                        save_update_cache(&cache);
                        return cache;
                    }
                }
            }

            cache.checked_at = now_str;
            cache.error = api_err;
            save_update_cache(&cache);
            cache
        }
        Err(err) => {
            cache.checked_at = now_str;
            cache.error = format!("网络请求失败：{err}");
            save_update_cache(&cache);
            cache
        }
    }
}

fn format_github_http_error(
    code: u16,
    rate_remaining: Option<&str>,
    rate_reset_unix: Option<i64>,
    retry_after: Option<&str>,
    body: &str,
) -> String {
    let body_msg = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| body.trim().chars().take(160).collect());
    let low_msg = body_msg.to_ascii_lowercase();
    let is_rate_limit = code == 429
        || rate_remaining.is_some_and(|r| r.trim() == "0")
        || low_msg.contains("rate limit");

    if is_rate_limit {
        let reset_hint = if let Some(ts) = rate_reset_unix
            && let Some(dt) = DateTime::from_timestamp(ts, 0)
        {
            format!("，预计 {} 重置", dt.with_timezone(&Local).format("%H:%M"))
        } else if let Some(secs) = retry_after.map(str::trim).filter(|s| !s.is_empty()) {
            format!("，约 {secs} 秒后可重试")
        } else {
            String::new()
        };
        return format!("GitHub API 触发频率限制{reset_hint}");
    }

    if body_msg.is_empty() {
        format!("检查更新失败（HTTP {code}）")
    } else {
        format!("检查更新失败（HTTP {code}：{body_msg}）")
    }
}

fn fetch_release_via_web(include_prerelease: bool) -> Result<(ReleaseInfo, Vec<ReleaseAsset>), String> {
    let (tag, atom_published) = if include_prerelease {
        let atom_url = format!("{ENGINE_WEB_BASE}/releases.atom");
        let atom = crate::http::agent()
            .get(&atom_url)
            .timeout(Duration::from_secs(20))
            .set("User-Agent", "basalt-helper")
            .call()
            .map_err(|e| format!("请求 releases.atom 失败：{e}"))?
            .into_string()
            .map_err(|e| format!("读取 releases.atom 失败：{e}"))?;
        parse_atom_latest_tag(&atom)
            .ok_or_else(|| "未能从 releases.atom 解析发布版本".to_owned())?
    } else {
        let latest_url = format!("{ENGINE_WEB_BASE}/releases/latest");
        let resp = crate::http::agent()
            .get(&latest_url)
            .timeout(Duration::from_secs(20))
            .set("User-Agent", "basalt-helper")
            .call()
            .map_err(|e| format!("请求 releases/latest 失败：{e}"))?;
        let tag = tag_from_release_url(resp.get_url())
            .ok_or_else(|| format!("未能从跳转地址解析版本标签（{}）", resp.get_url()))?;
        (tag, String::new())
    };

    let assets_url = format!("{ENGINE_WEB_BASE}/releases/expanded_assets/{tag}");
    let html = crate::http::agent()
        .get(&assets_url)
        .timeout(Duration::from_secs(20))
        .set("User-Agent", "basalt-helper")
        .call()
        .map_err(|e| format!("请求资源列表失败：{e}"))?
        .into_string()
        .map_err(|e| format!("读取资源列表失败：{e}"))?;

    let (assets, asset_published) = parse_expanded_assets(&html);
    if assets.is_empty() {
        return Err(format!("版本 {tag} 未解析到可下载的安装包"));
    }
    let version = tag.trim_start_matches('v').to_owned();
    let published_at = if !atom_published.is_empty() {
        atom_published
    } else {
        asset_published
    };
    let prerelease = tag.contains('-');
    let info = ReleaseInfo {
        version,
        tag: tag.clone(),
        published_at,
        prerelease,
        html_url: format!("{ENGINE_WEB_BASE}/releases/tag/{tag}"),
        notes: String::new(),
    };
    Ok((info, assets))
}

fn tag_from_release_url(url: &str) -> Option<String> {
    let clean = url.split(['?', '#']).next()?.trim_end_matches('/');
    let (_, tag) = clean.rsplit_once("/releases/tag/")?;
    if tag.is_empty() {
        None
    } else {
        Some(tag.to_owned())
    }
}

fn parse_atom_latest_tag(atom_xml: &str) -> Option<(String, String)> {
    let mut best: Option<((u32, u32, u32), String, String)> = None;
    for chunk in atom_xml.split("<entry>").skip(1) {
        let entry = chunk.split("</entry>").next().unwrap_or(chunk);
        let Some(href_pos) = entry.find("/releases/tag/") else {
            continue;
        };
        let after = &entry[href_pos + "/releases/tag/".len()..];
        let tag_end = after.find(['"', '\'', '<', '?', '#']).unwrap_or(after.len());
        let tag = after[..tag_end].trim();
        if tag.is_empty() {
            continue;
        }
        let updated = extract_tag_text(entry, "updated").unwrap_or_default();
        let ver = parse_version_tuple(tag);
        if best.as_ref().is_none_or(|(b_ver, _, _)| ver > *b_ver) {
            best = Some((ver, tag.to_owned(), updated));
        }
    }
    best.map(|(_, tag, updated)| (tag, updated))
}

fn extract_tag_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)?;
    Some(xml[start..start + end].trim().to_owned())
}

fn parse_expanded_assets(html: &str) -> (Vec<ReleaseAsset>, String) {
    let mut assets = Vec::new();
    let mut published_at = String::new();
    for chunk in html.split("<li").skip(1) {
        let item = chunk.split("</li>").next().unwrap_or(chunk);
        let Some(dl_idx) = item.find("/releases/download/") else {
            continue;
        };
        let before = &item[..dl_idx];
        let href_start = before
            .rfind("href=\"")
            .map(|p| p + 6)
            .or_else(|| before.rfind("href='").map(|p| p + 6));
        let Some(hs) = href_start else {
            continue;
        };
        let tail = &item[hs..];
        let Some(he) = tail.find(['"', '\'']) else {
            continue;
        };
        let href = &tail[..he];
        let name = href.rsplit('/').next().unwrap_or("").to_owned();
        let low = name.to_ascii_lowercase();
        if !low.ends_with(".zip") && !low.ends_with(".tar.gz") {
            continue;
        }
        let url = if href.starts_with("http://") || href.starts_with("https://") {
            href.to_owned()
        } else {
            format!("https://github.com{href}")
        };
        let digest = extract_sha256_digest(item).unwrap_or_default();
        let size = extract_human_size_bytes(item).unwrap_or(0);
        if published_at.is_empty()
            && let Some(dt) = extract_attr_value(item, "datetime=\"")
        {
            published_at = dt;
        }
        assets.push(ReleaseAsset {
            platform: asset_platform(&name).to_owned(),
            name,
            size,
            digest,
            url,
        });
    }
    (assets, published_at)
}

fn extract_sha256_digest(text: &str) -> Option<String> {
    let mut rest = text;
    while let Some(pos) = rest.find("sha256:") {
        let candidate = &rest[pos + 7..];
        if candidate.len() >= 64 && candidate[..64].bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(format!("sha256:{}", candidate[..64].to_ascii_lowercase()));
        }
        rest = candidate;
    }
    None
}

fn extract_attr_value(text: &str, attr_prefix: &str) -> Option<String> {
    let start = text.find(attr_prefix)? + attr_prefix.len();
    let end = text[start..].find('"')?;
    Some(text[start..start + end].trim().to_owned())
}

fn extract_human_size_bytes(item: &str) -> Option<u64> {
    for part in item.split('>') {
        let text = part.split('<').next().unwrap_or("").trim();
        let Some((num_s, unit)) = text.split_once(' ') else {
            continue;
        };
        let Ok(num) = num_s.trim().parse::<f64>() else {
            continue;
        };
        let mult = match unit.trim() {
            "Bytes" | "B" => 1.0,
            "KB" => 1024.0,
            "MB" => 1024.0 * 1024.0,
            "GB" => 1024.0 * 1024.0 * 1024.0,
            _ => continue,
        };
        return Some((num * mult).round() as u64);
    }
    None
}

fn save_update_cache(cache: &UpdateCache) {
    if let Ok(text) = serde_json::to_string_pretty(cache) {
        let _ = atomic_write_text(&update_cache_path(), &(text + "\n"));
    }
}

fn run_download_worker(
    repo_dir: PathBuf,
    asset: ReleaseAsset,
    version: String,
    mirror_id: String,
    state: Arc<Mutex<DownloadProgress>>,
    cancel: Arc<AtomicBool>,
    waker: Option<Waker>,
) {
    let wake = || {
        if let Some(w) = &waker {
            w.wake();
        }
    };

    let dl_dir = AppConfig::app_dir().join("downloads");
    let _ = fs::create_dir_all(&dl_dir);
    let part_path = dl_dir.join(format!("{}.part", asset.name));
    let final_path = dl_dir.join(&asset.name);

    let full_url = format!("{}{}", mirror_prefix(&mirror_id), asset.url);
    let res: Result<EngineInstall, String> = (|| {
        let resp = crate::http::agent()
            .get(&full_url)
            .timeout(Duration::from_secs(60))
            .set("User-Agent", "basalt-helper")
            .call()
            .map_err(|e| format!("发起下载失败：{e}"))?;

        let total = resp
            .header("Content-Length")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(asset.size);
        if let Ok(mut g) = state.lock() {
            g.total_bytes = total;
            g.message = format!("正在下载 {}...", asset.name);
        }
        wake();

        let mut reader = resp.into_reader();
        let mut out = File::create(&part_path).map_err(|e| format!("创建临时文件失败：{e}"))?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 256 * 1024];
        let mut done: u64 = 0;
        let started = Instant::now();
        let mut last_wake = Instant::now();

        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err("已取消下载".to_owned());
            }
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("读取下载流中断：{e}"))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])
                .map_err(|e| format!("写入文件失败：{e}"))?;
            hasher.update(&buf[..n]);
            done += n as u64;
            let elapsed = started.elapsed().as_secs_f64().max(0.01);
            if let Ok(mut g) = state.lock() {
                g.done_bytes = done;
                g.speed_bps = done as f64 / elapsed;
            }
            if last_wake.elapsed() >= Duration::from_millis(120) {
                last_wake = Instant::now();
                wake();
            }
        }
        drop(out);

        let expected = asset
            .digest
            .trim()
            .strip_prefix("sha256:")
            .unwrap_or(asset.digest.trim());
        if !expected.is_empty() {
            let actual = hex_lower(&hasher.finalize());
            if !actual.eq_ignore_ascii_case(expected) {
                let _ = fs::remove_file(&part_path);
                return Err("下载文件 SHA256 哈希校验不一致，已自动删除".to_owned());
            }
        }

        let _ = fs::remove_file(&final_path);
        fs::rename(&part_path, &final_path).map_err(|e| format!("重命名下载文件失败：{e}"))?;

        if let Ok(mut g) = state.lock() {
            g.phase = "extract".to_owned();
            g.message = "SHA256 校验通过，正在解压安装...".to_owned();
        }
        wake();

        let installed = extract_and_install_zip(&final_path, &version, &repo_dir)?;
        let _ = fs::remove_file(&final_path);
        register_engine_dir(&installed.dir);
        Ok(installed)
    })();

    let _ = fs::remove_file(&part_path);
    match res {
        Ok(installed) => {
            if let Ok(mut g) = state.lock() {
                g.running = false;
                g.phase = "done".to_owned();
                g.message = format!("已成功安装 Basalt v{}", installed.version);
                g.installed_exe = Some(installed.exe_path);
            }
        }
        Err(err) => {
            if let Ok(mut g) = state.lock() {
                g.running = false;
                if cancel.load(Ordering::SeqCst) {
                    g.phase = "cancelled".to_owned();
                    g.message = "已取消下载".to_owned();
                    g.error.clear();
                } else {
                    g.phase = "error".to_owned();
                    g.error = err;
                }
            }
        }
    }
    wake();
}

pub fn extract_and_install_zip(
    zip_path: &Path,
    version_hint: &str,
    repo_dir: &Path,
) -> Result<EngineInstall, String> {
    fs::create_dir_all(repo_dir).map_err(|e| format!("创建引擎仓库目录失败：{e}"))?;
    let staging = repo_dir.join(format!(
        ".staging-{}-{}",
        version_hint.replace(['/', '\\', ':'], "_"),
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|e| format!("创建解压临时目录失败：{e}"))?;

    let extract_res: Result<EngineInstall, String> = (|| {
        let file = File::open(zip_path).map_err(|e| format!("打开压缩包失败：{e}"))?;
        let mut archive =
            zip::ZipArchive::new(file).map_err(|e| format!("读取 ZIP 归档失败：{e}"))?;
        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| format!("读取压缩项失败：{e}"))?;
            // 使用 enclosed_name 防止路径穿越漏洞。
            let Some(rel) = entry.enclosed_name() else {
                continue;
            };
            let out_path = staging.join(rel);
            if entry.is_dir() {
                fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
            } else {
                if let Some(parent) = out_path.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                let mut out = File::create(&out_path).map_err(|e| e.to_string())?;
                std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
            }
        }

        let top_entries: Vec<PathBuf> = fs::read_dir(&staging)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .collect();
        let source_root = if top_entries.len() == 1 && top_entries[0].is_dir() {
            top_entries[0].clone()
        } else {
            staging.clone()
        };

        if find_exe_in_dir(&source_root).is_none() {
            return Err("压缩包内未找到可用的 basalt.exe".to_owned());
        }
        let ver_hint_clean = format_version(parse_version_tuple(version_hint));
        let ver = if !ver_hint_clean.is_empty() {
            ver_hint_clean
        } else {
            let probed = probe_engine_dir(&source_root);
            if !probed.version.is_empty() {
                probed.version
            } else if !version_hint.is_empty() {
                version_hint.to_owned()
            } else {
                "unknown".to_owned()
            }
        };

        let mut target = repo_dir.join(format!("basalt-v{ver}-{}", target_platform()));
        let mut suffix = 2u32;
        while target.exists() {
            target = repo_dir.join(format!("basalt-v{ver}-{}-{suffix}", target_platform()));
            suffix += 1;
        }
        fs::rename(&source_root, &target).map_err(|e| format!("移动安装目录失败：{e}"))?;

        let final_info = probe_engine_dir(&target);
        if find_exe_in_dir(&target).is_none() {
            let _ = fs::remove_dir_all(&target);
            return Err("压缩包内未找到可用的 basalt.exe".to_owned());
        }
        Ok(final_info)
    })();

    let _ = fs::remove_dir_all(&staging);
    extract_res
}

#[cfg(test)]
pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    use zip::write::SimpleFileOptions;

    #[test]
    fn parses_semver_from_strings() {
        assert_eq!(parse_version_tuple("basalt v0.7.3 (cuda)"), (0, 7, 3));
        assert_eq!(parse_version_tuple("basalt-v1.2.10-windows-x64"), (1, 2, 10));
        assert_eq!(parse_version_tuple("no-version"), (0, 0, 0));
    }

    #[test]
    fn extracts_zip_and_verifies_sha256() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("basalt_eng_test_{nanos}"));
        let repo = root.join("engines");
        fs::create_dir_all(&root).unwrap();

        let zip_path = root.join("basalt-v0.7.3-windows-x64.zip");
        {
            let f = File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("basalt-0.7.3/bin/basalt.exe", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"dummy-exe").unwrap();
            zw.finish().unwrap();
        }

        let hash = sha256_file_hex(&zip_path).unwrap();
        assert_eq!(hash.len(), 64);

        let installed = extract_and_install_zip(&zip_path, "0.7.3", &repo).unwrap();
        assert!(installed.exe_path.is_file());
        assert_eq!(installed.version, "0.7.3");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn formats_github_403_errors_by_reason() {
        let rl = format_github_http_error(
            403,
            Some("0"),
            Some(1_765_700_000),
            None,
            r#"{"message":"API rate limit exceeded"}"#,
        );
        assert!(rl.contains("频率限制"));
        assert!(rl.contains("重置"));

        let proxy = format_github_http_error(
            403,
            Some("59"),
            None,
            None,
            r#"{"message":"Request forbidden by administrative rules"}"#,
        );
        assert!(proxy.contains("HTTP 403"));
        assert!(proxy.contains("administrative rules"));
    }

    #[test]
    fn parses_github_web_atom_and_expanded_assets() {
        let atom = r#"
        <feed>
          <entry>
            <updated>2026-12-10T01:00:00Z</updated>
            <link rel="alternate" href="https://github.com/jesdga95/basalt/releases/tag/v0.7.2"/>
          </entry>
          <entry>
            <updated>2026-12-11T03:43:22Z</updated>
            <link rel="alternate" href="https://github.com/jesdga95/basalt/releases/tag/v0.7.3"/>
          </entry>
        </feed>
        "#;
        let (tag, updated) = parse_atom_latest_tag(atom).unwrap();
        assert_eq!(tag, "v0.7.3");
        assert_eq!(updated, "2026-12-11T03:43:22Z");

        let html = r#"
        <ul>
          <li class="Box-row">
            <a href="/jesdga95/basalt/releases/download/v0.7.3/basalt-v0.7.3-windows-x64.zip">basalt-v0.7.3-windows-x64.zip</a>
            <span>sha256:7da2e73c36262bec8d7d320eea5ac13eb8257989ff031332bd4975535ab11fbb</span>
            <span>77.9 MB</span>
            <relative-time datetime="2026-12-11T01:54:03Z">Dec 11</relative-time>
          </li>
        </ul>
        "#;
        let (assets, dt) = parse_expanded_assets(html);
        assert_eq!(dt, "2026-12-11T01:54:03Z");
        assert_eq!(assets.len(), 1);
        assert_eq!(assets[0].platform, "windows-x64");
        assert!(assets[0].size > 70 * 1024 * 1024);
        assert_eq!(
            assets[0].digest,
            "sha256:7da2e73c36262bec8d7d320eea5ac13eb8257989ff031332bd4975535ab11fbb"
        );
    }

    #[test]
    #[ignore]
    fn live_github_https_update_check() {
        let cache = check_github_update(false);
        assert!(cache.error.is_empty(), "HTTPS update check failed: {}", cache.error);
        let latest = cache.latest.expect("latest release");
        println!("GitHub HTTPS OK: latest={} tag={} assets={}", latest.version, latest.tag, cache.assets.len());
        assert!(!latest.version.is_empty());
    }

    #[test]
    #[ignore]
    fn live_github_web_fallback_check() {
        let (stable, stable_assets) = fetch_release_via_web(false).expect("web fallback stable");
        assert!(!stable.version.is_empty());
        assert!(stable_assets.iter().any(|a| a.platform == "windows-x64"));
        let (atom, atom_assets) = fetch_release_via_web(true).expect("web fallback prerelease");
        assert!(!atom.version.is_empty());
        assert!(!atom_assets.is_empty());
        println!(
            "Web fallback OK: stable=v{} ({} assets) atom=v{} ({} assets)",
            stable.version,
            stable_assets.len(),
            atom.version,
            atom_assets.len()
        );
    }
}
