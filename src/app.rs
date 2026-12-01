//! The Fastload window.

mod particle_picker;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use eframe::egui::{self, Color32, RichText};
use serde::{Deserialize, Serialize};

use fastload::mods::{self, BuildPlan, BuildReport, Conflicts, Kind, Library, PreparedMod};
use fastload::check::{self, GameIndex, Severity};
use fastload::tf2::{self, Tf2Install};

const SETTINGS_KEY: &str = "settings";
const OK_COLOR: Color32 = Color32::from_rgb(110, 200, 120);
const ERR_COLOR: Color32 = Color32::from_rgb(230, 100, 90);
const WARN_COLOR: Color32 = Color32::from_rgb(230, 180, 80);
const ACCENT: Color32 = Color32::from_rgb(0x02, 0xA9, 0xFF);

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

impl Status {
    fn ok(text: impl Into<String>) -> Option<Self> {
        Some(Self {
            text: text.into(),
            is_error: false,
        })
    }

    fn error(text: impl Into<String>) -> Option<Self> {
        Some(Self {
            text: text.into(),
            is_error: true,
        })
    }
}

/// Slow work running on a background thread.
enum JobResult {
    Particles(anyhow::Result<mods::ParticlePreview>),
    Imported(Vec<(PathBuf, anyhow::Result<Vec<PreparedMod>>)>),
    /// The build, then the tf/custom originals moved out (if the build worked).
    Built(BuildPlan, anyhow::Result<BuildReport>, anyhow::Result<Vec<String>>),
}

/// A change picked in the mod list, applied after drawing it.
type Action = Box<dyn FnOnce(&mut FastloadApp)>;

struct Job {
    label: String,
    result: mpsc::Receiver<JobResult>,
}

pub struct FastloadApp {
    settings: Settings,
    install: Option<Tf2Install>,
    status: Option<Status>,
    library: Result<Library, String>,
    conflicts: Conflicts,
    material_warnings: Vec<String>,
    particle_view: Option<mods::ParticlePreview>,
    job: Option<Job>,
    /// Paths dropped while a job was running; added when it finishes.
    queued_imports: Vec<PathBuf>,
    /// Mod waiting for a second click on Remove.
    confirm_remove: Option<String>,
    casual_preloader: bool,
    /// Backups of originals moved out of tf/custom, while the restore
    /// dialog is open.
    restore_sets: Option<Vec<mods::BackupSet>>,
    checks: Checks,
    /// Results of a tf/custom scan waiting for the user, with each item's
    /// "add" checkbox.
    scan_results: Option<Vec<(mods::Unmanaged, bool)>>,
}

/// The compatibility checker's state. Checks run on a background thread
/// whenever the mods in the library or the TF2 folder change.
#[derive(Default)]
struct Checks {
    reports: HashMap<String, check::Report>,
    /// TF2's file list, kept for the TF2 folder it was read from.
    game: Option<(PathBuf, Arc<GameIndex>)>,
    running: Option<mpsc::Receiver<CheckResult>>,
    /// What the current reports describe: the TF2 folder and each mod's version.
    checked: String,
    error: Option<String>,
}

struct CheckResult {
    fingerprint: String,
    game: anyhow::Result<(PathBuf, Arc<GameIndex>)>,
    reports: anyhow::Result<HashMap<String, check::Report>>,
}

