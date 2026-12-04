//! The Fastload window.

mod competitive;
mod launch;
mod logs;
mod particle_picker;
mod profiles;
mod setup;
mod style;
mod updates;

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use eframe::egui::{self, Color32, RichText};
use serde::{Deserialize, Serialize};

use fastload::mods::{self, BuildPlan, BuildReport, Conflicts, Kind, Library, PreparedMod};
use fastload::check::{self, GameIndex, Severity};
use fastload::logo;
use fastload::steam;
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
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Filter {
    Overlaps,
    /// Mods with problems that show in game (missing textures and so on).
    Problems,
}

/// A mod card being dragged to a new place in the list.
#[derive(Clone, Copy)]
struct CardDrag {
    /// How far below the card's top it was grabbed.
    grab: f32,
    /// The card's height.
    height: f32,
    /// Where it would land: how many of the other listed mods go above it.
    slot: usize,
    /// Tells one drag's gap animations from the last one's.
    session: u64,
}

/// The pages in the sidebar.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Mods,
    Particles,
    Competitive,
    Settings,
    Logs,
}

struct Status {
    text: String,
    color: Color32,
}

impl Status {
    fn ok(text: impl Into<String>) -> Option<Self> {
        let text = text.into();
        log::info!("{text}");
        Some(Self {
            text,
            color: style::TEXT_WEAK,
        })
    }

    /// Something the user should do something about, though nothing failed.
    fn warn(text: impl Into<String>) -> Option<Self> {
        let text = text.into();
        log::warn!("{text}");
        Some(Self {
            text,
            color: WARN_COLOR,
        })
    }

    fn error(text: impl Into<String>) -> Option<Self> {
        let text = text.into();
        log::error!("{text}");
        Some(Self {
            text,
            color: ERR_COLOR,
        })
    }
}

/// Slow work running on a background thread.
enum JobResult {
    Imported(Vec<(PathBuf, anyhow::Result<Vec<PreparedMod>>)>),
    /// The build, then the tf/custom originals moved out (if the build worked).
    Built(Box<(BuildPlan, anyhow::Result<BuildReport>, anyhow::Result<Vec<String>>)>),
    /// Settings → Put TF2's files back.
    PutBack(anyhow::Result<mods::PutBack>),
    /// Settings → Restore originals: (put back, left in the backup).
    Restored(anyhow::Result<(Vec<String>, Vec<String>)>),
}

/// Looks in the background for TF2 files that Apply changed but Steam put
/// back (on an update or "Verify integrity"), at startup, when the TF2
/// folder changes, and whenever TF2 starts or closes.
#[derive(Default)]
struct Tf2FilesCheck {
    running: Option<(mpsc::Receiver<anyhow::Result<mods::Tf2Files>>, std::time::Instant)>,
    /// The TF2 folder last checked.
    checked: Option<PathBuf>,
    due: bool,
    /// gameinfo.txt's state from the last check, for Settings. Read in the
    /// background rather than every frame.
    gameinfo: Option<mods::GameinfoState>,
}

/// A change picked in the mod list, applied after drawing it.
type Action = Box<dyn FnOnce(&mut FastloadApp)>;

struct Job {
    label: String,
    /// What the Apply button says meanwhile, like "Applying".
    button: &'static str,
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
    /// When Put TF2's files back was first clicked; a second click within
    /// a few seconds does it.
    confirm_put_back: Option<std::time::Instant>,
    /// The backup of originals whose Delete is asking "Are you sure?", and
    /// when it was first clicked.
    confirm_backup_delete: Option<(PathBuf, std::time::Instant)>,
    /// Backups of originals being deleted in the background: (what they
    /// held, the result).
    backup_deletes: Vec<(String, mpsc::Receiver<anyhow::Result<()>>)>,
    tf2_files: Tf2FilesCheck,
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
    /// The Particles tab's search box.
    particle_search: String,
    /// When the Particles tab's Reset was first clicked; a second click
    /// within a few seconds does it.
    confirm_particle_reset: Option<std::time::Instant>,
    log_view: logs::LogView,
    updates: updates::Updates,
    filter: BTreeSet<Filter>,
    /// Shows only mods that change one of these (none picked: all mods).
    kind_filter: BTreeSet<Kind>,
    logo: egui::TextureHandle,
    /// The first-run setup, while it's showing.
    setup: Option<setup::Setup>,
    /// TF2's launch option for the automatic preload.
    launch: launch::LaunchView,
    /// A profile name being typed above Apply.
    profile_edit: Option<profiles::ProfileEdit>,
    /// Focus the profile name box on the next frame.
    focus_profile: bool,
    /// The profile whose Delete is asking "Are you sure?".
    confirm_profile_delete: Option<String>,
    /// While adding mods from other profiles: the ones picked so far.
    profile_import: Option<BTreeSet<String>>,
    /// Apply started a launch option check; report what it finds.
    check_launch_after_apply: bool,
    /// Mods in tf/custom that Fastload doesn't manage, for the Competitive
    /// tab. Read when it opens.
    unmanaged: Option<Vec<mods::Unmanaged>>,
    /// tf/custom scans running in the background, one per purpose.
    scans: Vec<ScanJob>,
    /// For starting background work from code that has no `ui` at hand.
    ctx: egui::Context,
}

/// What a tf/custom scan is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScanFor {
    /// Scan tf/custom (Settings, the Mods page): a dialog lists what it found.
    Dialog,
    /// The first-run setup's import step.
    Setup,
    /// The Competitive tab's warning about what Fastload doesn't manage.
    Competitive,
}

/// A tf/custom scan running in the background. It reads every mod folder
/// there, which takes a while with big mods.
struct ScanJob {
    purpose: ScanFor,
    result: mpsc::Receiver<anyhow::Result<Vec<mods::Unmanaged>>>,
    started: std::time::Instant,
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

/// A background thread's answer, if it has one yet. A thread that ended
/// without answering crashed, which comes back as an error so whatever was
/// waiting for it stops waiting.
fn answer<T>(rx: &mpsc::Receiver<anyhow::Result<T>>) -> Option<anyhow::Result<T>> {
    match rx.try_recv() {
        Ok(result) => Some(result),
        Err(mpsc::TryRecvError::Empty) => None,
        Err(mpsc::TryRecvError::Disconnected) => Some(Err(anyhow::anyhow!(logs::crash_note()))),
    }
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
            particle_search: String::new(),
            confirm_particle_reset: None,
            log_view: Default::default(),
            updates: Default::default(),
            filter: BTreeSet::new(),
            kind_filter: BTreeSet::new(),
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
            confirm_put_back: None,
            confirm_backup_delete: None,
            backup_deletes: Vec::new(),
            tf2_files: Tf2FilesCheck::default(),
            launch: Default::default(),
            renaming: None,
            focus_rename: false,
            tf2_running: false,
            tf2_checked: None,
            restore_sets: None,
            checks: Checks::default(),
            scan_results: None,
            casual_preloader: false,
            profile_edit: None,
            focus_profile: false,
            confirm_profile_delete: None,
            profile_import: None,
            check_launch_after_apply: false,
            unmanaged: None,
            scans: Vec::new(),
            ctx: cc.egui_ctx.clone(),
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
        if let Ok(library) = &mut self.library {
            match library.conflicts() {
                Ok(conflicts) => self.conflicts = conflicts,
                Err(e) => self.status = Status::error(format!("Couldn't check conflicts: {e:#}")),
            }
        }
    }

