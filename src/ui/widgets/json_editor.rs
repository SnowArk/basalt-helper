//! JSON 词法着色与错误定位辅助模块。

use std::ops::Range;

use cpui::{Color, Font, Rect, Sizing, Theme, Ui};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonTokenKind {
    Key,
    String,
    Number,
    Bool,
    Null,
    Punct,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonToken {
    pub range: Range<usize>,
    pub kind: JsonTokenKind,
}

/// 将单行 JSON 文本拆分为词法片段，用于只读锁定/预览态的彩色语法高亮。
pub fn tokenize_json_line(line: &str) -> Vec<JsonToken> {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut out = Vec::new();

    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            let start = i;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            out.push(JsonToken {
                range: start..i,
                kind: JsonTokenKind::Other,
            });
            continue;
        }

        if b == b'"' {
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            // 字符串后跳过空白若紧跟冒号，则为对象键名。
            let mut look = i;
            while look < len && bytes[look].is_ascii_whitespace() {
                look += 1;
            }
            let kind = if look < len && bytes[look] == b':' {
                JsonTokenKind::Key
            } else {
                JsonTokenKind::String
            };
            out.push(JsonToken {
                range: start..i,
                kind,
            });
            continue;
        }

        if matches!(b, b'{' | b'}' | b'[' | b']' | b':' | b',') {
            out.push(JsonToken {
                range: i..i + 1,
                kind: JsonTokenKind::Punct,
            });
            i += 1;
            continue;
        }

        if b == b'-' || b.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_digit()
                    || matches!(bytes[i], b'.' | b'e' | b'E' | b'+' | b'-'))
            {
                i += 1;
            }
            out.push(JsonToken {
                range: start..i,
                kind: JsonTokenKind::Number,
            });
            continue;
        }

        if line[i..].starts_with("true") {
            out.push(JsonToken {
                range: i..i + 4,
                kind: JsonTokenKind::Bool,
            });
            i += 4;
            continue;
        }
        if line[i..].starts_with("false") {
            out.push(JsonToken {
                range: i..i + 5,
                kind: JsonTokenKind::Bool,
            });
            i += 5;
            continue;
        }
        if line[i..].starts_with("null") {
            out.push(JsonToken {
                range: i..i + 4,
                kind: JsonTokenKind::Null,
            });
            i += 4;
            continue;
        }

        // 按单个 UTF-8 字符前进，避免遇到非 ASCII 字符时停滞。
        let ch_len = line[i..].chars().next().map(char::len_utf8).unwrap_or(1);
        out.push(JsonToken {
            range: i..i + ch_len,
            kind: JsonTokenKind::Other,
        });
        i += ch_len;
    }

    out
}

fn token_color(kind: JsonTokenKind, theme: &Theme) -> Color {
    if theme.is_dark() {
        match kind {
            JsonTokenKind::Key => Color::hex(0x7dd3fc),
            JsonTokenKind::String => Color::hex(0x86efac),
            JsonTokenKind::Number => Color::hex(0xfcd34d),
            JsonTokenKind::Bool => Color::hex(0xc4b5fd),
            JsonTokenKind::Null => Color::hex(0xfca5a5),
            JsonTokenKind::Punct => theme.muted_foreground,
            JsonTokenKind::Other => theme.foreground,
        }
    } else {
        match kind {
            JsonTokenKind::Key => Color::hex(0x0369a1),
            JsonTokenKind::String => Color::hex(0x15803d),
            JsonTokenKind::Number => Color::hex(0xb45309),
            JsonTokenKind::Bool => Color::hex(0x6d28d9),
            JsonTokenKind::Null => Color::hex(0xb91c1c),
            JsonTokenKind::Punct => theme.muted_foreground,
            JsonTokenKind::Other => theme.foreground,
        }
    }
}

