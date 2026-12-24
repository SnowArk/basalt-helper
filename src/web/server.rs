//! 内嵌轻量 HTTP 管理服务端（同时为浏览器 Web 前端与原生远程 C/S 客户端提供 API）。

use std::io::Read;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::{Value, json};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

use crate::config::AppConfig;
use crate::config::basalt_config::{apply_model_to_basalt_json, atomic_write_text, validate_json};
use crate::engine::registry::{
    DownloadHandle, check_github_update, load_cached_update, pick_windows_asset, remove_engine,
    scan_engines,
};
use crate::engine::runtime::inspect_runtimes;
use crate::engine::{EngineCommand, EngineService, LogLevel};
use crate::model::library::scan_models;
use crate::web::assets::{APP_HTML, LOGIN_HTML};
use crate::web::auth::{AuthStore, SESSION_COOKIE, password_is_set, verify_password};
use crate::web::protocol::{
    RemoteBasaltConfigDto, RemoteDownloadDto, RemoteEngineInstallDto, RemoteEnginesDto,
    RemoteLogLineDto, RemoteModelRecordDto, RemoteModelsDto, RemoteSnapshotDto,
};

#[derive(Debug, Clone, Default)]
pub struct WebServerStatus {
    pub running: bool,
    pub bind_addr: String,
    pub local_url: String,
    pub lan_urls: Vec<String>,
    pub error: Option<String>,
}

struct RunningServer {
    stop: Arc<AtomicBool>,
    server: Arc<Server>,
    handle: Option<JoinHandle<()>>,
    bind_key: (bool, u16),
}

pub struct WebServerController {
    service: Arc<EngineService>,
    app_cfg: Arc<RwLock<AppConfig>>,
    auth: Arc<AuthStore>,
    downloader: Arc<DownloadHandle>,
    running: Option<RunningServer>,
    status: WebServerStatus,
}

impl WebServerController {
    pub fn new(service: Arc<EngineService>, initial_cfg: AppConfig) -> Self {
        let app_cfg = service.app_config_arc();
        let downloader = Arc::new(service.engine_downloader());
        let mut ctrl = Self {
            service,
            app_cfg,
            auth: Arc::new(AuthStore::new()),
            downloader,
            running: None,
            status: WebServerStatus::default(),
        };
        ctrl.apply_config(&initial_cfg);
        ctrl
    }

    pub fn auth(&self) -> &Arc<AuthStore> {
        &self.auth
    }

    pub fn status(&self) -> WebServerStatus {
        self.status.clone()
    }

    pub fn apply_config(&mut self, cfg: &AppConfig) {
        if let Ok(mut g) = self.app_cfg.write() {
            *g = cfg.clone();
        }
        let want_key = (cfg.web_bind_lan, cfg.web_port);

        if !cfg.web_enabled {
            self.stop_server();
            self.status = WebServerStatus::default();
            return;
        }

        if let Some(cur) = &self.running
            && cur.bind_key == want_key
        {
            self.refresh_urls(cfg);
            return;
        }

        self.stop_server();

        let host = if cfg.web_bind_lan { "0.0.0.0" } else { "127.0.0.1" };
        let addr = format!("{host}:{}", cfg.web_port);
        match Server::http(&addr) {
            Ok(server) => {
                let server = Arc::new(server);
                let stop = Arc::new(AtomicBool::new(false));
                let srv_clone = server.clone();
                let stop_clone = stop.clone();
                let service = self.service.clone();
                let app_cfg = self.app_cfg.clone();
                let auth = self.auth.clone();
                let dl = self.downloader.clone();

                let handle = std::thread::Builder::new()
                    .name("basalt-web-srv".to_owned())
                    .spawn(move || {
                        while !stop_clone.load(Ordering::SeqCst) {
                            match srv_clone.recv_timeout(Duration::from_millis(300)) {
                                Ok(Some(req)) => {
                                    let svc = service.clone();
                                    let cfg_arc = app_cfg.clone();
                                    let auth_arc = auth.clone();
                                    let dl_arc = dl.clone();
                                    std::thread::spawn(move || {
                                        handle_request(req, &svc, &cfg_arc, &auth_arc, &dl_arc);
                                    });
                                }
                                Ok(None) => {}
                                Err(_) => break,
                            }
                        }
                    })
                    .ok();

                self.service
                    .logs()
                    .push(LogLevel::Success, format!("内嵌远程管理服务已监听 http://{addr}"));
                self.running = Some(RunningServer {
                    stop,
                    server,
                    handle,
                    bind_key: want_key,
                });
                self.status = WebServerStatus {
                    running: true,
                    bind_addr: addr,
                    local_url: String::new(),
                    lan_urls: Vec::new(),
                    error: None,
                };
                self.refresh_urls(cfg);
            }
            Err(err) => {
                let msg = format!("启动内嵌管理服务失败（{addr}）：{err}");
                self.service.logs().push(LogLevel::Error, &msg);
                self.status = WebServerStatus {
                    running: false,
                    bind_addr: addr,
                    local_url: String::new(),
                    lan_urls: Vec::new(),
                    error: Some(msg),
                };
            }
        }
    }