    /// Runs a library change, then refreshes what depends on it.
    /// Renames a mod (and its folder), and moves what's shown for it to
    /// its new id.
    fn rename_mod(&mut self, id: &str, name: &str) {
        let mut new_id = None;
        self.change_library(|l| {
            new_id = Some(l.rename(id, name)?);
            Ok(())
        });
        if let Some(new_id) = new_id.filter(|n| n != id) {
            if let Some(report) = self.checks.reports.remove(id) {
                self.checks.reports.insert(new_id, report);
            }
            // Read again, under the new id, when the Particles tab opens.
            self.particle_view = None;
        }
    }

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
        button: &'static str,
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
            button,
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
        self.start_job(ctx, label, "Adding mods", move || {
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
        // The preload needs TF2's launch option, which can go missing (Steam
        // resets it, or someone edits it). Competitive mode doesn't use it.
        if !library.competitive() {
            self.launch.check(ctx);
            self.check_launch_after_apply = true;
        }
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
        self.start_job(ctx, "Applying mods to TF2…", "Applying", move || {
            let result = plan.run(&tf_dir);
            // The mods are in Fastload's VPK now, so their originals would
            // load twice. Move them to the backup folder.
            let moved = match &result {
                Ok(_) => mods::move_originals(&tf_dir, &origins, &backup_dir),
                Err(_) => Ok(Vec::new()),
            };
            JobResult::Built(Box::new((plan, result, moved)))
        });
    }

    fn poll_job(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.job else { return };
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            // The thread ended without an answer: it crashed.
            Err(mpsc::TryRecvError::Disconnected) => {
                let label = job.label.trim_end_matches('…').to_owned();
                self.job = None;
                self.status = Status::error(format!("{label} stopped. {}.", logs::crash_note()));
                return;
            }
        };
        log::debug!("finished in {:.2?}: {}", job.started.elapsed(), job.label);
        self.job = None;

        match result {
            JobResult::Imported(results) => self.finish_import(results),
            JobResult::Built(built) => {
                let (plan, result, moved) = *built;
                self.finish_build(&plan, result, moved);
            }
            JobResult::PutBack(result) => self.finish_put_back(result),
            JobResult::Restored(result) => self.finish_restore(result),
        }
        self.check_custom_folder();
        if self.page == Page::Competitive {
            self.scan_unmanaged();
        }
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

    // ---- TF2's own files ---------------------------------------------------

    fn put_back(&mut self, ctx: &egui::Context) {
        let Some(install) = &self.install else { return };
        let tf_dir = install.tf_dir.clone();
        log::info!("putting TF2's own files back in {}", tf_dir.display());
        self.start_job(ctx, "Putting TF2's files back…", "Putting files back", move || {
            JobResult::PutBack(mods::put_back_tf2_files(&tf_dir))
        });
    }

    fn finish_put_back(&mut self, result: anyhow::Result<mods::PutBack>) {
        self.tf2_files.due = true;
        let done = match result {
            Ok(done) => done,
            Err(e) => {
                self.status = Status::error(format!("Couldn't put TF2's files back: {e:#}"));
                return;
            }
        };
        let mut parts = Vec::new();
        if done.gameinfo {
            parts.push("gameinfo.txt".to_owned());
        }
        if done.files > 0 {
            parts.push(format!(
                "{} {} inside tf2_misc",
                done.files,
                if done.files == 1 { "file" } else { "files" }
            ));
        }
        if !parts.is_empty()
            && let Ok(library) = &mut self.library
            && let Err(e) = library.mark_unbuilt()
        {
            log::error!("couldn't save the library: {e:#}");
        }
        let mut text = if parts.is_empty() {
            "TF2's files are already its own, so there was nothing to put back.".to_owned()
        } else {
            format!(
                "Put back TF2's own {}. Your mods are still in Fastload's VPK, but casual \
                 needs them applied again.",
                parts.join(" and ")
            )
        };
        if done.stuck.is_empty() {
            self.status = Status::ok(text);
        } else {
            text.push_str(&format!(
                " Couldn't put back {}: something else changed {} since. Verify TF2's files \
                 in Steam to fix {}.",
                done.stuck.join(", "),
                if done.stuck.len() == 1 { "it" } else { "them" },
                if done.stuck.len() == 1 { "it" } else { "them" },
            ));
            self.status = Status::error(text);
        }
    }

    /// Collects a finished check for TF2 files Steam put back, and starts one
    /// when it's due.
    fn update_tf2_files(&mut self, ctx: &egui::Context) {
        if let Some((rx, started)) = &self.tf2_files.running {
            let Some(result) = answer(rx) else { return };
            log::debug!("checked TF2's files in {:.2?}", started.elapsed());
            self.tf2_files.running = None;
            match result {
                Ok(files) => {
                    self.tf2_files.gameinfo = files.gameinfo;
                    if files.updated {
                        self.tf2_updated();
                    } else if !files.reverted.is_empty() {
                        self.files_put_back_by_steam(&files.reverted);
                    }
                }
                Err(e) => log::warn!("couldn't check TF2's files: {e:#}"),
            }
        }

        // Not while Apply or Put back is writing those same files.
        let Some(install) = &self.install else { return };
        let moved = self.tf2_files.checked.as_ref() != Some(&install.tf_dir);
        if !(self.tf2_files.due || moved) || self.job.is_some() {
            return;
        }
        let tf_dir = install.tf_dir.clone();
        let built_for = self
            .library
            .as_ref()
            .ok()
            .and_then(|l| l.built_for_tf2().map(str::to_owned));
        let casual = self.library.as_ref().is_ok_and(|l| !l.applied_competitive());
        self.tf2_files.due = false;
        self.tf2_files.checked = Some(tf_dir.clone());
        log::debug!("checking TF2's files: version, and whether Steam put any back");
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(mods::check_tf2_files(&tf_dir, built_for.as_deref(), casual));
            ctx.request_repaint();
        });
        self.tf2_files.running = Some((rx, std::time::Instant::now()));
    }

    fn tf2_updated(&mut self) {
        log::info!("TF2 updated since the last Apply");
        let Ok(library) = &mut self.library else { return };
        if library.needs_build() {
            return;
        }
        if let Err(e) = library.mark_unbuilt() {
            log::error!("couldn't save the library: {e:#}");
        }
        self.status = Status::error(
            "TF2 updated since you last applied. Apply again so your mods match the new \
             version of TF2.",
        );
    }

    fn files_put_back_by_steam(&mut self, reverted: &[String]) {
        log::info!("Steam put back TF2's own {}", reverted.join(", "));
        let Ok(library) = &mut self.library else { return };
        // Already waiting for Apply (or just put back on purpose).
        if library.needs_build() {
            return;
        }
        if let Err(e) = library.mark_unbuilt() {
            log::error!("couldn't save the library: {e:#}");
        }
        let what = match reverted {
            [one] => one.clone(),
            many => format!("{} files", many.len()),
        };
        self.status = Status::error(format!(
            "Steam put back TF2's own {what}, which Apply had changed. It does that when TF2 \
             updates or you verify its files. Apply again to bring your mods back."
        ));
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
        const CONFIRM_FOR: std::time::Duration = std::time::Duration::from_secs(3);
        if let Some((_, since)) = &self.confirm_backup_delete {
            match CONFIRM_FOR.checked_sub(since.elapsed()) {
                Some(left) => ctx.request_repaint_after(left),
                None => self.confirm_backup_delete = None,
            }
        }
        let Some(sets) = &self.restore_sets else { return };
        let confirming = self.confirm_backup_delete.as_ref().map(|(dir, _)| dir);
        let mut chosen = None;
        let mut delete = None;
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::unique("restore-originals")).show(ctx, |ui| {
            ui.set_max_width(520.0);
            ui.heading("Restore originals to tf/custom");
            ui.label(
                RichText::new(
                    "Applying moves mods that were added from tf/custom here, so they don't \
                     load twice. Putting them back makes them load from tf/custom again: turn \
                     them off in Fastload and apply, or both copies load. Delete the ones you \
                     don't need any more: your mods stay in Fastload.",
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
                                let sure = confirming == Some(&set.dir);
                                let button = if sure {
                                    egui::Button::new(RichText::new("Are you sure?").color(ERR_COLOR))
                                } else {
                                    egui::Button::new("Delete")
                                };
                                if ui
                                    .add(button)
                                    .on_hover_text(if sure {
                                        "Click again to delete these originals for good"
                                    } else {
                                        "Delete these originals for good. Your mods stay in \
                                         Fastload."
                                    })
                                    .clicked()
                                {
                                    delete = Some((i, sure));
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

        if let Some((i, sure)) = delete {
            if sure {
                self.confirm_backup_delete = None;
                self.delete_backup(i);
            } else {
                self.confirm_backup_delete = Some((sets[i].dir.clone(), std::time::Instant::now()));
            }
        } else if let Some(i) = chosen
            && let Some(install) = &self.install
        {
            // Moving between drives copies whole mods, so off the UI thread.
            let set = sets[i].clone();
            let tf_dir = install.tf_dir.clone();
            log::info!("restoring {} to tf/custom", set.items.join(", "));
            self.restore_sets = None;
            self.start_job(ctx, "Putting originals back…", "Restoring", move || {
                JobResult::Restored(mods::restore(&set, &tf_dir))
            });
        } else if close {
            self.restore_sets = None;
        }
    }

    /// Deletes one of the Restore dialog's backups in the background. It
    /// leaves the list straight away.
    fn delete_backup(&mut self, index: usize) {
        let Some(sets) = &mut self.restore_sets else { return };
        let set = sets.remove(index);
        if sets.is_empty() {
            self.restore_sets = None;
        }
        let what = set.items.join(", ");
        log::info!("deleting the backup of {what} from {}", set.dir.display());
        let (tx, rx) = mpsc::channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(mods::delete_backup(&set));
            ctx.request_repaint();
        });
        self.backup_deletes.push((what, rx));
    }

    /// Reports backups that couldn't be deleted.
    fn poll_backup_deletes(&mut self) {
        let mut i = 0;
        while i < self.backup_deletes.len() {
            let Some(result) = answer(&self.backup_deletes[i].1) else {
                i += 1;
                continue;
            };
            let (what, _) = self.backup_deletes.remove(i);
            match result {
                Ok(()) => log::info!("deleted the backup of {what}"),
                Err(e) => {
                    self.status =
                        Status::error(format!("Couldn't delete the backup of {what}: {e:#}"));
                }
            }
        }
    }

    fn finish_restore(&mut self, result: anyhow::Result<(Vec<String>, Vec<String>)>) {
        self.status = match result {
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
            && let Err(e) = library
                .mark_built(plan, !report.removed)
                .and_then(|()| library.note_tf2_version(report.tf2_version.clone()))
        {
            self.status = Status::error(format!("{e:#}"));
            return;
        }
        // gameinfo.txt and TF2's files just changed.
        self.tf2_files.due = true;
        // The details are for the log; the Apply button shows it worked.
        log::info!("{}", applied_summary(&report));
        self.material_warnings = report.missing_materials.clone();

        // Only what needs the user shows under the button.
        let mut errors = Vec::new();
        let mut warnings = Vec::new();
        if let Some(put_back) = &report.competitive
            && !put_back.stuck.is_empty()
        {
            errors.push(format!(
                "Couldn't put back TF2's own {}: something else changed {} since. Verify TF2's \
                 files in Steam before a match.",
                put_back.stuck.join(", "),
                if put_back.stuck.len() == 1 { "it" } else { "them" },
            ));
        }
        if !report.valve_rc.ahead_of_fastload.is_empty() {
            let names = &report.valve_rc.ahead_of_fastload;
            warnings.push(format!(
                "{} in tf/custom could load before Fastload and stop the preload with {} \
                 valve.rc. Renaming {} to start with a lowercase letter fixes that.",
                names.join(", "),
                if names.len() == 1 { "its" } else { "their" },
                if names.len() == 1 { "it" } else { "them" },
            ));
        }
        match moved {
            Ok(moved) if !moved.is_empty() => log::info!(
                "moved {} out of tf/custom so {} load twice (Restore originals puts them \
                 back): {}",
                if moved.len() == 1 { "1 original" } else { "the originals" },
                if moved.len() == 1 { "it doesn't" } else { "they don't" },
                moved.join(", ")
            ),
            Ok(_) => {}
            Err(e) => errors.push(format!(
                "Applied, but couldn't move the originals out of tf/custom, so they may load \
                 twice: {e:#}"
            )),
        }
        self.status = if !errors.is_empty() {
            Status::error(errors.join(" "))
        } else if !warnings.is_empty() {
            Status::warn(warnings.join(" "))
        } else {
            None
        };
        if self.check_launch_after_apply && !self.launch.is_checking() {
            self.launch_after_apply();
        }
    }

    /// After an Apply, says so if TF2's launch option for the preload is
    /// missing. Runs once the check that Apply started is done.
    fn launch_after_apply(&mut self) {
        self.check_launch_after_apply = false;
        if let Some(steam::LaunchState::Missing(_)) = &self.launch.state {
            let text = format!(
                "TF2's launch options don't include {} any more, so TF2 won't preload your mods \
                 by itself. Settings → Casual can add it for you.",
                mods::PRELOAD_LAUNCH_OPTION
            );
            self.status = match self.status.take() {
                Some(earlier) => Status::warn(format!("{} {text}", earlier.text)),
                None => Status::warn(text),
            };
        }
    }

    /// Notices when Fastload's VPK was deleted from tf/custom, so Apply can
    /// write it again. Two file lookups, every couple of seconds.
    fn check_vpk_in_place(&mut self) {
        let (Ok(library), Some(install)) = (&mut self.library, &self.install) else {
            return;
        };
        if self.job.is_some() || !library.vpk_missing(&install.tf_dir) {
            return;
        }
        if let Err(e) = library.mark_unbuilt() {
            log::error!("couldn't save the library: {e:#}");
        }
        self.status = Status::warn(
            "Fastload's VPK isn't in tf/custom any more, so your mods won't load. Apply to put \
             it back.",
        );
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
            let result = match rx.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return,
                // Crashed. Not tried again until the mods change, so it
                // can't crash over and over.
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.checks.running = None;
                    self.checks.error =
                        Some(format!("The compatibility check stopped. {}.", logs::crash_note()));
                    return;
                }
            };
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

    /// Scan tf/custom: lists what it finds in a dialog once it's done.
    fn scan_custom(&mut self) {
        self.start_scan(ScanFor::Dialog);
    }

    /// Starts a background scan of tf/custom, unless one for the same
    /// purpose is running. False when there's no library or TF2 to scan.
    fn start_scan(&mut self, purpose: ScanFor) -> bool {
        if self.scanning(purpose) {
            return true;
        }
        let (Ok(library), Some(install)) = (&self.library, &self.install) else {
            return false;
        };
        let known = library.known_mods();
        let tf_dir = install.tf_dir.clone();
        log::debug!("scanning tf/custom ({purpose:?})");
        let (tx, rx) = mpsc::channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(mods::scan_custom_with(&tf_dir, &known));
            ctx.request_repaint();
        });
        self.scans.push(ScanJob {
            purpose,
            result: rx,
            started: std::time::Instant::now(),
        });
        true
    }

    fn scanning(&self, purpose: ScanFor) -> bool {
        self.scans.iter().any(|s| s.purpose == purpose)
    }

    /// Hands finished scans to whatever asked for them.
    fn poll_scans(&mut self) {
        let mut i = 0;
        while i < self.scans.len() {
            let Some(result) = answer(&self.scans[i].result) else {
                i += 1;
                continue;
            };
            let scan = self.scans.remove(i);
            log::debug!(
                "scanned tf/custom ({:?}) in {:.2?}",
                scan.purpose,
                scan.started.elapsed()
            );
            match scan.purpose {
                ScanFor::Dialog => self.finish_scan_dialog(result),
                ScanFor::Setup => self.finish_setup_scan(result),
                ScanFor::Competitive => {
                    self.unmanaged = match result {
                        Ok(found) => Some(found),
                        Err(e) => {
                            log::warn!("couldn't scan tf/custom: {e:#}");
                            None
                        }
                    };
                }
            }
        }
    }

    fn finish_scan_dialog(&mut self, result: anyhow::Result<Vec<mods::Unmanaged>>) {
        match result {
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
                    {
                        self.pick_mods(ui.ctx());
                    }
                    if self.can_add_from_profiles()
                        && ui
                            .button("From other profiles")
                            .on_hover_text("Add mods your other profiles have to this one")
                            .clicked()
                    {
                        self.open_profile_import();
                    }
                    let scanning = self.scanning(ScanFor::Dialog);
                    let label = if scanning { "Scanning tf/custom…" } else { "Scan tf/custom" };
                    if ui
                        .add_enabled(self.install.is_some() && !scanning, egui::Button::new(label))
                        .on_hover_text("Find mods in TF2's custom folder that aren't in Fastload yet")
                        .on_disabled_hover_text(if scanning {
                            "Looking through tf/custom"
                        } else {
                            "Find TF2 first"
                        })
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
        if self.library.as_ref().is_ok_and(|l| l.competitive())
            && ui
                .link(
                    RichText::new(
                        "Competitive mode is on, so Apply only uses the mods you keep in the \
                         Competitive tab.",
                    )
                    .color(WARN_COLOR)
                    .small(),
                )
                .clicked()
        {
            self.open_competitive();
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

    /// Asks for mod files to add.
    fn pick_mods(&mut self, ctx: &egui::Context) {
        if let Some(files) = rfd::FileDialog::new()
            .set_title("Add mods")
            .add_filter("Mods (.zip, .rar, .7z, .vpk)", mods::IMPORT_EXTENSIONS)
            .add_filter("All files", &["*"])
            .pick_files()
        {
            self.import(ctx, files);
        }
    }

    fn mod_list(&mut self, ui: &mut egui::Ui) {
        let Ok(library) = &self.library else { return };
        let mods: Vec<mods::Mod> = library.mods().to_vec();
        if mods.is_empty() {
            self.empty_profile(ui);
            return;
        }


        const CONFIRM_FOR: std::time::Duration = std::time::Duration::from_secs(3);
        if let Some((_, since)) = &self.confirm_remove {
            match CONFIRM_FOR.checked_sub(since.elapsed()) {
                Some(left) => ui.ctx().request_repaint_after(left),
                None => self.confirm_remove = None,
            }
        }

        let overlaps = |m: &mods::Mod| self.conflicts.get(&m.id).is_some();
        let problems = |m: &mods::Mod| {
            self.checks
                .reports
                .get(&m.id)
                .is_some_and(|r| r.count(Severity::Problem) > 0)
        };
        let issue_counts = [
            (Filter::Overlaps, mods.iter().filter(|m| overlaps(m)).count()),
            (Filter::Problems, mods.iter().filter(|m| problems(m)).count()),
        ];
        // A picked type or issue that no mod has any more stops filtering.
        self.kind_filter
            .retain(|kind| mods.iter().any(|m| m.kinds.contains(kind)));
        self.filter
            .retain(|f| issue_counts.iter().any(|(g, n)| g == f && *n > 0));
        let query = self.search.trim().to_lowercase();
        let visible: Vec<usize> = (0..mods.len())
            .filter(|&i| matches_search(&mods[i], &query))
            .filter(|&i| {
                self.kind_filter.is_empty()
                    || mods[i].kinds.iter().any(|k| self.kind_filter.contains(k))
            })
            .filter(|&i| {
                self.filter.is_empty()
                    || self.filter.iter().any(|f| match f {
                        Filter::Overlaps => overlaps(&mods[i]),
                        Filter::Problems => problems(&mods[i]),
                    })
            })
            .collect();
        let on = mods.iter().filter(|m| m.enabled).count();
        let unapplied = self.library.as_ref().is_ok_and(|l| l.needs_build());
        ui.horizontal(|ui| {
            self.filter_menu(ui, &mods, issue_counts);
            ui.label(
                RichText::new(format!(
                    "{on}/{} {} enabled",
                    mods.len(),
                    if mods.len() == 1 { "mod" } else { "mods" }
                ))
                .color(style::TEXT_WEAK),
            );
            if unapplied {
                ui.label(RichText::new("· not applied yet").color(WARN_COLOR))
                    .on_hover_text("Apply to use your changes in TF2");
            }
            // The hint goes when the row has no room for it, rather than
            // running over the rest.
            let hint = RichText::new("Drag mods to reorder. Higher in the list wins.")
                .color(style::TEXT_WEAK)
                .small();
            let galley = egui::WidgetText::from(hint.clone()).into_galley(
                ui,
                Some(egui::TextWrapMode::Extend),
                f32::INFINITY,
                egui::TextStyle::Small,
            );
            if galley.size().x + ui.spacing().item_spacing.x <= ui.available_width() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(hint);
                });
            }
        });
        ui.add_space(2.0);
        if visible.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("No mods match the search or filter.").color(style::TEXT_WEAK));
            });
            return;
        }
        // What Remove does: other profiles that still have each mod.
        let (profile, elsewhere): (String, HashMap<String, String>) = match &self.library {
            Ok(library) => (
                library.active_profile().to_owned(),
                mods.iter()
                    .filter_map(|m| {
                        let others = library.other_profiles_with(&m.id);
                        let verb = if others.len() == 1 { "has" } else { "have" };
                        (!others.is_empty())
                            .then(|| (m.id.clone(), format!("{} still {verb} it", and_list(&others))))
                    })
                    .collect(),
            ),
            Err(_) => Default::default(),
        };
        let remove_hover = |id: &str, confirming: bool| match (elsewhere.get(id), confirming) {
            (None, false) => "Delete this mod from Fastload".to_owned(),
            (None, true) => "Click again to delete this mod from Fastload".to_owned(),
            (Some(others), false) => format!("Take this mod out of {profile}. {others}."),
            (Some(_), true) => format!("Click again to take this mod out of {profile}"),
        };
        let names = |id: &str| {
            mods.iter()
                .find(|m| m.id == id)
                .map_or_else(|| id.to_owned(), |m| m.name.clone())
        };

        let mut action: Option<Action> = None;
        let drag_state_id = egui::Id::unique("mod-card-drag");
        // The card being dragged, if it's in the list, and how.
        let drag: Option<(usize, CardDrag)> = egui::DragAndDrop::payload::<String>(ui.ctx())
            .and_then(|id| visible.iter().copied().find(|&i| mods[i].id == *id))
            .zip(ui.data(|d| d.get_temp::<CardDrag>(drag_state_id)));
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Holding a card near the top or bottom of the list scrolls it,
                // faster the closer to the edge.
                if egui::DragAndDrop::has_payload_of_type::<String>(ui.ctx())
                    && let Some(pointer) = ui.ctx().pointer_interact_pos()
                {
                    const EDGE: f32 = 48.0;
                    let view = ui.clip_rect();
                    let push = if pointer.y < view.top() + EDGE {
                        view.top() + EDGE - pointer.y
                    } else if pointer.y > view.bottom() - EDGE {
                        view.bottom() - EDGE - pointer.y
                    } else {
                        0.0
                    };
                    if push != 0.0 {
                        let dt = ui.input(|i| i.stable_dt).min(0.1);
                        ui.scroll_with_delta_animation(
                            egui::vec2(0.0, push.clamp(-EDGE, EDGE) * 14.0 * dt),
                            egui::style::ScrollAnimation::none(),
                        );
                        ui.ctx().request_repaint();
                    }
                }
                // While dragging, the other cards close up where the dragged
                // one was and open a gap, sliding smoothly, where it would
                // land. The dragged card is drawn last, over the list.
                let list_top = ui.cursor().min;
                let list_width = ui.available_width();
                let spacing = ui.spacing().item_spacing.y;
                let slot_height = |d: &CardDrag| d.height + 2.0 + spacing;
                let gap = |ui: &mut egui::Ui, id: egui::Id, open: bool, height: f32| {
                    let t = ui.ctx().animate_bool_with_time_and_easing(
                        id,
                        open,
                        0.15,
                        egui::emath::easing::cubic_out,
                    );
                    if t > 0.0 {
                        ui.add_space(t * height);
                    }
                };
                // The other listed cards so far: their place in the library,
                // and where they were drawn.
                let mut others: Vec<(usize, egui::Rect)> = Vec::new();
                let order = visible
                    .iter()
                    .copied()
                    .filter(|&i| drag.is_none_or(|(d, _)| d != i))
                    .chain(drag.map(|(d, _)| d));
                for index in order {
                    let m = &mods[index];
                    let being_dragged = drag.is_some_and(|(d, _)| d == index);
                    if let Some((_, d)) = &drag {
                        let height = slot_height(d);
                        if being_dragged {
                            let id = egui::Id::unique(("mod-gap-end", d.session));
                            gap(ui, id, d.slot == others.len(), height);
                        } else {
                            let id = egui::Id::unique(("mod-gap", d.session, m.id.as_str()));
                            gap(ui, id, d.slot == others.len(), height);
                        }
                    }
                    // The whole card can be dragged. Its drag area is registered
                    // before (underneath) the card's controls, so switches and
                    // buttons still get their clicks.
                    let mut card_ui = egui::UiBuilder::new()
                        .id_salt(("mod-card", m.id.as_str()))
                        .sense(egui::Sense::click_and_drag());
                    // The card being moved is drawn on a layer of its own,
                    // lifted above the list, and slid to the pointer below.
                    let drag_layer = egui::LayerId::new(
                        egui::Order::Tooltip,
                        egui::Id::unique(("mod-card-drag", m.id.as_str())),
                    );
                    if let Some((_, d)) = drag.filter(|_| being_dragged) {
                        // Placed at the top of the part of the list on screen
                        // (inside what's already drawn, so it takes no room)
                        // and moved to the pointer below. Not the top of the
                        // list itself: scrolled down, that's above the window,
                        // and moving the layer moves its clip area too, so
                        // the card would stay clipped away.
                        let top = ui.clip_rect().top().max(list_top.y);
                        card_ui = card_ui.layer_id(drag_layer).max_rect(egui::Rect::from_min_size(
                            egui::pos2(list_top.x, top),
                            egui::vec2(list_width, d.height),
                        ));
                    }
                    let row = ui.scope_builder(card_ui, |ui| {
                        ui.style_mut().interaction.selectable_labels = false;
                        let mut frame = style::card(being_dragged, m.enabled);
                        if being_dragged {
                            // Not clipped to the list, and with a shadow so
                            // it looks picked up.
                            ui.set_clip_rect(ui.ctx().content_rect());
                            frame = frame
                                .stroke(egui::Stroke::new(1.5, ACCENT))
                                .shadow(egui::Shadow {
                                    offset: [0, 8],
                                    blur: 18,
                                    spread: 0,
                                    color: Color32::from_black_alpha(140),
                                });
                        }
                        frame.show(ui, |ui| {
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
                                                            app.rename_mod(&id, &name);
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
                                            .on_hover_text(remove_hover(&m.id, confirming))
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
                        let rect = row.response.rect;
                        let state = CardDrag {
                            // Where on the card it was grabbed, so it stays
                            // under the pointer at that spot.
                            grab: ui
                                .input(|i| i.pointer.press_origin())
                                .map_or(rect.height() / 2.0, |p| p.y - rect.top()),
                            height: rect.height(),
                            slot: visible.iter().take_while(|&&i| i != index).count(),
                            session: ui.input(|i| i.time).to_bits(),
                        };
                        ui.data_mut(|d| d.insert_temp(drag_state_id, state));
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
                                &remove_hover,
                            ) {
                                action = Some(picked);
                            }
                        });
                    if let Some((_, mut d)) = drag.filter(|_| being_dragged) {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                        let rect = row.response.rect;
                        // Move the lifted card up and down with the pointer,
                        // keeping it within the list.
                        let view = ui.clip_rect();
                        let half = d.height / 2.0;
                        let top = ui.ctx().pointer_interact_pos().map_or(rect.top(), |p| {
                            (p.y - d.grab)
                                .clamp(view.top() - half, (view.bottom() - half).max(view.top() - half))
                        });
                        ui.ctx().transform_layer_shapes(
                            drag_layer,
                            egui::emath::TSTransform::from_translation(egui::vec2(
                                0.0,
                                top - rect.top(),
                            )),
                        );
                        // It lands below every card whose middle it's past.
                        let middle = top + half;
                        d.slot = others.iter().filter(|(_, r)| r.center().y < middle).count();
                        ui.data_mut(|data| data.insert_temp(drag_state_id, d));

                        if ui.input(|i| i.pointer.any_released())
                            && !others.is_empty()
                        {
                            let to = match others.get(d.slot) {
                                Some(&(below, _)) => below,
                                None => others[others.len() - 1].0 + 1,
                            };
                            let to = if index < to { to - 1 } else { to };
                            if to != index {
                                let id = m.id.clone();
                                action = Some(Box::new(move |app: &mut Self| {
                                    app.change_library(|l| l.move_to(&id, to));
                                }));
                            }
                        }
                    } else {
                        if drag.is_none() && row.response.contains_pointer() {
                            ui.painter().rect_stroke(
                                row.response.rect,
                                8.0,
                                egui::Stroke::new(1.0, egui::Color32::from_rgb(0x44, 0x4B, 0x59)),
                                egui::StrokeKind::Inside,
                            );
                        }
                        others.push((index, row.response.rect));
                        ui.add_space(2.0);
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

    /// The Filter dropdown: pick one or more types of mod (skyboxes, sounds
    /// and so on) to show only mods of those types.
    /// The Filter button and its menu: overlaps and issues, then types.
    /// `issue_counts` is how many mods each issue filter would show.
    fn filter_menu(
        &mut self,
        ui: &mut egui::Ui,
        mods: &[mods::Mod],
        issue_counts: [(Filter, usize); 2],
    ) {
        let mut counts: std::collections::BTreeMap<Kind, usize> = Default::default();
        for m in mods {
            for kind in &m.kinds {
                *counts.entry(*kind).or_default() += 1;
            }
        }
        let issue_name = |f: Filter, n: usize| match f {
            Filter::Overlaps if n == 1 => "1 overlap".to_owned(),
            Filter::Overlaps => format!("{n} overlaps"),
            Filter::Problems if n == 1 => "1 mod with issues".to_owned(),
            Filter::Problems => format!("{n} mods with issues"),
        };
        let picked = self.kind_filter.len() + self.filter.len();
        let label = if picked == 0 { "Filter".to_owned() } else { format!("Filter · {picked}") };
        let response = style::icon_button(ui, style::Icon::Funnel, Some(&label));
        // A dot in the corner while any mod has issues or overlaps, since
        // they're only listed in the menu.
        let worst = if issue_counts[1].1 > 0 {
            Some(ERR_COLOR)
        } else if issue_counts[0].1 > 0 {
            Some(WARN_COLOR)
        } else {
            None
        };
        if let Some(color) = worst {
            let at = response.rect.right_top() + egui::vec2(-3.0, 3.0);
            ui.painter().circle_filled(at, 4.0, color);
            ui.painter()
                .circle_stroke(at, 4.0, egui::Stroke::new(1.5, style::BG));
        }
        let response = if picked > 0 {
            // Outlined in the accent colour while it's narrowing the list.
            ui.painter().rect_stroke(
                response.rect,
                6.0,
                egui::Stroke::new(1.0, ACCENT),
                egui::StrokeKind::Inside,
            );
            let names: Vec<String> = self
                .filter
                .iter()
                .map(|f| match f {
                    Filter::Overlaps => "overlaps".to_owned(),
                    Filter::Problems => "issues".to_owned(),
                })
                .chain(self.kind_filter.iter().map(Kind::to_string))
                .collect();
            response.on_hover_text(format!("Showing only: {}", names.join(", ")))
        } else {
            let issues: Vec<String> = issue_counts
                .iter()
                .filter(|(_, n)| *n > 0)
                .map(|(f, n)| issue_name(*f, *n))
                .collect();
            response.on_hover_text(if issues.is_empty() {
                "Show only some mods".to_owned()
            } else {
                format!("Show only some mods. {}.", and_list(&issues.iter().map(String::as_str).collect::<Vec<_>>()))
            })
        };
        let heading = |ui: &mut egui::Ui, text: &str, show_all: bool| -> bool {
            let mut clicked = false;
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                ui.label(RichText::new(text).color(style::TEXT_WEAK).size(12.5).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(4.0);
                    clicked = show_all
                        && ui
                            .link(RichText::new("Show all").size(12.5))
                            .on_hover_text("Stop filtering")
                            .clicked();
                });
            });
            ui.add_space(4.0);
            clicked
        };
        // Stays open while picking, so several can be picked at once.
        egui::Popup::menu(&response)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .width(300.0)
            .show(|ui| {
                ui.set_width(300.0);
                ui.add_space(2.0);
                if heading(ui, "Show mods with", picked > 0) {
                    self.filter.clear();
                    self.kind_filter.clear();
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                    for (filter, n) in issue_counts {
                        let (text, color, hover) = match filter {
                            Filter::Overlaps => (
                                "Overlaps",
                                WARN_COLOR,
                                "Mods that change the same files as another mod. The one \
                                 higher in the list wins.",
                            ),
                            Filter::Problems => (
                                "Issues",
                                ERR_COLOR,
                                "Mods with problems that show in game, like missing textures \
                                 or broken models. Right-click a mod to see what Fastload can fix.",
                            ),
                        };
                        let on = self.filter.contains(&filter);
                        let chip = ui.add_enabled_ui(n > 0, |ui| {
                            style::toggle_chip(ui, text, n, color, on)
                        });
                        let chip = chip.inner.on_hover_text(hover).on_disabled_hover_text(
                            match filter {
                                Filter::Overlaps => "No mods overlap",
                                Filter::Problems => "No mods have issues",
                            },
                        );
                        if chip.clicked() {
                            if on {
                                self.filter.remove(&filter);
                            } else {
                                self.filter.insert(filter);
                            }
                        }
                    }
                });
                // Nothing to narrow down when every mod is the same single type.
                if counts.len() > 1 || !self.kind_filter.is_empty() {
                    ui.add_space(8.0);
                    heading(ui, "Show mods that change", false);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                        for (kind, n) in &counts {
                            let on = self.kind_filter.contains(kind);
                            if style::toggle_chip(ui, &kind.to_string(), *n, kind_color(*kind), on)
                                .on_hover_text(kind.description())
                                .clicked()
                            {
                                if on {
                                    self.kind_filter.remove(kind);
                                } else {
                                    self.kind_filter.insert(*kind);
                                }
                            }
                        }
                    });
                }
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "A mod shows if it matches a choice in each section you use.",
                    )
                    .color(style::TEXT_WEAK)
                    .small(),
                );
            });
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
                // The Apply area, at the bottom; the pages take the rest.
                egui::Panel::bottom("apply-area")
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(egui::Frame::new())
                    .show(ui, |ui| self.apply_panel(ui));
                ui.add_space(4.0);
                let mut pages = vec![
                    (Page::Mods, "Mods", Some(count)),
                    (Page::Particles, "Particles", None),
                    (Page::Competitive, "Competitive", None),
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
                        if page == Page::Competitive {
                            self.open_competitive();
                        }
                        if self.page != page {
                            log::debug!("opened {label}");
                        }
                        self.page = page;
                    }
                }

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
                    let scanning = self.scanning(ScanFor::Dialog);
                    let label = if scanning { "Scanning tf/custom…" } else { "Scan tf/custom" };
                    if ui.add_enabled(ready && !scanning, egui::Button::new(label)).clicked() {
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
                         main menu so custom assets can stay loaded on Valve casual servers. \
                         Particles and skyboxes that fit are also written over TF2's own copies \
                         inside tf2_misc, with a backup of each.",
                    )
                    .color(style::TEXT_WEAK),
                );
                ui.add_space(8.0);
                self.launch_option_ui(ui);
                ui.add_space(8.0);
                let ready = self.install.is_some() && self.job.is_none();
                let status_text = match (&self.install, self.tf2_files.gameinfo) {
                    (None, _) => "No TF2 folder",
                    (Some(_), Some(mods::GameinfoState::Patched)) => {
                        "gameinfo.txt: patched for casual"
                    }
                    (Some(_), Some(mods::GameinfoState::Stock)) => {
                        "gameinfo.txt: stock (not patched yet)"
                    }
                    (Some(_), Some(mods::GameinfoState::Unknown)) => {
                        "gameinfo.txt: changed by something else"
                    }
                    (Some(_), None) if self.tf2_files.running.is_some() => "gameinfo.txt: checking",
                    (Some(_), None) => "gameinfo.txt: can't read",
                };
                ui.label(RichText::new(status_text).color(style::TEXT_WEAK).small());
                ui.add_space(2.0);
                self.put_back_button(ui, ready);
            });

            if let Ok(library) = &mut self.library {
                style::section(ui, "Skyboxes");
                let mut error = None;
                style::card(false, true).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let mut on = library.skybox_everywhere();
                        if style::toggle(ui, &mut on).changed()
                            && let Err(e) = library.set_skybox_everywhere(on)
                        {
                            error = Some(format!("Couldn't save the setting: {e:#}"));
                        }
                        ui.label("Skybox mods replace the sky on every map");
                    });
                    ui.label(
                        RichText::new(
                            "A skybox mod is made for one of TF2's skies, so on its own it only \
                             shows on the maps that use that sky. With this on, the sky from the \
                             highest skybox mod in your list shows on every map. Apply to use \
                             the change.",
                        )
                        .color(style::TEXT_WEAK),
                    );
                });
                if let Some(error) = error {
                    self.status = Status::error(error);
                }
            }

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

    /// Settings → Casual: undo Apply's changes to TF2's own files. Asks
    /// "Are you sure?" first.
    fn put_back_button(&mut self, ui: &mut egui::Ui, ready: bool) {
        const CONFIRM_FOR: std::time::Duration = std::time::Duration::from_secs(3);
        if let Some(since) = self.confirm_put_back {
            match CONFIRM_FOR.checked_sub(since.elapsed()) {
                Some(left) => ui.ctx().request_repaint_after(left),
                None => self.confirm_put_back = None,
            }
        }
        let blocked = if self.install.is_none() {
            Some("Find TF2 first")
        } else if self.tf2_running {
            Some("Close TF2 first")
        } else if !ready {
            Some("Wait until Fastload is done")
        } else {
            None
        };
        let confirming = self.confirm_put_back.is_some();
        let button = if confirming {
            egui::Button::new(RichText::new("Are you sure?").color(ERR_COLOR))
        } else {
            egui::Button::new("Put TF2's files back")
        };
        let response = ui
            .add_enabled(blocked.is_none(), button)
            .on_hover_text(if confirming {
                "Click again to undo Apply's changes to TF2's own files"
            } else {
                "Undo every change Apply made to TF2's own files: gameinfo.txt, and the \
                 particles and skyboxes written inside tf2_misc. Your mods stay in Fastload."
            })
            .on_disabled_hover_text(blocked.unwrap_or_default());
        if response.clicked() {
            if confirming {
                self.confirm_put_back = None;
                self.put_back(ui.ctx());
            } else {
                self.confirm_put_back = Some(std::time::Instant::now());
            }
        }
    }

    /// Why Apply can't run right now, if it can't.
    fn apply_blocked(&self) -> Option<&'static str> {
        if self.install.is_none() {
            Some("Find TF2 first")
        } else if self.tf2_running {
            Some("Close TF2 to apply")
        } else {
            None
        }
    }

    /// The bottom of the sidebar: the last message, then the profile picker
    /// right above the Apply button.
    fn apply_panel(&mut self, ui: &mut egui::Ui) {
        // The last message, kept short; hover for all of it.
        if let Some(status) = &self.status {
            let short: String = if status.text.chars().count() > 150 {
                status.text.chars().take(149).chain(std::iter::once('…')).collect()
            } else {
                status.text.clone()
            };
            ui.add(egui::Label::new(RichText::new(short).color(status.color).small()).wrap())
                .on_hover_text(&status.text);
            ui.add_space(10.0);
        }
        self.profile_picker(ui);
        ui.add_space(8.0);

        let Ok(library) = &self.library else { return };
        let needs_build = library.needs_build();
        let competitive = library.competitive();
        let on = library
            .mods()
            .iter()
            .filter(|m| m.enabled && (!competitive || m.kept_in_competitive()))
            .count();
        let state = if let Some(job) = &self.job {
            style::ApplyState::Busy(job.button, job.label.clone())
        } else if let Some(why) = self.apply_blocked() {
            style::ApplyState::Blocked(why)
        } else if needs_build {
            style::ApplyState::Ready
        } else {
            style::ApplyState::Done(if competitive {
                format!("TF2 is up to date: competitive mode, {on} kept")
            } else {
                format!("TF2 is up to date: {on} {} on", if on == 1 { "mod" } else { "mods" })
            })
        };
        if style::apply_button(ui, &state).clicked() {
            self.build(ui.ctx());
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
        if self.launch.poll() && self.check_launch_after_apply && self.job.is_none() {
            self.launch_after_apply();
        }
        self.poll_job(&ctx);
        self.poll_scans();
        self.poll_backup_deletes();
        self.poll_particles();
        self.poll_updates();
        self.update_checks(&ctx);
        self.update_tf2_files(&ctx);
        // See every couple of seconds whether TF2 is running.
        const TF2_CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(2);
        if self.tf2_checked.is_none_or(|t| t.elapsed() >= TF2_CHECK_EVERY) {
            let running = tf2::is_running();
            if running != self.tf2_running {
                log::info!("TF2 {}", if running { "started" } else { "closed" });
                self.tf2_files.due = true;
            }
            self.tf2_running = running;
            self.tf2_checked = Some(std::time::Instant::now());
            self.check_vpk_in_place();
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
                (Ok(_), Page::Competitive) => self.competitive_page(ui),
                (Ok(_), Page::Settings) => self.settings_page(ui),
            });

        self.restore_dialog(&ctx);
        self.scan_dialog(&ctx);
        self.profile_import_dialog(&ctx);
        self.paint_drop_hint(&ctx);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, SETTINGS_KEY, &self.settings);
    }
}

