//! The first-run setup: find TF2, check its launch option, then offer to
//! import the mods already in `tf/custom`.

use eframe::egui::{self, RichText};

use super::style::{self, Icon, TEXT_WEAK};
use super::{ERR_COLOR, FastloadApp, OK_COLOR, Page, ScanFor, capitalize};
use fastload::mods;

/// Width of the setup content column.
const COLUMN: f32 = 520.0;
/// Width of two side-by-side buttons (each 140, with spacing between).
const BUTTON_PAIR: f32 = 140.0 * 2.0 + 8.0;

#[derive(Default)]
pub struct Setup {
    step: Step,
    /// What the tf/custom scan found, with each item's "import" switch.
    /// `None` until the import step has scanned.
    found: Option<Vec<(mods::Unmanaged, bool)>>,
    scan_error: Option<String>,
}

#[derive(Default, PartialEq, Eq)]
enum Step {
    #[default]
    Game,
    Launch,
    Import,
}

impl FastloadApp {
    /// Takes the setup's tf/custom scan, if the setup is still showing.
    pub(super) fn finish_setup_scan(&mut self, result: anyhow::Result<Vec<mods::Unmanaged>>) {
        let Some(setup) = &mut self.setup else { return };
        match result {
            Ok(found) => setup.found = Some(found.into_iter().map(|f| (f, true)).collect()),
            Err(e) => {
                setup.scan_error = Some(format!("Couldn't look in tf/custom: {e:#}"));
                setup.found = Some(Vec::new());
            }
        }
    }