impl FastloadApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let settings: Settings = cc
            .storage
            .and_then(|s| eframe::get_value(s, SETTINGS_KEY))
            .unwrap_or_default();
        let library = Library::default_dir()
            .ok_or_else(|| "can't find your app data folder".to_owned())
            .and_then(|dir| Library::open(dir).map_err(|e| format!("{e:#}")));
        let mut app = Self {
            material_warnings: Vec::new(),
            settings,
            install: None,
            status: None,
            library,
            conflicts: Conflicts::default(),
            particle_view: None,
            job: None,
            queued_imports: Vec::new(),
            confirm_remove: None,
            restore_sets: None,
            checks: Checks::default(),
            scan_results: None,
            casual_preloader: false,
        };
        app.find_install();
        app.refresh_conflicts();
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
                self.check_custom_folder();
                return;
            }
            // The saved folder moved or was deleted; fall back to detection.
            self.settings.manual_tf_dir = None;
        }
        self.install = tf2::detect();
        self.check_custom_folder();
    }

    fn check_custom_folder(&mut self) {
        self.casual_preloader = self
            .install
            .as_ref()
            .is_some_and(|i| mods::casual_preloader_installed(&i.tf_dir));
    }

    fn detect_again(&mut self) {
        self.settings.manual_tf_dir = None;
        self.find_install();
        self.status = match &self.install {
            Some(install) => Status::ok(format!("TF2 {}.", install.source)),
            None => Status::error("Still couldn't find TF2. Choose its folder by hand."),
        };
    }

    fn choose_tf2_folder(&mut self) {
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
                self.check_custom_folder();
                self.status = Status::ok("TF2 folder saved.");
            }
            Err(reason) => {
                self.status = Status::error(format!("Can't use {}: {reason}.", picked.display()));
            }
        }
    }

    fn refresh_conflicts(&mut self) {
        if let Ok(library) = &self.library {
            match library.conflicts() {
                Ok(conflicts) => self.conflicts = conflicts,
                Err(e) => self.status = Status::error(format!("Couldn't check conflicts: {e:#}")),
            }
        }
    }

    /// Runs a library change, then refreshes what depends on it.
    fn change_library(&mut self, change: impl FnOnce(&mut Library) -> anyhow::Result<()>) {
        let Ok(library) = &mut self.library else {
            return;
        };
        if let Err(e) = change(library) {
            self.status = Status::error(format!("{e:#}"));
        }
        self.refresh_conflicts();
    }

    // ---- Background jobs ---------------------------------------------------

    fn start_job(
        &mut self,
        ctx: &egui::Context,
        label: impl Into<String>,
        work: impl FnOnce() -> JobResult + Send + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
        self.job = Some(Job {
            label: label.into(),
            result: rx,
        });
    }

    fn import(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if self.job.is_some() {
            self.queued_imports.extend(paths);
            return;
        }
        let Ok(library) = &self.library else { return };
        self.particle_view = None;
        let root = library.root().to_path_buf();
        let label = match paths.as_slice() {
            [one] => format!("Adding {}…", display_name(one)),
            many => format!("Adding {} items…", many.len()),
        };
        self.start_job(ctx, label, move || {
            JobResult::Imported(
                paths
                    .into_iter()
                    .map(|p| {
                        let result = mods::prepare_import(&root, &p);
                        (p, result)
                    })
                    .collect(),
            )
        });
    }

    fn build(&mut self, ctx: &egui::Context) {
        let (Ok(library), Some(install)) = (&mut self.library, &self.install) else {
            return;
        };
        self.material_warnings.clear();
        let plan = library.build_plan();
        let tf_dir = install.tf_dir.clone();
        let origins: Vec<String> = library
            .custom_origins()
            .into_iter()
            .filter(|name| !mods::is_left_alone(name))
            .collect();
        let backup_dir = library.backup_dir();
        self.start_job(ctx, "Applying mods to TF2…", move || {
            let result = plan.run(&tf_dir);
            // The mods are in Fastload's VPK now, so their originals would
            // load twice. Move them to the backup folder.
            let moved = match &result {
                Ok(_) => mods::move_originals(&tf_dir, &origins, &backup_dir),
                Err(_) => Ok(Vec::new()),
            };
            JobResult::Built(plan, result, moved)
        });
    }

    fn poll_job(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.job else { return };
        let Ok(result) = job.result.try_recv() else {
            return;
        };
        self.job = None;

        match result {
            JobResult::Particles(result) => match result {
                Ok(view) => self.particle_view = Some(view),
                Err(e) => {
                    self.status = Status::error(format!("Couldn't read particle effects: {e:#}"))
                }
            },
            JobResult::Imported(results) => self.finish_import(results),
            JobResult::Built(plan, result, moved) => self.finish_build(&plan, result, moved),
        }
        self.check_custom_folder();
        if !self.queued_imports.is_empty() {
            let queued = std::mem::take(&mut self.queued_imports);
            self.import(ctx, queued);
        }
    }

    fn finish_import(&mut self, results: Vec<(PathBuf, anyhow::Result<Vec<PreparedMod>>)>) {
        let custom = self.install.as_ref().map(|i| i.tf_dir.join("custom"));
        let mut added = Vec::new();
        let mut skipped_huds = Vec::new();
        let mut errors = Vec::new();
        for (path, result) in results {
            let prepared = match result {
                Ok(prepared) => prepared,
                Err(e) => {
                    errors.push(format!("{}: {e:#}", display_name(&path)));
                    continue;
                }
            };
            // Fastload doesn't manage HUDs: they stay in tf/custom.
            let (huds, others): (Vec<_>, Vec<_>) =
                prepared.into_iter().partition(|p| p.kinds.contains(&Kind::Hud));
            for hud in huds {
                let _ = std::fs::remove_dir_all(&hud.staged);
                skipped_huds.push(hud.name);
            }
            if others.is_empty() {
                continue;
            }
            let Ok(library) = &mut self.library else { continue };
            match library.add(others) {
                Ok(ids) => {
                    // Added straight from tf/custom: remember it, so Apply can
                    // move the original out and it doesn't load twice.
                    let name = display_name(&path);
                    let from_custom = custom.as_deref() == path.parent();
                    if from_custom
                        && !mods::is_left_alone(&name)
                        && let Err(e) = library.set_custom_origin(&ids, &name)
                    {
                        errors.push(format!("{name}: {e:#}"));
                    }
                    added.extend(ids);
                }
                Err(e) => errors.push(format!("{}: {e:#}", display_name(&path))),
            }
        }
        self.refresh_conflicts();

        let mut notes = Vec::new();
        match added.len() {
            0 => {}
            1 => notes.push("Added 1 mod. Apply to TF2 when you're ready.".to_owned()),
            n => notes.push(format!("Added {n} mods. Apply to TF2 when you're ready.")),
        }
        if !skipped_huds.is_empty() {
            notes.push(format!(
                "Skipped {}: Fastload doesn't manage HUDs, so keep {} in tf/custom.",
                skipped_huds.join(", "),
                if skipped_huds.len() == 1 { "it" } else { "them" },
            ));
        }
        self.status = if !errors.is_empty() {
            Status::error(errors.join("\n"))
        } else if notes.is_empty() {
            None
        } else {
            Status::ok(notes.join(" "))
        };
    }

    // ---- Restoring originals moved out of tf/custom ------------------------

    fn open_restore(&mut self) {
        let Ok(library) = &self.library else { return };
        let sets = mods::list_backups(&library.backup_dir());
        if sets.is_empty() {
            self.status = Status::ok("There are no originals to restore.");
        } else {
            self.restore_sets = Some(sets);
        }
    }

    fn restore_dialog(&mut self, ctx: &egui::Context) {
        let Some(sets) = &self.restore_sets else { return };
        let mut chosen = None;
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::unique("restore-originals")).show(ctx, |ui| {
            ui.set_max_width(520.0);
            ui.heading("Restore originals to tf/custom");
            ui.label(
                RichText::new(
                    "Applying moves mods that were added from tf/custom here, so they don't \
                     load twice. Putting them back makes them load from tf/custom again: turn \
                     them off in Fastload and apply, or both copies load.",
                )
                .weak()
                .small(),
            );
            ui.add_space(6.0);
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for (i, set) in sets.iter().enumerate() {
                    ui.group(|ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("Moved {}", time_ago(set.when))).strong());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button("Put back").clicked() {
                                    chosen = Some(i);
                                }
                            });
                        });
                        ui.label(RichText::new(set.items.join(", ")).small());
                    });
                }
            });
            ui.add_space(6.0);
            if ui.button("Close").clicked() {
                close = true;
            }
        });
        if modal.should_close() {
            close = true;
        }

        if let Some(i) = chosen
            && let Some(install) = &self.install
        {
            let set = sets[i].clone();
            self.status = match mods::restore(&set, &install.tf_dir) {
                Ok((restored, kept)) if kept.is_empty() => {
                    Status::ok(format!("Put back in tf/custom: {}.", restored.join(", ")))
                }
                Ok((restored, kept)) => Status::error(format!(
                    "Put back: {}. Left in the backup because tf/custom already has \
                     something with the same name: {}.",
                    if restored.is_empty() { "nothing".to_owned() } else { restored.join(", ") },
                    kept.join(", ")
                )),
                Err(e) => Status::error(format!("Couldn't restore: {e:#}")),
            };
            self.restore_sets = None;
            self.check_custom_folder();
        } else if close {
            self.restore_sets = None;
        }
    }

    fn finish_build(
        &mut self,
        plan: &BuildPlan,
        result: anyhow::Result<BuildReport>,
        moved: anyhow::Result<Vec<String>>,
    ) {
        let report = match result {
            Ok(report) => report,
            Err(e) => {
                self.status = Status::error(format!("Couldn't apply mods: {e:#}"));
                return;
            }
        };
        if let Ok(library) = &mut self.library
            && let Err(e) = library.mark_built(plan)
        {
            self.status = Status::error(format!("{e:#}"));
            return;
        }
        self.status = if report.removed {
            Status::ok("No custom files to apply. Fastload's VPK was removed from TF2.")
        } else {
            self.material_warnings = report.missing_materials;
            Status::ok(format!(
                "Applied {} {} ({} files, {}). Launch TF2 normally to load your mods.",
                report.mods,
                if report.mods == 1 { "mod" } else { "mods" },
                report.files,
                format_bytes(report.bytes),
            ))
        };
        match moved {
            Ok(moved) if !moved.is_empty() => {
                let text = format!(
                    "{} Moved {} out of tf/custom so {} load twice: {}. Restore originals puts \
                     them back.",
                    self.status.as_ref().map_or("", |s| s.text.as_str()),
                    if moved.len() == 1 { "1 original" } else { "the originals" },
                    if moved.len() == 1 { "it doesn't" } else { "they don't" },
                    moved.join(", "),
                );
                self.status = Status::ok(text);
            }
            Ok(_) => {}
            Err(e) => {
                self.status = Status::error(format!(
                    "Applied, but couldn't move the originals out of tf/custom, so they may \
                     load twice: {e:#}"
                ));
            }
        }
    }

    // ---- Compatibility checks ---------------------------------------------

    /// Identifies what a check covers: the TF2 folder and every mod's version.
    fn check_fingerprint(&self) -> Option<String> {
        let (Ok(library), Some(install)) = (&self.library, &self.install) else {
            return None;
        };
        let mut parts: Vec<String> =
            library.mods().iter().map(|m| format!("{}@{}", m.id, m.updated)).collect();
        parts.sort();
        parts.push(install.tf_dir.display().to_string());
        Some(parts.join("|"))
    }

    /// Collects a finished check, and starts one if the mods or the TF2
    /// folder changed since the last.
    fn update_checks(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.checks.running {
            let Ok(result) = rx.try_recv() else { return };
            self.checks.running = None;
            self.checks.error = None;
            match result.game {
                Ok(game) => self.checks.game = Some(game),
                Err(e) => self.checks.error = Some(format!("Couldn't read TF2's files: {e:#}")),
            }
            match result.reports {
                Ok(reports) => self.checks.reports = reports,
                Err(e) => {
                    self.checks.error.get_or_insert(format!("Couldn't check mods: {e:#}"));
                }
            }
            self.checks.checked = result.fingerprint;
        }

        let Some(fingerprint) = self.check_fingerprint() else { return };
        if fingerprint == self.checks.checked {
            return;
        }
        let (Ok(library), Some(install)) = (&self.library, &self.install) else { return };
        let mods: Vec<(String, PathBuf)> =
            library.mods().iter().map(|m| (m.id.clone(), library.mod_dir(&m.id))).collect();
        let tf_dir = install.tf_dir.clone();
        let cached = self.checks.game.clone().filter(|(dir, _)| *dir == tf_dir);

        // Recorded now so the same state isn't checked twice.
        self.checks.checked = fingerprint.clone();
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let game = match cached {
                Some(game) => Ok(game),
                None => GameIndex::load(&tf_dir).map(|index| (tf_dir, Arc::new(index))),
            };
            let reports = match &game {
                Ok((_, index)) => check::check_library(&mods, index),
                Err(e) => Err(anyhow::anyhow!("{e:#}")),
            };
            let _ = tx.send(CheckResult { fingerprint, game, reports });
            ctx.request_repaint();
        });
        self.checks.running = Some(rx);
    }

    // ---- Scanning tf/custom ----------------------------------------------

    fn scan_custom(&mut self) {
        let (Ok(library), Some(install)) = (&self.library, &self.install) else {
            return;
        };
        match mods::scan_custom(&install.tf_dir, library) {
            Ok(found) if found.is_empty() => {
                self.status = Status::ok("No new mods in tf/custom: everything there is already in Fastload.");
            }
            Ok(found) => self.scan_results = Some(found.into_iter().map(|f| (f, true)).collect()),
            Err(e) => self.status = Status::error(format!("Couldn't scan tf/custom: {e:#}")),
        }
    }

    fn scan_dialog(&mut self, ctx: &egui::Context) {
        let Some(results) = &mut self.scan_results else {
            return;
        };
        let mut add = false;
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::unique("scan-results")).show(ctx, |ui| {
            ui.set_max_width(520.0);
            ui.heading(match results.len() {
                1 => "1 mod in tf/custom isn't in Fastload".to_owned(),
                n => format!("{n} mods in tf/custom aren't in Fastload"),
            });
            ui.add_space(6.0);
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for (item, selected) in results.iter_mut() {
                    ui.horizontal(|ui| {
                        ui.checkbox(selected, RichText::new(&item.name).strong());
                        ui.label(RichText::new(if item.is_vpk { "VPK" } else { "folder" }).weak().small());
                    });
                }
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Adding copies each mod into Fastload. When you apply, Fastload moves the \
                     originals out of tf/custom into a backup so they don't load twice. \
                     Restore originals puts them back.",
                )
                .weak()
                .small(),
            );
            ui.add_space(8.0);
            let count = results.iter().filter(|(_, s)| *s).count();
            ui.horizontal(|ui| {
                let label = RichText::new(format!("Add {count} selected")).strong();
                if ui.add_enabled(count > 0, egui::Button::new(label)).clicked() {
                    add = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });
        if modal.should_close() {
            close = true;
        }
        if add {
            let paths: Vec<PathBuf> = results
                .iter()
                .filter(|(_, selected)| *selected)
                .map(|(item, _)| item.path.clone())
                .collect();
            self.scan_results = None;
            self.import(ctx, paths);
        } else if close {
            self.scan_results = None;
        }
    }

    // ---- UI ----------------------------------------------------------------

    fn tf2_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("TF2").strong());
            match self.install.clone() {
                Some(install) => {
                    // Buttons on the right; the path takes what's left and
                    // is shortened with "…" in narrow windows.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if install.source == tf2::Source::Manual
                            && ui
                                .small_button("Detect again")
                                .on_hover_text(
                                    "Forget the folder you chose and search automatically",
                                )
                                .clicked()
                        {
                            self.detect_again();
                        }
                        if ui.small_button("Change…").clicked() {
                            self.choose_tf2_folder();
                        }
                        if ui.small_button("Open").clicked() {
                            self.open_in_file_manager(&install.tf_dir);
                        }
                        let path = install.tf_dir.display().to_string();
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(egui::Label::new(RichText::new(&path).monospace()).truncate())
                                .on_hover_text(format!(
                                    "{path}
{}",
                                    capitalize(&install.source.to_string())
                                ));
                        });
                    });
                }
                None => {
                    ui.label(RichText::new("wasn't found automatically").color(ERR_COLOR));
                    if ui.small_button("Choose folder…").clicked() {
                        self.choose_tf2_folder();
                    }
                    if ui.small_button("Detect again").clicked() {
                        self.detect_again();
                    }
                }
            }
        });
    }

    fn mods_header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Mods");
            ui.add_space(8.0);
            let busy = self.job.is_some();
            if ui
                .add_enabled(!busy, egui::Button::new("Add folder…"))
                .clicked()
                && let Some(dirs) = rfd::FileDialog::new()
                    .set_title("Add mod folders")
                    .pick_folders()
            {
                self.import(ui.ctx(), dirs);
            }
            if ui
                .add_enabled(!busy, egui::Button::new("Add .zip or .vpk…"))
                .clicked()
                && let Some(files) = rfd::FileDialog::new()
                    .set_title("Add mods")
                    .add_filter("Mods", &["zip", "vpk"])
                    .pick_files()
            {
                self.import(ui.ctx(), files);
            }
            ui.label(RichText::new("or drop them on this window").weak());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_scan = !busy && self.install.is_some();
                if ui
                    .add_enabled(can_scan, egui::Button::new("Scan tf/custom"))
                    .on_hover_text("Find mods in TF2's custom folder that aren't in Fastload yet")
                    .on_disabled_hover_text("Find TF2 first")
                    .clicked()
                {
                    self.scan_custom();
                }
                if ui
                    .add_enabled(can_scan, egui::Button::new("Restore originals…"))
                    .on_hover_text("Put mods that Apply moved out of tf/custom back there")
                    .clicked()
                {
                    self.open_restore();
                }
            });
        });
        if let Some(error) = &self.checks.error {
            ui.label(RichText::new(error).color(ERR_COLOR).small());
        }
    }

    fn mod_list(&mut self, ui: &mut egui::Ui) {
        let Ok(library) = &self.library else { return };
        let mods: Vec<mods::Mod> = library.mods().to_vec();
        if mods.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("No mods yet").size(16.0));
                ui.label(RichText::new("Add a mod folder, .zip or .vpk to get started.").weak());
            });
            return;
        }

        if mods
            .iter()
            .any(|m| m.enabled && m.kinds.contains(&Kind::Particles))
            && ui
                .add_enabled(
                    self.install.is_some(),
                    egui::Button::new("Choose particle effects"),
                )
                .clicked()
        {
            self.inspect_particles(ui.ctx());
        }
        ui.weak("Higher in the list wins when mods change the same file or particle effect.");
        ui.add_space(4.0);
        let names = |id: &str| {
            mods.iter()
                .find(|m| m.id == id)
                .map_or_else(|| id.to_owned(), |m| m.name.clone())
        };

        let mut action: Option<Action> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let count = mods.len();
                for (index, m) in mods.iter().enumerate() {
                    let row = egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            // Drag the grip to move the mod; the payload is its id.
                            let grip_id = egui::Id::unique(("mod-drag", m.id.as_str()));
                            ui.dnd_drag_source(grip_id, m.id.clone(), drag_grip)
                                .response
                                .on_hover_cursor(egui::CursorIcon::Grab)
                                .on_hover_text("Drag to change the order");
                            let mut enabled = m.enabled;
                            if ui
                                .checkbox(&mut enabled, "")
                                .on_hover_text("Turn on or off")
                                .changed()
                            {
                                let id = m.id.clone();
                                action = Some(Box::new(move |app: &mut Self| {
                                    app.change_library(|l| l.set_enabled(&id, enabled));
                                }));
                            }
                            ui.vertical(|ui| {
                                let name = RichText::new(&m.name).strong();
                                ui.label(if m.enabled { name } else { name.weak() });
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    for kind in &m.kinds {
                                        kind_tag(ui, *kind);
                                    }
                                    ui.label(
                                        RichText::new(format!(
                                            "{} {} · {}",
                                            m.files,
                                            if m.files == 1 { "file" } else { "files" },
                                            format_bytes(m.bytes)
                                        ))
                                        .weak()
                                        .small(),
                                    );
                                });
                                if let Some(c) = self.conflicts.get(&m.id) {
                                    for (other, n) in &c.overridden_by {
                                        ui.label(
                                            RichText::new(format!(
                                                "{n} {} replaced by {}",
                                                plural(*n),
                                                names(other)
                                            ))
                                            .color(WARN_COLOR)
                                            .small(),
                                        );
                                    }
                                    for (other, n) in &c.overrides {
                                        ui.label(
                                            RichText::new(format!(
                                                "Replaces {n} {} from {}",
                                                plural(*n),
                                                names(other)
                                            ))
                                            .color(ACCENT)
                                            .small(),
                                        );
                                    }
                                }
                                issues_view(
                                    ui,
                                    &m.id,
                                    self.checks.reports.get(&m.id),
                                    self.checks.running.is_some(),
                                );
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let confirming = self.confirm_remove.as_deref() == Some(&m.id);
                                    let remove = if confirming {
                                        egui::Button::new(
                                            RichText::new("Really remove?").color(ERR_COLOR),
                                        )
                                    } else {
                                        egui::Button::new("Remove")
                                    };
                                    if ui
                                        .add(remove)
                                        .on_hover_text("Delete this mod from Fastload")
                                        .clicked()
                                    {
                                        let id = m.id.clone();
                                        action = Some(Box::new(move |app: &mut Self| {
                                            if app.confirm_remove.as_deref() == Some(&id) {
                                                app.confirm_remove = None;
                                                app.change_library(|l| l.remove(&id));
                                            } else {
                                                app.confirm_remove = Some(id);
                                            }
                                        }));
                                    }
                                    for (up, target, enabled, hint) in [
                                        (false, index + 1, index + 1 < count, "Lower priority"),
                                        (
                                            true,
                                            index.saturating_sub(1),
                                            index > 0,
                                            "Higher priority",
                                        ),
                                    ] {
                                        if arrow_button(ui, up, enabled)
                                            .on_hover_text(hint)
                                            .clicked()
                                        {
                                            let id = m.id.clone();
                                            action = Some(Box::new(move |app: &mut Self| {
                                                app.change_library(|l| l.move_to(&id, target));
                                            }));
                                        }
                                    }
                                },
                            );
                        });
                    });

                    // Dropping a mod on this row puts it above or below it,
                    // depending on which half the pointer is over.
                    let rect = row.response.rect;
                    let pointer_y = ui.ctx().pointer_interact_pos().map_or(rect.center().y, |p| p.y);
                    let above = pointer_y < rect.center().y;
                    if row.response.dnd_hover_payload::<String>().is_some() {
                        let y = if above { rect.top() - 2.0 } else { rect.bottom() + 2.0 };
                        ui.painter().hline(rect.x_range(), y, egui::Stroke::new(2.0, ACCENT));
                    }
                    if let Some(dragged) = row.response.dnd_release_payload::<String>() {
                        let from = mods.iter().position(|other| other.id == *dragged);
                        let mut to = if above { index } else { index + 1 };
                        if let Some(from) = from {
                            if from < to {
                                to -= 1;
                            }
                            if from != to {
                                let id = (*dragged).clone();
                                action = Some(Box::new(move |app: &mut Self| {
                                    app.change_library(|l| l.move_to(&id, to));
                                }));
                            }
                        }
                    }
                }
            });

        if let Some(action) = action {
            // Any click other than a confirmation cancels a pending remove.
            let pending = self.confirm_remove.clone();
            action(self);
            if self.confirm_remove == pending && pending.is_some() {
                self.confirm_remove = None;
            }
        }
    }

    fn apply_bar(&mut self, ui: &mut egui::Ui) {
        let Ok(library) = &self.library else { return };
        let needs_build = library.needs_build();
        let on = library.mods().iter().filter(|m| m.enabled).count();
        if !self.material_warnings.is_empty() {
            ui.collapsing(format!("{} unresolved particle material references", self.material_warnings.len()), |ui| {
                egui::ScrollArea::vertical().max_height(90.0).show(ui, |ui| {
                    for warning in &self.material_warnings { ui.label(warning); }
                });
            });
        }

        ui.horizontal(|ui| {
            if let Some(job) = &self.job {
                ui.spinner();
                ui.label(&job.label);
                return;
            }
            let can_apply = self.install.is_some();
            let label = RichText::new("Apply to TF2").strong();
            let button = egui::Button::new(if needs_build {
                label.color(Color32::BLACK)
            } else {
                label
            })
            .fill(if needs_build {
                ACCENT
            } else {
                ui.visuals().widgets.inactive.bg_fill
            });
            let response = ui
                .add_enabled(can_apply, button)
                .on_hover_text("Build the mods that are on into one VPK in tf/custom");
            if response.clicked() {
                self.build(ui.ctx());
            }
            if self.install.is_none() {
                ui.label(RichText::new("Find TF2 first").weak());
            } else if needs_build {
                ui.label(
                    RichText::new("You have changes that aren't in TF2 yet").color(WARN_COLOR),
                );
            } else {
                ui.label(RichText::new(format!("TF2 is up to date ({on} on)")).color(OK_COLOR));
            }
        });
        if self.casual_preloader {
            ui.label(
                RichText::new(
                    "Casual Preloader's VPK is also in tf/custom. Its mods load too; \
                     Fastload's take priority where both change the same file.",
                )
                .color(WARN_COLOR)
                .small(),
            );
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        self.import(ctx, dropped);
    }

    fn paint_drop_hint(&self, ctx: &egui::Context) {
        if ctx.input(|i| i.raw.hovered_files.is_empty()) {
            return;
        }
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("drop"),
        ));
        let rect = ctx.content_rect();
        painter.rect_filled(rect, 0.0, Color32::from_black_alpha(190));
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Drop to add mods",
            egui::FontId::proportional(24.0),
            Color32::WHITE,
        );
    }

    fn open_in_file_manager(&mut self, path: &Path) {
        let program = if cfg!(windows) {
            "explorer"
        } else {
            "xdg-open"
        };
        if let Err(e) = std::process::Command::new(program).arg(path).spawn() {
            self.status = Status::error(format!("Couldn't open the folder: {e}"));
        }
    }
}

