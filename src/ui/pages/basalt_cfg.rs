use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};

use cpui::{IconName, Ui};

use crate::config::basalt_config::{
    FileStamp, atomic_write_text, format_json, line_col_byte_range, validate_json,
};
use crate::engine::{EngineCommand, ServiceSnapshot};
use crate::i18n::tr;
use crate::platform::shell;
use crate::remote::RemoteHelperClient;
use crate::ui::theme::{FluentPalette, status_pill};
use crate::ui::widgets::json_editor::show_colored_json_editor;
use crate::web::protocol::RemoteBasaltConfigDto;

#[derive(Default)]
pub struct BasaltConfigPageState {
    pub loaded_path: Option<PathBuf>,
    pub loaded_stamp: Option<FileStamp>,
    pub editor_text: String,
    pub dirty: bool,
    pub disk_changed_while_dirty: bool,
    pub search_query: String,
    pub save_feedback: Option<(bool, String)>,
    pub remote_loaded: bool,
    pub remote_loading: bool,
    pub remote_path_display: String,
    pub remote_rx: Option<Receiver<Result<RemoteBasaltConfigDto, String>>>,
    pub remote_save_rx: Option<Receiver<Result<(), String>>>,
}

impl BasaltConfigPageState {
    pub fn sync_from_snapshot(&mut self, snap: &ServiceSnapshot) {
        let disk_path = snap.basalt_config.path.clone();
        let disk_stamp = snap.basalt_config.stamp.clone();
        let path_changed = self.loaded_path != disk_path;
        let stamp_changed = self.loaded_stamp != disk_stamp;

        if path_changed || (!self.dirty && stamp_changed) {
            self.loaded_path = disk_path;
            self.loaded_stamp = disk_stamp;
            self.editor_text = snap.basalt_config.raw_text.clone();
            self.dirty = false;
            self.disk_changed_while_dirty = false;
        } else if self.dirty && stamp_changed {
            self.disk_changed_while_dirty = true;
        }
    }

    pub fn force_reload(&mut self, snap: &ServiceSnapshot) {
        self.loaded_path = snap.basalt_config.path.clone();
        self.loaded_stamp = snap.basalt_config.stamp.clone();
        self.editor_text = snap.basalt_config.raw_text.clone();
        self.dirty = false;
        self.disk_changed_while_dirty = false;
        self.save_feedback = None;
    }
}

pub enum ConfigPageAction {
    None,
    OpenSettingsPage,
    SendCommand(EngineCommand),
    RemoteSaved,
}

