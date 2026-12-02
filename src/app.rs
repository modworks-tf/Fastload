//! The Fastload window.

mod launch;
mod logs;
mod particle_picker;
mod setup;
mod style;
mod updates;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use eframe::egui::{self, Color32, RichText};
use serde::{Deserialize, Serialize};

use fastload::mods::{self, BuildPlan, BuildReport, Conflicts, Kind, Library, PreparedMod};
use fastload::check::{self, GameIndex, Severity};
use fastload::logo;
use fastload::tf2::{self, Tf2Install};

const SETTINGS_KEY: &str = "settings";
const OK_COLOR: Color32 = Color32::from_rgb(110, 200, 120);
const ERR_COLOR: Color32 = Color32::from_rgb(230, 100, 90);
const WARN_COLOR: Color32 = Color32::from_rgb(230, 180, 80);
const ACCENT: Color32 = Color32::from_rgb(0x02, 0xA9, 0xFF);

/// What Fastload remembers between runs. eframe stores this in the user's
/// app-data folder, so nothing is written next to the exe.
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    /// A `tf/` folder the user picked by hand. Used before auto-detection.
    manual_tf_dir: Option<PathBuf>,
    /// Whether the first-run setup has been completed or skipped.
    setup_done: bool,
    /// Shows the Logs tab and writes fastload.log.
    developer_mode: bool,
    /// Whether to look for a new release when Fastload starts.
    check_updates: bool,
    /// A release the user chose not to be reminded about.
    skipped_version: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            manual_tf_dir: None,
            setup_done: false,
            developer_mode: false,
            check_updates: true,
            skipped_version: None,
        }
    }
}

/// Narrows the mod list to mods that need attention.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    Overlaps,
    Problems,
}

/// The pages in the sidebar.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Mods,
    Particles,
    Settings,
    Logs,
}

struct Status {
    text: String,
    is_error: bool,
}

impl Status {
    fn ok(text: impl Into<String>) -> Option<Self> {
        let text = text.into();
        log::info!("{text}");
        Some(Self {
            text,
            is_error: false,
        })
    }

    fn error(text: impl Into<String>) -> Option<Self> {
        let text = text.into();
        log::error!("{text}");
        Some(Self {
            text,
            is_error: true,
        })
    }
}

/// Slow work running on a background thread.
enum JobResult {
    Imported(Vec<(PathBuf, anyhow::Result<Vec<PreparedMod>>)>),
    /// The build, then the tf/custom originals moved out (if the build worked).
    Built(BuildPlan, anyhow::Result<BuildReport>, anyhow::Result<Vec<String>>),
}

/// A change picked in the mod list, applied after drawing it.
type Action = Box<dyn FnOnce(&mut FastloadApp)>;

struct Job {
    label: String,
    result: mpsc::Receiver<JobResult>,
    started: std::time::Instant,
}

/// The Particles tab reading effects in the background. Kept apart from
/// `Job` so it doesn't block or show on the Apply button.
struct ParticleJob {
    result: mpsc::Receiver<anyhow::Result<mods::ParticlePreview>>,
    started: std::time::Instant,
}

