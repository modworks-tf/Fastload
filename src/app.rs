//! The Fastload window.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32, RichText};
use serde::{Deserialize, Serialize};

use fastload::tf2::{self, Tf2Install};

const SETTINGS_KEY: &str = "settings";
const OK_COLOR: Color32 = Color32::from_rgb(110, 200, 120);
const ERR_COLOR: Color32 = Color32::from_rgb(230, 100, 90);

/// What Fastload remembers between runs. eframe stores this in the user's
/// app-data folder, so nothing is written next to the exe.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    /// A `tf/` folder the user picked by hand. Used before auto-detection.
    manual_tf_dir: Option<PathBuf>,
}

struct Status {
    text: String,
    is_error: bool,
}

pub struct FastloadApp {
    settings: Settings,
    install: Option<Tf2Install>,
    status: Option<Status>,
}

impl FastloadApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let settings: Settings = cc
            .storage
            .and_then(|s| eframe::get_value(s, SETTINGS_KEY))
            .unwrap_or_default();
        let mut app = Self {
            settings,
            install: None,
            status: None,
        };
        app.find_install();
        app
    }

    /// Uses the saved manual folder if it's still valid, otherwise detects.
    fn find_install(&mut self) {
        if let Some(dir) = &self.settings.manual_tf_dir {
            if tf2::validate(dir).is_ok() {
                self.install = Some(Tf2Install {
                    tf_dir: dir.clone(),
                    source: tf2::Source::Manual,
                });
                return;
            }
            // The saved folder moved or was deleted; fall back to detection.
            self.settings.manual_tf_dir = None;
        }
        self.install = tf2::detect();
    }

    fn detect_again(&mut self) {
        self.settings.manual_tf_dir = None;
        self.find_install();
        self.status = Some(match &self.install {
            Some(install) => Status {
                text: format!("TF2 {}.", install.source),
                is_error: false,
            },
            None => Status {
                text: "Still couldn't find TF2. Choose its folder by hand.".into(),
                is_error: true,
            },
        });
    }

    fn choose_folder(&mut self) {
        let mut dialog = rfd::FileDialog::new().set_title("Choose your Team Fortress 2 folder");
        if let Some(install) = &self.install {
            dialog = dialog.set_directory(&install.tf_dir);
        }
        let Some(picked) = dialog.pick_folder() else {
            return;
        };

        match tf2::resolve_user_choice(&picked) {
            Ok(tf_dir) => {
                self.settings.manual_tf_dir = Some(tf_dir.clone());
                self.install = Some(Tf2Install {
                    tf_dir,
                    source: tf2::Source::Manual,
                });
                self.status = Some(Status {
                    text: "TF2 folder saved.".into(),
                    is_error: false,
                });
            }
            Err(reason) => {
                self.status = Some(Status {
                    text: format!("Can't use {}: {reason}.", picked.display()),
                    is_error: true,
                });
            }
        }
    }

    fn tf2_section(&mut self, ui: &mut egui::Ui) {
        ui.heading("Team Fortress 2");
        ui.add_space(4.0);

        match self.install.clone() {
            Some(install) => {
                ui.label(RichText::new("TF2 found").color(OK_COLOR).strong());
                ui.label(RichText::new(install.tf_dir.display().to_string()).monospace());
                ui.label(RichText::new(capitalize(&install.source.to_string())).weak());
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Open folder").clicked() {
                        self.open_in_file_manager(&install.tf_dir);
                    }
                    if ui.button("Choose another folder…").clicked() {
                        self.choose_folder();
                    }
                    if install.source == tf2::Source::Manual
                        && ui
                            .button("Detect again")
                            .on_hover_text("Forget the folder you chose and search automatically")
                            .clicked()
                    {
                        self.detect_again();
                    }
                });
            }
            None => {
                ui.label(
                    RichText::new("TF2 wasn't found automatically")
                        .color(ERR_COLOR)
                        .strong(),
                );
                ui.label("Pick your Team Fortress 2 folder (or the tf folder inside it).");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Choose folder…").clicked() {
                        self.choose_folder();
                    }
                    if ui.button("Detect again").clicked() {
                        self.detect_again();
                    }
                });
            }
        }
    }

    fn open_in_file_manager(&mut self, path: &Path) {
        let program = if cfg!(windows) {
            "explorer"
        } else {
            "xdg-open"
        };
        if let Err(e) = std::process::Command::new(program).arg(path).spawn() {
            self.status = Some(Status {
                text: format!("Couldn't open the folder: {e}"),
                is_error: true,
            });
        }
    }
}

impl eframe::App for FastloadApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("header").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Fastload").size(22.0).strong());
                ui.label(RichText::new(concat!("v", env!("CARGO_PKG_VERSION"))).weak());
            });
            ui.add_space(6.0);
        });

        if let Some(status) = &self.status {
            let color = if status.is_error { ERR_COLOR } else { OK_COLOR };
            let text = RichText::new(status.text.clone()).color(color);
            egui::Panel::bottom("status").show(ui, |ui| {
                ui.add_space(4.0);
                ui.label(text);
                ui.add_space(4.0);
            });
        }

        egui::CentralPanel::default().show(ui, |ui| {
            self.tf2_section(ui);
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(8.0);
            ui.heading("Mods");
            ui.label(RichText::new("Mod management is coming next.").weak());
        });
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, SETTINGS_KEY, &self.settings);
    }
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}
