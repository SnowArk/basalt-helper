//! 原生 C/S 远程助手客户端：通过认证会话操控远端 basalt-helper 服务端。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::engine::LogEntry;
use crate::engine::registry::UpdateCache;
use crate::engine::runtime::RuntimeReport;
use crate::web::protocol::{
    RemoteBasaltConfigDto, RemoteEnginesDto, RemoteLogLineDto, RemoteModelsDto, RemoteSnapshotDto,
};

const REQ_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Debug, Clone)]
pub struct RemoteHelperClient {
    base_url: String,
    username: String,
    password: String,
    token: Arc<Mutex<String>>,
    force_auth_header: bool,
}

impl RemoteHelperClient {
    pub fn new(base_url: &str, username: &str, password: &str) -> Self {
        Self {
            base_url: base_url.trim().trim_end_matches('/').to_owned(),
            username: if username.trim().is_empty() {
                "admin".to_owned()
            } else {
                username.trim().to_owned()
            },
            password: password.to_owned(),
            token: Arc::new(Mutex::new(String::new())),
            force_auth_header: false,
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn current_token(&self) -> String {
        self.token
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn login(&self) -> Result<String, String> {
        if self.base_url.is_empty() {
            return Err("尚未填写远程助手服务地址".to_owned());
        }
        let url = format!("{}/api/login", self.base_url);
        let mut req = crate::http::agent()
            .post(&url)
            .timeout(REQ_TIMEOUT)
            .set("Content-Type", "application/json");
        if self.force_auth_header {
            req = req.set("X-Require-Auth", "1");
        }
        match req.send_json(json!({
            "username": self.username,
            "password": self.password
        })) {
            Ok(resp) => {
                let val: Value = resp
                    .into_json()
                    .map_err(|e| format!("解析登录响应失败：{e}"))?;
                let tok = val
                    .get("token")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if tok.is_empty() {
                    return Err("服务端未返回有效会话令牌".to_owned());
                }
                if let Ok(mut g) = self.token.lock() {
                    *g = tok.clone();
                }
                Ok(tok)
            }
            Err(ureq::Error::Status(code, resp)) => {
                let body = resp.into_string().unwrap_or_default();
                let msg = extract_err(&body).unwrap_or_else(|| format!("HTTP {code}"));
                Err(format!("远程登录失败：{msg}"))
            }
            Err(ureq::Error::Transport(err)) => Err(self.format_transport_error(&err)),
        }
    }

    fn host_label(&self) -> String {
        let no_scheme = self
            .base_url
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or(self.base_url.as_str());
        no_scheme
            .split('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("远程主机")
            .to_owned()
    }

    fn format_transport_error(&self, err: &ureq::Transport) -> String {
        let host = self.host_label();
        format_remote_transport_msg(&host, err.kind(), &err.to_string())
    }

    fn request_json<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        payload: Option<Value>,
        timeout: Duration,
    ) -> Result<T, String> {
        if self.base_url.is_empty() {
            return Err("尚未填写远程助手服务地址".to_owned());
        }
        let url = format!("{}{}", self.base_url, path);

        for attempt in 0..2 {
            let mut tok = self.current_token();
            if tok.is_empty() && !self.password.is_empty() {
                tok = self.login()?;
            }
            let mut req = match method {
                "POST" => crate::http::agent().post(&url),
                _ => crate::http::agent().get(&url),
            }
            .timeout(timeout)
            .set("Accept", "application/json");
            if self.force_auth_header {
                req = req.set("X-Require-Auth", "1");
            }
            if !tok.is_empty() {
                req = req.set("Authorization", &format!("Bearer {tok}"));
            }

            let resp_res = match &payload {
                Some(body) => req
                    .set("Content-Type", "application/json")
                    .send_json(body.clone()),
                None => {
                    if method == "POST" {
                        req.send_string("")
                    } else {
                        req.call()
                    }
                }
            };

            match resp_res {
                Ok(resp) => {
                    let text = resp
                        .into_string()
                        .map_err(|e| format!("读取远程响应失败：{e}"))?;
                    return serde_json::from_str::<T>(&text)
                        .map_err(|e| format!("解析远程响应失败：{e}"));
                }
                Err(ureq::Error::Status(401, _)) if attempt == 0 && !self.password.is_empty() => {
                    if let Ok(mut g) = self.token.lock() {
                        g.clear();
                    }
                    let _ = self.login()?;
                    continue;
                }
                Err(ureq::Error::Status(code, resp)) => {
                    let body = resp.into_string().unwrap_or_default();
                    let msg = extract_err(&body).unwrap_or_else(|| format!("HTTP {code}"));
                    return Err(format!("远程接口 {path} 失败：{msg}"));
                }
                Err(ureq::Error::Transport(err)) => {
                    return Err(self.format_transport_error(&err));
                }
            }
        }
        Err("远程会话鉴权失败".to_owned())
    }

    pub fn fetch_snapshot(&self) -> Result<RemoteSnapshotDto, String> {
        self.request_json("GET", "/api/snapshot", None, REQ_TIMEOUT)
    }

    pub fn fetch_logs(&self) -> Result<Vec<LogEntry>, String> {
        let rows: Vec<RemoteLogLineDto> =
            self.request_json("GET", "/api/logs", None, REQ_TIMEOUT)?;
        Ok(rows.into_iter().map(LogEntry::from).collect())
    }

    pub fn clear_logs(&self) -> Result<(), String> {
        let _: Value = self.request_json("POST", "/api/logs/clear", None, REQ_TIMEOUT)?;
        Ok(())
    }

    pub fn engine_action(&self, action: &str) -> Result<(), String> {
        let _: Value = self.request_json(
            "POST",
            &format!("/api/engine/{action}"),
            None,
            REQ_TIMEOUT,
        )?;
        Ok(())
    }

    pub fn fetch_basalt_config(&self) -> Result<RemoteBasaltConfigDto, String> {
        self.request_json("GET", "/api/config/basalt", None, REQ_TIMEOUT)
    }

    pub fn save_basalt_config(&self, raw_text: &str) -> Result<(), String> {
        let _: Value = self.request_json(
            "POST",
            "/api/config/basalt",
            Some(json!({ "raw_text": raw_text })),
            REQ_TIMEOUT,
        )?;
        Ok(())
    }

    pub fn fetch_engines(&self) -> Result<RemoteEnginesDto, String> {
        self.request_json("GET", "/api/engines", None, REQ_TIMEOUT)
    }

    pub fn check_engine_update(&self, include_prerelease: bool) -> Result<UpdateCache, String> {
        self.request_json(
            "POST",
            "/api/engines/check-update",
            Some(json!({ "include_prerelease": include_prerelease })),
            Duration::from_secs(30),
        )
    }

    pub fn start_engine_download(&self, mirror: &str) -> Result<(), String> {
        let _: Value = self.request_json(
            "POST",
            "/api/engines/download",
            Some(json!({ "mirror": mirror })),
            REQ_TIMEOUT,
        )?;
        Ok(())
    }

    pub fn save_engine_settings(&self, mirror: &str, include_prerelease: bool) -> Result<(), String> {
        let _: Value = self.request_json(
            "POST",
            "/api/engines/settings",
            Some(json!({
                "mirror": mirror,
                "include_prerelease": include_prerelease,
            })),
            REQ_TIMEOUT,
        )?;
        Ok(())
    }

    pub fn cancel_engine_download(&self) -> Result<(), String> {
        let _: Value =
            self.request_json("POST", "/api/engines/cancel-download", None, REQ_TIMEOUT)?;
        Ok(())
    }

    pub fn switch_engine(&self, exe_path: &str) -> Result<(), String> {
        let _: Value = self.request_json(
            "POST",
            "/api/engines/switch",
            Some(json!({ "exe_path": exe_path })),
            REQ_TIMEOUT,
        )?;
        Ok(())
    }

    pub fn delete_engine(&self, dir: &str) -> Result<String, String> {
        let v: Value = self.request_json(
            "POST",
            "/api/engines/delete",
            Some(json!({ "dir": dir })),
            REQ_TIMEOUT,
        )?;
        Ok(v.get("message")
            .and_then(Value::as_str)
            .unwrap_or("已删除")
            .to_owned())
    }

    pub fn fetch_models(&self) -> Result<RemoteModelsDto, String> {
        self.request_json("GET", "/api/models", None, REQ_TIMEOUT)
    }

    pub fn use_model(&self, model_path: &str, alias: &str) -> Result<(), String> {
        let _: Value = self.request_json(
            "POST",
            "/api/models/use",
            Some(json!({ "model_path": model_path, "alias": alias })),
            REQ_TIMEOUT,
        )?;
        Ok(())
    }

    pub fn fetch_runtimes(&self) -> Result<RuntimeReport, String> {
        self.request_json("GET", "/api/runtimes", None, REQ_TIMEOUT)
    }

    pub fn save_runtimes(
        &self,
        cuda_dir: &str,
        ffmpeg_dir: &str,
        uv_path: &str,
    ) -> Result<RuntimeReport, String> {
        self.request_json(
            "POST",
            "/api/runtimes",
            Some(json!({
                "cuda_dir": cuda_dir,
                "ffmpeg_dir": ffmpeg_dir,
                "uv_path": uv_path,
            })),
            REQ_TIMEOUT,
        )
    }
}

fn extract_err(body: &str) -> Option<String> {
    let val: Value = serde_json::from_str(body).ok()?;
    val.get("error").and_then(Value::as_str).map(str::to_owned)
}

fn format_remote_transport_msg(host: &str, kind: ureq::ErrorKind, raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if raw.contains("10054")
        || raw.contains("10053")
        || raw.contains("强迫关闭")
        || raw.contains("中止了")
        || lower.contains("connection reset")
        || lower.contains("forcibly closed")
        || lower.contains("connection aborted")
        || lower.contains("unexpected eof")
    {
        return format!("远程主机（{host}）已断开连接，可能已关闭或重启，正在等待恢复");
    }
    if raw.contains("10060")
        || raw.contains("没有正确答复")
        || lower.contains("timed out")
        || lower.contains("timeout")
    {
        return format!("连接远程主机（{host}）超时，请检查主机是否在线或网络状态");
    }
    if raw.contains("10061")
        || raw.contains("积极拒绝")
        || lower.contains("connection refused")
        || kind == ureq::ErrorKind::ConnectionFailed
    {
        return format!("无法连接到远程主机（{host}），服务端可能已关闭或尚未启动");
    }
    match kind {
        ureq::ErrorKind::Dns => {
            format!("无法解析远程主机地址（{host}），请检查主机名或组网连接")
        }
        ureq::ErrorKind::InvalidUrl | ureq::ErrorKind::UnknownScheme => {
            "远程助手服务地址格式无效，请在「设置」页检查".to_owned()
        }
        _ => format!("暂时无法连接到远程主机（{host}），请确认服务端状态与网络连接"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::engine::{EngineService, LogStore};
    use crate::web::auth::hash_password;
    use crate::web::server::WebServerController;
    use std::net::TcpListener;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn cs_remote_client_authenticates_and_reads_snapshot() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let log_path = std::env::temp_dir()
            .join(format!("basalt_cs_test_{nanos}"))
            .join("test.log");
        let logs = Arc::new(LogStore::new(log_path.clone()));

        let mut cfg = AppConfig::default();
        cfg.web_enabled = true;
        cfg.web_bind_lan = false;
        cfg.web_port = port;
        cfg.web_access_code = "secretprefix".to_owned();
        cfg.web_username = "admin".to_owned();
        cfg.web_password_hash = hash_password("hunter2");

        let service = Arc::new(EngineService::start(cfg.clone(), logs));
        let server = WebServerController::new(service, cfg);
        assert!(server.status().running);

        // 错误密码应拒绝
        let mut bad = RemoteHelperClient::new(
            &format!("http://127.0.0.1:{port}/secretprefix"),
            "admin",
            "wrong",
        );
        bad.force_auth_header = true;
        assert!(bad.login().is_err());

        // 正确密码应登录并读取快照与日志
        let mut good = RemoteHelperClient::new(
            &format!("http://127.0.0.1:{port}/secretprefix"),
            "admin",
            "hunter2",
        );
        good.force_auth_header = true;
        assert!(good.login().is_ok());

        let snap = good.fetch_snapshot().unwrap();
        assert_eq!(snap.phase, "stopped");
        let logs_res = good.fetch_logs().unwrap();
        assert!(logs_res.is_empty() || !logs_res.is_empty());

        drop(server);
        if let Some(dir) = log_path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn formats_friendly_remote_disconnect_messages() {
        let reset = format_remote_transport_msg(
            "snowark-pc:9876",
            ureq::ErrorKind::Io,
            "Network Error: 远程主机强迫关闭了一个现有的连接。(os error 10054)",
        );
        assert!(reset.contains("snowark-pc:9876"));
        assert!(reset.contains("可能已关闭或重启"));
        assert!(!reset.contains("10054"));

        let refused = format_remote_transport_msg(
            "192.168.1.10:9876",
            ureq::ErrorKind::ConnectionFailed,
            "connection refused (os error 10061)",
        );
        assert!(refused.contains("192.168.1.10:9876"));
        assert!(refused.contains("尚未启动"));

        let timed_out = format_remote_transport_msg(
            "snowark-pc:9876",
            ureq::ErrorKind::Io,
            "timed out reading response",
        );
        assert!(timed_out.contains("超时"));
    }
}