pub struct FastloadApp {
    settings: Settings,
    install: Option<Tf2Install>,
    status: Option<Status>,
    library: Result<Library, String>,
    conflicts: Conflicts,
    material_warnings: Vec<String>,
    particle_view: Option<mods::ParticlePreview>,
    particle_job: Option<ParticleJob>,
    job: Option<Job>,
    /// Paths dropped while a job was running; added when it finishes.
    queued_imports: Vec<PathBuf>,
    /// Mod waiting for a second click on Remove, and when the first click was.
    /// It goes back to "Remove" after a few seconds.
    confirm_remove: Option<(String, std::time::Instant)>,
    /// A fix in a mod's right-click menu waiting for a second click: the
    /// mod, the fix's label, and when the first click was.
    confirm_fix: Option<(String, String, std::time::Instant)>,
    /// Mod being renamed, with the name typed so far.
    renaming: Option<(String, String)>,
    /// Focus the rename box on the next frame.
    focus_rename: bool,
    /// Whether TF2 is running (Apply can't replace files it has open).
    tf2_running: bool,
    tf2_checked: Option<std::time::Instant>,
    casual_preloader: bool,
    /// Backups of originals moved out of tf/custom, while the restore
    /// dialog is open.
    restore_sets: Option<Vec<mods::BackupSet>>,
    checks: Checks,
    /// Results of a tf/custom scan waiting for the user, with each item's
    /// "add" checkbox.
    scan_results: Option<Vec<(mods::Unmanaged, bool)>>,
    page: Page,
    /// Filters the mod list by name or label.
    search: String,
    /// The Particles tab's view and search box.
    particle_mode: particle_picker::ParticleMode,
    particle_search: String,
    log_view: logs::LogView,
    updates: updates::Updates,
    filter: Option<Filter>,
    logo: egui::TextureHandle,
    /// The first-run setup, while it's showing.
    setup: Option<setup::Setup>,
    /// TF2's launch option for the automatic preload.
    launch: launch::LaunchView,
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

/// Starts collecting log lines for developer mode's Logs tab.
pub fn init_logging() {
    logs::init();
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
        style::apply(&cc.egui_ctx);
        let logo = cc.egui_ctx.load_texture(
            "logo",
            egui::ColorImage::from_rgba_unmultiplied([128, 128], &logo::rasterize(128)),
            egui::TextureOptions::LINEAR,
        );
        let setup = (!settings.setup_done).then(setup::Setup::default);
        let mut app = Self {
            page: Page::Mods,
            search: String::new(),
            particle_mode: Default::default(),
            particle_search: String::new(),
            log_view: Default::default(),
            updates: Default::default(),
            filter: None,
            logo,
            setup,
            material_warnings: Vec::new(),
            settings,
            install: None,
            status: None,
            library,
            conflicts: Conflicts::default(),
            particle_view: None,
            particle_job: None,
            job: None,
            queued_imports: Vec::new(),
            confirm_remove: None,
            confirm_fix: None,
            launch: Default::default(),
            renaming: None,
            focus_rename: false,
            tf2_running: false,
            tf2_checked: None,
            restore_sets: None,
            checks: Checks::default(),
            scan_results: None,
            casual_preloader: false,
        };
        if app.settings.developer_mode {
            app.set_log_file(true);
        }
        match &app.library {
            Ok(library) => log::info!(
                "library at {} with {} mods",
                library.root().display(),
                library.mods().len()
            ),
            Err(e) => log::error!("couldn't open the library: {e}"),
        }
        app.find_install();
        match &app.install {
            Some(install) => log::info!("TF2 {}: {}", install.source, install.tf_dir.display()),
            None => log::warn!("TF2 not found"),
        }
        app.refresh_conflicts();
        if app.settings.check_updates {
            app.check_for_updates(&cc.egui_ctx, false);
        }
        app
    }

    /// Starts or stops writing fastload.log.
    fn set_log_file(&mut self, on: bool) {
        let path = match (&self.library, on) {
            (Ok(library), true) => Some(logs::file_path(library.root())),
            _ => None,
        };
        match logs::write_to(path.as_deref()) {
            Ok(()) if on => log::info!("developer mode on"),
            Ok(()) => {}
            Err(e) => self.status = Status::error(format!("Couldn't write the log file: {e}")),
        }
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
        let label = label.into();
        log::debug!("started: {label}");
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
        self.job = Some(Job {
            label,
            result: rx,
            started: std::time::Instant::now(),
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
        for path in &paths {
            log::info!("adding {}", path.display());
        }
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
        log::info!(
            "applying {} mods that are on to {}",
            library.mods().iter().filter(|m| m.enabled).count(),
            tf_dir.display()
        );
        if !origins.is_empty() {
            log::debug!("originals to move out of tf/custom: {}", origins.join(", "));
        }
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
        log::debug!("finished in {:.2?}: {}", job.started.elapsed(), job.label);
        self.job = None;

        match result {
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
                Ok(prepared) => {
                    for p in &prepared {
                        log::debug!("{}: {} ({:?})", display_name(&path), p.name, p.kinds);
                    }
                    prepared
                }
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
            1 => notes.push("Added 1 mod. Apply when you're ready.".to_owned()),
            n => notes.push(format!("Added {n} mods. Apply when you're ready.")),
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
            let mut msg = format!(
                "Applied {} {} ({} files, {}).",
                report.mods,
                if report.mods == 1 { "mod" } else { "mods" },
                report.files,
                format_bytes(report.bytes),
            );
            if report.gameinfo_patched {
                msg.push_str(" gameinfo.txt patched for casual.");
            }
            if report.precached_models > 0 {
                msg.push_str(&format!(
                    " {} models chained for casual.",
                    report.precached_models
                ));
            }
            if report.vgui_materials > 0 {
                msg.push_str(&format!(
                    " {} materials on the menu preload.",
                    report.vgui_materials
                ));
            }
            if !self.launch.is_set() {
                msg.push_str(&format!(
                    " Add Steam launch option {} so TF2 preloads offline automatically, then join casual.",
                    mods::PRELOAD_LAUNCH_OPTION
                ));
            }
            Status::ok(msg)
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
            let issues: usize = self.checks.reports.values().filter(|r| !r.is_clean()).count();
            log::debug!(
                "compatibility check done: {} mods, {issues} with issues",
                self.checks.reports.len()
            );
            if let Some(error) = &self.checks.error {
                log::error!("{error}");
            }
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
        log::debug!("checking {} mods against TF2's files", mods.len());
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
                        if ui.small_button("Change").clicked() {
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
                    if ui.small_button("Choose folder").clicked() {
                        self.choose_tf2_folder();
                    }
                    if ui.small_button("Detect again").clicked() {
                        self.detect_again();
                    }
                }
            }
        });
    }

