//! The mod library: mods the user has added, their load order and which are
//! turned on.
//!
//! On disk (in [`Library::default_dir`]):
//!
//! ```text
//! library.json        names, order, on/off, sizes, last build
//! mods/<id>/...       each mod's files, already in TF2's layout
//!                     (materials/, models/, particles/, sound/, …)
//! .staging/           imports in progress; cleared on startup
//! ```
//!
//! Load order: the first mod in the list has the highest priority. When two
//! turned-on mods contain the same file, the one higher in the list wins.

mod autoload;
mod build;
pub mod gameinfo;
mod import;
mod particle_patch;
mod particles;
mod preload;
mod quickprecache;
mod relocate;
mod sound_bypass;
mod originals;
mod scan;
mod vgui;
use particles::Layer;
pub use particles::{EffectChoices, EffectOption, ParticlePreview, Selections};

#[cfg(test)]
mod tests;

pub use autoload::LAUNCH_OPTION as PRELOAD_LAUNCH_OPTION;
pub use build::{
    BuildPlan, BuildReport, Conflicts, ModConflicts, OUTPUT_NAME, casual_preloader_installed,
};
pub use gameinfo::State as GameinfoState;
pub use import::{EXTENSIONS as IMPORT_EXTENSIONS, PreparedMod, prepare_import};
pub use originals::{BackupSet, list_backups, move_originals, restore};
pub use scan::{Unmanaged, is_left_alone, scan_custom};

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// Top-level folders a TF2 mod can contain. Anything else in a mod is ignored.
pub const ROOT_FOLDERS: &[&str] = &[
    "cfg",
    "classes",
    "expressions",
    "maps",
    "materials",
    "media",
    "models",
    "particles",
    "resource",
    "scenes",
    "scripts",
    "servers",
    "sound",
];

const LIBRARY_FILE: &str = "library.json";
const LIBRARY_VERSION: u32 = 3;

/// What a mod changes, worked out from its files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Kind {
    Hud,
    Particles,
    Animations,
    Players,
    Weapons,
    Cosmetics,
    Models,
    Skybox,
    Lightmap,
    Crosshairs,
    Textures,
    Sounds,
    VoiceLines,
    Hitsounds,
    Scripts,
    Config,
    Other,
}

impl Kind {
    /// What the label means, for tooltips.
    pub fn description(self) -> &'static str {
        match self {
            Kind::Hud => "Replaces TF2's menus or in-game interface",
            Kind::Particles => "Changes particle effects (particles/)",
            Kind::Animations => "Changes animations (animation-only models or .ani files)",
            Kind::Players => "Changes player models or skins (models/player)",
            Kind::Weapons => "Changes weapon models or skins (models/weapons)",
            Kind::Cosmetics => "Changes cosmetics (models/player/items, workshop items)",
            Kind::Models => "Changes other models, like props",
            Kind::Skybox => "Changes the sky (materials/skybox)",
            Kind::Lightmap => "Changes how players, weapons and buildings are lit (lightwarp textures)",
            Kind::Crosshairs => "Adds or changes crosshairs (materials/vgui/crosshairs)",
            Kind::Textures => "Changes other textures or materials",
            Kind::Sounds => "Changes sounds",
            Kind::VoiceLines => "Changes voice lines (sound/vo)",
            Kind::Hitsounds => "Changes the hitsound or killsound (sound/ui)",
            Kind::Scripts => "Changes game scripts",
            Kind::Config => "Adds config files (cfg/)",
            Kind::Other => "Changes other files, like maps or menu backgrounds",
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Kind::Hud => "HUD",
            Kind::Particles => "Particles",
            Kind::Animations => "Animations",
            Kind::Players => "Player models",
            Kind::Weapons => "Weapons",
            Kind::Cosmetics => "Cosmetics",
            Kind::Models => "Models",
            Kind::Skybox => "Skybox",
            Kind::Lightmap => "Lightmap",
            Kind::Crosshairs => "Crosshairs",
            Kind::Textures => "Textures",
            Kind::Sounds => "Sounds",
            Kind::VoiceLines => "Voice lines",
            Kind::Hitsounds => "Hitsounds",
            Kind::Scripts => "Scripts",
            Kind::Config => "Config",
            Kind::Other => "Other",
        })
    }
}

