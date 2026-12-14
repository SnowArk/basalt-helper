//! OpenAI 兼容流式对话客户端（POST /v1/chat/completions，SSE 流式读取 + 思考内容 + 性能指标）。

use std::io::{BufRead, BufReader};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use cpui::Waker;
use serde_json::{Value, json};

use crate::engine::client::BasaltClient;

#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
    pub reasoning: String,
    pub metrics: Option<TurnMetrics>,
}

#[derive(Debug, Clone, Default)]
pub struct TurnMetrics {
    pub ttft_s: f64,
    pub total_s: f64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub decode_tps: f64,
    pub prefill_tps: f64,
    pub draft_accepted: u64,
    pub draft_offered: u64,
    pub finish_reason: String,
}

impl TurnMetrics {
    pub fn draft_hit_pct(&self) -> Option<f64> {
        if self.draft_offered > 0 {
            Some(self.draft_accepted as f64 * 100.0 / self.draft_offered as f64)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChatRequestParams {
    pub base_url: String,
    pub api_key: String,
    /// 若设置，则通过远程 basalt-helper 的 /api/chat 代理发送对话请求（携带会话令牌）。
    pub remote_proxy_url: Option<String>,
    pub remote_session_token: String,
    pub model: String,
    pub messages: Vec<(String, String)>,
    pub temperature: f32,
    pub max_tokens: u32,
    pub reasoning_effort: String,
}

#[derive(Debug, Clone)]
pub enum ChatStreamEvent {
    Reasoning(String),
    Content(String),
    Done(TurnMetrics),
    Error(String),
}

pub struct ActiveChatStream {
    pub rx: Receiver<ChatStreamEvent>,
    pub cancel: Arc<AtomicBool>,
}

pub fn spawn_chat_stream(params: ChatRequestParams, waker: Option<Waker>) -> ActiveChatStream {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = cancel.clone();

    std::thread::Builder::new()
        .name("basalt-chat-sse".to_owned())
        .spawn(move || {
            let wake = || {
                if let Some(w) = &waker {
                    w.wake();
                }
            };
            match run_sse_request(&params, &cancel_worker, &tx, &wake) {
                Ok(metrics) => {
                    let _ = tx.send(ChatStreamEvent::Done(metrics));
                }
                Err(err) => {
                    let _ = tx.send(ChatStreamEvent::Error(err));
                }
            }
            wake();
        })
        .ok();

    ActiveChatStream { rx, cancel }
}

fn run_sse_request<F: Fn()>(
    params: &ChatRequestParams,
    cancel: &AtomicBool,
    tx: &mpsc::Sender<ChatStreamEvent>,
    wake: &F,
) -> Result<TurnMetrics, String> {
    let url = if let Some(proxy) = &params.remote_proxy_url {
        format!("{}/api/chat", proxy.trim_end_matches('/'))
    } else {
        format!(
            "{}/v1/chat/completions",
            params.base_url.trim_end_matches('/')
        )
    };
    let msgs: Vec<Value> = params
        .messages
        .iter()
        .map(|(role, content)| json!({ "role": role, "content": content }))
        .collect();

    let mut body = json!({
        "model": if params.model.is_empty() { "model" } else { &params.model },
        "messages": msgs,
        "temperature": params.temperature,
        "max_tokens": params.max_tokens,
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    if !params.reasoning_effort.is_empty()
        && params.reasoning_effort != "default"
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert(
            "reasoning_effort".to_owned(),
            Value::String(params.reasoning_effort.clone()),
        );
    }

    let mut req = crate::http::agent()
        .post(&url)
        .timeout(Duration::from_secs(300))
        .set("Accept", "text/event-stream")
        .set("Content-Type", "application/json");
    if params.remote_proxy_url.is_some() {
        if !params.remote_session_token.is_empty() {
            req = req.set(
                "Authorization",
                &format!("Bearer {}", params.remote_session_token),
            );
        }
    } else if !params.api_key.trim().is_empty() {
        let key = params.api_key.trim();
        req = req
            .set("Authorization", &format!("Bearer {key}"))
            .set("x-api-key", key);
    }

    let started = Instant::now();
    let resp = match req.send_json(body) {
        Ok(r) => r,
        Err(ureq::Error::Status(code, r)) => {
            let txt = r.into_string().unwrap_or_default();
            return Err(format!("对话请求失败（HTTP {code}）：{txt}"));
        }
        Err(ureq::Error::Transport(e)) => return Err(format!("连接对话接口失败：{e}")),
    };

    let reader = BufReader::new(resp.into_reader());
    let mut first_token_at: Option<Instant> = None;
    let mut metrics = TurnMetrics::default();
    let mut approx_chunks = 0u64;
    let mut last_wake = Instant::now();

    for line_res in reader.lines() {
        if cancel.load(Ordering::SeqCst) {
            metrics.finish_reason = "cancelled".to_owned();
            break;
        }
        let line = match line_res {
            Ok(l) => l,
            Err(e) => return Err(format!("读取流式响应中断：{e}")),
        };
        let trimmed = line.trim();
        let Some(data) = trimmed.strip_prefix("data:") else {
            continue;
        };
        let payload = data.trim();
        if payload.is_empty() {
            continue;
        }
        if payload == "[DONE]" {
            break;
        }

        let Ok(val) = serde_json::from_str::<Value>(payload) else {
            continue;
        };

        if let Some(usage) = val.get("usage").and_then(Value::as_object) {
            if let Some(p) = usage.get("prompt_tokens").and_then(Value::as_u64) {
                metrics.prompt_tokens = p;
            }
            if let Some(c) = usage.get("completion_tokens").and_then(Value::as_u64) {
                metrics.completion_tokens = c;
            }
        }

        if let Some(timings) = val.get("timings").and_then(Value::as_object) {
            if let Some(v) = timings.get("predicted_per_second").and_then(Value::as_f64) {
                metrics.decode_tps = v;
            }
            if let Some(v) = timings.get("prompt_per_second").and_then(Value::as_f64) {
                metrics.prefill_tps = v;
            }
            if let Some(v) = timings.get("draft_n").and_then(Value::as_u64) {
                metrics.draft_offered = v;
            }
            if let Some(v) = timings.get("draft_n_accepted").and_then(Value::as_u64) {
                metrics.draft_accepted = v;
            }
        }

        if let Some(choice) = val
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
        {
            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str)
                && !reason.is_empty()
            {
                metrics.finish_reason = reason.to_owned();
            }
            if let Some(delta) = choice.get("delta").and_then(Value::as_object) {
                let reasoning = delta
                    .get("reasoning_content")
                    .or_else(|| delta.get("reasoning"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !reasoning.is_empty() {
                    if first_token_at.is_none() {
                        first_token_at = Some(Instant::now());
                    }
                    approx_chunks += 1;
                    let _ = tx.send(ChatStreamEvent::Reasoning(reasoning.to_owned()));
                }
                let content = delta.get("content").and_then(Value::as_str).unwrap_or("");
                if !content.is_empty() {
                    if first_token_at.is_none() {
                        first_token_at = Some(Instant::now());
                    }
                    approx_chunks += 1;
                    let _ = tx.send(ChatStreamEvent::Content(content.to_owned()));
                }
            }
        }

        if last_wake.elapsed() >= Duration::from_millis(40) {
            last_wake = Instant::now();
            wake();
        }
    }

    let total_s = started.elapsed().as_secs_f64();
    metrics.total_s = total_s;
    metrics.ttft_s = first_token_at
        .map(|t| t.duration_since(started).as_secs_f64())
        .unwrap_or(total_s);

    // 若流式体未直接带 timings，从 /v1/status 补充最近一次推理的精确速度与草稿命中数据。
    if params.remote_proxy_url.is_none()
        && (metrics.decode_tps == 0.0 || metrics.draft_offered == 0)
    {
        let client = BasaltClient::new(&params.base_url, &params.api_key);
        if let Ok(st) = client.status() {
            if metrics.decode_tps == 0.0
                && let Some(v) = st.decode_tps
            {
                metrics.decode_tps = v;
            }
            if metrics.prefill_tps == 0.0
                && let Some(v) = st.prefill_tps
            {
                metrics.prefill_tps = v;
            }
            if metrics.draft_offered == 0 {
                metrics.draft_offered = st.draft_offered.unwrap_or(0);
                metrics.draft_accepted = st.draft_accepted.unwrap_or(0);
            }
        }
    }

    if metrics.decode_tps == 0.0 {
        let gen_s = (total_s - metrics.ttft_s).max(0.05);
        let tokens = if metrics.completion_tokens > 0 {
            metrics.completion_tokens
        } else {
            approx_chunks
        };
        if tokens > 0 {
            metrics.decode_tps = tokens as f64 / gen_s;
        }
    }

    Ok(metrics)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn streams_sse_reasoning_content_and_usage() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(2).flatten() {
                let mut s = stream;
                let mut req_bytes = Vec::new();
                let mut tmp = [0u8; 1024];
                let mut header_end = None;
                let mut content_len = 0usize;
                while let Ok(n) = s.read(&mut tmp) {
                    if n == 0 {
                        break;
                    }
                    req_bytes.extend_from_slice(&tmp[..n]);
                    if header_end.is_none()
                        && let Some(pos) = req_bytes.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        let end = pos + 4;
                        header_end = Some(end);
                        let hdr = String::from_utf8_lossy(&req_bytes[..end]);
                        for line in hdr.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse::<usize>().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && req_bytes.len() >= end + content_len
                    {
                        break;
                    }
                }
                let req = String::from_utf8_lossy(&req_bytes);
                if req.starts_with("POST /v1/chat/completions") {
                    let body = concat!(
                        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"思考中\"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"正常\"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":8},\"timings\":{\"predicted_per_second\":120.0,\"prompt_per_second\":500.0,\"draft_n\":10,\"draft_n_accepted\":7}}\n\n",
                        "data: [DONE]\n\n"
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes());
                    let _ = s.flush();
                } else {
                    let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                    let _ = s.write_all(resp.as_bytes());
                    let _ = s.flush();
                }
            }
        });

        let stream = spawn_chat_stream(
            ChatRequestParams {
                base_url: format!("http://127.0.0.1:{}", addr.port()),
                api_key: String::new(),
                remote_proxy_url: None,
                remote_session_token: String::new(),
                model: "qwen4-35b".to_owned(),
                messages: vec![("user".to_owned(), "测试".to_owned())],
                temperature: 0.2,
                max_tokens: 64,
                reasoning_effort: "low".to_owned(),
            },
            None,
        );

        let mut reasoning = String::new();
        let mut content = String::new();
        let mut final_metrics = None;
        for ev in stream.rx {
            match ev {
                ChatStreamEvent::Reasoning(r) => reasoning.push_str(&r),
                ChatStreamEvent::Content(c) => content.push_str(&c),
                ChatStreamEvent::Done(m) => {
                    final_metrics = Some(m);
                    break;
                }
                ChatStreamEvent::Error(e) => panic!("unexpected error: {e}"),
            }
        }
        assert_eq!(reasoning, "思考中");
        assert_eq!(content, "正常");
        let m = final_metrics.unwrap();
        assert_eq!(m.prompt_tokens, 12);
        assert_eq!(m.completion_tokens, 8);
        assert!((m.decode_tps - 120.0).abs() < 0.1);
        assert_eq!(m.draft_accepted, 7);
        assert_eq!(m.draft_offered, 10);
    }
}