    fn mods_toolbar(&mut self, ui: &mut egui::Ui) {
        let busy = self.job.is_some();
        ui.horizontal(|ui| {
            ui.heading("Mods");
            ui.add_space(10.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("Search mods or labels")
                    .desired_width(230.0),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    if ui
                        .button(RichText::new("Add mods").strong())
                        .on_hover_text(
                            "Pick one or more .zip, .rar, .7z or .vpk files. To add a mod \
                             folder, drop it on this window.",
                        )
                        .clicked()
                        && let Some(files) = rfd::FileDialog::new()
                            .set_title("Add mods")
                            .add_filter("Mods (.zip, .rar, .7z, .vpk)", mods::IMPORT_EXTENSIONS)
                            .add_filter("All files", &["*"])
                            .pick_files()
                    {
                        self.import(ui.ctx(), files);
                    }
                    if ui
                        .add_enabled(self.install.is_some(), egui::Button::new("Scan tf/custom"))
                        .on_hover_text("Find mods in TF2's custom folder that aren't in Fastload yet")
                        .on_disabled_hover_text("Find TF2 first")
                        .clicked()
                    {
                        self.scan_custom();
                    }
                });
            });
        });
        if let Some(error) = &self.checks.error {
            ui.label(RichText::new(error).color(ERR_COLOR).small());
        }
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

    fn mod_list(&mut self, ui: &mut egui::Ui) {
        let Ok(library) = &self.library else { return };
        let mods: Vec<mods::Mod> = library.mods().to_vec();
        if mods.is_empty() {
            ui.add_space(48.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("No mods yet").size(19.0).strong());
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Drop a mod folder, .zip, .rar, .7z or .vpk on this window, or use Add mods.")
                        .color(style::TEXT_WEAK),
                );
            });
            return;
        }


        const CONFIRM_FOR: std::time::Duration = std::time::Duration::from_secs(3);
        if let Some((_, since)) = &self.confirm_remove {
            match CONFIRM_FOR.checked_sub(since.elapsed()) {
                Some(left) => ui.ctx().request_repaint_after(left),
                None => self.confirm_remove = None,
            }
        }

        let query = self.search.trim().to_lowercase();
        let visible: Vec<usize> = (0..mods.len())
            .filter(|&i| matches_search(&mods[i], &query))
            .filter(|&i| match self.filter {
                None => true,
                Some(Filter::Overlaps) => self.conflicts.get(&mods[i].id).is_some(),
                Some(Filter::Problems) => self
                    .checks
                    .reports
                    .get(&mods[i].id)
                    .is_some_and(|r| r.count(Severity::Problem) > 0),
            })
            .collect();
        let on = mods.iter().filter(|m| m.enabled).count();
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "{} {} · {on} on",
                    mods.len(),
                    if mods.len() == 1 { "mod" } else { "mods" }
                ))
                .color(style::TEXT_WEAK),
            );
                // Summary chips; clicking one shows only those mods.
                let ids: Vec<String> = self
                    .library
                    .as_ref()
                    .map(|l| l.mods().iter().map(|m| m.id.clone()).collect())
                    .unwrap_or_default();
                let overlaps = ids.iter().filter(|id| self.conflicts.get(id).is_some()).count();
                let problems = ids
                    .iter()
                    .filter(|id| {
                        self.checks
                            .reports
                            .get(*id)
                            .is_some_and(|r| r.count(Severity::Problem) > 0)
                    })
                    .count();
                for (filter, n, one, many, color) in [
                    (Filter::Overlaps, overlaps, "overlap", "overlaps", WARN_COLOR),
                    (Filter::Problems, problems, "mod with problems", "mods with problems", ERR_COLOR),
                ] {
                    if n == 0 {
                        if self.filter == Some(filter) {
                            self.filter = None;
                        }
                        continue;
                    }
                    let text = format!("{n} {}", if n == 1 { one } else { many });
                    let active = self.filter == Some(filter);
                    if filter_chip(ui, &text, color, active)
                        .on_hover_text(if active { "Show all mods" } else { "Show only these mods" })
                        .clicked()
                    {
                        self.filter = if active { None } else { Some(filter) };
                    }
                }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new("Drag mods to reorder. Higher in the list wins.")
                        .color(style::TEXT_WEAK)
                        .small(),
                );
            });
        });
        ui.add_space(2.0);
        if visible.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("No mods match the search or filter.").color(style::TEXT_WEAK));
            });
            return;
        }
        let names = |id: &str| {
            mods.iter()
                .find(|m| m.id == id)
                .map_or_else(|| id.to_owned(), |m| m.name.clone())
        };

        let mut action: Option<Action> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for &index in &visible {
                    let m = &mods[index];
                    // The whole card can be dragged. Its drag area is registered
                    // before (underneath) the card's controls, so switches and
                    // buttons still get their clicks.
                    let being_dragged = egui::DragAndDrop::payload::<String>(ui.ctx())
                        .is_some_and(|dragged| *dragged == m.id);
                    let card_ui = egui::UiBuilder::new()
                        .id_salt(("mod-card", m.id.as_str()))
                        .sense(egui::Sense::click_and_drag());
                    let row = ui.scope_builder(card_ui, |ui| {
                        ui.style_mut().interaction.selectable_labels = false;
                        style::card(false, m.enabled).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let mut enabled = m.enabled;
                                if style::toggle(ui, &mut enabled)
                                    .on_hover_text(if m.enabled { "On" } else { "Off" })
                                    .changed()
                                {
                                    let id = m.id.clone();
                                    action = Some(Box::new(move |app: &mut Self| {
                                        app.change_library(|l| l.set_enabled(&id, enabled));
                                    }));
                                }
                                ui.add_space(4.0);
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        order_badge(ui, index + 1);
                                        match &mut self.renaming {
                                            Some((id, typed)) if *id == m.id => {
                                                let edit = ui.add(
                                                    egui::TextEdit::singleline(typed)
                                                        .desired_width(240.0)
                                                        .hint_text("Mod name"),
                                                );
                                                if self.focus_rename {
                                                    edit.request_focus();
                                                    self.focus_rename = false;
                                                }
                                                if edit.lost_focus() {
                                                    let cancel = ui.input(|i| {
                                                        i.key_pressed(egui::Key::Escape)
                                                    });
                                                    let id = m.id.clone();
                                                    let name = typed.trim().to_owned();
                                                    action = Some(Box::new(move |app: &mut Self| {
                                                        app.renaming = None;
                                                        if !cancel && !name.is_empty() {
                                                            app.change_library(|l| l.rename(&id, &name));
                                                        }
                                                    }));
                                                }
                                            }
                                            _ => {
                                                let name =
                                                    RichText::new(&m.name).size(15.5).strong();
                                                ui.label(if m.enabled {
                                                    name.color(style::TEXT)
                                                } else {
                                                    name.color(style::TEXT_WEAK)
                                                });
                                            }
                                        }
                                    });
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
                                            .color(style::TEXT_WEAK)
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
                                        let confirming = self
                                            .confirm_remove
                                            .as_ref()
                                            .is_some_and(|(id, _)| *id == m.id);
                                        let remove = if confirming {
                                            egui::Button::new(
                                                RichText::new("Are you sure?").color(ERR_COLOR),
                                            )
                                        } else {
                                            egui::Button::new("Remove")
                                        };
                                        if ui
                                            .add(remove)
                                            .on_hover_text(if confirming {
                                                "Click again to delete this mod from Fastload"
                                            } else {
                                                "Delete this mod from Fastload"
                                            })
                                            .clicked()
                                        {
                                            let id = m.id.clone();
                                            action = Some(Box::new(move |app: &mut Self| {
                                                if confirming {
                                                    app.confirm_remove = None;
                                                    app.change_library(|l| l.remove(&id));
                                                } else {
                                                    app.confirm_remove =
                                                        Some((id, std::time::Instant::now()));
                                                }
                                            }));
                                        }
                                        if style::icon_button(ui, style::Icon::Pencil, None)
                                            .on_hover_text("Rename")
                                            .clicked()
                                        {
                                            let id = m.id.clone();
                                            let name = m.name.clone();
                                            action = Some(Box::new(move |app: &mut Self| {
                                                app.renaming = Some((id, name));
                                                app.focus_rename = true;
                                            }));
                                        }
                                    },
                                );
                            });
                        });
                    });
                    if row.response.drag_started() {
                        egui::DragAndDrop::set_payload(ui.ctx(), m.id.clone());
                    }
                    // Stays open on a first click, so a fix can ask "Are you sure?".
                    egui::Popup::context_menu(&row.response)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| {
                            if let Some(picked) = mod_menu(
                                ui,
                                m,
                                self.checks.reports.get(&m.id),
                                self.checks.running.is_some(),
                                self.confirm_fix.as_ref(),
                            ) {
                                action = Some(picked);
                            }
                        });
                    if being_dragged {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                        // Dim the card that's being moved.
                        ui.painter().rect_filled(row.response.rect, 8.0, style::BG.gamma_multiply(0.6));
                    } else if row.response.contains_pointer() {
                        ui.painter().rect_stroke(
                            row.response.rect,
                            8.0,
                            egui::Stroke::new(1.0, egui::Color32::from_rgb(0x44, 0x4B, 0x59)),
                            egui::StrokeKind::Inside,
                        );
                    }
                    ui.add_space(2.0);

                    // Dropping a mod on this card puts it above or below it,
                    // depending on which half the pointer is over.
                    let rect = row.response.rect;
                    let pointer_y = ui
                        .ctx()
                        .pointer_interact_pos()
                        .map_or(rect.center().y, |p| p.y);
                    let above = pointer_y < rect.center().y;
                    let dragging_other = row
                        .response
                        .dnd_hover_payload::<String>()
                        .is_some_and(|dragged| *dragged != m.id);
                    if dragging_other {
                        let y = if above { rect.top() + 1.5 } else { rect.bottom() - 1.5 };
                        ui.painter()
                            .hline(rect.x_range(), y, egui::Stroke::new(3.0, ACCENT));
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
            // Any other action cancels a pending remove or fix.
            let pending = self.confirm_remove.as_ref().map(|(id, _)| id.clone());
            let pending_fix = self.confirm_fix.clone();
            action(self);
            let still = self.confirm_remove.as_ref().map(|(id, _)| id.clone());
            if pending.is_some() && still == pending {
                self.confirm_remove = None;
            }
            if pending_fix.is_some() && self.confirm_fix == pending_fix {
                self.confirm_fix = None;
            }
        }
    }

    // ---- Sidebar and Settings ---------------------------------------------

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        let count = self.library.as_ref().map_or(0, |l| l.mods().len());
        egui::Panel::left("nav")
            .resizable(false)
            .exact_size(190.0)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(style::SIDEBAR)
                    .inner_margin(egui::Margin::symmetric(10, 14)),
            )
            .show(ui, |ui| {
                ui.add_space(4.0);
                let mut pages = vec![
                    (Page::Mods, "Mods", Some(count)),
                    (Page::Particles, "Particles", None),
                    (Page::Settings, "Settings", None),
                ];
                if self.settings.developer_mode {
                    pages.push((Page::Logs, "Logs", None));
                }
                for (page, label, badge) in pages {
                    if nav_item(ui, label, badge, self.page == page).clicked() {
                        // Read the particle effects fresh each time the tab opens.
                        if page == Page::Particles && self.page != page {
                            self.inspect_particles(ui.ctx());
                        }
                        if self.page != page {
                            log::debug!("opened {label}");
                        }
                        self.page = page;
                    }
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    self.apply_panel(ui);
                });
            });
    }

    fn settings_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Settings");
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            style::section(ui, "Team Fortress 2");
            style::card(false, true).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add_enabled_ui(self.job.is_none(), |ui| self.tf2_bar(ui));
                if let Some(install) = &self.install {
                    ui.label(
                        RichText::new(capitalize(&install.source.to_string()))
                            .color(style::TEXT_WEAK)
                            .small(),
                    );
                }
            });

            style::section(ui, "Mods from tf/custom");
            style::card(false, true).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(
                        "Mods you add from tf/custom are copied into Fastload. When you apply, \
                         the originals move into a backup so they don't load twice. HUDs, \
                         configs and TF2's own files are left alone.",
                    )
                    .color(style::TEXT_WEAK),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let ready = self.install.is_some() && self.job.is_none();
                    if ui.add_enabled(ready, egui::Button::new("Scan tf/custom")).clicked() {
                        self.page = Page::Mods;
                        self.scan_custom();
                    }
                    if ui
                        .add_enabled(ready, egui::Button::new("Restore originals"))
                        .on_hover_text("Put mods that Apply moved out of tf/custom back there")
                        .clicked()
                    {
                        self.open_restore();
                    }
                });
            });

            style::section(ui, "Casual");
            style::card(false, true).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(
                        "Apply patches gameinfo.txt, chains models, and preloads materials on the \
                         main menu so custom assets can stay loaded on Valve casual servers.",
                    )
                    .color(style::TEXT_WEAK),
                );
                ui.add_space(8.0);
                self.launch_option_ui(ui);
                ui.add_space(8.0);
                let ready = self.install.is_some() && self.job.is_none();
                let status_text = match self.install.as_ref() {
                    Some(install) => match mods::gameinfo::state(&install.tf_dir) {
                        Ok(mods::GameinfoState::Patched) => "gameinfo.txt: patched for casual",
                        Ok(mods::GameinfoState::Stock) => "gameinfo.txt: stock (not patched yet)",
                        Ok(mods::GameinfoState::Unknown) => "gameinfo.txt: changed by something else",
                        Err(_) => "gameinfo.txt: can't read",
                    },
                    None => "No TF2 folder",
                };
                ui.label(RichText::new(status_text).color(style::TEXT_WEAK).small());
                ui.add_space(2.0);
                if ui
                    .add_enabled(
                        ready && mods::gameinfo::has_backup(),
                        egui::Button::new("Restore gameinfo.txt"),
                    )
                    .on_hover_text("Put the original gameinfo.txt back")
                    .clicked()
                    && let Some(install) = &self.install
                {
                    self.status = match mods::gameinfo::restore(&install.tf_dir) {
                        Ok(true) => Status::ok("Restored the original gameinfo.txt."),
                        Ok(false) => Status::ok("No gameinfo.txt backup to restore."),
                        Err(e) => Status::error(format!("Couldn't restore gameinfo.txt: {e:#}")),
                    };
                }
            });

            if let Ok(library) = &self.library {
                let root = library.root().to_path_buf();
                style::section(ui, "Library");
                style::card(false, true).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("Where Fastload keeps your mods.").color(style::TEXT_WEAK),
                    );
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::Label::new(RichText::new(root.display().to_string()).monospace())
                                .truncate(),
                        );
                    });
                    if ui.button("Open library folder").clicked() {
                        self.open_in_file_manager(&root);
                    }
                });
            }

            self.updates_settings(ui);

            style::section(ui, "Setup");
            style::card(false, true).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new("Find TF2 and import mods from tf/custom again.")
                        .color(style::TEXT_WEAK),
                );
                if ui.button("Run setup again").clicked() {
                    self.restart_setup();
                }
            });

            style::section(ui, "Developer");
            style::card(false, true).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let mut on = self.settings.developer_mode;
                    if style::toggle(ui, &mut on).changed() {
                        self.settings.developer_mode = on;
                        self.set_log_file(on);
                        if on {
                            self.page = Page::Logs;
                        } else {
                            log::info!("developer mode off");
                        }
                    }
                    ui.label("Developer mode");
                });
                ui.label(
                    RichText::new(
                        "Adds a Logs tab that shows what Fastload is doing, and writes the same \
                         lines to fastload.log next to your library.",
                    )
                    .color(style::TEXT_WEAK),
                );
            });
        });
    }

    /// The bottom of the sidebar: the Apply button, whether TF2 is up to
    /// date, and the last message. Drawn bottom-up.
    fn apply_panel(&mut self, ui: &mut egui::Ui) {
        let Ok(library) = &self.library else { return };
        let needs_build = library.needs_build();
        let on = library.mods().iter().filter(|m| m.enabled).count();
        let width = ui.available_width();

        if let Some(job) = &self.job {
            ui.label(RichText::new(&job.label).color(style::TEXT_WEAK).small());
            ui.spinner();
        } else {
            let blocked = if self.install.is_none() {
                Some("Find TF2 first")
            } else if self.tf2_running {
                Some("Close TF2 to apply")
            } else {
                None
            };
            let button = if needs_build {
                style::primary_button("Apply")
            } else {
                style::secondary_button("Apply")
            }
            .min_size(egui::vec2(width, 34.0));
            let response = ui
                .add_enabled(blocked.is_none(), button)
                .on_hover_text("Build the mods that are on into one VPK in tf/custom")
                .on_disabled_hover_text(blocked.unwrap_or_default());
            if response.clicked() {
                self.build(ui.ctx());
            }
            let (text, color) = match blocked {
                Some(why) => (why.to_owned(), WARN_COLOR),
                None if needs_build => ("Changes not applied yet".to_owned(), WARN_COLOR),
                None => (format!("Up to date · {on} on"), OK_COLOR),
            };
            ui.label(RichText::new(text).color(color).small());
        }

        // The last message, kept short; hover for all of it.
        if let Some(status) = &self.status {
            ui.add_space(4.0);
            let color = if status.is_error { ERR_COLOR } else { style::TEXT_WEAK };
            let short: String = if status.text.chars().count() > 150 {
                status.text.chars().take(147).chain("...".chars()).collect()
            } else {
                status.text.clone()
            };
            ui.add(egui::Label::new(RichText::new(short).color(color).small()).wrap())
                .on_hover_text(&status.text);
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
        self.poll_particles();
        self.poll_updates();
        self.update_checks(&ctx);
        // See every couple of seconds whether TF2 is running.
        const TF2_CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(2);
        if self.tf2_checked.is_none_or(|t| t.elapsed() >= TF2_CHECK_EVERY) {
            let running = tf2::is_running();
            if running != self.tf2_running {
                log::info!("TF2 {}", if running { "started" } else { "closed" });
            }
            self.tf2_running = running;
            self.tf2_checked = Some(std::time::Instant::now());
        }
        ctx.request_repaint_after(TF2_CHECK_EVERY);

        self.update_dialog(&ctx);
        if self.setup.is_some() {
            self.setup_screen(ui);
            return;
        }
        self.handle_dropped_files(&ctx);

        self.sidebar(ui);

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(style::BG)
                    .inner_margin(egui::Margin { left: 18, right: 18, top: 14, bottom: 8 }),
            )
            .show(ui, |ui| match (&self.library, self.page) {
                (_, Page::Logs) => self.logs_page(ui),
                (Err(e), _) => {
                    ui.heading("Mods");
                    ui.label(
                        RichText::new(format!("Couldn't open the mod library: {e}")).color(ERR_COLOR),
                    );
                }
                (Ok(_), Page::Mods) => {
                    self.mods_toolbar(ui);
                    ui.add_space(6.0);
                    ui.add_enabled_ui(self.job.is_none(), |ui| self.mod_list(ui));
                }
                (Ok(_), Page::Particles) => self.particles_page(ui),
                (Ok(_), Page::Settings) => self.settings_page(ui),
            });

        self.restore_dialog(&ctx);
        self.scan_dialog(&ctx);
        self.paint_drop_hint(&ctx);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, SETTINGS_KEY, &self.settings);
    }
}