pub fn show(
    ui: &mut Ui<'_>,
    state: &mut BasaltConfigPageState,
    snap: &ServiceSnapshot,
    remote_client: Option<&RemoteHelperClient>,
) -> ConfigPageAction {
    let is_remote_helper = remote_client.is_some();

    let mut action = ConfigPageAction::None;
    // 处理远程读取与远程保存结果
    if let Some(rx) = &state.remote_rx
        && let Ok(res) = rx.try_recv()
    {
        state.remote_loading = false;
        state.remote_rx = None;
        match res {
            Ok(dto) => {
                state.remote_loaded = true;
                state.remote_path_display = dto.path.unwrap_or_default();
                state.editor_text = dto.raw_text;
                state.dirty = false;
                state.disk_changed_while_dirty = false;
                if let Some(err) = dto.error {
                    state.save_feedback = Some((false, err));
                }
            }
            Err(err) => {
                state.remote_loaded = true;
                state.save_feedback = Some((false, err));
            }
        }
    }
    if let Some(rx) = &state.remote_save_rx
        && let Ok(res) = rx.try_recv()
    {
        state.remote_save_rx = None;
        match res {
            Ok(()) => {
                state.dirty = false;
                state.disk_changed_while_dirty = false;
                state.save_feedback = Some((true, "已保存写回远端原生 basalt_config.json".to_owned()));
                ui.toast("远端配置已保存");
                action = ConfigPageAction::RemoteSaved;
            }
            Err(err) => {
                state.save_feedback = Some((false, err));
            }
        }
    }

    if let Some(rc) = remote_client {
        if !state.remote_loaded && !state.remote_loading {
            trigger_remote_fetch(state, rc, ui.waker());
        }
    } else {
        state.remote_loaded = false;
        state.sync_from_snapshot(snap);
    }

    let theme = ui.theme();
    let pal = FluentPalette::from_theme(&theme);
    let locked = snap.phase.is_running();
    let validation = if state.editor_text.trim().is_empty() {
        Err(crate::config::JsonErrorInfo {
            line: 1,
            column: 1,
            message: "配置文件内容为空".to_owned(),
        })
    } else {
        validate_json(&state.editor_text)
    };
    let err_info = validation.as_ref().err();

    ui.column().fill().p(24).gap(18).children(|ui| {
        // 标题与状态栏
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .gap(10)
            .children(|ui| {
                ui.title(tr("nav-config"));
                if locked {
                    status_pill(
                        ui,
                        Some(pal.warning),
                        "运行中已锁定",
                        pal.warning_container,
                        pal.on_warning_container,
                        pal.warning,
                    );
                } else {
                    status_pill(
                        ui,
                        Some(pal.success),
                        "可编辑",
                        pal.success_container,
                        pal.on_success_container,
                        pal.success,
                    );
                }
                if state.dirty {
                    status_pill(
                        ui,
                        None,
                        "未保存",
                        pal.primary_container,
                        pal.on_primary_container,
                        pal.primary,
                    );
                }
                ui.spacer();
                if is_remote_helper {
                    if !state.remote_path_display.is_empty() {
                        ui.text(&state.remote_path_display)
                            .mono()
                            .text_sm()
                            .muted()
                            .truncate();
                    }
                } else if let Some(p) = &snap.basalt_config.path {
                    ui.text(p.display().to_string())
                        .mono()
                        .text_sm()
                        .muted()
                        .truncate();
                }
            });

        if !is_remote_helper && snap.basalt_config.path.is_none() {
            ui.column().w_fill().gap(12).children(|ui| {
                ui.alert("请先在「设置」页面指定 basalt_config.json 路径。")
                    .title("尚未指定原生配置文件")
                    .warning();
                if ui.button("前往设置").primary().clicked() {
                    action = ConfigPageAction::OpenSettingsPage;
                }
            });
            return;
        }

        if locked {
            ui.alert("为避免与当前运行参数冲突，请先在概览页或托盘停止 Basalt 后再修改配置；当前支持彩色只读浏览与复制。")
                .title("模型运行中配置已锁定")
                .warning();
        }

        if state.disk_changed_while_dirty {
            ui.column().w_fill().gap(10).children(|ui| {
                let alert_msg = if is_remote_helper {
                    "远端主机上的 basalt_config.json 已发生变化，但当前编辑器有未保存修改。"
                } else {
                    "磁盘上的 basalt_config.json 已发生变化，但当前编辑器有未保存修改。"
                };
                ui.alert(alert_msg)
                    .title("检测到外部修改了配置文件")
                    .warning();
                if ui.button("放弃本地编辑并加载最新版").outline().clicked() {
                    if let Some(rc) = remote_client {
                        state.disk_changed_while_dirty = false;
                        trigger_remote_fetch(state, rc, ui.waker());
                    } else {
                        state.force_reload(snap);
                    }
                }
            });
        }

        // 工具栏
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .gap(8)
            .children(|ui| {
                let can_save = !locked
                    && err_info.is_none()
                    && (is_remote_helper || state.loaded_path.is_some());
                if ui
                    .button("保存写回")
                    .primary()
                    .icon(IconName::Save)
                    .disabled(!can_save)
                    .clicked()
                {
                    if let Some(rc) = remote_client {
                        let client = rc.clone();
                        let text = state.editor_text.clone();
                        let waker = ui.waker();
                        let (tx, rx) = mpsc::channel();
                        std::thread::spawn(move || {
                            let _ = tx.send(client.save_basalt_config(&text));
                            waker.wake();
                        });
                        state.remote_save_rx = Some(rx);
                        state.save_feedback = Some((true, "正在写回远端配置文件...".to_owned()));
                    } else if let Some(path) = &state.loaded_path {
                        match atomic_write_text(path, &state.editor_text) {
                            Ok(()) => {
                                state.dirty = false;
                                state.disk_changed_while_dirty = false;
                                state.loaded_stamp = FileStamp::of(path);
                                state.save_feedback =
                                    Some((true, "已保存至原生 basalt_config.json".to_owned()));
                                ui.toast("配置已保存");
                                action =
                                    ConfigPageAction::SendCommand(EngineCommand::ReloadBasaltConfig);
                            }
                            Err(err) => {
                                state.save_feedback = Some((false, format!("保存失败：{err}")));
                            }
                        }
                    }
                }

                if ui
                    .button("格式化")
                    .outline()
                    .icon(IconName::Code)
                    .disabled(locked || err_info.is_some())
                    .clicked()
                {
                    match format_json(&state.editor_text) {
                        Ok(pretty) => {
                            if pretty != state.editor_text {
                                state.editor_text = pretty;
                                state.dirty = true;
                            }
                            state.save_feedback = Some((true, "已完成 JSON 格式化".to_owned()));
                        }
                        Err(e) => {
                            state.save_feedback = Some((false, format!("无法格式化：{e}")));
                        }
                    }
                }

                if ui
                    .button("重新读取")
                    .outline()
                    .icon(IconName::Refresh)
                    .loading(state.remote_loading)
                    .clicked()
                {
                    if let Some(rc) = remote_client {
                        trigger_remote_fetch(state, rc, ui.waker());
                    } else {
                        state.force_reload(snap);
                        action = ConfigPageAction::SendCommand(EngineCommand::ReloadBasaltConfig);
                    }
                }

                if !is_remote_helper
                    && ui
                        .button("用记事本打开")
                        .ghost()
                        .icon(IconName::ExternalLink)
                        .clicked()
                {
                    if let Some(path) = &state.loaded_path
                        && let Err(err) = shell::open_in_notepad(path)
                    {
                        ui.toast(err);
                    }
                }

                ui.spacer();

                ui.text_input(&mut state.search_query)
                    .placeholder("搜索关键字...")
                    .small()
                    .w(200)
                    .icon(IconName::Search)
                    .clearable();
            });

        // 实时校验状态条
        match &validation {
            Ok(_) => {
                ui.row().w_fill().items_center().gap(10).children(|ui| {
                    ui.icon(IconName::Check)
                        .size(14)
                        .text_color(pal.on_success_container);
                    ui.text("JSON 语法校验通过")
                        .text_sm()
                        .text_color(pal.on_success_container);
                    ui.text(format_args!(
                        "共 {} 行 · 保存时完整保留全部字段，不增删参数",
                        state.editor_text.lines().count().max(1)
                    ))
                    .text_sm()
                    .muted();
                    if let Some((ok, msg)) = &state.save_feedback {
                        ui.spacer();
                        let color = if *ok { pal.success } else { pal.error };
                        ui.text(msg).text_sm().text_color(color);
                    }
                });
            }
            Err(err) => {
                ui.alert(err.to_string())
                    .title("JSON 语法错误（已拦截保存）")
                    .danger();
            }
        }

        // 主编辑区（默认彩色语法高亮，未锁定时可直接编辑；运行锁定时仍支持彩色浏览与复制）
        let err_color = theme.danger.alpha(0.32);
        let search_color = theme.warning.alpha(0.32);
        let mut highlights = Vec::new();
        if let Some(r) = err_info
            .and_then(|e| line_col_byte_range(&state.editor_text, e.line, e.column))
        {
            highlights.push((r, err_color));
        }
        let q = state.search_query.trim();
        if !q.is_empty() {
            for (at, s) in state.editor_text.match_indices(q).take(200) {
                highlights.push((at..at + s.len(), search_color));
            }
        }

        if show_colored_json_editor(
            ui,
            &mut state.editor_text,
            "在此直接编辑原生 basalt_config.json 全文...",
            locked,
            err_info.map(|e| e.line),
            &highlights,
        ) && !locked
        {
            state.dirty = true;
            state.save_feedback = None;
        }
    });

    action
}

fn trigger_remote_fetch(
    state: &mut BasaltConfigPageState,
    rc: &RemoteHelperClient,
    waker: cpui::Waker,
) {
    let client = rc.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(client.fetch_basalt_config());
        waker.wake();
    });
    state.remote_loading = true;
    state.remote_rx = Some(rx);
}
