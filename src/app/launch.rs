//! TF2's launch option for the automatic preload: checking Steam for it,
//! showing it with a Copy button, and "Do it for me", which closes Steam to
//! add it. Shown in the first-run setup and in Settings.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};

use super::style::{self, TEXT_WEAK};
use super::{ERR_COLOR, FastloadApp, OK_COLOR, WARN_COLOR};
use fastload::mods;
use fastload::steam::{self, LaunchState};

/// How long the Copy button says "Copied".
const COPIED_FOR: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct LaunchView {
    /// The last check's result; `None` until a check finishes.
    pub state: Option<LaunchState>,
    checking: Option<mpsc::Receiver<LaunchState>>,
    adding: Option<(mpsc::Receiver<anyhow::Result<steam::Added>>, Instant)>,
    /// Showing the "Steam will close" warning before Do it for me runs.
    confirm: bool,
    copied: Option<Instant>,
    /// What Do it for me reported.
    outcome: Option<Result<String, String>>,
}

impl LaunchView {
    /// Whether TF2's launch options are known to include the option.
    pub fn is_set(&self) -> bool {
        self.state == Some(LaunchState::Set)
    }

    /// Checks Steam's settings on a background thread.
    pub fn check(&mut self, ctx: &egui::Context) {
        if self.checking.is_some() {
            return;
        }
        log::debug!("checking TF2's launch options");
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let state = steam::check(mods::PRELOAD_LAUNCH_OPTION);
            log::debug!("launch options checked in {:.2?}: {state:?}", started.elapsed());
            let _ = tx.send(state);
            ctx.request_repaint();
        });
        self.checking = Some(rx);
    }

    /// Whether a check is running.
    pub fn is_checking(&self) -> bool {
        self.checking.is_some()
    }

    /// Collects finished work. True when a check just finished.
    pub fn poll(&mut self) -> bool {
        let mut checked = false;
        if let Some(rx) = &self.checking
            && let Some(state) = match rx.try_recv() {
                Ok(state) => Some(state),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(LaunchState::Unknown(super::logs::crash_note()))
                }
            }
        {
            checked = true;
            if let LaunchState::Unknown(why) = &state {
                log::warn!("couldn't check TF2's launch options: {why}");
            }
            self.state = Some(state);
            self.checking = None;
        }
        if let Some((rx, started)) = &self.adding
            && let Some(result) = super::answer(rx)
        {
            log::debug!("Do it for me finished in {:.2?}", started.elapsed());
            self.outcome = Some(match result {
                Ok(added) => {
                    self.state = Some(LaunchState::Set);
                    Ok(if added.restarted_steam {
                        "Added. Steam is starting again.".to_owned()
                    } else {
                        "Added. It's used the next time you start TF2.".to_owned()
                    })
                }
                Err(e) => {
                    let text = format!("Couldn't add the launch option: {e:#}");
                    log::error!("{text}");
                    Err(text)
                }
            });
            self.adding = None;
        }
        checked
    }
}