/// What an Apply did, for the log.
fn applied_summary(report: &BuildReport) -> String {
    let mods = |n: usize| format!("{n} {}", if n == 1 { "mod" } else { "mods" });
    if let Some(put_back) = &report.competitive {
        let mut text = if report.removed {
            "Competitive mode applied: no mods kept, so Fastload's VPK was removed.".to_owned()
        } else {
            format!(
                "Competitive mode applied: {} kept ({} {}).",
                mods(report.mods),
                report.files,
                plural(report.files)
            )
        };
        if put_back.gameinfo {
            text.push_str(" Put back gameinfo.txt.");
        }
        if put_back.files > 0 {
            text.push_str(&format!(
                " Put back {} {} inside tf2_misc.",
                put_back.files,
                plural(put_back.files)
            ));
        }
        return text;
    }
    if report.removed {
        return "Nothing to apply, so Fastload's VPK was removed from tf/custom.".to_owned();
    }
    let mut text = format!(
        "Applied {} ({} {}, {}).",
        mods(report.mods),
        report.files,
        plural(report.files),
        format_bytes(report.bytes),
    );
    if report.gameinfo_patched {
        text.push_str(" gameinfo.txt patched for casual.");
    }
    if report.precached_models > 0 {
        text.push_str(&format!(" {} models chained for casual.", report.precached_models));
    }
    if let Some(sky) = &report.sky_everywhere {
        text.push_str(&format!(" The {sky} sky is on every map."));
    }
    if report.vgui_materials > 0 {
        text.push_str(&format!(" {} materials on the menu preload.", report.vgui_materials));
    }
    if report.valve_rc.written {
        text.push_str(" Other mods' valve.rc files still run, then the launch options.");
    }
    text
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
    remove_hover: &dyn Fn(&str, bool) -> String,
) -> Option<Action> {
    let mut picked: Option<Action> = None;
    ui.set_min_width(250.0);
    ui.set_max_width(320.0);
    ui.spacing_mut().item_spacing.y = 0.0;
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
    // A first click asks "Are you sure?" in place; the second does it.
    let ask_first = |label: &str, then: Box<dyn FnOnce(&mut FastloadApp)>| -> Action {
        let (id, label) = (m.id.clone(), label.to_owned());
        if confirming(&label) {
            Box::new(move |app: &mut FastloadApp| {
                app.confirm_fix = None;
                then(app);
            })
        } else {
            Box::new(move |app: &mut FastloadApp| {
                app.confirm_fix = Some((id, label, std::time::Instant::now()));
            })
        }
    };

    // The mod it's for.
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add(egui::Label::new(RichText::new(&m.name).strong().color(style::TEXT)).truncate());
            ui.label(
                RichText::new(format!(
                    "{} {} · {}",
                    m.files,
                    plural(m.files),
                    format_bytes(m.bytes)
                ))
                .color(style::TEXT_WEAK)
                .small(),
            );
        });
    });
    style::menu_separator(ui);

    if fixes.is_empty() {
        let text = if report.is_none() && checking {
            "Checking for problems…"
        } else if report.is_some_and(|r| !r.is_clean()) {
            "Fastload can't fix these problems by itself"
        } else {
            "No problems to fix"
        };
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.label(RichText::new(text).color(style::TEXT_WEAK).small());
        });
        ui.add_space(4.0);
    } else {
        style::menu_heading(ui, "FIX");
        // (label, fixes it applies)
        let mut entries: Vec<(String, Vec<check::Fix>)> =
            fixes.iter().map(|f| (f.label.clone(), vec![f.clone()])).collect();
        if fixes.len() > 1 {
            entries.push(("Fix all of the above".to_owned(), fixes.clone()));
        }
        for (label, todo) in entries {
            let sure = confirming(&label);
            let hover = match todo.as_slice() {
                [one] if one.action == check::FixAction::Unnest => {
                    "Moves these files up out of the doubled folder"
                }
                [one] if one.action == check::FixAction::MissingTextures => {
                    "Takes the missing textures out of these materials, so they don't show \
                     as a checkerboard. Glowing effects are hidden instead, and models draw \
                     without that texture."
                }
                [_] => "Deletes these files from Fastload's copy of the mod",
                _ => "Applies every fix in this list",
            };
            let (text, color) = if sure {
                ("Are you sure? Click again", Some(ERR_COLOR))
            } else {
                (label.as_str(), None)
            };
            if style::menu_item(ui, style::Icon::Wrench, text, color)
                .on_hover_text(hover)
                .clicked()
            {
                if sure {
                    ui.close();
                }
                let id = m.id.clone();
                picked = Some(ask_first(
                    &label,
                    Box::new(move |app| {
                        app.change_library(|l| {
                            for fix in &todo {
                                l.fix(&id, fix)?;
                            }
                            Ok(())
                        });
                    }),
                ));
            }
        }
    }

    style::menu_separator(ui);
    if style::menu_item(ui, style::Icon::Power, if m.enabled { "Turn off" } else { "Turn on" }, None)
        .clicked()
    {
        ui.close();
        let (id, on) = (m.id.clone(), !m.enabled);
        picked = Some(Box::new(move |app: &mut FastloadApp| {
            app.change_library(|l| l.set_enabled(&id, on));
        }));
    }
    if style::menu_item(ui, style::Icon::Pencil, "Rename", None).clicked() {
        ui.close();
        let (id, name) = (m.id.clone(), m.name.clone());
        picked = Some(Box::new(move |app: &mut FastloadApp| {
            app.renaming = Some((id, name));
            app.focus_rename = true;
        }));
    }
    if style::menu_item(ui, style::Icon::Folder, "Show files", None)
        .on_hover_text("Open Fastload's copy of this mod")
        .clicked()
    {
        ui.close();
        let id = m.id.clone();
        picked = Some(Box::new(move |app: &mut FastloadApp| {
            if let Ok(library) = &app.library {
                let dir = library.mod_dir(&id);
                app.open_in_file_manager(&dir);
            }
        }));
    }

    style::menu_separator(ui);
    let sure = confirming("Remove");
    let text = if sure { "Are you sure? Click again" } else { "Remove" };
    if style::menu_item(ui, style::Icon::Trash, text, Some(ERR_COLOR))
        .on_hover_text(remove_hover(&m.id, sure))
        .clicked()
    {
        if sure {
            ui.close();
        }
        let id = m.id.clone();
        picked = Some(ask_first(
            "Remove",
            Box::new(move |app| app.change_library(|l| l.remove(&id))),
        ));
    }
    ui.add_space(2.0);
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
    let color = kind_color(kind);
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

/// The colour of a type's tag and filter chip.
fn kind_color(kind: Kind) -> Color32 {
    match kind {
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
    }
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

/// "A", "A and B", "A, B and C".
fn and_list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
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
