#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod engine;
mod http;
mod i18n;
mod model;
mod platform;
mod remote;
mod telemetry;
mod ui;
mod web;

use std::sync::Arc;

use cpui::Options;
use cpui_desktop::{Acquired, SingleInstance};

use config::AppConfig;
use engine::{EngineService, LogLevel, LogStore};
use ui::BasaltApp;
use ui::pages::settings::to_cpui_appearance;
use ui::theme::{basalt_dark_theme, basalt_light_theme};
use ui::tray::app_window_icon;

fn main() -> Result<(), cpui::Error> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Diagnostics::Debug::{
            SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX, SetErrorMode,
        };
        // 禁止子进程缺少 CUDA 等动态库时弹出阻塞系统的 Windows 错误对话框。
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
    }

    let instance = match SingleInstance::acquire("io.basalt.helper") {
        Ok(Acquired::Held(inst)) => Some(inst),
        Ok(Acquired::Forwarded) => return Ok(()),
        Err(_) => None,
    };

    let start_minimized = std::env::args().any(|a| a == "--minimized");
    let (app_config, first_run) = AppConfig::load_or_detect();

    i18n::install(&app_config.language);

    let log_path = AppConfig::app_dir().join("logs").join("basalt_helper.log");
    let logs = Arc::new(LogStore::new(log_path));
    logs.push(
        LogLevel::Info,
        format!(
            "Basalt 轻量管理工具已启动（配置目录：{}）",
            AppConfig::app_dir().display()
        ),
    );

    let service = Arc::new(EngineService::start(app_config.clone(), logs));
    let options = Options::new(i18n::tr("app-title"))
        .size(1320.0, 820.0)
        .min_size(980.0, 620.0)
        .centered()
        .decorations(false)
        .themes(basalt_light_theme(), basalt_dark_theme())
        .appearance(to_cpui_appearance(app_config.theme))
        .icon(app_window_icon());

    let app = BasaltApp::new(instance, service, app_config, first_run, start_minimized);
    cpui::run_in_background(options, app)
}
