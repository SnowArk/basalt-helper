use std::sync::mpsc::{self, Receiver};

use cpui::{Appearance, FileDialog, IconName, Ui};

use crate::config::{AppConfig, ConnectionMode, ThemeMode};
use crate::engine::ServiceSnapshot;
use crate::i18n::{LANGUAGES, tr};
use crate::platform::{autostart, shell};
use crate::remote::RemoteHelperClient;
use crate::ui::theme::{
    FluentPalette, card_header, fluent_card, fluent_switch, fluent_switch_desc, status_pill,
};
use crate::web::auth::{generate_access_code, hash_password, password_is_set};
use crate::web::server::WebServerStatus;

#[derive(Default)]
pub struct SettingsPageState {
    pub new_web_password: String,
    pub testing_remote: bool,
    pub remote_test_rx: Option<Receiver<Result<String, String>>>,
}

pub enum SettingsAction {
    None,
    SaveConfig(AppConfig),
    ThemeChanged(ThemeMode),
    LanguageChanged(String),
    UnlockAllIps,
    DropAllSessions,
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui<'_>,
    page_state: &mut SettingsPageState,
    draft: &mut AppConfig,
    snap: &ServiceSnapshot,
    web_status: &WebServerStatus,
    locked_ip_count: usize,
    dirty: &mut bool,
    status_msg: &mut Option<(bool, String)>,
) -> SettingsAction {
    let mut action = SettingsAction::None;
    let theme = ui.theme();
    let pal = FluentPalette::from_theme(&theme);

    if let Some(rx) = &page_state.remote_test_rx
        && let Ok(res) = rx.try_recv()
    {
        page_state.testing_remote = false;
        page_state.remote_test_rx = None;
        match res {
            Ok(msg) => *status_msg = Some((true, msg)),
            Err(err) => *status_msg = Some((false, err)),
        }
    }

    // 接收原生文件/目录选择对话窗返回
    if let Some(paths) = ui.file_dialog_result("pick-basalt-exe")
        && let Some(p) = paths.first()
    {
        draft.basalt_exe = p.to_string_lossy().into_owned();
        if draft.work_dir.trim().is_empty()
            && let Some(parent) = p.parent()
        {
            draft.work_dir = parent.to_string_lossy().into_owned();
        }
        *dirty = true;
    }
    if let Some(paths) = ui.file_dialog_result("pick-basalt-cfg")
        && let Some(p) = paths.first()
    {
        draft.config_path = p.to_string_lossy().into_owned();
        *dirty = true;
    }
    if let Some(paths) = ui.file_dialog_result("pick-work-dir")
        && let Some(p) = paths.first()
    {
        draft.work_dir = p.to_string_lossy().into_owned();
        *dirty = true;
    }

    ui.scroll().both_axes().fill().children(|ui| {
        ui.column().w_fill().p(24).gap(20).children(|ui| {
            ui.row().w_fill().flex_wrap().items_center().gap(10).children(|ui| {
                ui.title(tr("nav-settings"));
                if *dirty {
                    status_pill(
                        ui,
                        Some(pal.warning),
                        "有未保存更改",
                        pal.warning_container,
                        pal.on_warning_container,
                        pal.warning,
                    );
                }
                ui.spacer();
                if draft.connection_mode == ConnectionMode::Local
                    && ui
                        .button("自动探测路径")
                        .outline()
                        .icon(IconName::Search)
                        .clicked()
                {
                    draft.basalt_exe.clear();
                    draft.config_path.clear();
                    draft.work_dir.clear();
                    draft.fill_detected_defaults(&AppConfig::app_dir());
                    *dirty = true;
                    *status_msg = Some((true, "已按当前程序目录重新探测路径".to_owned()));
                }
                if ui
                    .button(tr("btn-save"))
                    .primary()
                    .icon(IconName::Save)
                    .clicked()
                {
                    let mut to_save = draft.clone();
                    if !page_state.new_web_password.trim().is_empty() {
                        to_save.web_password_hash =
                            hash_password(page_state.new_web_password.trim());
                        draft.web_password_hash = to_save.web_password_hash.clone();
                        page_state.new_web_password.clear();
                    }
                    if to_save.web_enabled && to_save.web_access_code.trim().is_empty() {
                        let code = generate_access_code(12);
                        to_save.web_access_code = code.clone();
                        draft.web_access_code = code;
                    }
                    action = SettingsAction::SaveConfig(to_save);
                }
            });

            if let Some((ok, msg)) = status_msg.as_ref() {
                if *ok {
                    ui.alert(msg).title("设置已更新").success();
                } else {
                    ui.alert(msg).title("操作失败").danger();
                }
            }

            // 区块 1：启动远程管理服务（独立开关，打开后允许其它设备通过浏览器或本工具远程控制本机）
            fluent_card(ui, &pal).w_fill().p(20).gap(14).children(|ui| {
                ui.row().w_fill().flex_wrap().items_center().gap(10).children(|ui| {
                    card_header(ui, &pal, IconName::Globe, &tr("settings-web-title"));
                    if web_status.running {
                        status_pill(
                            ui,
                            Some(pal.success),
                            &format!("运行中 ({})", web_status.bind_addr),
                            pal.success_container,
                            pal.on_success_container,
                            pal.success,
                        );
                    } else {
                        status_pill(
                            ui,
                            Some(pal.outline),
                            "未启动",
                            pal.card_high,
                            theme.muted_foreground,
                            pal.border,
                        );
                    }
                });

                if let Some(err) = &web_status.error {
                    ui.alert(err).title("远程管理服务启动失败").danger();
                }

                if fluent_switch_desc(
                    ui,
                    &mut draft.web_enabled,
                    "启动远程管理服务",
                    "开启后允许手机/电脑浏览器或另一台电脑上的 Basalt 助手远程控制本机",
                )
                .changed()
                {
                    *dirty = true;
                }

                if draft.web_enabled {
                    if fluent_switch_desc(
                        ui,
                        &mut draft.web_bind_lan,
                        "允许局域网 / Tailscale 远程接入",
                        "监听 0.0.0.0；关闭则仅本机 127.0.0.1 可访问",
                    )
                    .changed()
                    {
                        *dirty = true;
                    }

                    ui.row().w_fill().gap(12).children(|ui| {
                        ui.field("监听端口").children(|ui| {
                            let mut port_u64 = u64::from(draft.web_port);
                            if ui
                                .number_input(&mut port_u64, 1024..=65535)
                                .w(130)
                                .changed()
                            {
                                draft.web_port = port_u64 as u16;
                                *dirty = true;
                            }
                        });
                        ui.field("访问码路径前缀（非本机访问必需）").children(|ui| {
                            ui.row().w_fill().gap(8).children(|ui| {
                                if ui
                                    .text_input(&mut draft.web_access_code)
                                    .mono()
                                    .placeholder("留空则在保存启动时自动生成")
                                    .changed()
                                {
                                    *dirty = true;
                                }
                                if ui.button("随机生成").outline().clicked() {
                                    draft.web_access_code = generate_access_code(12);
                                    *dirty = true;
                                }
                            });
                        });
                    });

                    let pwd_ready = password_is_set(&draft.web_password_hash);
                    ui.row().w_fill().gap(12).children(|ui| {
                        ui.field("登录账号").children(|ui| {
                            if ui
                                .text_input(&mut draft.web_username)
                                .placeholder("admin")
                                .changed()
                            {
                                *dirty = true;
                            }
                        });
                        ui.field(if pwd_ready {
                            "修改登录密码（已加密保存，留空保持不变）"
                        } else {
                            "设置登录密码（开放局域网 / Tailscale 接入前必须设置）"
                        })
                        .children(|ui| {
                            if ui
                                .text_input(&mut page_state.new_web_password)
                                .password()
                                .revealable()
                                .placeholder(if pwd_ready {
                                    "输入新密码以修改"
                                } else {
                                    "请设置远程登录密码"
                                })
                                .changed()
                            {
                                *dirty = true;
                            }
                        });
                    });

                    if draft.web_bind_lan
                        && !pwd_ready
                        && page_state.new_web_password.trim().is_empty()
                    {
                        ui.alert("尚未设置登录密码：服务端已默认拒绝非本机访问。请填写密码并点击右上角「保存设置」。")
                            .title("安全提示")
                            .warning();
                    }
                }

                if web_status.running {
                    ui.separator();
                    ui.row().w_fill().flex_wrap().items_center().gap(8).children(|ui| {
                        ui.text("本机访问：").text_sm().muted();
                        ui.text(&web_status.local_url).mono().text_sm().truncate();
                        ui.spacer();
                        if ui.button(tr("btn-copy")).small().ghost().clicked() {
                            ui.copy_text(&web_status.local_url);
                            ui.toast("已复制地址");
                        }
                        if ui.button(tr("btn-open")).small().ghost().clicked() {
                            let _ = shell::open_url(&web_status.local_url);
                        }
                    });
                    for url in &web_status.lan_urls {
                        ui.key(url, |ui| {
                            ui.row().w_fill().flex_wrap().items_center().gap(8).children(|ui| {
                                ui.text("局域网 / Tailscale：").text_sm().muted();
                                ui.text(url).mono().text_sm().truncate();
                                ui.spacer();
                                if ui.button(tr("btn-copy")).small().ghost().clicked() {
                                    ui.copy_text(url);
                                    ui.toast("已复制远程管理地址");
                                }
                            });
                        });
                    }
                    ui.row().w_fill().flex_wrap().items_center().gap(10).children(|ui| {
                        ui.text(format_args!(
                            "安全策略：PBKDF2 20万轮散列 · 连续失败 5 次锁定 30 分钟 · 当前锁定 IP：{locked_ip_count} 个"
                        ))
                        .text_sm()
                        .muted();
                        ui.spacer();
                        if locked_ip_count > 0
                            && ui.button("解除全部 IP 锁定").small().outline().clicked()
                        {
                            action = SettingsAction::UnlockAllIps;
                        }
                        if ui.button("踢出全部在线会话").small().ghost().clicked() {
                            action = SettingsAction::DropAllSessions;
                        }
                    });
                    ui.text("远程建议：不要将端口直接映射至公网，优先通过 Tailscale 组网访问上述地址。")
                        .text_sm()
                        .muted();
                }
            });

            // 区块 2：当前管理目标（默认管理本机；打开开关则连接远端机器）
            fluent_card(ui, &pal).w_fill().p(20).gap(14).children(|ui| {
                card_header(ui, &pal, IconName::Server, &tr("settings-mode-title"));
                let mut connect_remote = draft.connection_mode != ConnectionMode::Local;
                if fluent_switch(
                    ui,
                    &mut connect_remote,
                    "连接到远程机器（关闭则为本地模式）",
                )
                .changed()
                {
                    draft.connection_mode = if connect_remote {
                        if !draft.remote_helper_url.trim().is_empty() {
                            ConnectionMode::RemoteHelper
                        } else {
                            ConnectionMode::DirectBasalt
                        }
                    } else {
                        ConnectionMode::Local
                    };
                    *dirty = true;
                }

                if connect_remote {
                    let remote_kinds = [
                        (
                            ConnectionMode::RemoteHelper,
                            "远程（软件模式）：连接远端 Basalt 助手服务（支持启停、改配置、引擎与模型全功能）",
                        ),
                        (
                            ConnectionMode::DirectBasalt,
                            "远程（API模式）：仅直连 Basalt API（如 http://192.168.1.100:8080，保留状态、加载/卸载、监测与对话）",
                        ),
                    ];
                    ui.field("远程连接方式").children(|ui| {
                        if ui
                            .select(&mut draft.connection_mode, &remote_kinds)
                            .w_fill()
                            .changed()
                        {
                            *dirty = true;
                        }
                    });
                }

                if draft.connection_mode == ConnectionMode::RemoteHelper {
                    ui.field("远程（软件模式）服务地址（含访问码前缀）")
                        .description("在运行 Basalt 的机器上打开上方的「启动远程管理服务」，复制其局域网 / Tailscale 地址填到这里。")
                        .children(|ui| {
                            if ui
                                .text_input(&mut draft.remote_helper_url)
                                .mono()
                                .placeholder("http://remote-host:9876/<访问码>")
                                .changed()
                            {
                                *dirty = true;
                            }
                        });
                    ui.row().w_fill().gap(12).children(|ui| {
                        ui.field("登录账号").children(|ui| {
                            if ui
                                .text_input(&mut draft.remote_username)
                                .placeholder("admin")
                                .changed()
                            {
                                *dirty = true;
                            }
                        });
                        ui.field("登录密码").children(|ui| {
                            if ui
                                .text_input(&mut draft.remote_password)
                                .password()
                                .revealable()
                                .placeholder("远端服务设置的登录密码")
                                .changed()
                            {
                                *dirty = true;
                            }
                        });
                    });
                    ui.row().items_center().gap(10).children(|ui| {
                        if ui
                            .button("测试远程连接")
                            .outline()
                            .icon(IconName::Globe)
                            .loading(page_state.testing_remote)
                            .disabled(page_state.testing_remote)
                            .clicked()
                        {
                            let url = draft.remote_helper_url.clone();
                            let u = draft.remote_username.clone();
                            let p = draft.remote_password.clone();
                            let waker = ui.waker();
                            let (tx, rx) = mpsc::channel();
                            std::thread::spawn(move || {
                                let rc = RemoteHelperClient::new(&url, &u, &p);
                                let res = rc.fetch_snapshot().map(|s| {
                                    format!(
                                        "连接成功！远端状态：{} · 模型：{}",
                                        s.phase,
                                        if s.model_name.is_empty() {
                                            "未配置"
                                        } else {
                                            s.model_name.as_str()
                                        }
                                    )
                                });
                                let _ = tx.send(res);
                                waker.wake();
                            });
                            page_state.testing_remote = true;
                            page_state.remote_test_rx = Some(rx);
                        }
                        ui.text("提示：点击右上角「保存设置」后立即生效。")
                            .text_sm()
                            .muted();
                    });
                }
            });

            // 区块 2：本机路径（仅本机模式显示）
            if draft.connection_mode == ConnectionMode::Local {
                fluent_card(ui, &pal).w_fill().p(20).gap(14).children(|ui| {
                    card_header(ui, &pal, IconName::FolderOpen, &tr("settings-paths-title"));

                    ui.field("basalt.exe 路径")
                        .description("Basalt 可执行文件路径，默认自动探测同目录及子目录。")
                        .children(|ui| {
                            ui.row().w_fill().gap(8).children(|ui| {
                                if ui
                                    .text_input(&mut draft.basalt_exe)
                                    .mono()
                                    .placeholder("例如：D:\\Basalt\\bin\\basalt.exe")
                                    .changed()
                                {
                                    *dirty = true;
                                }
                                if ui.button("浏览…").outline().clicked() {
                                    ui.show_file_dialog(
                                        "pick-basalt-exe",
                                        FileDialog::open_file().filter("可执行文件", &["exe"]),
                                    );
                                }
                            });
                        });

                    ui.field("原生 basalt_config.json 路径")
                        .description("工具直接读取其中的 server/models/engine 区块，不另存副本。")
                        .children(|ui| {
                            ui.row().w_fill().gap(8).children(|ui| {
                                if ui
                                    .text_input(&mut draft.config_path)
                                    .mono()
                                    .placeholder("例如：D:\\Basalt\\basalt_config.json")
                                    .changed()
                                {
                                    *dirty = true;
                                }
                                if ui.button("浏览…").outline().clicked() {
                                    ui.show_file_dialog(
                                        "pick-basalt-cfg",
                                        FileDialog::open_file().filter("JSON 配置", &["json"]),
                                    );
                                }
                            });
                        });

                    ui.field("启动工作目录")
                        .description("留空时默认使用 basalt.exe 所在目录。")
                        .children(|ui| {
                            ui.row().w_fill().gap(8).children(|ui| {
                                if ui
                                    .text_input(&mut draft.work_dir)
                                    .mono()
                                    .placeholder("留空则跟随 basalt.exe 所在目录")
                                    .changed()
                                {
                                    *dirty = true;
                                }
                                if ui.button("选择目录…").outline().clicked() {
                                    ui.show_file_dialog("pick-work-dir", FileDialog::open_folder());
                                }
                            });
                        });

                    ui.field("可选 Python 路径（高级，默认留空）")
                        .description("留空时不注入任何额外启动参数；仅当你的 Basalt 版本需要 --python 时填写。")
                        .children(|ui| {
                            if ui
                                .text_input(&mut draft.python_path)
                                .mono()
                                .placeholder("留空则仅执行 basalt.exe serve --config <path>")
                                .changed()
                            {
                                *dirty = true;
                            }
                        });
                });
            }

            // 区块 3：Basalt API 连接（本地模式与远程（API模式）显示）
            if draft.connection_mode != ConnectionMode::RemoteHelper {
                fluent_card(ui, &pal).w_fill().p(20).gap(14).children(|ui| {
                    card_header(ui, &pal, IconName::Key, &tr("settings-api-title"));

                    let auto_hint = if draft.connection_mode == ConnectionMode::DirectBasalt {
                        "例如：http://192.168.1.100:8080".to_owned()
                    } else {
                        snap.basalt_config
                            .summary
                            .as_ref()
                            .map(|s| format!("留空则自动读取原生配置：{}", s.client_base_url()))
                            .unwrap_or_else(|| "留空则自动读取原生配置 server.host/port".to_owned())
                    };

                    ui.field(if draft.connection_mode == ConnectionMode::DirectBasalt {
                        "远程 Basalt API 地址"
                    } else {
                        "API 地址覆盖（可选）"
                    })
                    .description("本地模式下正常留空即可；修改原生配置端口后工具自动跟随。")
                    .children(|ui| {
                        if ui
                            .text_input(&mut draft.api_base)
                            .mono()
                            .placeholder(auto_hint)
                            .changed()
                        {
                            *dirty = true;
                        }
                    });

                    ui.field("API Key（可选，仅存本地）")
                        .description("若 Basalt 启用了鉴权且未写在原生配置或同级 api_key.txt 中，可在此填写。")
                        .children(|ui| {
                            if ui
                                .text_input(&mut draft.api_key)
                                .password()
                                .revealable()
                                .placeholder("留空则自动读取原生配置或不使用密钥")
                                .changed()
                            {
                                *dirty = true;
                            }
                        });

                    if draft.connection_mode == ConnectionMode::Local {
                        ui.field("启动就绪超时（秒）")
                            .description("启动 Basalt 后等待 /health 就绪的最长时间，默认 120 秒。")
                            .children(|ui| {
                                if ui
                                    .number_input(&mut draft.start_timeout_secs, 15..=600)
                                    .w(140)
                                    .changed()
                                {
                                    *dirty = true;
                                }
                            });
                    }
                });
            }

            // 区块 4：行为、外观与四语语言
            fluent_card(ui, &pal).w_fill().p(20).gap(14).children(|ui| {
                card_header(ui, &pal, IconName::Settings, &tr("settings-behavior-title"));

                let reg_enabled = autostart::is_enabled();
                if fluent_switch_desc(
                    ui,
                    &mut draft.autostart,
                    "开机自启管理工具",
                    "开机自动启动并最小化至系统托盘，不会自动加载模型",
                )
                .changed()
                {
                    *dirty = true;
                }
                if reg_enabled != draft.autostart {
                    ui.text("提示：点击右上角「保存设置」后立即同步至 Windows 开机启动项。")
                        .text_sm()
                        .muted();
                }

                if draft.connection_mode == ConnectionMode::Local
                    && fluent_switch_desc(
                        ui,
                        &mut draft.auto_start_basalt,
                        "打开管理工具时自动拉起 Basalt",
                        "默认关闭；仅在本地模式下生效",
                    )
                    .changed()
                {
                    *dirty = true;
                }

                if fluent_switch_desc(
                    ui,
                    &mut draft.minimize_to_tray_on_close,
                    "关闭主窗口时最小化至系统托盘",
                    "退回系统托盘并释放界面渲染缓冲（推荐）",
                )
                .changed()
                {
                    *dirty = true;
                }

                if fluent_switch_desc(
                    ui,
                    &mut draft.notifications_enabled,
                    "弹出 Windows 系统通知",
                    "在模型加载完成、卸载完成或启动失败时推送系统通知",
                )
                .changed()
                {
                    *dirty = true;
                }

                ui.separator();

                ui.row().w_fill().flex_wrap().gap(16).children(|ui| {
                    let themes = [
                        (ThemeMode::System, tr("theme-system")),
                        (ThemeMode::Light, tr("theme-light")),
                        (ThemeMode::Dark, tr("theme-dark")),
                    ];
                    let theme_refs: Vec<(ThemeMode, &str)> =
                        themes.iter().map(|(k, v)| (*k, v.as_str())).collect();
                    ui.field(tr("settings-theme")).children(|ui| {
                        if ui.select(&mut draft.theme, &theme_refs).w(200).changed() {
                            ui.set_appearance(to_cpui_appearance(draft.theme));
                            *dirty = true;
                            action = SettingsAction::ThemeChanged(draft.theme);
                        }
                    });

                    let langs: Vec<(String, &'static str)> = LANGUAGES
                        .iter()
                        .map(|(tag, name)| ((*tag).to_owned(), *name))
                        .collect();
                    ui.field(tr("settings-language")).children(|ui| {
                        if ui.select(&mut draft.language, &langs).w(200).changed() {
                            ui.set_language(&draft.language);
                            ui.set_title(tr("app-title"));
                            *dirty = true;
                            action = SettingsAction::LanguageChanged(draft.language.clone());
                        }
                    });
                });
            });
        });
    });

    action
}

pub fn to_cpui_appearance(mode: ThemeMode) -> Appearance {
    match mode {
        ThemeMode::System => Appearance::System,
        ThemeMode::Light => Appearance::Light,
        ThemeMode::Dark => Appearance::Dark,
    }
}
