//! CUDA 13 与 FFmpeg 共享运行库（DLL）目录探测、校验与 PATH 注入辅助模块。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::AppConfig;

pub const CUDA_DOWNLOAD_URL: &str = "https://developer.nvidia.com/cuda-downloads";
pub const FFMPEG_DOWNLOAD_URL: &str = "https://github.com/BtbN/FFmpeg-Builds/releases";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RuntimeProbe {
    pub configured_dir: String,
    pub resolved_bin_dir: String,
    pub source: String,
    pub version_hint: String,
    pub found_dlls: Vec<String>,
    pub missing_items: Vec<String>,
    pub ready: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RuntimeReport {
    pub cuda_dir: String,
    pub ffmpeg_dir: String,
    pub auto_inject: bool,
    pub cuda: RuntimeProbe,
    pub ffmpeg: RuntimeProbe,
}

#[derive(Clone, Copy)]
enum RuntimeKind {
    Cuda,
    Ffmpeg,
}

pub fn inspect_runtimes(cfg: &AppConfig) -> RuntimeReport {
    let anchors = collect_anchor_dirs(cfg);
    let cuda = inspect_one(RuntimeKind::Cuda, cfg.cuda_dir.trim(), &anchors);
    let ffmpeg = inspect_one(RuntimeKind::Ffmpeg, cfg.ffmpeg_dir.trim(), &anchors);
    RuntimeReport {
        cuda_dir: cfg.cuda_dir.clone(),
        ffmpeg_dir: cfg.ffmpeg_dir.clone(),
        auto_inject: cfg.auto_inject_runtime_path,
        cuda,
        ffmpeg,
    }
}

pub fn collect_bin_dirs(report: &RuntimeReport) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for dir_str in [&report.cuda.resolved_bin_dir, &report.ffmpeg.resolved_bin_dir] {
        let trimmed = dir_str.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_dir() && !out.iter().any(|x| x == &p) {
                out.push(p);
            }
        }
    }
    out
}

#[cfg(test)]
pub fn extra_runtime_bin_dirs(cfg: &AppConfig) -> Vec<PathBuf> {
    if !cfg.auto_inject_runtime_path {
        return Vec::new();
    }
    collect_bin_dirs(&inspect_runtimes(cfg))
}

fn collect_anchor_dirs(cfg: &AppConfig) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push = |p: &Path| {
        if p.is_dir() && !out.iter().any(|x| x == p) {
            out.push(p.to_path_buf());
        }
    };

    if let Some(exe) = cfg.resolved_basalt_exe()
        && let Some(exe_dir) = exe.parent()
    {
        push(exe_dir);
        if let Some(p1) = exe_dir.parent() {
            push(p1);
            if let Some(p2) = p1.parent() {
                push(p2);
                if let Some(p3) = p2.parent() {
                    push(p3);
                }
            }
        }
    }
    if let Some(cfg_path) = cfg.resolved_config_path()
        && let Some(cfg_dir) = cfg_path.parent()
    {
        push(cfg_dir);
        if let Some(parent) = cfg_dir.parent() {
            push(parent);
        }
    }
    let work_dir = cfg.resolved_work_dir();
    push(&work_dir);
    if let Some(parent) = work_dir.parent() {
        push(parent);
    }
    let app_dir = AppConfig::app_dir();
    push(&app_dir);
    if let Some(parent) = app_dir.parent() {
        push(parent);
    }
    out
}

fn inspect_one(kind: RuntimeKind, configured: &str, anchors: &[PathBuf]) -> RuntimeProbe {
    if !configured.is_empty() {
        let p = PathBuf::from(configured);
        let candidates = [p.join("bin"), p.clone()];
        for c in &candidates {
            if c.is_dir() {
                let probe = probe_dir_dlls(kind, c, configured, "手动指定");
                if probe.ready || !probe.found_dlls.is_empty() {
                    return probe;
                }
            }
        }
        return RuntimeProbe {
            configured_dir: configured.to_owned(),
            resolved_bin_dir: String::new(),
            source: "手动指定（目录无效或缺少核心 DLL）".to_owned(),
            version_hint: String::new(),
            found_dlls: Vec::new(),
            missing_items: default_missing(kind),
            ready: false,
        };
    }

    let candidates = discover_candidates(kind, anchors);
    let mut best_partial: Option<RuntimeProbe> = None;

    for (dir, source) in candidates {
        let probe = probe_dir_dlls(kind, &dir, "", &source);
        if probe.ready {
            return probe;
        }
        if !probe.found_dlls.is_empty()
            && best_partial
                .as_ref()
                .is_none_or(|b| probe.found_dlls.len() > b.found_dlls.len())
        {
            best_partial = Some(probe);
        }
    }

    best_partial.unwrap_or_else(|| RuntimeProbe {
        configured_dir: String::new(),
        resolved_bin_dir: String::new(),
        source: "未检测到".to_owned(),
        version_hint: String::new(),
        found_dlls: Vec::new(),
        missing_items: default_missing(kind),
        ready: false,
    })
}

