//! Basalt Fluent Dark / Light 设计系统色板与通用界面视觉组件。

use cpui::{Color, Container, IconName, Response, Sizing, Style, Theme, Ui};

/// 基于设计规范定义的 Basalt Fluent 扩展语义色板。
#[derive(Debug, Clone, Copy)]
pub struct FluentPalette {
    pub workspace: Color,
    pub well: Color,
    pub card_low: Color,
    pub card: Color,
    pub card_high: Color,
    pub border: Color,
    pub primary: Color,
    pub primary_container: Color,
    pub on_primary_container: Color,
    pub tertiary: Color,
    pub success: Color,
    pub success_container: Color,
    pub on_success_container: Color,
    pub warning: Color,
    pub warning_container: Color,
    pub on_warning_container: Color,
    pub error: Color,
    pub error_container: Color,
    pub on_error_container: Color,
    pub outline: Color,
}

impl FluentPalette {
    pub fn from_theme(theme: &Theme) -> Self {
        if theme.is_dark() {
            Self {
                workspace: Color::hex(0x1e1e20),
                well: Color::hex(0x19191b),
                card_low: Color::hex(0x242427),
                card: Color::hex(0x2a2a2d),
                card_high: Color::hex(0x343438),
                border: Color::hex(0x37373c),
                primary: Color::hex(0xee935e),
                primary_container: Color::hex(0x3c271b),
                on_primary_container: Color::hex(0xffd4bc),
                tertiary: Color::hex(0x7cc4fa),
                success: Color::hex(0x6ccb5f),
                success_container: Color::hex(0x1c2f1d),
                on_success_container: Color::hex(0x9ee094),
                warning: Color::hex(0xfce100),
                warning_container: Color::hex(0x342a16),
                on_warning_container: Color::hex(0xfcd38d),
                error: Color::hex(0xff99a4),
                error_container: Color::hex(0x3a1d21),
                on_error_container: Color::hex(0xffb4bc),
                outline: Color::hex(0x76767d),
            }
        } else {
            Self {
                workspace: Color::hex(0xf9f9fa),
                well: Color::hex(0xf2f2f5),
                card_low: Color::hex(0xf4f4f6),
                card: Color::hex(0xffffff),
                card_high: Color::hex(0xededf0),
                border: Color::hex(0xe4e4e8),
                primary: Color::hex(0xc9581a),
                primary_container: Color::hex(0xffede2),
                on_primary_container: Color::hex(0x8c3a0b),
                tertiary: Color::hex(0x0067c0),
                success: Color::hex(0x0f7b0f),
                success_container: Color::hex(0xdff6dd),
                on_success_container: Color::hex(0x0f7b0f),
                warning: Color::hex(0x9d5d00),
                warning_container: Color::hex(0xfff4ce),
                on_warning_container: Color::hex(0x8a5200),
                error: Color::hex(0xc42b1c),
                error_container: Color::hex(0xfde7e9),
                on_error_container: Color::hex(0xc42b1c),
                outline: Color::hex(0x8a8d93),
            }
        }
    }
}

/// Windows 11 WinUI 3（Fluent 2）深色主题。
/// 采用 `#202020` Mica 外框、`#2A2A2D` 卡片与 `#333338` 微浮控件灰阶，主按钮遵循“柔和浅暖橙底 + 深炭字”。
pub fn basalt_dark_theme() -> Theme {
    let base = Theme::dark();
    Theme {
        background: Color::hex(0x202020),
        foreground: Color::hex(0xf3f3f3),
        surface: Color::hex(0x333338),
        muted: Color::hex(0x2f2f34),
        muted_foreground: Color::hex(0xb0b0b7),
        border: Color::hex(0x46464e),
        border_strong: Color::hex(0x6e6e78),
        accent: Color::hex(0xee935e),
        accent_hover: Color::hex(0xf3a474),
        accent_active: Color::hex(0xde814c),
        accent_foreground: Color::hex(0x161618),
        secondary: Color::hex(0x333338),
        secondary_foreground: Color::hex(0xf3f3f3),
        danger: Color::hex(0xe66a77),
        danger_hover: Color::hex(0xed808b),
        danger_active: Color::hex(0xd45562),
        danger_foreground: Color::hex(0x161618),
        success: Color::hex(0x6ccb5f),
        success_foreground: Color::hex(0x121f12),
        warning: Color::hex(0xf0b24d),
        warning_foreground: Color::hex(0x1a150c),
        ring: Color::hex(0xee935e).alpha(0.38),
        shadow: Color::hex(0x000000).alpha(0.26),
        scrim: Color::hex(0x000000).alpha(0.60),
        tooltip: Color::hex(0x2c2c30),
        tooltip_foreground: Color::hex(0xf3f3f3),
        selection: Color::hex(0xee935e).alpha(0.30),
        radius_sm: 6.0,
        radius: 8.0,
        radius_lg: 12.0,
        motion: 0.10,
        ..base
    }
}