    fn refresh_urls(&mut self, cfg: &AppConfig) {
        let prefix = format_prefix(&cfg.web_access_code);
        self.status.local_url = format!("http://127.0.0.1:{}{prefix}", cfg.web_port);
        if cfg.web_bind_lan {
            let ips = local_ipv4_addrs();
            self.status.lan_urls = ips
                .into_iter()
                .map(|ip| format!("http://{ip}:{}{prefix}", cfg.web_port))
                .collect();
        } else {
            self.status.lan_urls.clear();
        }
    }

    fn stop_server(&mut self) {
        if let Some(mut r) = self.running.take() {
            r.stop.store(true, Ordering::SeqCst);
            r.server.unblock();
            if let Some(h) = r.handle.take() {
                let _ = h.join();
            }
            self.service
                .logs()
                .push(LogLevel::Info, "内嵌远程管理服务已停止");
        }
    }
}

impl Drop for WebServerController {
    fn drop(&mut self) {
        self.stop_server();
    }
}

fn format_prefix(code: &str) -> String {
    let trimmed = code.trim().trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("/{trimmed}")
    }
}

fn is_loopback_peer(req: &Request) -> bool {
    match req.remote_addr() {
        Some(addr) => addr.ip().is_loopback(),
        None => false,
    }
}

fn peer_ip_string(req: &Request) -> String {
    req.remote_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|| "unknown".to_owned())
}

fn extract_session_token(req: &Request) -> String {
    for h in req.headers() {
        let name = h.field.as_str().as_str();
        let val = h.value.as_str();
        if name.eq_ignore_ascii_case("authorization")
            && let Some(tok) = val
                .strip_prefix("Bearer ")
                .or_else(|| val.strip_prefix("bearer "))
        {
            return tok.trim().to_owned();
        }
        if name.eq_ignore_ascii_case("x-basalt-session") {
            return val.trim().to_owned();
        }
        if name.eq_ignore_ascii_case("cookie") {
            for part in val.split(';') {
                if let Some((k, v)) = part.trim().split_once('=')
                    && k.trim() == SESSION_COOKIE
                {
                    return v.trim().to_owned();
                }
            }
        }
    }
    String::new()
}

fn require_auth_header(req: &Request) -> bool {
    req.headers()
        .iter()
        .any(|h| h.field.as_str().as_str().eq_ignore_ascii_case("x-require-auth"))
}

fn strip_access_prefix<'a>(raw_path: &'a str, code: &str, loopback: bool) -> Option<&'a str> {
    let path_only = raw_path.split('?').next().unwrap_or(raw_path);
    let trimmed = code.trim().trim_matches('/');
    if trimmed.is_empty() {
        return Some(path_only);
    }
    let expected = format!("/{trimmed}");
    if path_only == expected {
        return Some("/");
    }
    if let Some(rest) = path_only.strip_prefix(&(expected + "/")) {
        // 返回以 / 开头的切片。
        let offset = path_only.len() - rest.len() - 1;
        return Some(&path_only[offset..]);
    }
    if loopback {
        Some(path_only)
    } else {
        None
    }
}