    /// Draws the setup screen until the user finishes or skips it.
    pub(super) fn setup_screen(&mut self, ui: &mut egui::Ui) {
        let Some(setup) = &self.setup else { return };
        let step = match setup.step {
            Step::Game => "Step 1 of 3: find Team Fortress 2",
            Step::Launch => "Step 2 of 3: preload your mods automatically",
            Step::Import => "Step 3 of 3: import your mods",
        };

        egui::CentralPanel::default().show(ui, |ui| {
            // Scrolls when the window is too small to show everything.
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.set_max_width(COLUMN);
                        ui.add_space(28.0);
                        ui.add(
                            egui::Image::new(&self.logo).fit_to_exact_size(egui::vec2(72.0, 72.0)),
                        );
                        ui.add_space(10.0);
                        ui.label(RichText::new("Welcome to Fastload").size(26.0).strong());
                        ui.label(
                            RichText::new(step).color(TEXT_WEAK),
                        );
                        ui.add_space(18.0);
                        match self.setup.as_ref().map(|s| &s.step) {
                            Some(Step::Game) => self.setup_game_step(ui),
                            Some(Step::Launch) => self.setup_launch_step(ui),
                            _ => self.setup_import_step(ui),
                        }
                        ui.add_space(20.0);
                    });
                });
        });
    }

    fn setup_game_step(&mut self, ui: &mut egui::Ui) {
        style::card(false, true).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| match self.install.clone() {
                Some(install) => {
                    ui.label(
                        RichText::new("Found Team Fortress 2")
                            .color(OK_COLOR)
                            .strong(),
                    );
                    ui.label(RichText::new(install.tf_dir.display().to_string()).monospace());
                    ui.label(
                        RichText::new(capitalize(&install.source.to_string()))
                            .color(TEXT_WEAK)
                            .small(),
                    );
                    ui.add_space(4.0);
                    if style::icon_button(ui, Icon::Folder, Some("Change folder")).clicked() {
                        self.choose_tf2_folder();
                    }
                }
                None => {
                    ui.label(
                        RichText::new("Couldn't find Team Fortress 2")
                            .color(ERR_COLOR)
                            .strong(),
                    );
                    ui.label(
                        RichText::new(
                            "Pick your Team Fortress 2 folder, or the tf folder inside it.",
                        )
                        .color(TEXT_WEAK),
                    );
                    ui.add_space(4.0);
                    style::centered_row(ui, 260.0, |ui| {
                        if style::icon_button(ui, Icon::Folder, Some("Choose folder")).clicked() {
                            self.choose_tf2_folder();
                        }
                        if ui.button("Search again").clicked() {
                            self.detect_again();
                        }
                    });
                }
            });
        });
        ui.add_space(16.0);
        let found = self.install.is_some();
        if ui
            .add_enabled(found, style::primary_button("Continue"))
            .on_disabled_hover_text("Find TF2 first")
            .clicked()
            && let Some(setup) = &mut self.setup
        {
            setup.step = Step::Launch;
        }
    }

    fn setup_launch_step(&mut self, ui: &mut egui::Ui) {
        style::card(false, true).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                self.launch_option_ui(ui);
            });
        });
        ui.add_space(16.0);
        let label = if self.launch.is_set() {
            "Continue"
        } else {
            "Skip for now"
        };
        style::centered_row(ui, BUTTON_PAIR, |ui| {
            if ui.add(style::secondary_button("Back")).clicked()
                && let Some(setup) = &mut self.setup
            {
                setup.step = Step::Game;
            }
            if ui.add(style::primary_button(label)).clicked()
                && let Some(setup) = &mut self.setup
            {
                setup.step = Step::Import;
            }
        });
    }

    fn setup_import_step(&mut self, ui: &mut egui::Ui) {
        // Scan tf/custom, in the background, the first time this step shows.
        if self.setup.as_ref().is_some_and(|s| s.found.is_none()) {
            if !self.start_scan(ScanFor::Setup)
                && let Some(setup) = &mut self.setup
            {
                setup.found = Some(Vec::new());
            } else {
                ui.vertical_centered(|ui| {
                    ui.add_space(24.0);
                    ui.spinner();
                    ui.label(RichText::new("Looking for mods in tf/custom…").color(TEXT_WEAK));
                });
                return;
            }
        }
        let Some(setup) = &mut self.setup else { return };
        let found = setup.found.get_or_insert_with(Vec::new);

        let mut finish = None;
        if found.is_empty() {
            style::card(false, true).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("Couldn't find any mods").strong());
                    ui.label(
                        RichText::new(
                            "There's nothing in tf/custom that Fastload manages yet. You can \
                             add mods any time by dropping them on the window.",
                        )
                        .color(TEXT_WEAK),
                    );
                    if let Some(error) = &setup.scan_error {
                        ui.label(RichText::new(error).color(ERR_COLOR).small());
                    }
                });
            });
            ui.add_space(16.0);
            if ui.add(style::primary_button("Next")).clicked() {
                finish = Some(Vec::new());
            }
        } else {
            ui.label(
                RichText::new(if found.len() == 1 {
                    "Fastload found 1 mod in tf/custom. Import it to manage it here?".to_owned()
                } else {
                    format!(
                        "Fastload found {} mods in tf/custom. Import them to manage them here?",
                        found.len()
                    )
                })
                .color(style::TEXT),
            );
            ui.add_space(6.0);
            style::card(false, true).show(ui, |ui| {
                ui.set_width(ui.available_width());
                for (item, selected) in found.iter_mut() {
                    ui.horizontal(|ui| {
                        style::toggle(ui, selected);
                        ui.label(RichText::new(&item.name).strong());
                        ui.label(
                            RichText::new(if item.is_vpk { "VPK" } else { "folder" })
                                .color(TEXT_WEAK)
                                .small(),
                        );
                    });
                }
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Importing copies each mod into Fastload. When you apply, the originals \
                     move out of tf/custom into a backup, so nothing loads twice. Settings > \
                     Restore originals puts them back. HUDs and configs stay where they are.",
                )
                .color(TEXT_WEAK)
                .small(),
            );
            ui.add_space(14.0);
            let count = found.iter().filter(|(_, on)| *on).count();
            style::centered_row(ui, BUTTON_PAIR, |ui| {
                let label = match count {
                    0 => "Import".to_owned(),
                    1 => "Import 1 mod".to_owned(),
                    n => format!("Import {n} mods"),
                };
                if ui
                    .add_enabled(count > 0, style::primary_button(&label))
                    .clicked()
                {
                    finish = Some(
                        found
                            .iter()
                            .filter(|(_, on)| *on)
                            .map(|(item, _)| item.path.clone())
                            .collect(),
                    );
                }
                if ui.add(style::secondary_button("Skip")).clicked() {
                    finish = Some(Vec::new());
                }
            });
        }

        if let Some(paths) = finish {
            self.setup = None;
            self.settings.setup_done = true;
            self.page = Page::Mods;
            let ctx = ui.ctx().clone();
            self.import(&ctx, paths);
        }
    }

    /// Shows the setup screen again (from Settings).
    pub(super) fn restart_setup(&mut self) {
        self.setup = Some(Setup::default());
    }
}