/// Windows 11 WinUI 3 浅色主题（Mica 浅灰外框 + 纯白卡片 + 深橙白字按钮）。
pub fn basalt_light_theme() -> Theme {
    let accent = Color::hex(0xc9581a);
    let base = Theme::light().with_accent(accent);
    Theme {
        background: Color::hex(0xf3f3f3),
        surface: Color::hex(0xf5f5f7),
        muted: Color::hex(0xeaeaee),
        border: Color::hex(0xd2d4dc),
        border_strong: Color::hex(0x8a8d93),
        accent,
        accent_hover: Color::hex(0xb24911),
        accent_active: Color::hex(0x983c0c),
        accent_foreground: Color::hex(0xffffff),
        danger: Color::hex(0xc42b1c),
        danger_hover: Color::hex(0xb32619),
        danger_active: Color::hex(0x9b2014),
        danger_foreground: Color::hex(0xffffff),
        secondary: Color::hex(0xededf0),
        secondary_foreground: Color::hex(0x1b1b1e),
        radius_sm: 6.0,
        radius: 8.0,
        radius_lg: 12.0,
        motion: 0.10,
        ..base
    }
}

/// 带圆点与边框的胶囊状态标签。
pub fn status_pill(
    ui: &mut Ui<'_>,
    dot_color: Option<Color>,
    text: &str,
    bg: Color,
    fg: Color,
    border: Color,
) {
    ui.container(
        Style::row()
            .items_center()
            .gap(6)
            .px(10)
            .py(4)
            .bg(bg)
            .border(1.0, border)
            .rounded(9999),
    )
    .children(|ui| {
        if let Some(dot) = dot_color {
            ui.container(Style::default().w(7).h(7).bg(dot).rounded(9999));
        }
        ui.text(text)
            .text_sm()
            .font_medium()
            .text_color(fg)
            .truncate();
    });
}

/// 带左侧暖橙色小图标的卡片标题头。
pub fn card_header(ui: &mut Ui<'_>, pal: &FluentPalette, icon: IconName, title: &str) {
    ui.row().items_center().gap(8).children(|ui| {
        ui.icon(icon).size(18).text_color(pal.primary);
        ui.heading(title).truncate();
    });
}

/// 带 1px 底部细分割线的键值对行，末行可不带底线。
pub fn hairline_kv_row(
    ui: &mut Ui<'_>,
    pal: &FluentPalette,
    label: &str,
    value: &str,
    mono: bool,
    with_divider: bool,
) {
    let mut style = Style::row()
        .w_fill()
        .items_center()
        .gap(12)
        .py(8);
    if !with_divider {
        style = Style::row().w_fill().items_center().gap(12).pt(8);
    }
    ui.container(style).children(|ui| {
        ui.text(label)
            .text_sm()
            .muted()
            .w(Sizing::Fixed(96.0));
        ui.spacer();
        let t = ui.text(value).text_sm().truncate();
        if mono {
            t.mono();
        }
    });
    if with_divider {
        ui.container(Style::default().w_fill().h(1).bg(pal.border));
    }
}

/// 统一开关滑块圆点在深浅色主题开启态下均保持纯白高对比度。
pub fn fluent_switch(ui: &mut Ui<'_>, on: &mut bool, label: impl Into<String>) -> Response {
    let t = switch_accent_theme(ui.theme());
    let text = label.into();
    ui.with_theme(t, |ui| ui.switch(on, text).response())
}

/// 带副标题说明的开关条目，避免单行开关文本过长在窄卡片下溢出。
pub fn fluent_switch_desc(ui: &mut Ui<'_>, on: &mut bool, title: &str, desc: &str) -> Response {
    let mut resp = None;
    ui.column().w_fill().gap(3).children(|ui| {
        resp = Some(fluent_switch(ui, on, title));
        ui.text(desc).text_sm().muted().w_fill();
    });
    resp.expect("switch response")
}

/// 统一卡片容器（`#242424` 深色 / `#FFFFFF` 浅色），与 `#141414` / `#F3F4F6` 输入控件底色形成清晰层次。
pub fn fluent_card<'ui, 'a>(ui: &'ui mut Ui<'a>, pal: &FluentPalette) -> Container<'ui, 'a> {
    let t = ui.theme();
    let style = Style::column()
        .w_fill()
        .p(20)
        .gap(12)
        .bg(pal.card)
        .border(1.0, pal.border)
        .rounded(t.radius_lg)
        .shadow(12, 2, t.shadow);
    ui.container(style)
}

fn switch_accent_theme(mut t: Theme) -> Theme {
    t.accent_foreground = Color::hex(0xebe8e4);
    if t.is_dark() {
        t.accent = Color::hex(0xc86a32);
        t.accent_hover = Color::hex(0xd67942);
    } else {
        t.accent_foreground = Color::hex(0xffffff);
    }
    t
}