/// 渲染带行号、支持语法高亮且可直接编辑的 JSON 文本框。
///
/// 通过栈式叠加“可交互透明文字编辑层 + 穿透鼠标的彩色语法绘制层”，保留原生光标、选区、检索高亮、撤销与 IME 输入，同时保持默认彩色高亮。
pub fn show_colored_json_editor(
    ui: &mut Ui<'_>,
    text: &mut String,
    placeholder: &str,
    read_only: bool,
    error_line: Option<usize>,
    highlights: &[(Range<usize>, Color)],
) -> bool {
    let theme = ui.theme();
    let well_bg = if theme.is_dark() {
        Color::hex(0x19191b)
    } else {
        Color::hex(0xf2f2f5)
    };
    let line_count = text.split('\n').count().max(1);
    let digits = line_count.to_string().len().max(3);
    let gutter_w = digits as f32 * 8.5 + 18.0;

    let mut changed = false;

    ui.container(
        cpui::Style::column()
            .fill()
            .bg(well_bg)
            .border(1.0, theme.border)
            .rounded(12)
            .p(10),
    )
    .children(|ui| {
        ui.stack().fill().children(|ui| {
            let mut editor_resp = None;
            ui.row().fill().gap(0).children(|ui| {
                ui.container(cpui::Style::default().w(gutter_w).h_fill());
                let mut ed_theme = theme;
                ed_theme.foreground = Color::hex(0x000000).alpha(0.0);
                ui.with_theme(ed_theme, |ui| {
                    let mut ed = ui
                        .textarea(text)
                        .mono()
                        .no_wrap()
                        .h_fill()
                        .unframed()
                        .placeholder(placeholder);
                    if read_only {
                        ed = ed.read_only();
                    }
                    for (range, color) in highlights {
                        ed = ed.highlight(range.clone(), *color);
                    }
                    editor_resp = Some(ed.response());
                });
            });

            if let Some(resp) = &editor_resp {
                changed = resp.changed();
                let scroll_y = ui.scroll_offset(resp);
                let scroll_x = ui.scroll_offset_x(resp);
                let lines: Vec<&str> = text
                    .split('\n')
                    .map(|l| l.strip_suffix('\r').unwrap_or(l))
                    .collect();

                ui.canvas(Sizing::FILL, Sizing::FILL)
                    .pointer_events_none()
                    .paint(|p| {
                        let (cw, ch) = p.size();
                        let font_size = theme.font_size;
                        let font = Font::mono(font_size);
                        let advance = (font_size * 1.5).round().max(18.0);
                        let first_row = (scroll_y / advance).floor().max(0.0) as usize;
                        let vis_count = (ch / advance).ceil().max(1.0) as usize + 2;
                        let last_row = (first_row + vis_count).min(lines.len());

                        for row in first_row..last_row {
                            let raw = lines[row];
                            if raw.is_empty() {
                                continue;
                            }
                            let y = row as f32 * advance - scroll_y;
                            for tok in tokenize_json_line(raw) {
                                let slice = &raw[tok.range.clone()];
                                if tok.kind == JsonTokenKind::Other && slice.trim().is_empty() {
                                    continue;
                                }
                                let x = gutter_w - scroll_x
                                    + p.measure(font, &raw[..tok.range.start]);
                                if x > cw {
                                    break;
                                }
                                p.text(font, (x, y), slice, token_color(tok.kind, &theme));
                            }
                        }

                        // 遮蔽水平滚动后向左侧越界的源码字符，并在其上绘制行号栏与分隔线。
                        p.rect(Rect::new(0.0, 0.0, gutter_w - 2.0, ch), well_bg);
                        p.line(
                            (gutter_w - 8.0, 0.0),
                            (gutter_w - 8.0, ch),
                            1.0,
                            theme.border,
                        );

                        for row in first_row..last_row {
                            let line_no = row + 1;
                            let y = row as f32 * advance - scroll_y;
                            let is_err = error_line == Some(line_no);
                            if is_err {
                                p.rect(
                                    Rect::new(0.0, y, gutter_w - 9.0, advance),
                                    theme.danger.alpha(0.16),
                                );
                            }
                            let label = format!("{line_no:>digits$}");
                            let color = if is_err {
                                theme.danger
                            } else {
                                theme.muted_foreground.alpha(0.65)
                            };
                            p.text(font, (2.0, y), &label, color);
                        }
                    });
            }
        });
    });

    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizes_json_key_and_values() {
        let line = r#"  "port": 8080, "enabled": true, "host": "127.0.0.1", "extra": null"#;
        let toks = tokenize_json_line(line);
        let kinds: Vec<JsonTokenKind> = toks
            .iter()
            .filter(|t| t.kind != JsonTokenKind::Other)
            .map(|t| t.kind)
            .collect();
        assert!(kinds.contains(&JsonTokenKind::Key));
        assert!(kinds.contains(&JsonTokenKind::Number));
        assert!(kinds.contains(&JsonTokenKind::Bool));
        assert!(kinds.contains(&JsonTokenKind::String));
        assert!(kinds.contains(&JsonTokenKind::Null));
    }
}