/// A mod's compatibility report: a one-line summary that opens to the details.
/// How long a fix in the right-click menu waits for its second click.
const CONFIRM_FIX_FOR: std::time::Duration = std::time::Duration::from_secs(3);

/// A mod card's right-click menu: fixes for what the checker found, and
/// a few shortcuts. Returns what was picked.
fn mod_menu(
    ui: &mut egui::Ui,
    m: &mods::Mod,
    report: Option<&check::Report>,
    checking: bool,
    confirm: Option<&(String, String, std::time::Instant)>,
) -> Option<Action> {
    let mut picked: Option<Action> = None;
    ui.set_min_width(220.0);
    let fixes: Vec<check::Fix> = report.map(|r| r.fixes().cloned().collect()).unwrap_or_default();
    let confirming = |label: &str| {
        confirm.is_some_and(|(id, l, since)| {
            *id == m.id && l == label && since.elapsed() < CONFIRM_FIX_FOR
        })
    };
    if let Some((_, _, since)) = confirm
        && let Some(left) = CONFIRM_FIX_FOR.checked_sub(since.elapsed())
    {
        ui.ctx().request_repaint_after(left);
    }

    if fixes.is_empty() {
        let text = if report.is_none() && checking {
            "Checking for problems…"
        } else if report.is_some_and(|r| !r.is_clean()) {
            "Fastload can't fix these problems by itself"
        } else {
            "Nothing to fix"
        };
        ui.label(RichText::new(text).weak());
    } else {
        ui.label(RichText::new("Fix").weak().small());
        // (label, fixes it applies)
        let mut entries: Vec<(String, Vec<check::Fix>)> =
            fixes.iter().map(|f| (f.label.clone(), vec![f.clone()])).collect();
        if fixes.len() > 1 {
            entries.push(("Fix all of the above".to_owned(), fixes.clone()));
        }
        for (label, todo) in entries {
            let sure = confirming(&label);
            let text = if sure {
                RichText::new("Are you sure? Click again").color(ERR_COLOR)
            } else {
                RichText::new(&label)
            };
            let hover = match todo.as_slice() {
                [one] if one.action == check::FixAction::Unnest => {
                    "Moves these files up out of the doubled folder"
                }
                [_] => "Deletes these files from Fastload's copy of the mod",
                _ => "Applies every fix in this list",
            };
            if ui.button(text).on_hover_text(hover).clicked() {
                let id = m.id.clone();
                if sure {
                    ui.close();
                    picked = Some(Box::new(move |app: &mut FastloadApp| {
                        app.confirm_fix = None;
                        app.change_library(|l| {
                            for fix in &todo {
                                l.fix(&id, fix)?;
                            }
                            Ok(())
                        });
                    }));
                } else {
                    picked = Some(Box::new(move |app: &mut FastloadApp| {
                        app.confirm_fix = Some((id, label, std::time::Instant::now()));
                    }));
                }
            }
        }
    }

    ui.separator();
    if ui.button(if m.enabled { "Turn off" } else { "Turn on" }).clicked() {
        ui.close();
        let (id, on) = (m.id.clone(), !m.enabled);
        picked = Some(Box::new(move |app: &mut FastloadApp| {
            app.change_library(|l| l.set_enabled(&id, on));
        }));
    }
    if ui.button("Rename").clicked() {
        ui.close();
        let (id, name) = (m.id.clone(), m.name.clone());
        picked = Some(Box::new(move |app: &mut FastloadApp| {
            app.renaming = Some((id, name));
            app.focus_rename = true;
        }));
    }
    if ui.button("Show files").clicked() {
        ui.close();
        let id = m.id.clone();
        picked = Some(Box::new(move |app: &mut FastloadApp| {
            if let Ok(library) = &app.library {
                let dir = library.mod_dir(&id);
                app.open_in_file_manager(&dir);
            }
        }));
    }
    picked
}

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
            if let Some(fix) = &issue.fix {
                ui.label(
                    RichText::new(format!(
                        "To fix this, right-click the mod and pick \"{}\"",
                        fix.label
                    ))
                    .color(ACCENT)
                    .small(),
                );
            }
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
        Kind::Lightmap => Color32::from_rgb(0xE8, 0xC5, 0x4A),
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