impl eframe::App for FastloadApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_job(&ctx);
        self.update_checks(&ctx);
        self.handle_dropped_files(&ctx);

        // The name and version are in the window's title bar.
        egui::Panel::top("header").show(ui, |ui| {
            ui.add_space(6.0);
            ui.add_enabled_ui(self.job.is_none(), |ui| self.tf2_bar(ui));
            ui.add_space(6.0);
        });

        egui::Panel::bottom("apply").show(ui, |ui| {
            ui.add_space(6.0);
            if let Some(status) = &self.status {
                let color = if status.is_error { ERR_COLOR } else { OK_COLOR };
                ui.label(RichText::new(&status.text).color(color));
                ui.add_space(4.0);
            }
            self.apply_bar(ui);
            ui.add_space(6.0);
        });

        egui::CentralPanel::default().show(ui, |ui| match &self.library {
            Ok(_) => {
                self.mods_header(ui);
                ui.add_space(4.0);
                ui.add_enabled_ui(self.job.is_none(), |ui| self.mod_list(ui));
            }
            Err(e) => {
                ui.heading("Mods");
                ui.label(
                    RichText::new(format!("Couldn't open the mod library: {e}")).color(ERR_COLOR),
                );
            }
        });

        self.particle_picker(&ctx);
        self.restore_dialog(&ctx);
        self.scan_dialog(&ctx);
        self.paint_drop_hint(&ctx);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, SETTINGS_KEY, &self.settings);
    }
}

