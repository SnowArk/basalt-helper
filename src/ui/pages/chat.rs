use std::sync::atomic::Ordering;

use cpui::{IconName, Style, Tone, Ui};

use crate::engine::chat::{
    ActiveChatStream, ChatMessage, ChatRequestParams, ChatStreamEvent, TurnMetrics,
    spawn_chat_stream,
};
use crate::engine::{EnginePhase, ServiceSnapshot};
use crate::i18n::tr;
use crate::remote::RemoteHelperClient;
use crate::ui::theme::{FluentPalette, fluent_card, status_pill};

pub struct ChatPageState {
    pub messages: Vec<ChatMessage>,
    pub input: String,
    pub temperature: f32,
    pub max_tokens: u32,
    pub reasoning_effort: String,
    pub active_stream: Option<ActiveChatStream>,
    pub last_error: Option<String>,
}

impl Default for ChatPageState {
    fn default() -> Self {
        Self {
            messages: Vec::new(),
            input: String::new(),
            temperature: 0.7,
            max_tokens: 1024,
            reasoning_effort: "none".to_owned(),
            active_stream: None,
            last_error: None,
        }
    }
}

impl ChatPageState {
    fn drain_stream(&mut self) {
        let mut finished = false;
        if let Some(stream) = &self.active_stream {
            while let Ok(ev) = stream.rx.try_recv() {
                match ev {
                    ChatStreamEvent::Reasoning(chunk) => {
                        if let Some(last) = self.messages.last_mut()
                            && last.role == "assistant"
                        {
                            last.reasoning.push_str(&chunk);
                        }
                    }
                    ChatStreamEvent::Content(chunk) => {
                        if let Some(last) = self.messages.last_mut()
                            && last.role == "assistant"
                        {
                            last.content.push_str(&chunk);
                        }
                    }
                    ChatStreamEvent::Done(metrics) => {
                        if let Some(last) = self.messages.last_mut()
                            && last.role == "assistant"
                        {
                            last.metrics = Some(metrics);
                        }
                        finished = true;
                    }
                    ChatStreamEvent::Error(err) => {
                        self.last_error = Some(err);
                        finished = true;
                    }
                }
            }
        }
        if finished {
            self.active_stream = None;
        }
    }

    fn session_summary(&self) -> (usize, u64, u64, f64, f64, Option<f64>) {
        let mut turns = 0usize;
        let mut prompt_sum = 0u64;
        let mut comp_sum = 0u64;
        let mut ttft_sum = 0.0f64;
        let mut tps_sum = 0.0f64;
        let mut tps_cnt = 0usize;
        let mut draft_ok = 0u64;
        let mut draft_all = 0u64;

        for msg in &self.messages {
            if let Some(m) = &msg.metrics {
                turns += 1;
                prompt_sum += m.prompt_tokens;
                comp_sum += m.completion_tokens;
                ttft_sum += m.ttft_s;
                if m.decode_tps > 0.0 {
                    tps_sum += m.decode_tps;
                    tps_cnt += 1;
                }
                draft_ok += m.draft_accepted;
                draft_all += m.draft_offered;
            }
        }
        let avg_ttft = if turns > 0 {
            ttft_sum / turns as f64
        } else {
            0.0
        };
        let avg_tps = if tps_cnt > 0 {
            tps_sum / tps_cnt as f64
        } else {
            0.0
        };
        let draft_pct = if draft_all > 0 {
            Some(draft_ok as f64 * 100.0 / draft_all as f64)
        } else {
            None
        };
        (turns, prompt_sum, comp_sum, avg_ttft, avg_tps, draft_pct)
    }
}

