//! 引擎 /metrics 双格式解析（兼容 0.7.1+ JSON 含 experts_map 与旧版 Prometheus 文本）。

use std::collections::HashMap;

use serde_json::Value;

use crate::engine::client::EngineStatusResponse;

#[derive(Debug, Clone, Default)]
pub struct ExpertsMap {
    pub tier: Vec<u8>,
    pub routed: Vec<u32>,
    pub total: usize,
    pub window_s: f64,
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct EngineMetricsSnapshot {
    pub decode_tps: f64,
    pub prefill_tps: f64,
    pub running: u64,
    pub waiting: u64,
    pub requests_total: u64,
    pub gen_tokens_total: u64,
    pub draft_ok: u64,
    pub draft_total: u64,
    pub prefix_hit_pct: f64,
    pub expert_slots: Option<u64>,
    pub expert_total: Option<u64>,
    pub max_context: Option<u64>,
    pub ttft_s: Option<f64>,
    pub state: String,
    pub experts_map: ExpertsMap,
}

impl EngineMetricsSnapshot {
    pub fn draft_hit_pct(&self) -> Option<f64> {
        if self.draft_total > 0 {
            Some(self.draft_ok as f64 * 100.0 / self.draft_total as f64)
        } else {
            None
        }
    }
}

pub fn parse_metrics_response(
    raw: &str,
    fallback_status: Option<&EngineStatusResponse>,
) -> EngineMetricsSnapshot {
    let trimmed = raw.trim_start();
    if trimmed.starts_with('{')
        && let Ok(val) = serde_json::from_str::<Value>(trimmed)
    {
        return parse_json_metrics(&val, fallback_status);
    }
    parse_prometheus_metrics(raw, fallback_status)
}

fn parse_json_metrics(
    data: &Value,
    fallback_status: Option<&EngineStatusResponse>,
) -> EngineMetricsSnapshot {
    let live = data.get("live").and_then(Value::as_object);
    let totals = data.get("totals").and_then(Value::as_object);
    let engine = data.get("engine").and_then(Value::as_object);
    let slots = live
        .and_then(|l| l.get("slots"))
        .and_then(Value::as_object);
    let last_req = data
        .get("requests")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_object);

