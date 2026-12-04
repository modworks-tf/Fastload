//! Telling the user about new Fastload releases: a pop-up at startup and a
//! "Check for updates" button in Settings.

use std::sync::mpsc;

use eframe::egui::{self, RichText};

use super::style::{self, TEXT_WEAK};
use super::{ERR_COLOR, FastloadApp, OK_COLOR, Status};
use fastload::update::{self, Release};

#[derive(Default)]
pub struct Updates {
    /// A check running in the background, and whether the user asked for it
    /// (rather than it running at startup).
    running: Option<(mpsc::Receiver<anyhow::Result<Option<Release>>>, bool)>,
    /// The last check's result.
    state: State,
    /// The release shown in the pop-up.
    popup: Option<Release>,
}

#[derive(Default)]
enum State {
    #[default]
    NotChecked,
    UpToDate,
    Available(Release),
    Failed(String),
}

impl FastloadApp {
    /// Asks GitHub for a newer release in the background.
    pub(super) fn check_for_updates(&mut self, ctx: &egui::Context, asked: bool) {
        if self.updates.running.is_some() {
            return;
        }
        log::debug!("checking for updates");
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(update::check());
            ctx.request_repaint();
        });
        self.updates.running = Some((rx, asked));
    }

    pub(super) fn poll_updates(&mut self) {
        let Some((rx, asked)) = &self.updates.running else {
            return;
        };
        let asked = *asked;
        let Some(result) = super::answer(rx) else { return };
        self.updates.running = None;
        self.updates.state = match result {
            Ok(Some(release)) => {
                log::info!("Fastload v{} is available", release.version);
                let skipped = self.settings.skipped_version.as_deref() == Some(&release.version);
                // At startup, a version the user skipped stays quiet.
                if !asked && !skipped {
                    self.updates.popup = Some(release.clone());
                }
                State::Available(release)
            }
            Ok(None) => {
                log::debug!("Fastload is up to date");
                State::UpToDate
            }
            Err(e) => {
                // At startup this only goes in the log; it's not worth a
                // message when the user is offline.
                log::warn!("couldn't check for updates: {e:#}");
                State::Failed(format!("{e:#}"))
            }
        };
    }

    /// The "update available" pop-up.
    pub(super) fn update_dialog(&mut self, ctx: &egui::Context) {
        let Some(release) = self.updates.popup.clone() else {
            return;
        };
        let mut download = false;
        let mut skip = false;
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::unique("update-available")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.heading("Update available");
            ui.label(format!(
                "Fastload v{} is out. You have v{}.",
                release.version,
                update::CURRENT
            ));
            if !release.notes.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new("What's new").strong());
                notes(ui, &release.notes, 220.0);
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.add(style::primary_button("Download")).clicked() {
                    download = true;
                }
                if ui.add(style::secondary_button("Later")).clicked() {
                    close = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Skip this version").color(TEXT_WEAK))
                                .frame(false),
                        )
                        .on_hover_text("Don't remind me about this version again")
                        .clicked()
                    {
                        skip = true;
                    }
                });
            });
        });

        if download {
            let page = release.page.clone();
            self.open_release_page(&page);
            close = true;
        }
        if skip {
            log::info!("skipping v{}", release.version);
            self.settings.skipped_version = Some(release.version.clone());
            close = true;
        }
        if close || modal.should_close() {
            self.updates.popup = None;
        }
    }

    /// The Updates section in Settings.
    pub(super) fn updates_settings(&mut self, ui: &mut egui::Ui) {
        style::section(ui, "Updates");
        style::card(false, true).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(format!("You have Fastload v{}.", update::CURRENT));
            ui.horizontal(|ui| {
                style::toggle(ui, &mut self.settings.check_updates);
                ui.label("Check for updates when Fastload starts");
            });
            ui.add_space(4.0);
            let mut open = None;
            ui.horizontal(|ui| {
                let checking = self.updates.running.is_some();
                if ui
                    .add_enabled(!checking, egui::Button::new("Check for updates"))
                    .clicked()
                {
                    self.check_for_updates(ui.ctx(), true);
                }
                if checking {
                    ui.spinner();
                    ui.label(RichText::new("Checking").color(TEXT_WEAK));
                    return;
                }
                match &self.updates.state {
                    State::NotChecked => {}
                    State::UpToDate => {
                        ui.label(RichText::new("You're up to date").color(OK_COLOR));
                    }
                    State::Available(release) => {
                        ui.label(
                            RichText::new(format!("v{} is out", release.version)).color(OK_COLOR),
                        );
                        if ui.button("Download").clicked() {
                            open = Some(release.page.clone());
                        }
                    }
                    State::Failed(why) => {
                        ui.label(
                            RichText::new(format!("Couldn't check: {why}"))
                                .color(ERR_COLOR)
                                .small(),
                        );
                    }
                }
            });
            if let State::Available(release) = &self.updates.state
                && self.updates.running.is_none()
                && !release.notes.is_empty()
            {
                ui.collapsing("What's new", |ui| notes(ui, &release.notes, 180.0));
            }
            if let Some(page) = open {
                self.open_release_page(&page);
            }
        });
    }

    /// Opens a release page in the browser. Only GitHub pages are opened.
    fn open_release_page(&mut self, page: &str) {
        if !page.starts_with("https://github.com/") {
            self.status = Status::error(format!("Not opening an unexpected link: {page}"));
            return;
        }
        let program = if cfg!(windows) {
            "explorer"
        } else {
            "xdg-open"
        };
        if let Err(e) = std::process::Command::new(program).arg(page).spawn() {
            self.status = Status::error(format!("Couldn't open your browser: {e}"));
        }
    }
}

/// Release notes in a scrolling box.
fn notes(ui: &mut egui::Ui, text: &str, max_height: f32) {
    egui::ScrollArea::vertical()
        .max_height(max_height)
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(text).color(TEXT_WEAK)).wrap());
        });
}
