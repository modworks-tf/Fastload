//! Developer mode's log: everything Fastload reports through the `log`
//! macros, kept in memory for the Logs tab and, while developer mode is on,
//! written to `fastload.log` next to the library.

use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use eframe::egui::{self, Color32, RichText};

use super::style::{self, TEXT_WEAK};
use super::{ERR_COLOR, FastloadApp, OK_COLOR, WARN_COLOR};

/// Lines kept in memory; older ones are dropped.
const KEEP: usize = 5000;

pub struct Entry {
    /// Seconds since Fastload started.
    pub secs: f64,
    pub level: log::Level,
    pub target: String,
    pub text: String,
}

impl Entry {
    fn line(&self) -> String {
        format!(
            "{:>9.3}s {:<5} [{}] {}",
            self.secs, self.level, self.target, self.text
        )
    }
}

struct Logger {
    started: Instant,
    entries: Mutex<VecDeque<Entry>>,
    file: Mutex<Option<File>>,
}

fn logger() -> &'static Logger {
    static LOGGER: OnceLock<Logger> = OnceLock::new();
    LOGGER.get_or_init(|| Logger {
        started: Instant::now(),
        entries: Mutex::new(VecDeque::new()),
        file: Mutex::new(None),
    })
}

impl log::Log for Logger {
    fn enabled(&self, meta: &log::Metadata) -> bool {
        // Everything from Fastload; only warnings and errors from libraries.
        if meta.target().starts_with("fastload") {
            meta.level() <= log::Level::Debug
        } else {
            meta.level() <= log::Level::Warn
        }
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let entry = Entry {
            secs: self.started.elapsed().as_secs_f64(),
            level: record.level(),
            target: record.target().trim_start_matches("fastload::").to_owned(),
            // One line per entry, so the Logs tab's rows line up.
            text: record.args().to_string().replace('\n', " | "),
        };
        if let Ok(mut file) = self.file.lock()
            && let Some(file) = file.as_mut()
        {
            let _ = writeln!(file, "{}", entry.line());
        }
        if let Ok(mut entries) = self.entries.lock() {
            if entries.len() >= KEEP {
                entries.pop_front();
            }
            entries.push_back(entry);
        }
    }

    fn flush(&self) {
        if let Ok(mut file) = self.file.lock()
            && let Some(file) = file.as_mut()
        {
            let _ = file.flush();
        }
    }
}

/// Starts collecting log lines, and logs panics before the app goes down.
pub fn init() {
    if log::set_logger(logger()).is_ok() {
        log::set_max_level(log::LevelFilter::Debug);
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("crashed: {info}");
        log::logger().flush();
        default_hook(info);
    }));
    log::info!("Fastload v{} started", env!("CARGO_PKG_VERSION"));
}

/// Where the log file goes: next to the library folder.
pub fn file_path(library_root: &Path) -> PathBuf {
    library_root
        .parent()
        .unwrap_or(library_root)
        .join("fastload.log")
}

/// Starts writing to `path` (replacing what's there, beginning with the
/// lines collected so far), or stops writing with `None`.
pub fn write_to(path: Option<&Path>) -> std::io::Result<()> {
    let logger = logger();
    let file = match path {
        Some(path) => {
            let mut file = File::create(path)?;
            if let Ok(entries) = logger.entries.lock() {
                for entry in entries.iter() {
                    writeln!(file, "{}", entry.line())?;
                }
            }
            Some(file)
        }
        None => None,
    };
    if let Ok(mut slot) = logger.file.lock() {
        *slot = file;
    }
    Ok(())
}

fn clear() {
    if let Ok(mut entries) = logger().entries.lock() {
        entries.clear();
    }
}

fn all_text() -> String {
    logger().entries.lock().map_or_else(
        |_| String::new(),
        |entries| entries.iter().map(|e| e.line() + "\n").collect(),
    )
}

/// The Logs tab's options.
#[derive(Default)]
pub struct LogView {
    show_debug: bool,
    search: String,
}

impl FastloadApp {
    /// The Logs tab: a terminal-style view of the log.
    pub(super) fn logs_page(&mut self, ui: &mut egui::Ui) {
        // New lines can arrive from background threads at any time.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(250));

        let log_file = self.library.as_ref().ok().map(|l| file_path(l.root()));
        ui.horizontal(|ui| {
            ui.heading("Logs");
            ui.add_space(10.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.log_view.search)
                    .hint_text("Filter")
                    .desired_width(180.0),
            );
            ui.checkbox(&mut self.log_view.show_debug, "Debug lines");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Clear").clicked() {
                    clear();
                }
                if ui.button("Copy all").clicked() {
                    ui.ctx().copy_text(all_text());
                }
                if let Some(path) = &log_file
                    && ui
                        .button("Open log file")
                        .on_hover_text(path.display().to_string())
                        .clicked()
                {
                    let path = path.clone();
                    self.open_in_file_manager(&path);
                }
            });
        });
        ui.add_space(6.0);

        let search = self.log_view.search.to_lowercase();
        let show_debug = self.log_view.show_debug;
        egui::Frame::new()
            .fill(Color32::from_rgb(12, 13, 16))
            .stroke(egui::Stroke::new(1.0, style::BORDER))
            .corner_radius(6.0)
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_height(ui.available_height());
                let Ok(entries) = logger().entries.lock() else {
                    return;
                };
                let shown: Vec<&Entry> = entries
                    .iter()
                    .filter(|e| show_debug || e.level <= log::Level::Info)
                    .filter(|e| {
                        search.is_empty()
                            || e.text.to_lowercase().contains(&search)
                            || e.target.contains(&search)
                    })
                    .collect();
                if shown.is_empty() {
                    ui.label(
                        RichText::new("Nothing logged yet.")
                            .monospace()
                            .color(TEXT_WEAK),
                    );
                    return;
                }
                // One read-only text box, so lines can be selected with the
                // mouse (across lines too) and copied with Ctrl+C.
                let job = log_job(ui, &shown);
                drop(entries);
                let mut text = job.text.as_str();
                let mut layouter = |ui: &egui::Ui, _: &dyn egui::TextBuffer, _: f32| {
                    ui.fonts_mut(|f| f.layout_job(job.clone()))
                };
                egui::ScrollArea::both()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut text)
                                .id_salt("log-text")
                                .frame(egui::Frame::NONE)
                                .desired_width(f32::INFINITY)
                                .layouter(&mut layouter),
                        );
                    });
            });
    }
}

/// The shown lines as one coloured block of text.
fn log_job(ui: &egui::Ui, shown: &[&Entry]) -> egui::text::LayoutJob {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let format = |color: Color32| egui::TextFormat::simple(font.clone(), color);
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    for (i, entry) in shown.iter().enumerate() {
        let level_color = match entry.level {
            log::Level::Error => ERR_COLOR,
            log::Level::Warn => WARN_COLOR,
            log::Level::Info => OK_COLOR,
            _ => TEXT_WEAK,
        };
        let text_color = if entry.level <= log::Level::Info {
            style::TEXT
        } else {
            TEXT_WEAK
        };
        if i > 0 {
            job.append(
                "
",
                0.0,
                format(TEXT_WEAK),
            );
        }
        job.append(&format!("{:>9.3}s ", entry.secs), 0.0, format(TEXT_WEAK));
        job.append(&format!("{:<5} ", entry.level), 0.0, format(level_color));
        job.append(&format!("[{}] ", entry.target), 0.0, format(TEXT_WEAK));
        job.append(&entry.text, 0.0, format(text_color));
    }
    job
}