pub fn show(
    ui: &mut Ui<'_>,
    state: &mut ChatPageState,
    snap: &ServiceSnapshot,
    remote_client: Option<&RemoteHelperClient>,
) {
    state.drain_stream();

    let streaming = state.active_stream.is_some();
    let engine_running = snap.phase.is_running();
    let theme = ui.theme();
    let pal = FluentPalette::from_theme(&theme);

    let model_name = snap
        .status
        .as_ref()
        .map(|s| s.model.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            snap.health
                .as_ref()
                .map(|h| h.model.clone())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            snap.basalt_config
                .summary
                .as_ref()
                .and_then(|s| s.primary_model())
                .map(|m| m.display_name())
        })
        .unwrap_or_else(|| "model".to_owned());

    ui.column().fill().p(24).gap(16).children(|ui| {
        // 顶部标题与状态徽章
        let (turns, prompt_sum, comp_sum, avg_ttft, avg_tps, draft_pct) = state.session_summary();
        ui.row().w_fill().flex_wrap().items_center().gap(10).children(|ui| {
            ui.title(tr("nav-chat"));
            status_pill(
                ui,
                None,
                &model_name,
                pal.primary_container,
                pal.on_primary_container,
                pal.primary,
            );
            if snap.phase == EnginePhase::RunningUnloaded {
                status_pill(
                    ui,
                    Some(pal.warning),
                    "模型已卸载，发消息可能触发自动加载",
                    pal.warning_container,
                    pal.on_warning_container,
                    pal.warning,
                );
            } else if !engine_running {
                status_pill(
                    ui,
                    Some(pal.outline),
                    "引擎未运行",
                    pal.card_high,
                    theme.muted_foreground,
                    pal.border,
                );
            } else {
                status_pill(
                    ui,
                    Some(pal.success),
                    "接口就绪",
                    pal.success_container,
                    pal.on_success_container,
                    pal.success,
                );
            }
            ui.spacer();
            if ui
                .button("清空对话")
                .small()
                .ghost()
                .icon(IconName::Trash)
                .disabled(streaming || state.messages.is_empty())
                .clicked()
            {
                state.messages.clear();
                state.last_error = None;
            }
        });
        if turns > 0 {
            let draft_str = draft_pct
                .map(|p| format!(" · 草稿 {p:.1}%"))
                .unwrap_or_default();
            ui.text(format_args!(
                "会话累计：{turns} 轮 · 输入 {prompt_sum} / 输出 {comp_sum} tok · 首字 {avg_ttft:.2}s · {avg_tps:.1} tok/s{draft_str}"
            ))
            .mono()
            .text_sm()
            .muted()
            .truncate();
        }

        // 参数调节栏（标签置于控件上方，避免右侧日志展开时标签竖排折行）
        fluent_card(ui, &pal).w_fill().p(14).children(|ui| {
            ui.row().w_fill().flex_wrap().items_end().gap(16).children(|ui| {
                ui.column().gap(6).children(|ui| {
                    ui.row().items_center().gap(8).children(|ui| {
                        ui.text("温度").text_sm().muted();
                        ui.text(format_args!("{:.2}", state.temperature))
                            .mono()
                            .text_sm();
                    });
                    ui.slider(&mut state.temperature, 0.0..=2.0)
                        .w(140)
                        .disabled(streaming);
                });

                ui.column().gap(6).children(|ui| {
                    ui.text("最大输出").text_sm().muted();
                    ui.number_input(&mut state.max_tokens, 16..=32768)
                        .small()
                        .w(104)
                        .disabled(streaming);
                });

                ui.column().gap(6).children(|ui| {
                    ui.text("思考档位").text_sm().muted();
                    let efforts = [
                        ("none".to_owned(), "关闭 (none)"),
                        ("low".to_owned(), "低 (low)"),
                        ("medium".to_owned(), "中 (medium)"),
                        ("high".to_owned(), "高 (high)"),
                        ("xhigh".to_owned(), "极高 (xhigh)"),
                        ("max".to_owned(), "最大 (max)"),
                    ];
                    ui.select(&mut state.reasoning_effort, &efforts)
                        .small()
                        .w(148)
                        .disabled(streaming);
                });

                ui.spacer();

                if ui
                    .button("快捷自测")
                    .small()
                    .outline()
                    .icon(IconName::Play)
                    .disabled(streaming || !engine_running)
                    .clicked()
                {
                    send_prompt(
                        state,
                        snap,
                        remote_client,
                        &model_name,
                        "只回复两个字：正常".to_owned(),
                        Some(ui.waker()),
                    );
                }
            });
        });

        if let Some(err) = &state.last_error {
            ui.alert(err).title("对话出错").danger();
        }

        // 对话消息列表
        ui.container(
            Style::column()
                .fill()
                .bg(pal.card_low)
                .border(1.0, pal.border)
                .rounded(12)
                .p(16),
        )
        .children(|ui| {
            if state.messages.is_empty() {
                ui.column()
                    .fill()
                    .items_center()
                    .justify_center()
                    .gap(10)
                    .children(|ui| {
                        ui.container(
                            Style::row()
                                .w(48)
                                .h(48)
                                .items_center()
                                .justify_center()
                                .bg(pal.card_high)
                                .border(1.0, pal.border)
                                .rounded(10),
                        )
                        .children(|ui| {
                            ui.icon(IconName::MessageSquare)
                                .size(22)
                                .text_color(pal.primary);
                        });
                        ui.text("输入消息或点击上方「快捷自测」测试当前模型接口与推理速度")
                            .font_semibold();
                        ui.text("发送后将实时显示首字延迟 (TTFT)、解码速度 (tok/s) 与完整响应内容。")
                            .text_sm()
                            .muted();
                    });
            } else {
                ui.scroll().fill().children(|ui| {
                    ui.column().w_fill().gap(12).children(|ui| {
                        for (idx, msg) in state.messages.iter().enumerate() {
                            let is_user = msg.role == "user";
                            ui.key(idx as u64, |ui| {
                                let card_bg = if is_user {
                                    theme.accent.alpha(0.10)
                                } else {
                                    theme.muted.alpha(0.55)
                                };
                                ui.container(
                                    Style::column()
                                        .w_fill()
                                        .bg(card_bg)
                                        .rounded(8)
                                        .p(12)
                                        .gap(6),
                                )
                                .children(|ui| {
                                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                                        ui.badge(if is_user { "你" } else { &model_name })
                                            .tone(if is_user {
                                                Tone::Accent
                                            } else {
                                                Tone::Success
                                            });
                                        if let Some(m) = &msg.metrics {
                                            ui.spacer();
                                            ui.text(format_turn_metrics(m))
                                                .mono()
                                                .text_sm()
                                                .muted();
                                        } else if !is_user && streaming && idx + 1 == state.messages.len() {
                                            ui.spinner().size(14.0);
                                            ui.text("生成中...").text_sm().muted();
                                        }
                                    });

                                    if !msg.reasoning.is_empty() {
                                        ui.container(
                                            Style::column()
                                                .w_fill()
                                                .bg(theme.background.alpha(0.6))
                                                .border(1.0, theme.border)
                                                .rounded(6)
                                                .p(8)
                                                .gap(4),
                                        )
                                        .children(|ui| {
                                            ui.text("思考过程").text_sm().muted().font_semibold();
                                            ui.text(&msg.reasoning).text_sm().muted().selectable();
                                        });
                                    }

                                    if !msg.content.is_empty() {
                                        ui.text(&msg.content).selectable();
                                    } else if !is_user && msg.reasoning.is_empty() && !streaming {
                                        ui.text("（空回复）").text_sm().muted();
                                    }
                                });
                            });
                        }
                    });
                });
            }
        });

        // 底部输入与发送区
        ui.row().w_fill().items_center().gap(8).children(|ui| {
            let input_resp = ui
                .text_input(&mut state.input)
                .placeholder("输入测试提示词，回车发送...")
                .disabled(streaming || !engine_running);
            let submitted = input_resp.submitted();

            if streaming {
                if ui
                    .button("中止生成")
                    .danger()
                    .icon(IconName::Stop)
                    .clicked()
                {
                    if let Some(s) = &state.active_stream {
                        s.cancel.store(true, Ordering::SeqCst);
                    }
                }
            } else {
                let can_send = engine_running && !state.input.trim().is_empty();
                let clicked = ui
                    .button("发送")
                    .primary()
                    .icon(IconName::Send)
                    .disabled(!can_send)
                    .clicked();
                if (clicked || submitted) && can_send {
                    let prompt = std::mem::take(&mut state.input);
                    send_prompt(state, snap, remote_client, &model_name, prompt, Some(ui.waker()));
                }
            }
        });
    });
}