impl FastloadApp {
    /// The launch option card: whether it's set, and if not, the option to
    /// copy, where it goes, and Do it for me.
    pub(super) fn launch_option_ui(&mut self, ui: &mut egui::Ui) {
        if self.launch.state.is_none() && self.launch.checking.is_none() {
            self.launch.check(ui.ctx());
        }
        self.launch.poll();
        let option = mods::PRELOAD_LAUNCH_OPTION;
        let tf2_running = self.tf2_running;
        let view = &mut self.launch;

        if view.checking.is_some() && view.state.is_none() {
            ui.label(RichText::new("Checking Steam…").color(TEXT_WEAK));
            return;
        }
        if view.is_set() {
            ui.label(
                RichText::new(format!("TF2's launch options include {option}"))
                    .color(OK_COLOR)
                    .strong(),
            );
            ui.label(
                RichText::new("TF2 preloads your mods by itself when it starts.")
                    .color(TEXT_WEAK)
                    .small(),
            );
            if let Some(Ok(text)) = &view.outcome {
                ui.label(RichText::new(text).color(TEXT_WEAK).small());
            }
            return;
        }

        ui.label(RichText::new("Add this to TF2's launch options").strong());
        ui.label(
            RichText::new(
                "It makes TF2 preload your mods by itself each time it starts, so you don't \
                 have to do it by hand before joining casual.",
            )
            .color(TEXT_WEAK),
        );
        if let Some(LaunchState::Unknown(why)) = &view.state {
            ui.label(
                RichText::new(format!("{why}, so Fastload can't tell whether it's set."))
                    .color(WARN_COLOR)
                    .small(),
            );
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            egui::Frame::new()
                .fill(style::BG)
                .stroke(egui::Stroke::new(1.0, style::BORDER))
                .corner_radius(4.0)
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.label(RichText::new(option).monospace());
                });
            let copied = view.copied.is_some_and(|t| t.elapsed() < COPIED_FOR);
            if ui.button(if copied { "Copied" } else { "Copy" }).clicked() {
                ui.ctx().copy_text(option.to_owned());
                view.copied = Some(Instant::now());
                ui.ctx().request_repaint_after(COPIED_FOR);
            }
        });
        ui.add_space(4.0);
        for step in [
            "1. In Steam, right-click Team Fortress 2 and pick Properties.",
            "2. On the General tab, find Launch Options.",
            "3. Paste it into the box. Keep what's already there, with a space in between.",
        ] {
            ui.label(RichText::new(step).color(TEXT_WEAK));
        }
        ui.add_space(6.0);

        if let Some((_, started)) = &view.adding {
            ui.horizontal(|ui| {
                ui.spinner();
                let text = if started.elapsed() < Duration::from_secs(1) {
                    "Adding it…"
                } else {
                    "Waiting for Steam to close…"
                };
                ui.label(RichText::new(text).color(TEXT_WEAK));
            });
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        } else if view.confirm {
            ui.label(
                RichText::new(
                    "Steam has to close for this, because it overwrites its settings when it \
                     exits. Fastload closes Steam, adds the launch option, then starts Steam \
                     again. Anything running through Steam closes too.",
                )
                .color(WARN_COLOR),
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let go = ui
                    .add_enabled(!tf2_running, style::primary_button("Close Steam and add it"))
                    .on_disabled_hover_text("Close TF2 first");
                if go.clicked() {
                    view.confirm = false;
                    view.outcome = None;
                    log::info!("adding {option} to TF2's launch options");
                    let backups = fastload::mods::Library::default_dir()
                        .and_then(|dir| dir.parent().map(|p| p.join("steam-backup")));
                    let (tx, rx) = mpsc::channel();
                    let ctx = ui.ctx().clone();
                    std::thread::spawn(move || {
                        let result = match backups {
                            Some(dir) => steam::add_option(option, &dir),
                            None => Err(anyhow::anyhow!("couldn't find Fastload's data folder")),
                        };
                        let _ = tx.send(result);
                        ctx.request_repaint();
                    });
                    view.adding = Some((rx, Instant::now()));
                }
                if ui.add(style::secondary_button("Cancel")).clicked() {
                    view.confirm = false;
                }
            });
        } else {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!tf2_running, style::secondary_button("Do it for me"))
                    .on_hover_text("Closes Steam, adds the launch option, and starts Steam again")
                    .on_disabled_hover_text("Close TF2 first")
                    .clicked()
                {
                    view.confirm = true;
                }
                if ui
                    .add_enabled(view.checking.is_none(), egui::Button::new("Check again"))
                    .on_hover_text(
                        "Steam saves launch options when it closes, so one you just added may \
                         not show up until then",
                    )
                    .clicked()
                {
                    view.outcome = None;
                    view.check(ui.ctx());
                }
            });
        }
        if let Some(Err(text)) = &view.outcome {
            ui.label(RichText::new(text).color(ERR_COLOR).small());
        }
    }
}
