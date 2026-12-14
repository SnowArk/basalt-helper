//! Basalt HTTP 接口客户端：支持 /health、/v1/status、/v1/load、/v1/unload。

use std::time::Duration;

use serde_json::{Value, json};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
const LOAD_TIMEOUT: Duration = Duration::from_secs(180);
const UNLOAD_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct HealthResponse {
    pub http_status: u16,
    pub status: String,
    pub loaded: bool,
    pub loading: bool,
    pub percent: Option<f64>,
    pub model: String,
    pub max_context: Option<u64>,
    pub api_key_required: bool,
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct EngineGpuInfo {
    pub name: String,
    pub used_mib: Option<f64>,
    pub total_mib: Option<f64>,
    pub util_pct: Option<f64>,
    pub temp_c: Option<f64>,
    pub power_w: Option<f64>,
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct EngineRamInfo {
    pub used_gib: Option<f64>,
    pub total_gib: Option<f64>,
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct EngineStatusResponse {
    pub model: String,
    pub engine_version: String,
    pub loaded: bool,
    pub loading: bool,
    pub load_percent: Option<f64>,
    pub load_kind: String,
    pub asleep: bool,
    pub uptime_s: Option<u64>,
    pub context_native: Option<u64>,
    pub elastic_kv_ceiling: Option<u64>,
    pub running_requests: u64,
    pub queued_requests: u64,
    pub decode_tps: Option<f64>,
    pub prefill_tps: Option<f64>,
    pub draft_offered: Option<u64>,
    pub draft_accepted: Option<u64>,
    pub gpu: Option<EngineGpuInfo>,
    pub ram: Option<EngineRamInfo>,
}

#[derive(Debug, Clone)]
pub struct BasaltClient {
    base_url: String,
    api_key: String,
}

impl BasaltClient {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            api_key: api_key.into().trim().to_owned(),
        }
    }

    fn apply_headers(&self, mut req: ureq::Request) -> ureq::Request {
        req = req.set("Accept", "application/json");
        if !self.api_key.is_empty() {
            req = req
                .set("Authorization", &format!("Bearer {}", self.api_key))
                .set("x-api-key", &self.api_key);
        }
        req
    }

    /// 普通查询超时 5 秒，失败后重试 1 次。
    fn get_json_with_retry(&self, path: &str, accept_503: bool) -> Result<(u16, Value), String> {
        let url = format!("{}{}", self.base_url, path);
        let mut last_err = String::new();
        for attempt in 0..2 {
            let req = self.apply_headers(crate::http::agent().get(&url).timeout(DEFAULT_TIMEOUT));
            match req.call() {
                Ok(resp) => {
                    let code = resp.status();
                    let body = resp
                        .into_string()
                        .map_err(|e| format!("读取响应体失败：{e}"))?;
                    let val: Value = serde_json::from_str(&body)
                        .map_err(|e| format!("解析响应 JSON 失败：{e}"))?;
                    return Ok((code, val));
                }
                Err(ureq::Error::Status(code, resp)) => {
                    let body = resp.into_string().unwrap_or_default();
                    if accept_503 && code == 503
                        && let Ok(val) = serde_json::from_str::<Value>(&body)
                    {
                        return Ok((code, val));
                    }
                    let detail = extract_error_message(&body)
                        .unwrap_or_else(|| format!("HTTP {code}"));
                    last_err = format!("接口 {path} 返回错误（HTTP {code}）：{detail}");
                    // 4xx 属于业务或鉴权错误，无需重试。
                    if (400..500).contains(&code) {
                        return Err(last_err);
                    }
                }
                Err(ureq::Error::Transport(err)) => {
                    last_err = format!("连接 {url} 失败：{err}");
                }
            }
            if attempt == 0 {
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        Err(last_err)
    }

    fn post_json(&self, path: &str, payload: Value, timeout: Duration) -> Result<Value, String> {
        let url = format!("{}{}", self.base_url, path);
        let req = self
            .apply_headers(crate::http::agent().post(&url).timeout(timeout))
            .set("Content-Type", "application/json")
            .set("Connection", "close");
        match req.send_json(payload) {
            Ok(resp) => {
                let body = resp
                    .into_string()
                    .map_err(|e| format!("读取响应体失败：{e}"))?;
                if body.trim().is_empty() {
                    return Ok(json!({}));
                }
                serde_json::from_str::<Value>(&body)
                    .map_err(|e| format!("解析响应 JSON 失败：{e}"))
            }
            Err(ureq::Error::Status(code, resp)) => {
                let body = resp.into_string().unwrap_or_default();
                let detail = extract_error_message(&body).unwrap_or_else(|| body.clone());
                if detail.to_ascii_lowercase().contains("running or queued") {
                    return Err("当前有推理请求正在执行或排队，请稍后再试".to_owned());
                }
                Err(format!("接口 {path} 失败（HTTP {code}）：{detail}"))
            }
            Err(ureq::Error::Transport(err)) => {
                let raw = err.to_string();
                if raw.to_ascii_lowercase().contains("unexpected eof") {
                    Err(format!(
                        "请求 {url} 中断（Unexpected EOF）：Basalt 服务进程可能异常退出或标准输出管道已失效，请点击「重启」重新托管进程"
                    ))
                } else {
                    Err(format!("请求 {url} 失败：{err}"))
                }
            }
        }
    }

    /// GET /health：兼容 200 与 503（启动中或 --health-loading 503）。
    pub fn health(&self) -> Result<HealthResponse, String> {
        let (code, v) = self.get_json_with_retry("/health", true)?;
        let percent = v
            .get("percent")
            .and_then(Value::as_f64)
            .or_else(|| v.get("progress").and_then(Value::as_f64).map(|p| p * 100.0));
        Ok(HealthResponse {
            http_status: code,
            status: v
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("ok")
                .to_owned(),
            loaded: v.get("loaded").and_then(Value::as_bool).unwrap_or(false),
            loading: v.get("loading").and_then(Value::as_bool).unwrap_or(false),
            percent,
            model: v
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            max_context: v.get("max_context").and_then(Value::as_u64),
            api_key_required: v.get("api_key").and_then(Value::as_bool).unwrap_or(false),
        })
    }

    /// GET /v1/status：获取加载详情、上下文容量、最近推理速度与引擎侧硬件信息。
    pub fn status(&self) -> Result<EngineStatusResponse, String> {
        let (_code, v) = self.get_json_with_retry("/v1/status", false)?;
        Ok(parse_v1_status(&v))
    }

    /// GET /metrics：获取引擎遥测原始文本（0.7.1+ 为 JSON 含 experts_map，旧版为 Prometheus 文本）。
    pub fn metrics_raw(&self) -> Result<String, String> {
        let url = format!("{}/metrics", self.base_url);
        let req = self.apply_headers(ureq::get(&url).timeout(DEFAULT_TIMEOUT));
        match req.call() {
            Ok(resp) => resp
                .into_string()
                .map_err(|e| format!("读取 /metrics 响应失败：{e}")),
            Err(ureq::Error::Status(code, _)) => Err(format!("GET /metrics 返回 HTTP {code}")),
            Err(ureq::Error::Transport(err)) => Err(format!("连接 /metrics 失败：{err}")),
        }
    }

    /// POST /v1/unload：卸载模型权重并保留 Basalt 服务进程。
    pub fn unload(&self, model: Option<&str>) -> Result<EngineStatusResponse, String> {
        let payload = match model {
            Some(name) if !name.trim().is_empty() => json!({ "model": name }),
            _ => json!({}),
        };
        let v = self.post_json("/v1/unload", payload, UNLOAD_TIMEOUT)?;
        Ok(parse_v1_status(&v))
    }

    /// POST /v1/load：重新加载模型，服务端同步阻塞直至权重就绪，因此使用长超时。
    pub fn load(&self, model: Option<&str>) -> Result<EngineStatusResponse, String> {
        let payload = match model {
            Some(name) if !name.trim().is_empty() => json!({ "model": name }),
            _ => json!({}),
        };
        let v = self.post_json("/v1/load", payload, LOAD_TIMEOUT)?;
        Ok(parse_v1_status(&v))
    }
}

fn parse_v1_status(v: &Value) -> EngineStatusResponse {
    let load_obj = v.get("load").and_then(Value::as_object);
    let ctx_obj = v.get("context").and_then(Value::as_object);
    let conc_obj = v.get("concurrency").and_then(Value::as_object);
    let timings = v.get("last_timings").and_then(Value::as_object);
    let machine = v.get("machine").and_then(Value::as_object);

    let gpu = machine
        .and_then(|m| m.get("gpu"))
        .and_then(Value::as_object)
        .map(|g| EngineGpuInfo {
            name: g
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            used_mib: g.get("used_mib").and_then(Value::as_f64),
            total_mib: g.get("total_mib").and_then(Value::as_f64),
            util_pct: g.get("util_pct").and_then(Value::as_f64),
            temp_c: g.get("temp_c").and_then(Value::as_f64),
            power_w: g.get("power_w").and_then(Value::as_f64),
        });

    let ram = machine
        .and_then(|m| m.get("ram"))
        .and_then(Value::as_object)
        .map(|r| EngineRamInfo {
            used_gib: r.get("used_gib").and_then(Value::as_f64),
            total_gib: r.get("total_gib").and_then(Value::as_f64),
        });

    EngineStatusResponse {
        model: v
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        engine_version: v
            .get("engine")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        loaded: v.get("loaded").and_then(Value::as_bool).unwrap_or(false),
        loading: v.get("loading").and_then(Value::as_bool).unwrap_or(false),
        load_percent: load_obj.and_then(|l| l.get("percent")).and_then(Value::as_f64),
        load_kind: load_obj
            .and_then(|l| l.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        asleep: v.get("asleep").and_then(Value::as_bool).unwrap_or(false),
        uptime_s: v.get("uptime_s").and_then(Value::as_u64),
        context_native: ctx_obj
            .and_then(|c| c.get("native"))
            .and_then(Value::as_u64)
            .or_else(|| v.get("cache_max_tokens").and_then(Value::as_u64)),
        elastic_kv_ceiling: ctx_obj
            .and_then(|c| c.get("elastic_kv_ceiling"))
            .and_then(Value::as_u64),
        running_requests: conc_obj
            .and_then(|c| c.get("running"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        queued_requests: conc_obj
            .and_then(|c| c.get("queued"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        decode_tps: timings
            .and_then(|t| t.get("predicted_per_second"))
            .and_then(Value::as_f64),
        prefill_tps: timings
            .and_then(|t| t.get("prompt_per_second"))
            .and_then(Value::as_f64),
        draft_offered: timings.and_then(|t| t.get("draft_n")).and_then(Value::as_u64),
        draft_accepted: timings
            .and_then(|t| t.get("draft_n_accepted"))
            .and_then(Value::as_u64),
        gpu,
        ram,
    }
}

fn extract_error_message(body: &str) -> Option<String> {
    let val: Value = serde_json::from_str(body).ok()?;
    val.get("error")
        .and_then(|e| e.get("message").or(Some(e)))
        .and_then(Value::as_str)
        .or_else(|| val.get("message").and_then(Value::as_str))
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn spawn_mock_basalt() -> (String, Arc<AtomicBool>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let loaded = Arc::new(AtomicBool::new(true));
        let loaded_srv = loaded.clone();

        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut data = Vec::new();
                let mut chunk = [0u8; 2048];
                let mut header_end = None;
                let mut content_len = 0usize;
                while let Ok(n) = stream.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    data.extend_from_slice(&chunk[..n]);
                    if header_end.is_none()
                        && let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let hdr_str = String::from_utf8_lossy(&data[..pos]);
                        for line in hdr_str.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && data.len() >= end + content_len
                    {
                        break;
                    }
                }
                let req = String::from_utf8_lossy(&data);
                let first = req.lines().next().unwrap_or("");
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("");

                let (status_line, body) = match (method, path) {
                    ("GET", "/health") => {
                        let is_loaded = loaded_srv.load(Ordering::SeqCst);
                        (
                            "HTTP/1.1 200 OK",
                            json!({
                                "status": "ok",
                                "loaded": is_loaded,
                                "loading": false,
                                "model": "qwen4-35b",
                                "max_context": 32768,
                                "api_key": true
                            })
                            .to_string(),
                        )
                    }
                    ("POST", "/v1/unload") => {
                        if !req.contains("Authorization: Bearer test-key") {
                            (
                                "HTTP/1.1 401 Unauthorized",
                                json!({"error": {"message": "unauthorized"}}).to_string(),
                            )
                        } else {
                            loaded_srv.store(false, Ordering::SeqCst);
                            (
                                "HTTP/1.1 200 OK",
                                json!({"status": "unloaded", "loaded": false, "model": "qwen4-35b"})
                                    .to_string(),
                            )
                        }
                    }
                    ("POST", "/v1/load") => {
                        loaded_srv.store(true, Ordering::SeqCst);
                        (
                            "HTTP/1.1 200 OK",
                            json!({"status": "loaded", "loaded": true, "model": "qwen4-35b"})
                                .to_string(),
                        )
                    }
                    ("GET", "/v1/status") => {
                        let is_loaded = loaded_srv.load(Ordering::SeqCst);
                        (
                            "HTTP/1.1 200 OK",
                            json!({
                                "model": "qwen4-35b",
                                "engine": "0.7.3",
                                "loaded": is_loaded,
                                "loading": false,
                                "uptime_s": 42,
                                "context": { "native": 32768, "elastic_kv_ceiling": 65536 },
                                "concurrency": { "running": 0, "queued": 0 },
                                "last_timings": { "predicted_per_second": 72.5, "prompt_per_second": 640.0 }
                            })
                            .to_string(),
                        )
                    }
                    _ => (
                        "HTTP/1.1 404 Not Found",
                        json!({"error": {"message": "not found"}}).to_string(),
                    ),
                };

                let resp = format!(
                    "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        (format!("http://127.0.0.1:{}", addr.port()), loaded)
    }

    #[test]
    fn mock_health_status_unload_and_load_cycle() {
        let (base, _) = spawn_mock_basalt();
        let client = BasaltClient::new(&base, "test-key");

        let h1 = client.health().unwrap();
        assert!(h1.loaded);
        assert_eq!(h1.model, "qwen4-35b");

        let st = client.status().unwrap();
        assert_eq!(st.engine_version, "0.7.3");
        assert_eq!(st.context_native, Some(32768));
        assert_eq!(st.elastic_kv_ceiling, Some(65536));

        let un = client.unload(None).unwrap();
        assert!(!un.loaded);
        assert!(!client.health().unwrap().loaded);

        let ld = client.load(None).unwrap();
        assert!(ld.loaded);
        assert!(client.health().unwrap().loaded);
    }

    #[test]
    fn rejects_wrong_api_key() {
        let (base, _) = spawn_mock_basalt();
        let client = BasaltClient::new(&base, "wrong-key");
        let err = client.unload(None).unwrap_err();
        assert!(err.contains("401"));
    }

    /// 联机测试：需设置环境变量 BASALT_TEST_URL 与 BASALT_TEST_KEY，并用 `--ignored` 运行。
    /// 测试结束后模型会恢复到测试开始时的加载状态。
    #[test]
    #[ignore]
    fn live_server_load_unload_cycle() {
        let base = std::env::var("BASALT_TEST_URL").expect("BASALT_TEST_URL");
        let key = std::env::var("BASALT_TEST_KEY").unwrap_or_default();
        let client = BasaltClient::new(&base, &key);

        let h0 = client.health().expect("health");
        println!("初始状态：loaded={} model={} ctx={:?}", h0.loaded, h0.model, h0.max_context);
        let st0 = client.status().expect("status");
        println!(
            "引擎 {} | 上下文 {:?} | 弹性上限 {:?} | 运行 {} 排队 {} | 解码 {:?} tok/s | GPU {:?}",
            st0.engine_version,
            st0.context_native,
            st0.elastic_kv_ceiling,
            st0.running_requests,
            st0.queued_requests,
            st0.decode_tps,
            st0.gpu.as_ref().map(|g| (g.used_mib, g.total_mib))
        );
        let was_loaded = h0.loaded;

        if !was_loaded {
            let base2 = base.clone();
            let key2 = key.clone();
            let started = std::time::Instant::now();
            let worker = std::thread::spawn(move || BasaltClient::new(&base2, &key2).load(None));
            while !worker.is_finished() {
                if let Ok(h) = client.health() {
                    println!(
                        "  加载中 {:>4.1}s loading={} percent={:?}",
                        started.elapsed().as_secs_f32(),
                        h.loading,
                        h.percent
                    );
                }
                std::thread::sleep(Duration::from_secs(2));
            }
            let st = worker.join().unwrap().expect("load");
            println!("加载完成，用时 {:.1}s，loaded={}", started.elapsed().as_secs_f32(), st.loaded);
            assert!(st.loaded);
            assert!(client.health().unwrap().loaded);
        }

        let started = std::time::Instant::now();
        let un = client.unload(None).expect("unload");
        println!("卸载完成，用时 {:.1}s，loaded={}", started.elapsed().as_secs_f32(), un.loaded);
        assert!(!un.loaded);
        assert!(!client.health().unwrap().loaded);

        if was_loaded {
            let st = client.load(None).expect("restore load");
            assert!(st.loaded);
            println!("已恢复为加载状态");
        } else {
            println!("已恢复为测试前的已卸载状态");
        }
    }

    #[test]
    fn parses_503_loading_health_response() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let body = json!({
                    "status": "loading",
                    "loaded": false,
                    "loading": true,
                    "percent": 45.0,
                    "model": "qwen4-35b"
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let client = BasaltClient::new(format!("http://127.0.0.1:{}", addr.port()), "");
        let h = client.health().unwrap();
        assert_eq!(h.http_status, 503);
        assert!(h.loading);
        assert!(!h.loaded);
        assert_eq!(h.percent, Some(45.0));
    }
}