/// A sidebar page link, with an optional count on the right.
fn nav_item(ui: &mut egui::Ui, label: &str, badge: Option<usize>, selected: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), egui::Sense::click());
    let fill = if selected {
        style::CARD_HOVER
    } else if response.hovered() {
        style::CARD
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 6.0, fill);
    let color = if selected { style::TEXT } else { style::TEXT_WEAK };
    ui.painter().text(
        rect.left_center() + egui::vec2(14.0, 0.0),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(14.5),
        color,
    );
    if let Some(n) = badge {
        ui.painter().text(
            rect.right_center() - egui::vec2(10.0, 0.0),
            egui::Align2::RIGHT_CENTER,
            n.to_string(),
            egui::FontId::proportional(12.5),
            style::TEXT_WEAK,
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A load-order position, like "#1".
fn order_badge(ui: &mut egui::Ui, position: usize) {
    egui::Frame::new()
        .fill(style::BG)
        .stroke(egui::Stroke::new(1.0, style::BORDER))
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(format!("#{position}")).color(style::TEXT_WEAK).small().strong());
        })
        .response
        .on_hover_text("Load order: lower numbers win when mods change the same file");
}

/// A clickable summary chip in the toolbar.
fn filter_chip(ui: &mut egui::Ui, text: &str, color: Color32, active: bool) -> egui::Response {
    let fill = if active { color.gamma_multiply(0.3) } else { color.gamma_multiply(0.12) };
    let button = egui::Button::new(RichText::new(text).color(color).strong())
        .fill(fill)
        .stroke(egui::Stroke::new(1.0, color.gamma_multiply(if active { 0.9 } else { 0.5 })))
        .corner_radius(6.0);
    ui.add(button)
}

/// Whether a mod matches the search box (by name or label).
fn matches_search(m: &mods::Mod, query: &str) -> bool {
    query.is_empty()
        || m.name.to_lowercase().contains(query)
        || m.kinds.iter().any(|k| k.to_string().to_lowercase().contains(query))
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