    let prompt_tokens = last_req
        .and_then(|r| r.get("prompt_tokens"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let reused_tokens = last_req
        .and_then(|r| r.get("reused"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let prompt_ms = last_req
        .and_then(|r| r.get("prompt_ms"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let new_prompt = (prompt_tokens - reused_tokens).max(0.0);
    let prefill_tps = if prompt_ms > 0.0 && new_prompt > 0.0 {
        new_prompt / (prompt_ms / 1000.0)
    } else if let Some(v) = live
        .and_then(|l| l.get("prefill_tok_s_mean"))
        .and_then(Value::as_f64)
    {
        v
    } else {
        fallback_status.and_then(|s| s.prefill_tps).unwrap_or(0.0)
    };

    let decode_tps = live
        .and_then(|l| l.get("tok_s"))
        .and_then(Value::as_f64)
        .or_else(|| {
            last_req
                .and_then(|r| r.get("decode_tok_s"))
                .and_then(Value::as_f64)
        })
        .unwrap_or(0.0);

    let experts_map = parse_experts_map(data.get("experts_map"));

    EngineMetricsSnapshot {
        decode_tps,
        prefill_tps,
        running: slots
            .and_then(|s| s.get("active"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        waiting: slots
            .and_then(|s| s.get("queue_depth"))
            .and_then(Value::as_u64)
            .or_else(|| live.and_then(|l| l.get("queued")).and_then(Value::as_u64))
            .unwrap_or(0),
        requests_total: totals
            .and_then(|t| t.get("requests"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        gen_tokens_total: totals
            .and_then(|t| t.get("written"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        draft_ok: last_req
            .and_then(|r| r.get("drafts_accepted"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        draft_total: last_req
            .and_then(|r| r.get("drafts_offered"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        prefix_hit_pct: last_req
            .and_then(|r| r.get("hit_rate"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            * 100.0,
        expert_slots: engine
            .and_then(|e| e.get("expert_slots"))
            .and_then(Value::as_u64),
        expert_total: engine
            .and_then(|e| e.get("expert_total"))
            .and_then(Value::as_u64),
        max_context: engine
            .and_then(|e| e.get("max_context"))
            .and_then(Value::as_u64),
        ttft_s: last_req
            .and_then(|r| r.get("ttft_s"))
            .and_then(Value::as_f64),
        state: live
            .and_then(|l| l.get("state"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        experts_map,
    }
}

fn parse_experts_map(node: Option<&Value>) -> ExpertsMap {
    let Some(obj) = node.and_then(Value::as_object) else {
        return ExpertsMap::default();
    };
    let tier: Vec<u8> = obj
        .get("tier")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|v| v.as_u64().unwrap_or(3).min(3) as u8)
                .collect()
        })
        .unwrap_or_default();
    let routed: Vec<u32> = obj
        .get("routed")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(|v| v.as_u64().unwrap_or(0) as u32).collect())
        .unwrap_or_default();
    let total = obj
        .get("total")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(tier.len());
    let window_s = obj.get("window_s").and_then(Value::as_f64).unwrap_or(1.0);
    ExpertsMap {
        tier,
        routed,
        total,
        window_s,
    }
}

fn parse_prometheus_metrics(
    raw: &str,
    fallback_status: Option<&EngineStatusResponse>,
) -> EngineMetricsSnapshot {
    let mut map: HashMap<String, f64> = HashMap::new();
    for line in raw.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        let Some((head, val_str)) = s.rsplit_once(' ') else {
            continue;
        };
        let name = head.split('{').next().unwrap_or(head);
        if name.ends_with("_bucket") {
            continue;
        }
        if let Ok(v) = val_str.parse::<f64>() {
            *map.entry(name.to_owned()).or_insert(0.0) += v;
        }
    }

    let g = |k: &str| -> f64 { map.get(&format!("basalt_{k}")).copied().unwrap_or(0.0) };

    let mut decode_tps = g("decode_tokens_per_second");
    let mut prefill_tps = g("prefill_tokens_per_second");
    if decode_tps == 0.0
        && let Some(st) = fallback_status
    {
        decode_tps = st.decode_tps.unwrap_or(0.0);
    }
    if prefill_tps == 0.0
        && let Some(st) = fallback_status
    {
        prefill_tps = st.prefill_tps.unwrap_or(0.0);
    }
    let prefix_q = g("prefix_cache_query_tokens_total");
    let prefix_hit = g("prefix_cache_hit_tokens_total");
    let slots = g("expert_slots") as u64;

    EngineMetricsSnapshot {
        decode_tps,
        prefill_tps,
        running: g("requests_running") as u64,
        waiting: g("requests_waiting") as u64,
        requests_total: g("request_duration_seconds_count") as u64,
        gen_tokens_total: g("generated_tokens_total") as u64,
        draft_ok: g("draft_tokens_accepted_total") as u64,
        draft_total: g("draft_tokens_total") as u64,
        prefix_hit_pct: if prefix_q > 0.0 {
            prefix_hit * 100.0 / prefix_q
        } else {
            0.0
        },
        expert_slots: (slots > 0).then_some(slots),
        expert_total: None,
        max_context: fallback_status.and_then(|s| s.context_native),
        ttft_s: None,
        state: String::new(),
        experts_map: ExpertsMap::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_metrics_with_experts_map() {
        let raw = r#"{
            "engine": { "expert_slots": 4078, "expert_total": 10240, "max_context": 307200 },
            "live": { "state": "idle", "slots": { "active": 1, "queue_depth": 2 }, "tok_s": 165.4 },
            "totals": { "requests": 543, "written": 91234 },
            "requests": [{ "prompt_tokens": 200, "prompt_ms": 500.0, "decode_tok_s": 171.3, "hit_rate": 0.822, "drafts_offered": 100, "drafts_accepted": 72, "ttft_s": 0.37 }],
            "experts_map": { "tier": [0, 0, 2, 3], "routed": [1, 0, 2, 0], "total": 10240, "window_s": 1 }
        }"#;
        let m = parse_metrics_response(raw, None);
        assert!((m.decode_tps - 165.4).abs() < 0.01);
        assert!((m.prefill_tps - 400.0).abs() < 0.1);
        assert_eq!(m.running, 1);
        assert_eq!(m.waiting, 2);
        assert_eq!(m.requests_total, 543);
        assert_eq!(m.draft_ok, 72);
        assert_eq!(m.experts_map.tier, vec![0, 0, 2, 3]);
        assert_eq!(m.experts_map.routed, vec![1, 0, 2, 0]);
        assert_eq!(m.experts_map.total, 10240);
    }

    #[test]
    fn parses_prometheus_metrics_fallback() {
        let raw = "# TYPE basalt_decode_tokens_per_second gauge\nbasalt_decode_tokens_per_second 88.5\nbasalt_requests_running 1\nbasalt_draft_tokens_total 50\nbasalt_draft_tokens_accepted_total 35\n";
        let m = parse_metrics_response(raw, None);
        assert!((m.decode_tps - 88.5).abs() < 0.01);
        assert_eq!(m.running, 1);
        assert_eq!(m.draft_ok, 35);
        assert_eq!(m.draft_total, 50);
    }

    #[test]
    #[ignore]
    fn live_server_metrics_parse() {
        let base = std::env::var("BASALT_TEST_URL").expect("BASALT_TEST_URL");
        let key = std::env::var("BASALT_TEST_KEY").unwrap_or_default();
        let client = crate::engine::client::BasaltClient::new(&base, &key);
        let st = client.status().ok();
        let raw = client.metrics_raw().expect("metrics_raw");
        let m = parse_metrics_response(&raw, st.as_ref());
        println!(
            "state={} | decode={:.1} tok/s | prefill={:.1} tok/s | reqs={} | tokens={} | draft={}/{} | prefix_hit={:.1}% | slots={:?}/{:?} | experts_map_len={}",
            m.state,
            m.decode_tps,
            m.prefill_tps,
            m.requests_total,
            m.gen_tokens_total,
            m.draft_ok,
            m.draft_total,
            m.prefix_hit_pct,
            m.expert_slots,
            m.expert_total,
            m.experts_map.tier.len()
        );
        assert!(m.expert_total.is_some() || m.requests_total > 0 || !m.state.is_empty());
    }
}
