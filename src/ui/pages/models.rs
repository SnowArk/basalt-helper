use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

use cpui::{FileDialog, IconName, Style, Ui};

use crate::config::AppConfig;
use crate::engine::ServiceSnapshot;
use crate::i18n::tr;
use crate::model::library::{ModelRecord, import_model, remove_from_registry, scan_models};
use crate::platform::shell;
use crate::remote::RemoteHelperClient;
use crate::ui::theme::{FluentPalette, card_header, fluent_card, status_pill};
use crate::web::protocol::RemoteModelsDto;

#[derive(Default)]
pub struct ModelsPageState {
    pub initialized: bool,
    pub models: Vec<ModelRecord>,
    pub filter: String,
    pub feedback: Option<(bool, String)>,
    pub remote_loaded: bool,
    pub remote_loading: bool,
    pub remote_active_path: String,
    pub remote_rx: Option<Receiver<Result<RemoteModelsDto, String>>>,
    pub remote_op_rx: Option<Receiver<Result<String, String>>>,
}

impl ModelsPageState {
    pub fn refresh(&mut self, cfg: &AppConfig, snap: &ServiceSnapshot) {
        let active = snap
            .basalt_config
            .summary
            .as_ref()
            .and_then(|s| s.primary_model())
            .map(|m| m.model.as_str());
        self.models = scan_models(&cfg.model_dirs, active);
        self.initialized = true;
    }
}

pub enum ModelsPageAction {
    None,
    SaveModelDirs(Vec<String>),
    UseModelInConfig { model_path: String, alias: String },
    RemoteModelApplied,
    ModelsRegistryChanged,
}