/// One mod in the library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mod {
    /// Folder name under `mods/`. Stable for the mod's lifetime.
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// File or folder name it was added from.
    pub source: String,
    /// Unix seconds.
    pub added: u64,
    /// Unix seconds; changes when the mod is re-added with new files.
    pub updated: u64,
    pub files: usize,
    pub bytes: u64,
    pub kinds: Vec<Kind>,
    #[serde(default, skip_serializing_if = "Selections::is_empty")]
    pub particles: Selections,
    /// The folder or VPK in `tf/custom` this mod was added from, if any.
    /// Applying moves that original out of `tf/custom` so it doesn't load twice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_origin: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct LibraryFile {
    version: u32,
    mods: Vec<Mod>,
    /// Fingerprint of the mods the last successful build contained.
    last_build: Option<String>,
}

#[derive(Debug)]
pub struct Library {
    root: PathBuf,
    mods: Vec<Mod>,
    last_build: Option<String>,
}

impl Library {
    /// `%APPDATA%\Fastload\library` on Windows, `~/.local/share/fastload/library` elsewhere.
    /// The `FASTLOAD_LIBRARY` environment variable overrides it (handy for testing).
    pub fn default_dir() -> Option<PathBuf> {
        if let Some(dir) = std::env::var_os("FASTLOAD_LIBRARY") {
            return Some(PathBuf::from(dir));
        }
        let base = if cfg!(windows) {
            PathBuf::from(std::env::var_os("APPDATA")?).join("Fastload")
        } else if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
            PathBuf::from(xdg).join("fastload")
        } else {
            PathBuf::from(std::env::var_os("HOME")?).join(".local/share/fastload")
        };
        Some(base.join("library"))
    }

    /// Opens (or creates) the library at `root`.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        fs::create_dir_all(root.join("mods"))
            .with_context(|| format!("can't create {}", root.display()))?;

        // Leftovers from imports that never finished.
        let staging = root.join(".staging");
        if staging.exists() {
            let _ = fs::remove_dir_all(&staging);
        }

        let file = root.join(LIBRARY_FILE);
        let saved: LibraryFile = match fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("{} is damaged", file.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => LibraryFile::default(),
            Err(e) => return Err(e).with_context(|| format!("can't read {}", file.display())),
        };
        if saved.version > LIBRARY_VERSION {
            bail!("the library was saved by a newer version of Fastload");
        }

        let mut library = Self {
            root,
            mods: saved.mods,
            last_build: saved.last_build,
        };
        // Drop entries whose files were deleted by hand.
        let before = library.mods.len();
        library
            .mods
            .retain(|m| library.root.join("mods").join(&m.id).is_dir());
        // Labels get better over time, so work them out again from the files.
        let mods_dir = library.root.join("mods");
        let mut relabeled = false;
        for m in &mut library.mods {
            if let Ok(kinds) = import::detect_kinds(&mods_dir.join(&m.id))
                && kinds != m.kinds
            {
                m.kinds = kinds;
                relabeled = true;
            }
        }
        if library.mods.len() != before || relabeled {
            library.save()?;
        }
        Ok(library)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where a mod's files live.
    pub fn mod_dir(&self, id: &str) -> PathBuf {
        self.root.join("mods").join(id)
    }

    /// All mods in load order (highest priority first).
    pub fn mods(&self) -> &[Mod] {
        &self.mods
    }

    pub fn get(&self, id: &str) -> Option<&Mod> {
        self.mods.iter().find(|m| m.id == id)
    }

    fn index_of(&self, id: &str) -> Result<usize> {
        self.mods
            .iter()
            .position(|m| m.id == id)
            .with_context(|| format!("no mod with id {id}"))
    }

    fn save(&self) -> Result<()> {
        let file = LibraryFile {
            version: LIBRARY_VERSION,
            mods: self.mods.clone(),
            last_build: self.last_build.clone(),
        };
        let json = serde_json::to_vec_pretty(&file)?;
        let path = self.root.join(LIBRARY_FILE);
        let temp = self.root.join(format!("{LIBRARY_FILE}.tmp"));
        fs::write(&temp, json).with_context(|| format!("can't write {}", temp.display()))?;
        fs::rename(&temp, &path).with_context(|| format!("can't write {}", path.display()))
    }

    /// Adds prepared mods to the top of the list, turned on. A mod with the
    /// same name as an existing one replaces its files instead, keeping its
    /// place and on/off state. Returns the ids, in the order given.
    pub fn add(&mut self, prepared: Vec<PreparedMod>) -> Result<Vec<String>> {
        let now = unix_now();
        let mut ids = Vec::new();
        for (i, p) in prepared.into_iter().enumerate() {
            let existing = self
                .mods
                .iter()
                .position(|m| m.name.eq_ignore_ascii_case(&p.name));
            let id = match existing {
                Some(index) => self.mods[index].id.clone(),
                None => self.unique_id(&p.name),
            };

            // Swap the new files in, keeping the old ones until that worked.
            let dest = self.mod_dir(&id);
            let old = self.root.join(".staging").join(format!("{id}.old"));
            if dest.exists() {
                fs::create_dir_all(old.parent().unwrap())?;
                fs::rename(&dest, &old)
                    .with_context(|| format!("can't replace {}", dest.display()))?;
            }
            if let Err(e) = fs::rename(&p.staged, &dest) {
                if old.exists() {
                    let _ = fs::rename(&old, &dest);
                }
                return Err(e).with_context(|| format!("can't move {} into the library", p.name));
            }
            if old.exists() {
                let _ = fs::remove_dir_all(&old);
            }

            match existing {
                Some(index) => {
                    let m = &mut self.mods[index];
                    m.source = p.source;
                    // Always moves forward, so a rebuild is flagged even when
                    // a mod is updated twice within one second.
                    m.updated = now.max(m.updated + 1);
                    m.files = p.files;
                    m.bytes = p.bytes;
                    m.kinds = p.kinds;
                }
                None => {
                    let m = Mod {
                        id: id.clone(),
                        name: p.name,
                        enabled: true,
                        source: p.source,
                        added: now,
                        updated: now,
                        files: p.files,
                        bytes: p.bytes,
                        kinds: p.kinds,
                        particles: Selections::new(),
                        custom_origin: None,
                    };
                    // Keep several mods from one import in their own order.
                    self.mods.insert(i.min(self.mods.len()), m);
                }
            }
            ids.push(id);
        }
        self.save()?;
        Ok(ids)
    }

    /// Records that these mods were added from `name` in `tf/custom`.
    pub fn set_custom_origin(&mut self, ids: &[String], name: &str) -> Result<()> {
        for m in self.mods.iter_mut().filter(|m| ids.contains(&m.id)) {
            m.custom_origin = Some(name.to_owned());
        }
        self.save()
    }

    /// The `tf/custom` items the library's mods were added from.
    pub fn custom_origins(&self) -> Vec<String> {
        let mut names: Vec<String> =
            self.mods.iter().filter_map(|m| m.custom_origin.clone()).collect();
        names.sort();
        names.dedup();
        names
    }

    /// Where originals moved out of `tf/custom` are kept, next to the library.
    pub fn backup_dir(&self) -> PathBuf {
        self.root.parent().unwrap_or(&self.root).join("tf-custom-backups")
    }

    /// Removes a mod and deletes its files from the library.
    pub fn remove(&mut self, id: &str) -> Result<()> {
        let index = self.index_of(id)?;
        let dir = self.mod_dir(id);
        if dir.exists() {
            fs::remove_dir_all(&dir).with_context(|| format!("can't delete {}", dir.display()))?;
        }
        self.mods.remove(index);
        self.save()
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<()> {
        let index = self.index_of(id)?;
        self.mods[index].enabled = enabled;
        self.save()
    }

    /// Changes one particle choice and saves. See [`Self::select_particles`].
    pub fn select_particle(
        &mut self,
        id: &str,
        path: &str,
        name: &str,
        removal: bool,
        selected: bool,
    ) -> Result<()> {
        let pick = (id.to_owned(), path.to_owned(), name.to_owned(), removal, selected);
        self.select_particles(&[pick])
    }

    /// Applies several particle choices and saves once. Each pick is
    /// (mod id, collection path, effect name, removal, selected). An effect
    /// a mod supplies is used unless it's deselected; a stock effect a mod
    /// leaves out is only removed if `removal` and `selected` are both set.
    /// Nothing changes if any pick is invalid or saving fails.
    pub fn select_particles(&mut self, picks: &[(String, String, String, bool, bool)]) -> Result<()> {
        let old: Vec<Selections> = self.mods.iter().map(|m| m.particles.clone()).collect();
        let restore = |library: &mut Self| {
            for (m, particles) in library.mods.iter_mut().zip(old.iter().cloned()) {
                m.particles = particles;
            }
        };
        for (id, path, name, removal, selected) in picks {
            let i = match self.index_of(id) {
                Ok(i) => i,
                Err(e) => {
                    restore(self);
                    return Err(e);
                }
            };
            let selections = &mut self.mods[i].particles;
            let picks = selections.entry(path.clone()).or_default();
            let (set, keep) = if *removal {
                (&mut picks.removed, *selected)
            } else {
                (&mut picks.disabled, !*selected)
            };
            if keep {
                set.insert(name.clone());
            } else {
                set.remove(name);
            }
            if picks.disabled.is_empty() && picks.removed.is_empty() {
                selections.remove(path);
            }
        }
        if let Err(error) = self.save() {
            restore(self);
            return Err(error);
        }
        Ok(())
    }

    pub fn rename(&mut self, id: &str, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            bail!("a mod needs a name");
        }
        let index = self.index_of(id)?;
        self.mods[index].name = name.to_owned();
        self.save()
    }

    /// Applies a compatibility checker fix to a mod's files. Returns how many
    /// files it changed.
    pub fn fix(&mut self, id: &str, fix: &crate::check::Fix) -> Result<usize> {
        use crate::check::FixAction;
        let index = self.index_of(id)?;
        let dir = self.mod_dir(id);
        // Paths are lowercase; find each file's real name on disk.
        let on_disk: std::collections::HashMap<String, PathBuf> =
            walk_files(&dir)?.into_iter().collect();
        if fix.action == FixAction::Remove
            && on_disk.keys().all(|rel| fix.files.contains(rel))
        {
            bail!("that would leave {} with no files. Remove the mod instead", self.mods[index].name);
        }

        let mut changed = 0;
        for rel in &fix.files {
            let Some(path) = on_disk.get(rel) else { continue };
            match fix.action {
                FixAction::Remove => {
                    fs::remove_file(path)
                        .with_context(|| format!("can't remove {}", path.display()))?;
                }
                FixAction::Unnest => {
                    // materials/materials/x -> materials/x
                    let Some((_, inner)) = rel.split_once('/') else { continue };
                    if on_disk.contains_key(inner) {
                        log::warn!("{rel}: {inner} already exists in the mod; left alone");
                        continue;
                    }
                    let target = dir.join(inner);
                    fs::create_dir_all(target.parent().expect("has a folder"))?;
                    fs::rename(path, &target)
                        .with_context(|| format!("can't move {}", path.display()))?;
                }
            }
            remove_empty_parents(&dir, path);
            changed += 1;
        }

        let files = walk_files(&dir)?;
        let m = &mut self.mods[index];
        m.files = files.len();
        m.bytes = files
            .iter()
            .map(|(_, path)| fs::metadata(path).map_or(0, |meta| meta.len()))
            .sum();
        m.kinds = import::detect_kinds(&dir)?;
        // A rebuild is needed, and the checker looks again.
        m.updated = unix_now().max(m.updated + 1);
        log::info!("fixed {}: {} ({changed} changed)", m.name, fix.label);
        self.save()?;
        Ok(changed)
    }

    /// Moves a mod to `to` in the load order (0 = highest priority).
    pub fn move_to(&mut self, id: &str, to: usize) -> Result<()> {
        let from = self.index_of(id)?;
        let m = self.mods.remove(from);
        self.mods.insert(to.min(self.mods.len()), m);
        self.save()
    }

    /// Identifies the turned-on mods and their versions, in order.
    fn fingerprint(&self) -> String {
        self.mods
            .iter()
            .filter(|m| m.enabled)
            .map(|m| {
                if m.kinds.contains(&Kind::Particles) || !m.particles.is_empty() {
                    format!(
                        "{}@{}:pcf2:{}",
                        m.id,
                        m.updated,
                        serde_json::to_string(&m.particles).expect("string keys")
                    )
                } else {
                    format!("{}@{}", m.id, m.updated)
                }
            })
            .collect::<Vec<_>>()
            .join("|")
    }

    /// True when the mods in TF2 don't match the library: something was
    /// added, removed, reordered or switched since the last build.
    pub fn needs_build(&self) -> bool {
        self.fingerprint() != self.last_build.clone().unwrap_or_default()
    }

    /// Records that `plan` was built successfully.
    pub fn mark_built(&mut self, plan: &BuildPlan) -> Result<()> {
        self.last_build = Some(plan.fingerprint.clone());
        self.save()
    }

    /// What a build would contain right now.
    pub fn build_plan(&self) -> BuildPlan {
        BuildPlan::new(
            self.mods
                .iter()
                .filter(|m| m.enabled)
                .map(|m| Layer {
                    id: m.id.clone(),
                    name: m.name.clone(),
                    dir: self.mod_dir(&m.id),
                    selections: m.particles.clone(),
                })
                .collect(),
            self.fingerprint(),
        )
    }

    /// Which turned-on mods override files from which.
    pub fn conflicts(&self) -> Result<Conflicts> {
        let mut layers = Vec::new();
        for m in self.mods.iter().filter(|m| m.enabled) {
            let files = walk_files(&self.mod_dir(&m.id))?
                .into_iter()
                .map(|(rel, _)| rel)
                .filter(|rel| !particles::is_collection(rel))
                .collect();
            layers.push((m.id.clone(), files));
        }
        Ok(Conflicts::compute(&layers))
    }

    fn unique_id(&self, name: &str) -> String {
        let mut base: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        base = base
            .split('-')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        if base.is_empty() {
            base = "mod".into();
        }
        base.truncate(48);
        let taken = |id: &str| self.mods.iter().any(|m| m.id == id) || self.mod_dir(id).exists();
        if !taken(&base) {
            return base;
        }
        (2..)
            .map(|n| format!("{base}-{n}"))
            .find(|id| !taken(id))
            .unwrap()
    }
}

/// Every file under `dir`, as (normalized VPK path, disk path), sorted.
/// Dotfiles and dot-folders are skipped.
pub(crate) fn walk_files(dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut files = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(current) = pending.pop() {
        for item in
            fs::read_dir(&current).with_context(|| format!("can't read {}", current.display()))?
        {
            let item = item?;
            let name = item.file_name().to_string_lossy().to_ascii_lowercase();
            // Dotfiles, and sound caches, which TF2 makes itself at launch.
            if name.starts_with('.') || name.ends_with(".cache") {
                continue;
            }
            let path = item.path();
            if item.file_type()?.is_dir() {
                pending.push(path);
            } else {
                let rel = path.strip_prefix(dir).expect("walked path is under dir");
                let rel = crate::vpk::normalize_path(&rel.to_string_lossy())?;
                files.push((rel, path));
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Removes the folders above `removed` that are now empty, up to `root`.
fn remove_empty_parents(root: &Path, removed: &Path) {
    let mut dir = removed.parent();
    while let Some(current) = dir {
        if current == root || !current.starts_with(root) || fs::remove_dir(current).is_err() {
            break;
        }
        dir = current.parent();
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
