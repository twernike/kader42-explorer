//! Kader⁴² Explorer – a modern file manager for Linux.

mod app;
mod archive;
mod cloud;
mod conn;
mod elevate;
mod ftp;
mod icon_theme;
mod icons;
mod ops;
mod thumbs;
mod util;
mod vault;
mod wayland_dnd;

use crate::app::i18n::I18n;
use eframe::egui;



fn load_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../assets/icon-256.png")).ok()?.to_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData { rgba: img.into_raw(), width, height })
}

fn main() -> eframe::Result<()> {
    let i18n = I18n::new(None);
    let kader_string = String::from("K⁴²"); 
    let ui_label = i18n.t("file_explorer"); 
    let title = format!("{kader_string} {ui_label}");
    let mut viewport = egui::ViewportBuilder::default()
    .with_inner_size([1280.0, 780.0])
    .with_min_inner_size([760.0, 480.0])
    .with_title(&title)
    .with_app_id("k42-explorer");
    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(
        &title,
        options,
        Box::new(|cc| Ok(Box::new(app::ExplorerApp::new(cc)))),
    )
}
