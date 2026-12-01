// Release builds are GUI-only: no console window behind the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;

use std::sync::Arc;

use eframe::egui;
use fastload::logo;

fn main() -> eframe::Result {
    app::init_logging();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(concat!("Fastload v", env!("CARGO_PKG_VERSION")))
            .with_inner_size([900.0, 640.0])
            .with_min_inner_size([680.0, 440.0])
            .with_icon(Arc::new(window_icon())),
        // FASTLOAD_SETTINGS points the settings file elsewhere (handy for testing).
        persistence_path: std::env::var_os("FASTLOAD_SETTINGS").map(Into::into),
        ..Default::default()
    };
    eframe::run_native(
        "Fastload",
        options,
        Box::new(|cc| Ok(Box::new(app::FastloadApp::new(cc)))),
    )
}

/// The title bar and taskbar icon, drawn from the logo's shapes.
fn window_icon() -> egui::IconData {
    const SIZE: u32 = 64;
    egui::IconData {
        rgba: logo::rasterize(SIZE),
        width: SIZE,
        height: SIZE,
    }
}