fn respond_json(req: Request, status: u16, value: &Value) {
    let body = serde_json::to_string(value).unwrap_or_else(|_| "{}".to_owned());
    let mut resp = Response::from_string(body).with_status_code(StatusCode(status));
    if let Ok(h) = Header::from_bytes("Content-Type", "application/json; charset=utf-8") {
        resp = resp.with_header(h);
    }
    let _ = req.respond(resp);
}

fn respond_html(req: Request, status: u16, html: &str) {
    let mut resp = Response::from_string(html).with_status_code(StatusCode(status));
    if let Ok(h) = Header::from_bytes("Content-Type", "text/html; charset=utf-8") {
        resp = resp.with_header(h);
    }
    let _ = req.respond(resp);
}

fn read_json_body(req: &mut Request) -> Result<Value, String> {
    let mut body = String::new();
    req.as_reader()
        .take(4 * 1024 * 1024)
        .read_to_string(&mut body)
        .map_err(|e| format!("读取请求体失败：{e}"))?;
    if body.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(&body).map_err(|e| format!("请求体不是有效 JSON：{e}"))
}

fn handle_request(
    mut req: Request,
    service: &Arc<EngineService>,
    app_cfg: &Arc<RwLock<AppConfig>>,
    auth: &Arc<AuthStore>,
    downloader: &Arc<DownloadHandle>,
) {
    let cfg = app_cfg.read().map(|g| g.clone()).unwrap_or_default();
    let loopback = is_loopback_peer(&req);
    let peer_ip = peer_ip_string(&req);
    let raw_url = req.url().to_owned();

    let Some(path) = strip_access_prefix(&raw_url, &cfg.web_access_code, loopback) else {
        respond_json(req, 404, &json!({ "error": "not found" }));
        return;
    };
    let path = path.to_owned();
    let method = req.method().clone();

    // 公开登录页与登录接口
    if method == Method::Get && (path == "/login" || path == "/login/") {
        respond_html(req, 200, LOGIN_HTML);
        return;
    }

    if method == Method::Post && path == "/api/login" {
        if !password_is_set(&cfg.web_password_hash) {
            respond_json(
                req,
                403,
                &json!({ "error": "服务端尚未设置远程登录密码，请先在服务端「设置」页配置" }),
            );
            return;
        }
        let locked = auth.locked_for_secs(&peer_ip);
        if locked > 0 {
            respond_json(
                req,
                429,
                &json!({ "error": format!("登录失败次数过多，已锁定，请 {locked} 秒后再试") }),
            );
            return;
        }
        let body = match read_json_body(&mut req) {
            Ok(v) => v,
            Err(err) => {
                respond_json(req, 400, &json!({ "error": err }));
                return;
            }
        };
        let u = body.get("username").and_then(Value::as_str).unwrap_or("");
        let p = body.get("password").and_then(Value::as_str).unwrap_or("");
        let expected_u = if cfg.web_username.trim().is_empty() {
            "admin"
        } else {
            cfg.web_username.trim()
        };
        if u == expected_u && verify_password(p, &cfg.web_password_hash) {
            auth.clear_failures(&peer_ip);
            let token = auth.new_session_for(&peer_ip);
            if let Some(w) = service.waker() {
                w.wake();
            }
            let mut resp = Response::from_string(
                json!({ "ok": true, "token": token }).to_string(),
            )
            .with_status_code(StatusCode(200));
            if let Ok(h) = Header::from_bytes("Content-Type", "application/json; charset=utf-8") {
                resp = resp.with_header(h);
            }
            let cookie = format!("{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax");
            if let Ok(h) = Header::from_bytes("Set-Cookie", cookie) {
                resp = resp.with_header(h);
            }
            let _ = req.respond(resp);
        } else {
            let lock_now = auth.note_failure(&peer_ip);
            let msg = if lock_now > 0 {
                format!("用户名或密码错误，已触发安全锁定（{lock_now} 秒）")
            } else {
                "用户名或密码错误".to_owned()
            };
            respond_json(req, 401, &json!({ "error": msg }));
        }
        return;
    }

    if method == Method::Post && path == "/api/logout" {
        let tok = extract_session_token(&req);
        auth.drop_session(&tok);
        if let Some(w) = service.waker() {
            w.wake();
        }
        let mut resp = Response::from_string(json!({ "ok": true }).to_string());
        if let Ok(h) = Header::from_bytes(
            "Set-Cookie",
            format!("{SESSION_COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax"),
        ) {
            resp = resp.with_header(h);
        }
        let _ = req.respond(resp);
        return;
    }

    // 鉴权拦截：非本机连接（或显式要求鉴权时）必须通过会话校验。
    let must_auth = !loopback || require_auth_header(&req);
    let req_tok = extract_session_token(&req);
    if must_auth {
        if !password_is_set(&cfg.web_password_hash) {
            respond_json(
                req,
                403,
                &json!({ "error": "未设置登录密码，已拒绝非本机访问" }),
            );
            return;
        }
        if !auth.touch_session(&req_tok, &peer_ip) {
            if path.starts_with("/api/") {
                respond_json(req, 401, &json!({ "error": "未登录或会话已过期" }));
            } else {
                let prefix = format_prefix(&cfg.web_access_code);
                let mut resp = Response::empty(StatusCode(302));
                if let Ok(h) = Header::from_bytes("Location", format!("{prefix}/login")) {
                    resp = resp.with_header(h);
                }
                let _ = req.respond(resp);
            }
            return;
        }
    } else if path == "/api/snapshot" {
        if req_tok.is_empty() || !auth.touch_session(&req_tok, &peer_ip) {
            auth.touch_anon_client(&peer_ip);
        }
    }

    // 主页 SPA
    if method == Method::Get && (path == "/" || path == "/index.html") {
        respond_html(req, 200, APP_HTML);
        return;
    }

    // 路由分发
    match (method, path.as_str()) {
        (Method::Get, "/api/snapshot") => {
            let snap = service.snapshot();
            let dl_running = downloader.snapshot().running;
            let dto = RemoteSnapshotDto::from_server_state(
                &snap,
                Some(&cfg),
                service.engines_rev(),
                dl_running,
            );
            respond_json(req, 200, &serde_json::to_value(dto).unwrap_or_default());
        }
        (Method::Get, "/api/logs") => {
            let (_seq, entries) = service.logs().snapshot();
            let dtos: Vec<RemoteLogLineDto> = entries.iter().map(RemoteLogLineDto::from).collect();
            respond_json(req, 200, &serde_json::to_value(dtos).unwrap_or_default());
        }
        (Method::Post, "/api/logs/clear") => {
            service.logs().clear();
            respond_json(req, 200, &json!({ "ok": true }));
        }
        (Method::Post, "/api/engine/start") => {
            service.send(EngineCommand::Start);
            respond_json(req, 200, &json!({ "ok": true }));
        }
        (Method::Post, "/api/engine/stop") => {
            service.send(EngineCommand::Stop);
            respond_json(req, 200, &json!({ "ok": true }));
        }
        (Method::Post, "/api/engine/restart") => {
            service.send(EngineCommand::Restart);
            respond_json(req, 200, &json!({ "ok": true }));
        }
        (Method::Post, "/api/engine/unload") => {
            service.send(EngineCommand::UnloadModel);
            respond_json(req, 200, &json!({ "ok": true }));
        }
        (Method::Post, "/api/engine/load") => {
            service.send(EngineCommand::LoadModel);
            respond_json(req, 200, &json!({ "ok": true }));
        }
        (Method::Get, "/api/config/basalt") => {
            let snap = service.snapshot();
            let dto = RemoteBasaltConfigDto {
                path: snap
                    .basalt_config
                    .path
                    .as_ref()
                    .map(|p| p.display().to_string()),
                raw_text: snap.basalt_config.raw_text,
                locked: snap.phase.is_running(),
                error: snap.basalt_config.error,
            };
            respond_json(req, 200, &serde_json::to_value(dto).unwrap_or_default());
        }
        (Method::Post, "/api/config/basalt") => {
            let snap = service.snapshot();
            if snap.phase.is_running() {
                respond_json(req, 409, &json!({ "error": "引擎运行中配置已锁定，请先停止后再修改" }));
                return;
            }
            let Some(cfg_path) = snap.basalt_config.path else {
                respond_json(req, 400, &json!({ "error": "服务端尚未配置原生 basalt_config.json 路径" }));
                return;
            };
            let body = match read_json_body(&mut req) {
                Ok(v) => v,
                Err(err) => {
                    respond_json(req, 400, &json!({ "error": err }));
                    return;
                }
            };
            let Some(raw_text) = body.get("raw_text").and_then(Value::as_str) else {
                respond_json(req, 400, &json!({ "error": "缺少 raw_text 字段" }));
                return;
            };
            if let Err(err) = validate_json(raw_text) {
                respond_json(req, 400, &json!({ "error": format!("JSON 语法错误（{err}）") }));
                return;
            }
            if let Err(err) = atomic_write_text(&cfg_path, raw_text) {
                respond_json(req, 500, &json!({ "error": format!("写回配置失败：{err}") }));
                return;
            }
            service.send(EngineCommand::ReloadBasaltConfig);
            respond_json(req, 200, &json!({ "ok": true }));
        }
        (Method::Get, "/api/engines") => {
            let repo = cfg.resolved_engine_repo_dir();
            let active = cfg.resolved_basalt_exe();
            let list = scan_engines(&repo, active.as_deref());
            let dto = RemoteEnginesDto {
                repo_dir: repo.display().to_string(),
                active_exe: active
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                mirror: cfg.engine_mirror.clone(),
                include_prerelease: cfg.engine_include_prerelease,
                engines: list.iter().map(RemoteEngineInstallDto::from).collect(),
                update_cache: load_cached_update(),
                download: RemoteDownloadDto::from(&downloader.snapshot()),
            };
            respond_json(req, 200, &serde_json::to_value(dto).unwrap_or_default());
        }
        (Method::Post, "/api/engines/check-update") => {
            let body = read_json_body(&mut req).unwrap_or_else(|_| json!({}));
            let include_pre = body
                .get("include_prerelease")
                .and_then(Value::as_bool)
                .unwrap_or(cfg.engine_include_prerelease);
            let cache = check_github_update(include_pre);
            service.bump_engines_rev();
            respond_json(req, 200, &serde_json::to_value(cache).unwrap_or_default());
        }
        (Method::Post, "/api/engines/settings") => {
            let body = match read_json_body(&mut req) {
                Ok(v) => v,
                Err(err) => {
                    respond_json(req, 400, &json!({ "error": err }));
                    return;
                }
            };
            let mut next_cfg = cfg.clone();
            if let Some(m) = body.get("mirror").and_then(Value::as_str) {
                next_cfg.engine_mirror = m.trim().to_owned();
            }
            if let Some(pre) = body.get("include_prerelease").and_then(Value::as_bool) {
                next_cfg.engine_include_prerelease = pre;
            }
            if let Err(err) = next_cfg.save() {
                respond_json(req, 500, &json!({ "error": err }));
                return;
            }
            service.apply_app_config(next_cfg);
            service.bump_engines_rev();
            respond_json(req, 200, &json!({ "ok": true }));
        }
        (Method::Post, "/api/engines/download") => {
            let body = read_json_body(&mut req).unwrap_or_else(|_| json!({}));
            let mirror = body
                .get("mirror")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| cfg.engine_mirror.clone());
            let cache = load_cached_update();
            let Some(latest) = cache.latest.clone() else {
                respond_json(req, 400, &json!({ "error": "请先检查 GitHub 更新" }));
                return;
            };
            let Some(asset) = pick_windows_asset(&cache).cloned() else {
                respond_json(req, 400, &json!({ "error": "未找到 Windows ZIP 安装包" }));
                return;
            };
            match downloader.start_download(
                cfg.resolved_engine_repo_dir(),
                asset,
                latest.version,
                mirror,
                service.waker(),
            ) {
                Ok(()) => {
                    service.bump_engines_rev();
                    respond_json(req, 200, &json!({ "ok": true }));
                }
                Err(err) => respond_json(req, 400, &json!({ "error": err })),
            }
        }
        (Method::Post, "/api/engines/cancel-download") => {
            downloader.cancel();
            service.bump_engines_rev();
            respond_json(req, 200, &json!({ "ok": true }));
        }
        (Method::Post, "/api/engines/switch") => {
            if service.snapshot().phase.is_running() {
                respond_json(req, 409, &json!({ "error": "请先停止 Basalt 再切换引擎版本" }));
                return;
            }
            let body = match read_json_body(&mut req) {
                Ok(v) => v,
                Err(err) => {
                    respond_json(req, 400, &json!({ "error": err }));
                    return;
                }
            };
            let exe = body
                .get("exe_path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if exe.is_empty() {
                respond_json(req, 400, &json!({ "error": "缺少 exe_path" }));
                return;
            }
            let mut next_cfg = cfg.clone();
            next_cfg.basalt_exe = exe.to_owned();
            if let Some(parent) = PathBuf::from(exe).parent() {
                next_cfg.work_dir = parent.to_string_lossy().into_owned();
            }
            if let Err(err) = next_cfg.save() {
                respond_json(req, 500, &json!({ "error": err }));
                return;
            }
            service.apply_app_config(next_cfg);
            service.bump_engines_rev();
            respond_json(req, 200, &json!({ "ok": true }));
        }
        (Method::Post, "/api/engines/delete") => {
            if service.snapshot().phase.is_running() {
                respond_json(req, 409, &json!({ "error": "引擎运行中禁止删除版本目录" }));
                return;
            }
            let body = match read_json_body(&mut req) {
                Ok(v) => v,
                Err(err) => {
                    respond_json(req, 400, &json!({ "error": err }));
                    return;
                }
            };
            let dir = body.get("dir").and_then(Value::as_str).unwrap_or("");
            match remove_engine(&PathBuf::from(dir), &cfg.resolved_engine_repo_dir(), true) {
                Ok(msg) => {
                    service.bump_engines_rev();
                    respond_json(req, 200, &json!({ "ok": true, "message": msg }));
                }
                Err(err) => respond_json(req, 400, &json!({ "error": err })),
            }
        }
        (Method::Get, "/api/runtimes") => {
            let report = inspect_runtimes(&cfg);
            respond_json(req, 200, &serde_json::to_value(report).unwrap_or_default());
        }
        (Method::Post, "/api/runtimes") => {
            let body = match read_json_body(&mut req) {
                Ok(v) => v,
                Err(err) => {
                    respond_json(req, 400, &json!({ "error": err }));
                    return;
                }
            };
            let mut next_cfg = cfg.clone();
            if let Some(cuda) = body.get("cuda_dir").and_then(Value::as_str) {
                next_cfg.cuda_dir = cuda.trim().to_owned();
            }
            if let Some(ff) = body.get("ffmpeg_dir").and_then(Value::as_str) {
                next_cfg.ffmpeg_dir = ff.trim().to_owned();
            }
            if let Some(uv) = body.get("uv_path").and_then(Value::as_str) {
                next_cfg.uv_path = uv.trim().to_owned();
            }
            if let Err(err) = next_cfg.save() {
                respond_json(req, 500, &json!({ "error": err }));
                return;
            }
            let report = inspect_runtimes(&next_cfg);
            service.apply_app_config(next_cfg);
            respond_json(req, 200, &serde_json::to_value(report).unwrap_or_default());
        }
        (Method::Get, "/api/models") => {
            let snap = service.snapshot();
            let active = snap
                .basalt_config
                .summary
                .as_ref()
                .and_then(|s| s.primary_model())
                .map(|m| m.model.clone())
                .unwrap_or_default();
            let list = scan_models(&cfg.model_dirs, Some(active.as_str()));
            let dto = RemoteModelsDto {
                model_dirs: cfg.model_dirs.clone(),
                active_model_path: active,
                models: list.iter().map(RemoteModelRecordDto::from).collect(),
            };
            respond_json(req, 200, &serde_json::to_value(dto).unwrap_or_default());
        }
        (Method::Post, "/api/models/use") => {
            let snap = service.snapshot();
            if snap.phase.is_running() {
                respond_json(req, 409, &json!({ "error": "引擎运行中，请先停止后再切换模型" }));
                return;
            }
            let Some(cfg_path) = snap.basalt_config.path else {
                respond_json(req, 400, &json!({ "error": "服务端尚未配置原生 basalt_config.json" }));
                return;
            };
            let body = match read_json_body(&mut req) {
                Ok(v) => v,
                Err(err) => {
                    respond_json(req, 400, &json!({ "error": err }));
                    return;
                }
            };
            let model_path = body.get("model_path").and_then(Value::as_str).unwrap_or("");
            let alias = body.get("alias").and_then(Value::as_str).unwrap_or("");
            match apply_model_to_basalt_json(&snap.basalt_config.raw_text, model_path, alias)
                .and_then(|u| atomic_write_text(&cfg_path, &u).map_err(|e| e.to_string()))
            {
                Ok(()) => {
                    service.send(EngineCommand::ReloadBasaltConfig);
                    respond_json(req, 200, &json!({ "ok": true }));
                }
                Err(err) => respond_json(req, 400, &json!({ "error": err })),
            }
        }
        (Method::Post, "/api/chat") => {
            // 将对话请求安全代理至服务端本机 Basalt 引擎，直接转发 SSE 流式响应。
            let snap = service.snapshot();
            let body = match read_json_body(&mut req) {
                Ok(v) => v,
                Err(err) => {
                    respond_json(req, 400, &json!({ "error": err }));
                    return;
                }
            };
            let url = format!("{}/v1/chat/completions", snap.api_base.trim_end_matches('/'));
            let mut ureq_req = crate::http::agent()
                .post(&url)
                .timeout(Duration::from_secs(300))
                .set("Content-Type", "application/json")
                .set("Accept", "text/event-stream");
            if !snap.api_key.trim().is_empty() {
                let k = snap.api_key.trim();
                ureq_req = ureq_req
                    .set("Authorization", &format!("Bearer {k}"))
                    .set("x-api-key", k);
            }
            match ureq_req.send_json(body) {
                Ok(upstream) => {
                    let ctype = upstream
                        .header("Content-Type")
                        .unwrap_or("text/event-stream")
                        .to_owned();
                    let mut resp = Response::new(
                        StatusCode(200),
                        Vec::new(),
                        upstream.into_reader(),
                        None,
                        None,
                    );
                    if let Ok(h) = Header::from_bytes("Content-Type", ctype) {
                        resp = resp.with_header(h);
                    }
                    let _ = req.respond(resp);
                }
                Err(ureq::Error::Status(code, r)) => {
                    let msg = r.into_string().unwrap_or_default();
                    respond_json(req, code, &json!({ "error": msg }));
                }
                Err(ureq::Error::Transport(err)) => {
                    respond_json(req, 502, &json!({ "error": format!("连接服务端 Basalt 失败：{err}") }));
                }
            }
        }
        _ => {
            respond_json(req, 404, &json!({ "error": "not found" }));
        }
    }
}

