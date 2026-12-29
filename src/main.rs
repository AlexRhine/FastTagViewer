#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod clipboard;
mod decoder;
mod dir_tree;
mod file_ops;
mod model;
mod storage;

use app::FastTagApp;
use std::path::PathBuf;
use std::sync::Arc;

pub const APP_NAME: &str = "FastTagViewer";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APP_RELEASE_DATE: &str = "2026-12-29";
pub const APP_AUTHOR: &str = "AlexRhine";
pub const APP_GITHUB_URL: &str = "https://github.com/AlexRhine/FastTagViewer";
pub const APP_EMAIL: &str = "270065495@qq.com";
pub const LOGO_PNG_BYTES: &[u8] = include_bytes!("../assets/logo_256.png");

fn load_window_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(LOGO_PNG_BYTES).ok()?.to_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

fn main() -> eframe::Result<()> {
    storage::install_panic_logger(APP_VERSION);
    storage::log_info("startup", format!("{} v{} 启动", APP_NAME, APP_VERSION));

    let initial_arg = std::env::args_os().nth(1).map(PathBuf::from);

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(format!("{} v{} - 极速图片打标清洗工具", APP_NAME, APP_VERSION))
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size([960.0, 600.0])
        .with_drag_and_drop(true);

    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let res = eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |cc| Ok(Box::new(FastTagApp::new(cc, initial_arg)))),
    );
    if let Err(ref e) = res {
        storage::log_error("eframe", format!("eframe 运行异常退出: {e}"));
    }
    res
}