fn send_prompt(
    state: &mut ChatPageState,
    snap: &ServiceSnapshot,
    remote_client: Option<&RemoteHelperClient>,
    model_name: &str,
    prompt: String,
    waker: Option<cpui::Waker>,
) {
    let trimmed = prompt.trim().to_owned();
    if trimmed.is_empty() {
        return;
    }
    state.last_error = None;
    state.messages.push(ChatMessage {
        role: "user".to_owned(),
        content: trimmed,
        reasoning: String::new(),
        metrics: None,
    });

    let history: Vec<(String, String)> = state
        .messages
        .iter()
        .filter(|m| !m.content.is_empty())
        .map(|m| (m.role.clone(), m.content.clone()))
        .collect();

    state.messages.push(ChatMessage {
        role: "assistant".to_owned(),
        content: String::new(),
        reasoning: String::new(),
        metrics: None,
    });

    let (remote_proxy_url, remote_session_token) = match remote_client {
        Some(rc) => (Some(rc.base_url().to_owned()), rc.current_token()),
        None => (None, String::new()),
    };

    let params = ChatRequestParams {
        base_url: snap.api_base.clone(),
        api_key: snap.api_key.clone(),
        remote_proxy_url,
        remote_session_token,
        model: model_name.to_owned(),
        messages: history,
        temperature: state.temperature,
        max_tokens: state.max_tokens,
        reasoning_effort: state.reasoning_effort.clone(),
    };
    state.active_stream = Some(spawn_chat_stream(params, waker));
}

fn format_turn_metrics(m: &TurnMetrics) -> String {
    let mut parts = vec![
        format!("首字 {:.2}s", m.ttft_s),
        format!("解码 {:.1} tok/s", m.decode_tps),
    ];
    if m.prefill_tps > 0.0 {
        parts.push(format!("预填充 {:.1} tok/s", m.prefill_tps));
    }
    if let Some(p) = m.draft_hit_pct() {
        parts.push(format!("草稿 {p:.1}% ({}/{})", m.draft_accepted, m.draft_offered));
    }
    if m.completion_tokens > 0 {
        parts.push(format!("{} tok", m.completion_tokens));
    }
    parts.join(" · ")
}
