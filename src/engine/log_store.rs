use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use chrono::Local;

const MAX_MEMORY_LINES: usize = 4000;
const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Success,
    Warn,
    Error,
    Engine,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct LogEntry {
    pub seq: u64,
    pub time: String,
    pub level: LogLevel,
    pub text: String,
}

struct Inner {
    seq: u64,
    lines: VecDeque<LogEntry>,
    log_path: PathBuf,
}

pub struct LogStore {
    inner: Mutex<Inner>,
}

impl LogStore {
    pub fn new(log_path: PathBuf) -> Self {
        if let Some(parent) = log_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        Self {
            inner: Mutex::new(Inner {
                seq: 0,
                lines: VecDeque::with_capacity(512),
                log_path,
            }),
        }
    }

    pub fn push(&self, level: LogLevel, text: impl Into<String>) {
        let text = text.into();
        let time = Local::now().format("%H:%M:%S").to_string();
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        guard.seq += 1;
        let seq = guard.seq;
        let line_for_file = format!("[{time}] {text}\n");
        if guard.lines.len() >= MAX_MEMORY_LINES {
            guard.lines.pop_front();
        }
        guard.lines.push_back(LogEntry {
            seq,
            time,
            level,
            text,
        });
        rotate_and_append(&guard.log_path, &line_for_file);
    }

    pub fn push_engine_line(&self, line: &str) {
        let low = line.to_ascii_lowercase();
        let level = if low.contains("[server] error")
            || low.contains("fatal")
            || low.contains("traceback")
            || low.contains("exception")
        {
            LogLevel::Error
        } else if low.contains("[server] warning") || low.contains("warn") {
            LogLevel::Warn
        } else if low.contains("[server] ready")
            || (low.contains("weights") && low.contains("loaded"))
        {
            LogLevel::Success
        } else {
            LogLevel::Engine
        };
        self.push(level, line.to_owned());
    }

    pub fn snapshot(&self) -> (u64, Vec<LogEntry>) {
        let Ok(guard) = self.inner.lock() else {
            return (0, Vec::new());
        };
        (guard.seq, guard.lines.iter().cloned().collect())
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.lines.clear();
        }
    }

    pub fn log_path(&self) -> PathBuf {
        self.inner
            .lock()
            .map(|g| g.log_path.clone())
            .unwrap_or_default()
    }
}

fn rotate_and_append(path: &PathBuf, line: &str) {
    if let Ok(meta) = fs::metadata(path)
        && meta.len() + (line.len() as u64) >= MAX_FILE_BYTES
    {
        let backup = path.with_extension("log.1");
        let _ = fs::remove_file(&backup);
        let _ = fs::rename(path, &backup);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn rotates_file_when_exceeding_five_mb() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("basalt_log_test_{nanos}"));
        let path = dir.join("basalt_helper.log");
        let store = LogStore::new(path.clone());

        fs::write(&path, vec![b'a'; (MAX_FILE_BYTES as usize) - 4]).unwrap();
        store.push(LogLevel::Info, "trigger rotation");

        let backup = path.with_extension("log.1");
        assert!(backup.is_file());
        assert!(fs::metadata(&path).unwrap().len() < 1024);

        let _ = fs::remove_dir_all(&dir);
    }
}