/// 枚举本机可用的局域网 / Tailscale IPv4 地址，供设置页直接展示访问链接。
pub fn local_ipv4_addrs() -> Vec<String> {
    let mut out = Vec::new();
    // 通过 UDP connect 探测默认出口 IP（不发真实数据包）。
    for probe in ["100.100.100.100:53", "223.5.5.5:53", "8.8.8.8:53"] {
        if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0")
            && sock.connect(probe).is_ok()
            && let Ok(local) = sock.local_addr()
            && let IpAddr::V4(v4) = local.ip()
            && !v4.is_loopback()
        {
            let s = v4.to_string();
            if !out.contains(&s) {
                out.push(s);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::LogStore;
    use std::net::TcpListener;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn disabled_web_server_does_not_bind_port() {
        let probe = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let log_path = std::env::temp_dir()
            .join(format!("basalt_web_off_{nanos}"))
            .join("test.log");
        let logs = Arc::new(LogStore::new(log_path.clone()));

        let mut cfg = AppConfig::default();
        cfg.web_enabled = false;
        cfg.web_port = port;
        let svc = Arc::new(EngineService::start(cfg.clone(), logs));
        let ctrl = WebServerController::new(svc, cfg);
        assert!(!ctrl.status().running);

        // 端口未被内嵌服务占用，仍可正常绑定。
        let rebound = TcpListener::bind(("127.0.0.1", port));
        assert!(rebound.is_ok());

        let _ = std::fs::remove_dir_all(log_path.parent().unwrap());
    }
}