fn discover_candidates(kind: RuntimeKind, anchors: &[PathBuf]) -> Vec<(PathBuf, String)> {
    let mut list: Vec<(PathBuf, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |dir: PathBuf, src: &str| {
        if !dir.is_dir() {
            return;
        }
        let key = dir.to_string_lossy().to_ascii_lowercase();
        if seen.insert(key) {
            list.push((dir, src.to_owned()));
        }
    };

    // 1. 优先扫描项目/配置/引擎邻近目录（如 cuda13 / cuda / ffmpeg / runtime\...）
    for anchor in anchors {
        for sub_root in [anchor.clone(), anchor.join("runtime")] {
            let Ok(entries) = fs::read_dir(&sub_root) else {
                continue;
            };
            let mut dirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort_by(|a, b| {
                let na = a.file_name().map(|s| s.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                let nb = b.file_name().map(|s| s.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                // 优先 cuda13 目录
                let pa = na.contains("13");
                let pb = nb.contains("13");
                pb.cmp(&pa).then_with(|| nb.cmp(&na))
            });

            for sub in dirs {
                let name = sub
                    .file_name()
                    .map(|s| s.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                let matched = match kind {
                    RuntimeKind::Cuda => name.starts_with("cuda"),
                    RuntimeKind::Ffmpeg => name.starts_with("ffmpeg"),
                };
                if matched {
                    push(sub.join("bin"), "自动探测（项目目录）");
                    push(sub, "自动探测（项目目录）");
                }
            }
        }
        // 也兼容直接放置在引擎 bin 目录里的同目录 DLL。
        if anchor
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
        {
            push(anchor.clone(), "引擎 bin 同目录");
        }
    }

    // 2. 系统环境变量与常见标准安装目录
    match kind {
        RuntimeKind::Cuda => {
            let mut env_vars: Vec<(String, PathBuf)> = std::env::vars_os()
                .filter_map(|(k, v)| {
                    let ks = k.to_string_lossy().to_ascii_uppercase();
                    if ks == "CUDA_PATH" || ks.starts_with("CUDA_PATH_V") {
                        Some((ks, PathBuf::from(v)))
                    } else {
                        None
                    }
                })
                .collect();
            env_vars.sort_by(|a, b| b.0.contains("V13").cmp(&a.0.contains("V13")).then_with(|| b.0.cmp(&a.0)));
            for (_, p) in env_vars {
                push(p.join("bin"), "系统环境变量 CUDA_PATH");
                push(p, "系统环境变量 CUDA_PATH");
            }

            let cuda_root = Path::new(r"C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA");
            if let Ok(entries) = fs::read_dir(cuda_root) {
                let mut vers: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
                vers.sort_by(|a, b| b.cmp(a));
                for v in vers {
                    push(v.join("bin"), "系统默认 CUDA 安装目录");
                }
            }
        }
        RuntimeKind::Ffmpeg => {
            for std_dir in [
                r"C:\ffmpeg\bin",
                r"C:\Program Files\ffmpeg\bin",
                r"C:\Program Files\FFmpeg\bin",
            ] {
                push(PathBuf::from(std_dir), "系统默认 FFmpeg 目录");
            }
        }
    }

    // 3. 系统 PATH
    if let Some(path_os) = std::env::var_os("PATH") {
        for p in std::env::split_paths(&path_os) {
            push(p, "系统 PATH");
        }
    }

    list
}

fn probe_dir_dlls(
    kind: RuntimeKind,
    dir: &Path,
    configured: &str,
    source: &str,
) -> RuntimeProbe {
    let entries: Vec<String> = fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.to_ascii_lowercase().ends_with(".dll") {
                Some(name)
            } else {
                None
            }
        })
        .collect();

    match kind {
        RuntimeKind::Cuda => {
            let mut found = Vec::new();
            let mut missing = Vec::new();

            let find_name = |exact: &str, prefix: &str| -> Option<String> {
                entries
                    .iter()
                    .find(|n| n.eq_ignore_ascii_case(exact))
                    .cloned()
                    .or_else(|| {
                        entries
                            .iter()
                            .find(|n| n.to_ascii_lowercase().starts_with(prefix))
                            .cloned()
                    })
            };

            let cublas_lt = find_name("cublasLt64_13.dll", "cublaslt64_");
            let cublas = find_name("cublas64_13.dll", "cublas64_");
            let cudart = find_name("cudart64_13.dll", "cudart64_");

            if let Some(n) = &cublas_lt {
                found.push(n.clone());
            } else {
                missing.push("cublasLt64_13.dll".to_owned());
            }
            if let Some(n) = &cublas {
                found.push(n.clone());
            } else {
                missing.push("cublas64_13.dll".to_owned());
            }
            if let Some(n) = &cudart {
                found.push(n.clone());
            } else {
                missing.push("cudart64_13.dll".to_owned());
            }

            let has_cuda13_cublas = cublas_lt
                .as_deref()
                .is_some_and(|n| n.to_ascii_lowercase().contains("_13"));
            let ready = cublas_lt.is_some() && cublas.is_some() && (has_cuda13_cublas || cudart.is_some());
            let version_hint = if has_cuda13_cublas {
                "CUDA 13".to_owned()
            } else if let Some(n) = cublas_lt.as_deref().or(cudart.as_deref()) {
                format!("CUDA ({n})")
            } else {
                String::new()
            };

            RuntimeProbe {
                configured_dir: configured.to_owned(),
                resolved_bin_dir: if found.is_empty() {
                    String::new()
                } else {
                    dir.display().to_string()
                },
                source: source.to_owned(),
                version_hint,
                found_dlls: found,
                missing_items: missing,
                ready,
            }
        }
        RuntimeKind::Ffmpeg => {
            let mut found = Vec::new();
            let mut missing = Vec::new();
            let find_prefix = |prefix: &str| -> Option<String> {
                entries
                    .iter()
                    .find(|n| n.to_ascii_lowercase().starts_with(prefix))
                    .cloned()
            };

            let avcodec = find_prefix("avcodec-");
            let avformat = find_prefix("avformat-");
            let avutil = find_prefix("avutil-");
            let swresample = find_prefix("swresample-");
            let swscale = find_prefix("swscale-");

            for (opt, desc) in [
                (&avcodec, "avcodec-*.dll"),
                (&avformat, "avformat-*.dll"),
                (&avutil, "avutil-*.dll"),
            ] {
                if let Some(n) = opt {
                    found.push(n.clone());
                } else {
                    missing.push(desc.to_owned());
                }
            }
            for opt in [&swresample, &swscale] {
                if let Some(n) = opt {
                    found.push(n.clone());
                }
            }

            let ready = avcodec.is_some() && avformat.is_some() && avutil.is_some();
            let version_hint = avcodec
                .as_deref()
                .map(|n| format!("FFmpeg Shared ({n})"))
                .unwrap_or_default();

            RuntimeProbe {
                configured_dir: configured.to_owned(),
                resolved_bin_dir: if found.is_empty() {
                    String::new()
                } else {
                    dir.display().to_string()
                },
                source: source.to_owned(),
                version_hint,
                found_dlls: found,
                missing_items: missing,
                ready,
            }
        }
    }
}

fn default_missing(kind: RuntimeKind) -> Vec<String> {
    match kind {
        RuntimeKind::Cuda => vec![
            "cublasLt64_13.dll".to_owned(),
            "cublas64_13.dll".to_owned(),
            "cudart64_13.dll".to_owned(),
        ],
        RuntimeKind::Ffmpeg => vec![
            "avcodec-*.dll".to_owned(),
            "avformat-*.dll".to_owned(),
            "avutil-*.dll".to_owned(),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn detects_cuda13_and_ffmpeg_in_project_dirs() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("basalt_rt_test_{nanos}"));
        let cuda_bin = root.join("cuda13").join("bin");
        let ff_bin = root.join("ffmpeg").join("bin");
        fs::create_dir_all(&cuda_bin).unwrap();
        fs::create_dir_all(&ff_bin).unwrap();
        fs::write(root.join("basalt_config.json"), b"{}").unwrap();
        fs::write(cuda_bin.join("cublasLt64_13.dll"), b"").unwrap();
        fs::write(cuda_bin.join("cublas64_13.dll"), b"").unwrap();
        fs::write(cuda_bin.join("cudart64_13.dll"), b"").unwrap();
        fs::write(ff_bin.join("avcodec-62.dll"), b"").unwrap();
        fs::write(ff_bin.join("avformat-62.dll"), b"").unwrap();
        fs::write(ff_bin.join("avutil-60.dll"), b"").unwrap();

        let cfg = AppConfig {
            config_path: root.join("basalt_config.json").display().to_string(),
            auto_inject_runtime_path: true,
            ..AppConfig::default()
        };
        let report = inspect_runtimes(&cfg);
        assert!(report.cuda.ready);
        assert_eq!(PathBuf::from(&report.cuda.resolved_bin_dir), cuda_bin);
        assert!(report.ffmpeg.ready);
        assert_eq!(PathBuf::from(&report.ffmpeg.resolved_bin_dir), ff_bin);

        let extras = extra_runtime_bin_dirs(&cfg);
        assert_eq!(extras, vec![cuda_bin, ff_bin]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reports_missing_when_configured_dir_lacks_dlls() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("basalt_rt_miss_{nanos}"));
        fs::create_dir_all(&root).unwrap();

        let cfg = AppConfig {
            cuda_dir: root.display().to_string(),
            ffmpeg_dir: root.display().to_string(),
            ..AppConfig::default()
        };
        let report = inspect_runtimes(&cfg);
        assert!(!report.cuda.ready);
        assert!(!report.cuda.missing_items.is_empty());
        assert!(!report.ffmpeg.ready);
        assert!(!report.ffmpeg.missing_items.is_empty());

        let _ = fs::remove_dir_all(&root);
    }
}
