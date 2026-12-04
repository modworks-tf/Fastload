// Release builds are GUI-only: no console window behind the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;

use std::sync::Arc;

use eframe::egui;
use fastload::logo;

/// The window's title, which also finds an open Fastload's window.
const TITLE: &str = concat!("Fastload v", env!("CARGO_PKG_VERSION"));

fn main() -> eframe::Result {
    app::init_logging();
    // Held until Fastload closes.
    let _lock = match single_instance() {
        Instance::First(lock) => lock,
        Instance::AlreadyOpen => {
            log::info!("Fastload is already open; showing that window instead");
            if !show_open_window() {
                rfd::MessageDialog::new()
                    .set_level(rfd::MessageLevel::Info)
                    .set_title("Fastload")
                    .set_description("Fastload is already open.")
                    .set_buttons(rfd::MessageButtons::Ok)
                    .show();
            }
            return Ok(());
        }
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(TITLE)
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

enum Instance {
    /// No other Fastload has this library open. Holds the lock, if one
    /// could be taken.
    First(Option<std::fs::File>),
    AlreadyOpen,
}

/// Only one Fastload per library: two would both write `library.json`, and
/// could apply at the same time. The lock is a file next to the library,
/// so a test instance with its own `FASTLOAD_LIBRARY` still opens. The
/// system lets go of it when Fastload closes or crashes. When the lock
/// can't be checked at all, Fastload opens anyway.
fn single_instance() -> Instance {
    let Some(library) = fastload::mods::Library::default_dir() else {
        return Instance::First(None);
    };
    let path = library.parent().unwrap_or(&library).join("fastload.lock");
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let file = match std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)
    {
        Ok(file) => file,
        Err(e) => {
            log::warn!("couldn't open {}: {e}", path.display());
            return Instance::First(None);
        }
    };
    match file.try_lock() {
        Ok(()) => Instance::First(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Instance::AlreadyOpen,
        Err(std::fs::TryLockError::Error(e)) => {
            log::warn!("couldn't lock {}: {e}", path.display());
            Instance::First(None)
        }
    }
}

/// Brings the open Fastload's window to the front. False when it can't be
/// found (a different version has another title, for one).
#[cfg(windows)]
fn show_open_window() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    let title: Vec<u16> = TITLE.encode_utf16().chain(Some(0)).collect();
    // SAFETY: plain Win32 calls with a NUL-terminated title; the handle is
    // only passed back to the window functions.
    unsafe {
        let window = FindWindowW(std::ptr::null(), title.as_ptr());
        if window.is_null() {
            return false;
        }
        if IsIconic(window) != 0 {
            ShowWindow(window, SW_RESTORE);
        }
        SetForegroundWindow(window);
    }
    true
}

#[cfg(not(windows))]
fn show_open_window() -> bool {
    false
}