/// A small button with a triangle pointing up or down. Drawn rather than
/// typed, since egui's built-in fonts have no arrow characters.
fn arrow_button(ui: &mut egui::Ui, up: bool, enabled: bool) -> egui::Response {
    let response = ui.add_enabled(
        enabled,
        egui::Button::new("").min_size(egui::vec2(24.0, 20.0)),
    );
    let color = ui.style().interact(&response).fg_stroke.color;
    let c = response.rect.center();
    let (w, h) = (5.0, 3.5);
    let points = if up {
        vec![
            egui::pos2(c.x - w, c.y + h),
            egui::pos2(c.x + w, c.y + h),
            egui::pos2(c.x, c.y - h),
        ]
    } else {
        vec![
            egui::pos2(c.x - w, c.y - h),
            egui::pos2(c.x + w, c.y - h),
            egui::pos2(c.x, c.y + h),
        ]
    };
    ui.painter().add(egui::Shape::convex_polygon(
        points,
        color,
        egui::Stroke::NONE,
    ));
    response
}

/// A mod's compatibility report: a one-line summary that opens to the details.
fn issues_view(ui: &mut egui::Ui, id: &str, report: Option<&check::Report>, checking: bool) {
    let Some(report) = report else {
        if checking {
            ui.label(RichText::new("Checking…").weak().small());
        }
        return;
    };
    if report.is_clean() {
        return;
    }

    let counts = [
        (Severity::Problem, "problem", "problems"),
        (Severity::Warning, "warning", "warnings"),
        (Severity::Note, "note", "notes"),
    ];
    let summary = counts
        .iter()
        .filter_map(|(severity, one, many)| match report.count(*severity) {
            0 => None,
            1 => Some(format!("1 {one}")),
            n => Some(format!("{n} {many}")),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let worst = report.issues.first().map_or(Severity::Note, |i| i.severity);
    let text = RichText::new(summary).small();
    let text = match worst {
        Severity::Problem => text.color(ERR_COLOR),
        Severity::Warning => text.color(WARN_COLOR),
        Severity::Note => text.weak(),
    };

    egui::CollapsingHeader::new(text).id_salt(("issues", id)).show(ui, |ui| {
        const SHOWN: usize = 8;
        for issue in &report.issues {
            let title = RichText::new(&issue.title).strong();
            ui.label(match issue.severity {
                Severity::Problem => title.color(ERR_COLOR),
                Severity::Warning => title.color(WARN_COLOR),
                Severity::Note => title,
            });
            ui.label(RichText::new(issue.explanation).weak().small());
            for file in issue.files.iter().take(SHOWN) {
                ui.label(RichText::new(file).monospace().small());
            }
            if issue.files.len() > SHOWN {
                let more = format!("…and {} more", issue.files.len() - SHOWN);
                ui.label(RichText::new(more).weak().small());
            }
            ui.add_space(6.0);
        }
    });
}

/// A small coloured tag naming what a mod changes.
fn kind_tag(ui: &mut egui::Ui, kind: Kind) {
    let color = match kind {
        Kind::Hud => Color32::from_rgb(0x2E, 0xC4, 0xD6),
        Kind::Particles => Color32::from_rgb(0xF0, 0x8A, 0x3C),
        Kind::Animations => Color32::from_rgb(0x9B, 0x7B, 0xE0),
        Kind::Players | Kind::Weapons | Kind::Cosmetics | Kind::Models => {
            Color32::from_rgb(0x4F, 0x9D, 0xF2)
        }
        Kind::Skybox | Kind::Crosshairs | Kind::Textures => Color32::from_rgb(0x5C, 0xC2, 0x7A),
        Kind::Sounds | Kind::VoiceLines | Kind::Hitsounds => Color32::from_rgb(0xE5, 0x6B, 0xA0),
        Kind::Scripts | Kind::Config | Kind::Other => Color32::from_gray(150),
    };
    egui::Frame::new()
        .fill(color.gamma_multiply(0.18))
        .stroke(egui::Stroke::new(1.0, color.gamma_multiply(0.6)))
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(kind.to_string()).color(color).small());
        })
        .response
        .on_hover_text(kind.description());
}

/// "just now", "5 minutes ago", "3 days ago".
fn time_ago(unix: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let secs = now.saturating_sub(unix);
    let (n, unit) = match secs {
        0..60 => return "just now".to_owned(),
        60..3600 => (secs / 60, "minute"),
        3600..86400 => (secs / 3600, "hour"),
        _ => (secs / 86400, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

/// The six-dot handle at the start of each mod row.
fn drag_grip(ui: &mut egui::Ui) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(12.0, 22.0), egui::Sense::hover());
    let color = if response.hovered() {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    for row in 0..3 {
        for col in 0..2 {
            let center = rect.center() + egui::vec2(col as f32 * 5.0 - 2.5, row as f32 * 5.0 - 5.0);
            ui.painter().circle_filled(center, 1.5, color);
        }
    }
}

fn display_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "file" } else { "files" }
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}
