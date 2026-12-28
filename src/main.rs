// No console window next to the app on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod i18n;
mod net;
mod tabs;
mod theme;
mod widgets;

use eframe::egui::ViewportBuilder;

fn main() -> eframe::Result {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).expect("bundled icon");
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_app_id("netools")
            .with_icon(icon)
            .with_inner_size([1080.0, 720.0])
            .with_min_inner_size([760.0, 480.0]),
        centered: true,
        ..Default::default()
    };
    eframe::run_native("netools", options, Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
}