pub fn show(
    ui: &mut Ui<'_>,
    state: &mut ModelsPageState,
    cfg: &mut AppConfig,
    snap: &ServiceSnapshot,
    remote_client: Option<&RemoteHelperClient>,
) -> ModelsPageAction {
    let is_remote_helper = remote_client.is_some();

    if let Some(rx) = &state.remote_rx
        && let Ok(res) = rx.try_recv()
    {
        state.remote_loading = false;
        state.remote_rx = None;
        match res {
            Ok(dto) => {
                state.remote_loaded = true;
                state.remote_active_path = dto.active_model_path;
                state.models = dto.models.into_iter().map(ModelRecord::from).collect();
            }
            Err(err) => state.feedback = Some((false, err)),
        }
    }
    let mut action = ModelsPageAction::None;
    if let Some(rx) = &state.remote_op_rx
        && let Ok(res) = rx.try_recv()
    {
        state.remote_op_rx = None;
        match res {
            Ok(msg) => {
                state.feedback = Some((true, msg));
                if let Some(rc) = remote_client {
                    trigger_remote_models(state, rc, ui.waker());
                }
                action = ModelsPageAction::RemoteModelApplied;
            }
            Err(err) => state.feedback = Some((false, err)),
        }
    }

    if let Some(rc) = remote_client {
        if !state.remote_loaded && !state.remote_loading {
            trigger_remote_models(state, rc, ui.waker());
        }
    } else {
        state.remote_loaded = false;
        if !state.initialized {
            state.refresh(cfg, snap);
        }
    }

    // 处理目录选择与模型文件手动导入
    if let Some(paths) = ui.file_dialog_result("add-model-dir")
        && let Some(p) = paths.first()
    {
        let s = p.to_string_lossy().into_owned();
        if !cfg
            .model_dirs
            .iter()
            .any(|d| d.eq_ignore_ascii_case(&s))
        {
            cfg.model_dirs.push(s);
            state.refresh(cfg, snap);
            return ModelsPageAction::SaveModelDirs(cfg.model_dirs.clone());
        }
    }

    if let Some(paths) = ui.file_dialog_result("import-basalt-model")
        && let Some(p) = paths.first()
    {
        match import_model(p) {
            Ok(rec) => {
                state.feedback = Some((true, format!("已登记模型 {}", rec.name)));
                state.refresh(cfg, snap);
                action = ModelsPageAction::ModelsRegistryChanged;
            }
            Err(err) => {
                state.feedback = Some((false, err));
            }
        }
    }

    let theme = ui.theme();
    let pal = FluentPalette::from_theme(&theme);
    let engine_running = snap.phase.is_running();
    let active_model_path = if is_remote_helper {
        state.remote_active_path.clone()
    } else {
        snap.basalt_config
            .summary
            .as_ref()
            .and_then(|s| s.primary_model())
            .map(|m| m.model.clone())
            .unwrap_or_default()
    };

    ui.scroll().both_axes().fill().children(|ui| {
        ui.column().w_fill().p(24).gap(20).children(|ui| {
            // 顶部栏
            ui.row().w_fill().flex_wrap().items_center().gap(10).children(|ui| {
                ui.title(tr("nav-models"));
                status_pill(
                    ui,
                    None,
                    &format!("{} 个模型", state.models.len()),
                    pal.card_high,
                    theme.muted_foreground,
                    pal.border,
                );
                ui.spacer();
                ui.text_input(&mut state.filter)
                    .placeholder("筛选模型名称...")
                    .small()
                    .w(210)
                    .icon(IconName::Search)
                    .clearable();
                if !is_remote_helper
                    && ui
                        .button("手动导入 .basalt")
                        .primary()
                        .icon(IconName::FilePlus)
                        .clicked()
                {
                    ui.show_file_dialog(
                        "import-basalt-model",
                        FileDialog::open_file().filter("Basalt 模型包", &["basalt"]),
                    );
                }
                if ui
                    .button("重新扫描")
                    .outline()
                    .icon(IconName::Refresh)
                    .loading(state.remote_loading)
                    .clicked()
                {
                    if let Some(rc) = remote_client {
                        trigger_remote_models(state, rc, ui.waker());
                    } else {
                        state.refresh(cfg, snap);
                    }
                }
            });

            if let Some((ok, msg)) = &state.feedback {
                if *ok {
                    ui.alert(msg).title("模型管理").success();
                } else {
                    ui.alert(msg).title("操作失败").danger();
                }
            }

            // 扫描目录管理卡片（仅本机模式展示目录编辑）
            if !is_remote_helper {
                fluent_card(ui, &pal).w_fill().p(20).gap(12).children(|ui| {
                ui.row().w_fill().flex_wrap().items_center().gap(8).children(|ui| {
                    card_header(ui, &pal, IconName::FolderOpen, "模型扫描目录");
                    ui.text("仅登记本地路径，不执行联网下载")
                        .text_sm()
                        .muted();
                    ui.spacer();
                    if ui
                        .button("添加扫描目录…")
                        .small()
                        .outline()
                        .icon(IconName::FolderPlus)
                        .clicked()
                    {
                        ui.show_file_dialog("add-model-dir", FileDialog::open_folder());
                    }
                });

                if cfg.model_dirs.is_empty() {
                    ui.text("尚未添加扫描目录，可点击「添加扫描目录…」或直接手动导入单个 .basalt 文件。")
                        .text_sm()
                        .muted();
                } else {
                    let mut remove_idx = None;
                    for (idx, dir) in cfg.model_dirs.iter().enumerate() {
                        ui.key(dir, |ui| {
                            ui.container(
                                Style::row()
                                    .w_fill()
                                    .items_center()
                                    .gap(8)
                                    .px(10)
                                    .py(6)
                                    .bg(pal.card_low)
                                    .border(1.0, pal.border)
                                    .rounded(6),
                            )
                            .children(|ui| {
                                ui.text(dir).mono().text_sm().truncate();
                                ui.spacer();
                                if ui
                                    .button("打开")
                                    .small()
                                    .ghost()
                                    .icon(IconName::FolderOpen)
                                    .clicked()
                                {
                                    let _ = shell::open_folder(Path::new(dir));
                                }
                                if ui.button("移除").small().ghost().clicked() {
                                    remove_idx = Some(idx);
                                }
                            });
                        });
                    }
                    if let Some(i) = remove_idx {
                        cfg.model_dirs.remove(i);
                        state.refresh(cfg, snap);
                        action = ModelsPageAction::SaveModelDirs(cfg.model_dirs.clone());
                    }
                }
                });
            }

            // 模型列表
            let needle = state.filter.trim().to_ascii_lowercase();
            let shown: Vec<&ModelRecord> = state
                .models
                .iter()
                .filter(|m| {
                    needle.is_empty()
                        || m.name.to_ascii_lowercase().contains(&needle)
                        || m.path
                            .to_string_lossy()
                            .to_ascii_lowercase()
                            .contains(&needle)
                })
                .collect();

            if shown.is_empty() {
                fluent_card(ui, &pal).w_fill().p(24).children(|ui| {
                    ui.empty("未找到本地 .basalt 模型文件");
                });
            } else {
                let mut to_remove: Option<PathBuf> = None;
                for m in shown {
                    let is_current = !active_model_path.is_empty()
                        && same_path(Path::new(&active_model_path), &m.path);
                    ui.key(m.path.display().to_string(), |ui| {
                        fluent_card(ui, &pal).w_fill().p(20).gap(10).children(|ui| {
                            // 第一行：模型名称与右侧操作按钮
                            ui.row().w_fill().items_center().gap(8).children(|ui| {
                                ui.heading(&m.name).truncate();
                                ui.spacer();

                                if m.valid && !is_current {
                                    if ui
                                        .button("在配置页使用")
                                        .small()
                                        .primary()
                                        .disabled(engine_running)
                                        .tooltip(if engine_running {
                                            "请先停止 Basalt 再切换配置中的模型"
                                        } else {
                                            "更新 basalt_config.json 中的模型路径并跳转配置页"
                                        })
                                        .clicked()
                                    {
                                        if let Some(rc) = remote_client {
                                            let client = rc.clone();
                                            let mp = m.path.to_string_lossy().into_owned();
                                            let al = m.name.clone();
                                            let waker = ui.waker();
                                            let (tx, rx) = mpsc::channel();
                                            std::thread::spawn(move || {
                                                let _ = tx.send(
                                                    client
                                                        .use_model(&mp, &al)
                                                        .map(|()| format!("已在远端配置中切换模型为 {al}")),
                                                );
                                                waker.wake();
                                            });
                                            state.remote_op_rx = Some(rx);
                                        } else {
                                            action = ModelsPageAction::UseModelInConfig {
                                                model_path: m.path.to_string_lossy().into_owned(),
                                                alias: m.name.clone(),
                                            };
                                        }
                                    }
                                }
                                if !is_remote_helper
                                    && ui
                                        .button("打开位置")
                                        .small()
                                        .ghost()
                                        .icon(IconName::FolderOpen)
                                        .clicked()
                                {
                                    let _ = shell::open_folder(&m.path);
                                }
                                if !is_remote_helper
                                    && m.source == "import"
                                    && ui
                                        .button("移除登记")
                                        .small()
                                        .ghost()
                                        .icon(IconName::Trash)
                                        .clicked()
                                {
                                    to_remove = Some(m.path.clone());
                                }
                            });

                            // 第二行：状态、体积、格式与层数元数据标签
                            ui.row().w_fill().items_center().gap(8).children(|ui| {
                                if is_current {
                                    status_pill(
                                        ui,
                                        None,
                                        "当前配置模型",
                                        pal.success_container,
                                        pal.on_success_container,
                                        pal.success,
                                    );
                                }
                                if m.valid {
                                    status_pill(
                                        ui,
                                        None,
                                        &format!("{:.2} GiB", m.size_gib),
                                        pal.card_high,
                                        theme.foreground,
                                        pal.border,
                                    );
                                    if !m.expert_format.is_empty() {
                                        status_pill(
                                            ui,
                                            None,
                                            &m.expert_format,
                                            pal.primary_container,
                                            pal.on_primary_container,
                                            pal.primary,
                                        );
                                    }
                                    if m.experts > 0 {
                                        ui.text(format_args!(
                                            "{} 层 · {} 专家",
                                            m.layers, m.experts
                                        ))
                                        .text_sm()
                                        .muted()
                                        .truncate();
                                    }
                                } else {
                                    status_pill(
                                        ui,
                                        None,
                                        "校验未通过",
                                        pal.error_container,
                                        pal.on_error_container,
                                        pal.error,
                                    );
                                }
                            });

                            // 第三行：文件路径与异常说明
                            ui.text(m.path.display().to_string())
                                .mono()
                                .text_sm()
                                .muted()
                                .truncate();
                            if !m.error.is_empty() {
                                let danger = ui.theme().danger;
                                ui.text(&m.error).text_sm().text_color(danger);
                            }
                        });
                    });
                }

                if let Some(p) = to_remove {
                    match remove_from_registry(&p) {
                        Ok(()) => {
                            state.feedback = Some((true, "已从登记列表移除（原文件未删除）".to_owned()));
                            state.refresh(cfg, snap);
                            action = ModelsPageAction::ModelsRegistryChanged;
                        }
                        Err(err) => {
                            state.feedback = Some((false, err));
                        }
                    }
                }
            }
        });
    });

    action
}

fn trigger_remote_models(
    state: &mut ModelsPageState,
    rc: &RemoteHelperClient,
    waker: cpui::Waker,
) {
    let client = rc.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(client.fetch_models());
        waker.wake();
    });
    state.remote_loading = true;
    state.remote_rx = Some(rx);
}

fn same_path(a: &Path, b: &Path) -> bool {
    let ca = std::fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = std::fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    ca.to_string_lossy()
        .eq_ignore_ascii_case(&cb.to_string_lossy())
}
