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
mod competitive;
pub mod gameinfo;
mod import;
mod particle_map;
mod particles;
mod patcher;
mod preload;
mod profiles;
mod quickprecache;
mod relocate;
mod sound_remap;
mod valve_rc;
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
pub use originals::{BackupSet, delete_backup, list_backups, move_originals, restore};
pub use competitive::allowed_by_leagues;
pub use profiles::Profile;
pub use scan::{KnownMods, Unmanaged, is_left_alone, scan_custom, scan_custom_with};

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// The turned-on mods' files during Apply (VPK path → bytes), shared with
/// the VPK writer so each file is only in memory once.
pub(crate) type Staged = std::collections::BTreeMap<String, std::sync::Arc<Vec<u8>>>;

/// [`Staged`] from plain bytes, for tests.
#[cfg(test)]
pub(crate) fn staged(files: &std::collections::BTreeMap<String, Vec<u8>>) -> Staged {
    files
        .iter()
        .map(|(path, data)| (path.clone(), std::sync::Arc::new(data.clone())))
        .collect()
}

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
/// The profile a library starts with.
const FIRST_PROFILE: &str = "Main";
const LIBRARY_VERSION: u32 = 3;
/// The version of the labelling rules in [`import::detect_kinds`]. Bump it
/// when they change, and every mod is labelled again the next time the
/// library opens. Otherwise labels are only worked out when a mod's files
/// change, which keeps startup fast with big mods.
const LABELS_VERSION: u32 = 1;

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
    /// Whether competitive mode keeps this mod. `None` leaves it to
    /// [`allowed_by_leagues`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub competitive: Option<bool>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct LibraryFile {
    version: u32,
    mods: Vec<Mod>,
    /// Settings → Skyboxes. Missing means on.
    #[serde(skip_serializing_if = "Option::is_none")]
    skybox_everywhere: Option<bool>,
    /// [`tf2_version`] when the last build was applied.
    #[serde(skip_serializing_if = "Option::is_none")]
    built_for_tf2: Option<String>,
    /// Fingerprint of the mods the last successful build contained.
    last_build: Option<String>,
    /// The Competitive tab's master switch.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    competitive: bool,
    /// Whether the last build left a VPK in tf/custom (it had files).
    /// Missing from libraries saved before Fastload kept track.
    #[serde(skip_serializing_if = "Option::is_none")]
    wrote_vpk: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    profiles: Vec<Profile>,
    /// The profile that follows changes to the mod list.
    #[serde(skip_serializing_if = "Option::is_none")]
    active_profile: Option<String>,
    /// [`LABELS_VERSION`] when the mods were last labelled. Missing (0)
    /// labels everything again.
    labels: u32,
}

#[derive(Debug)]
pub struct Library {
    root: PathBuf,
    /// The active profile's mods, in load order.
    mods: Vec<Mod>,
    /// Mods only other profiles have. Their `enabled` means nothing here.
    others: Vec<Mod>,
    last_build: Option<String>,
    skybox_everywhere: bool,
    built_for_tf2: Option<String>,
    competitive: bool,
    wrote_vpk: Option<bool>,
    profiles: Vec<Profile>,
    active_profile: Option<String>,
    /// Each mod's files (without particle collections) for [`Self::conflicts`],
    /// with the `updated` stamp they were read at, so a mod's folder is only
    /// walked again when its files change.
    file_lists: std::collections::HashMap<String, (u64, std::sync::Arc<Vec<String>>)>,
}

/// What [`put_back_tf2_files`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PutBack {
    /// Files inside `tf2_misc` written back from Fastload's backups.
    pub files: usize,
    /// Whether `gameinfo.txt` was put back.
    pub gameinfo: bool,
    /// Files something else changed since, so Fastload's backup no longer
    /// fits them. Only verifying TF2's files in Steam fixes these.
    pub stuck: Vec<String>,
}

/// Undoes every change Apply makes to TF2's own files: the particles and
/// skyboxes patched inside `tf2_misc`, and `gameinfo.txt`. Fastload's VPK in
/// tf/custom stays, so mods still load where pure doesn't stop them.
pub fn put_back_tf2_files(tf_dir: &Path) -> Result<PutBack> {
    let restored = patcher::restore_all(tf_dir)?;
    let gameinfo = gameinfo::state(tf_dir)? == gameinfo::State::Patched
        && gameinfo::restore(tf_dir)?;
    Ok(PutBack {
        files: restored.restored,
        gameinfo,
        stuck: restored.stuck,
    })
}

/// Which version of TF2 is installed, as far as Fastload cares: a checksum
/// of `tf2_misc_dir.vpk`. Fastload never writes that file and every TF2
/// update changes it. `None` without one.
pub fn tf2_version(tf_dir: &Path) -> Option<String> {
    let bytes = fs::read(tf_dir.join("tf2_misc_dir.vpk")).ok()?;
    Some(format!("{:x}-{:08x}", bytes.len(), crc32fast::hash(&bytes)))
}

/// What [`check_tf2_files`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tf2Files {
    /// Files Apply changed that are TF2's own again. Steam does that when
    /// TF2 updates or its files are verified.
    pub reverted: Vec<String>,
    /// TF2 changed version since the last Apply, so the TF2 files Apply
    /// copied and rewrote (sound scripts, particles) are out of date.
    pub updated: bool,
    /// `gameinfo.txt`'s state, for Settings; `None` when it can't be read.
    pub gameinfo: Option<gameinfo::State>,
}

/// Looks at TF2's files for what Apply needs to know about. `built_for` is
/// [`Library::built_for_tf2`]. `casual` is false when the last Apply was a
/// competitive one, which leaves TF2's files as they are. Reads files, so
/// run it off the UI thread.
pub fn check_tf2_files(tf_dir: &Path, built_for: Option<&str>, casual: bool) -> Result<Tf2Files> {
    let mut reverted = patcher::reverted(tf_dir)?;
    let gameinfo = gameinfo::state(tf_dir).ok();
    // Apply only patches gameinfo.txt while it has a VPK in tf/custom.
    let applied = casual && tf_dir.join("custom").join(OUTPUT_NAME).is_file();
    if applied && gameinfo == Some(gameinfo::State::Stock) {
        reverted.push(gameinfo::FILE_NAME.to_owned());
    }
    // A competitive VPK holds the mods as they are, so it doesn't go out
    // of date when TF2 updates.
    let updated = casual
        && built_for.is_some_and(|built| tf2_version(tf_dir).as_deref() != Some(built));
    Ok(Tf2Files {
        reverted,
        updated,
        gameinfo,
    })
}

/// Fastload's data folder: `%APPDATA%\Fastload` on Windows,
/// `~/.local/share/fastload` elsewhere. `FASTLOAD_SETTINGS` overrides it for
/// the backups of TF2's files, so tests never touch the real ones.
pub(crate) fn data_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("FASTLOAD_SETTINGS") {
        return Some(PathBuf::from(dir));
    }
    base_dir()
}

fn base_dir() -> Option<PathBuf> {
    Some(if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?).join("Fastload")
    } else if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        PathBuf::from(xdg).join("fastload")
    } else {
        PathBuf::from(std::env::var_os("HOME")?).join(".local/share/fastload")
    })
}

/// The folder name for a mod called `name`: lowercase letters and digits,
/// with `-` between words, like `rocket-trail-250e8`.
fn folder_name(name: &str) -> String {
    let mut base = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    if base.is_empty() {
        base = "mod".into();
    }
    base.truncate(48);
    base
}

impl Library {
    /// `%APPDATA%\Fastload\library` on Windows, `~/.local/share/fastload/library` elsewhere.
    /// The `FASTLOAD_LIBRARY` environment variable overrides it (handy for testing).
    pub fn default_dir() -> Option<PathBuf> {
        if let Some(dir) = std::env::var_os("FASTLOAD_LIBRARY") {
            return Some(PathBuf::from(dir));
        }
        Some(base_dir()?.join("library"))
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
            others: Vec::new(),
            last_build: saved.last_build,
            skybox_everywhere: saved.skybox_everywhere.unwrap_or(true),
            built_for_tf2: saved.built_for_tf2,
            competitive: saved.competitive,
            wrote_vpk: saved.wrote_vpk,
            profiles: saved.profiles,
            active_profile: saved.active_profile,
            file_lists: std::collections::HashMap::new(),
        };
        // Drop entries whose files were deleted by hand.
        let before = library.mods.len();
        library
            .mods
            .retain(|m| library.root.join("mods").join(&m.id).is_dir());
        // Labels get better over time, so work them out again from the
        // files when the rules changed.
        let mods_dir = library.root.join("mods");
        let relabeled = saved.labels < LABELS_VERSION;
        if relabeled {
            for m in &mut library.mods {
                if let Ok(kinds) = import::detect_kinds(&mods_dir.join(&m.id)) {
                    m.kinds = kinds;
                }
            }
        }
        // Libraries from before profiles get one holding every mod.
        let mut changed = library.mods.len() != before || relabeled;
        if library.profiles.is_empty() {
            library.profiles.push(Profile::holding(FIRST_PROFILE, &library.mods));
            library.active_profile = None;
            changed = true;
        }
        let active = library
            .active_profile
            .clone()
            .filter(|name| library.profiles.iter().any(|p| &p.name == name))
            .unwrap_or_else(|| library.profiles[0].name.clone());
        library.load_profile(&active);
        if changed {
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

    /// A mod in any profile.
    pub fn get(&self, id: &str) -> Option<&Mod> {
        self.all_mods().find(|m| m.id == id)
    }

    /// Every mod in the library, in any profile: the active profile's first.
    pub fn all_mods(&self) -> impl Iterator<Item = &Mod> {
        self.mods.iter().chain(&self.others)
    }

    fn index_of(&self, id: &str) -> Result<usize> {
        self.mods
            .iter()
            .position(|m| m.id == id)
            .with_context(|| format!("no mod with id {id}"))
    }

    /// Saves `library.json`. The active profile takes on the mod list's
    /// current state first.
    fn save(&mut self) -> Result<()> {
        self.update_active_profile();
        let file = LibraryFile {
            version: LIBRARY_VERSION,
            mods: self.mods.iter().chain(&self.others).cloned().collect(),
            last_build: self.last_build.clone(),
            skybox_everywhere: Some(self.skybox_everywhere),
            built_for_tf2: self.built_for_tf2.clone(),
            competitive: self.competitive,
            wrote_vpk: self.wrote_vpk,
            profiles: self.profiles.clone(),
            active_profile: self.active_profile.clone(),
            labels: LABELS_VERSION,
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
            // Re-adding a mod another profile has brings it into this one.
            if let Some(index) = self
                .others
                .iter()
                .position(|m| m.name.eq_ignore_ascii_case(&p.name))
            {
                let mut m = self.others.remove(index);
                m.enabled = true;
                self.mods.insert(i.min(self.mods.len()), m);
            }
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
                        competitive: None,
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
        for m in self.mods.iter_mut().chain(&mut self.others).filter(|m| ids.contains(&m.id)) {
            m.custom_origin = Some(name.to_owned());
        }
        self.save()
    }

    /// The `tf/custom` items the library's mods were added from.
    pub fn custom_origins(&self) -> Vec<String> {
        // Every profile's, so an original doesn't load in profiles without it.
        let mut names: Vec<String> =
            self.all_mods().filter_map(|m| m.custom_origin.clone()).collect();
        names.sort();
        names.dedup();
        names
    }

    /// Where originals moved out of `tf/custom` are kept, next to the library.
    pub fn backup_dir(&self) -> PathBuf {
        self.root.parent().unwrap_or(&self.root).join("tf-custom-backups")
    }

    /// Takes a mod out of the active profile. Its files are deleted unless
    /// another profile still has it.
    pub fn remove(&mut self, id: &str) -> Result<()> {
        let index = self.index_of(id)?;
        let m = self.mods.remove(index);
        if self.other_profiles_with(id).is_empty() {
            self.delete_files(id)?;
        } else {
            self.others.push(m);
        }
        self.save()
    }

    /// Deletes a mod's files from the library.
    fn delete_files(&self, id: &str) -> Result<()> {
        let dir = self.mod_dir(id);
        if dir.exists() {
            fs::remove_dir_all(&dir).with_context(|| format!("can't delete {}", dir.display()))?;
        }
        Ok(())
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

    /// Renames a mod, and its folder under `mods/` to match. Returns its id,
    /// which is the folder's name, so it changes too unless it already fits
    /// the new name.
    pub fn rename(&mut self, id: &str, name: &str) -> Result<String> {
        let name = name.trim();
        if name.is_empty() {
            bail!("a mod needs a name");
        }
        let index = self.index_of(id)?;
        let old_name = std::mem::replace(&mut self.mods[index].name, name.to_owned());
        let new_id = if folder_name(name) == id {
            id.to_owned()
        } else {
            self.unique_id(name)
        };
        if new_id != id {
            let (from, to) = (self.mod_dir(id), self.mod_dir(&new_id));
            if let Err(e) = fs::rename(&from, &to) {
                self.mods[index].name = old_name;
                return Err(e).with_context(|| {
                    format!(
                        "Couldn't rename the folder {} to {new_id}. Close anything that has \
                         its files open and try again",
                        from.display()
                    )
                });
            }
            self.mods[index].id = new_id.clone();
            self.rename_in_profiles(id, &new_id);
            // The build is the same, just under the new id.
            if let Some(built) = &self.last_build {
                let old = format!("{id}@");
                self.last_build = Some(
                    built
                        .split('|')
                        .map(|part| match part.strip_prefix(&old) {
                            Some(rest) => format!("{new_id}@{rest}"),
                            None => part.to_owned(),
                        })
                        .collect::<Vec<_>>()
                        .join("|"),
                );
            }
        }
        log::info!("renamed {old_name} to {name} (folder {new_id})");
        self.save()?;
        Ok(new_id)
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
                FixAction::MissingTextures => {
                    let edits: Vec<crate::check::vmt::TextureEdit> = fix
                        .edits
                        .iter()
                        .filter(|(file, _)| file == rel)
                        .map(|(_, edit)| edit.clone())
                        .collect();
                    let bytes = fs::read(path)
                        .with_context(|| format!("can't read {}", path.display()))?;
                    // Kept if the file has one.
                    const BOM: &[u8] = b"\xEF\xBB\xBF";
                    let body = bytes.strip_prefix(BOM).unwrap_or(&bytes);
                    let text = String::from_utf8_lossy(body);
                    let Some(text) = crate::check::vmt::edit_textures(&text, &edits) else {
                        log::warn!("{rel}: the missing textures were already gone");
                        continue;
                    };
                    let bom = if body.len() < bytes.len() { BOM } else { &[] };
                    fs::write(path, [bom, text.as_bytes()].concat())
                        .with_context(|| format!("can't write {}", path.display()))?;
                    // Its folder isn't empty: it still holds this file.
                    changed += 1;
                    continue;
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
        if self.competitive {
            return self.competitive_fingerprint();
        }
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
            .chain(self.skybox_everywhere.then(|| "skies-everywhere".to_owned()))
            .collect::<Vec<_>>()
            .join("|")
    }

    /// Whether a skybox mod's sky replaces the sky on every map, not just
    /// the maps that use the sky it was made for.
    pub fn skybox_everywhere(&self) -> bool {
        self.skybox_everywhere
    }

    pub fn set_skybox_everywhere(&mut self, on: bool) -> Result<()> {
        self.skybox_everywhere = on;
        log::info!(
            "skybox mods now replace {}",
            if on { "the sky on every map" } else { "only their own sky" }
        );
        self.save()
    }

    /// True when the mods in TF2 don't match the library: something was
    /// added, removed, reordered or switched since the last build.
    pub fn needs_build(&self) -> bool {
        self.fingerprint() != self.last_build.clone().unwrap_or_default()
    }

    /// Records that `plan` was built successfully, and whether that left a
    /// VPK in tf/custom (a build with nothing in it removes it).
    pub fn mark_built(&mut self, plan: &BuildPlan, wrote_vpk: bool) -> Result<()> {
        self.last_build = Some(plan.fingerprint.clone());
        self.wrote_vpk = Some(wrote_vpk);
        self.save()
    }

    /// True when the last Apply's VPK is gone from tf/custom (someone
    /// deleted it), so the mods don't load until Apply writes it again.
    pub fn vpk_missing(&self, tf_dir: &Path) -> bool {
        // Unknown for builds from before Fastload kept track: those wrote
        // one when they had any mods in them.
        let wrote = self.wrote_vpk.unwrap_or_else(|| {
            self.last_build.as_deref().is_some_and(|b| b.contains('@'))
        });
        !self.needs_build() && wrote && !build::output_in_place(tf_dir)
    }

    /// The [`tf2_version`] the last build was applied to.
    pub fn built_for_tf2(&self) -> Option<&str> {
        self.built_for_tf2.as_deref()
    }

    /// Records which TF2 version the last build was applied to.
    pub fn note_tf2_version(&mut self, version: Option<String>) -> Result<()> {
        self.built_for_tf2 = version;
        self.save()
    }

    /// Records that TF2 no longer has the last build (its files were put
    /// back), so Apply shows as needed.
    pub fn mark_unbuilt(&mut self) -> Result<()> {
        self.last_build = None;
        self.save()
    }

    /// What a build would contain right now.
    pub fn build_plan(&self) -> BuildPlan {
        BuildPlan::new(
            self.mods
                .iter()
                .filter(|m| m.enabled && (!self.competitive || m.kept_in_competitive()))
                .map(|m| Layer {
                    id: m.id.clone(),
                    name: m.name.clone(),
                    dir: self.mod_dir(&m.id),
                    selections: m.particles.clone(),
                })
                .collect(),
            self.fingerprint(),
            self.skybox_everywhere,
            self.competitive,
        )
    }

    /// Which turned-on mods override files from which. Each mod's folder is
    /// read once and remembered until its files change.
    pub fn conflicts(&mut self) -> Result<Conflicts> {
        let mut layers = Vec::new();
        for m in self.mods.iter().filter(|m| m.enabled) {
            let files = match self.file_lists.get(&m.id) {
                Some((updated, files)) if *updated == m.updated => files.clone(),
                _ => {
                    let files: Vec<String> = walk_files(&self.mod_dir(&m.id))?
                        .into_iter()
                        .map(|(rel, _)| rel)
                        .filter(|rel| !particles::is_collection(rel))
                        .collect();
                    let files = std::sync::Arc::new(files);
                    self.file_lists
                        .insert(m.id.clone(), (m.updated, files.clone()));
                    files
                }
            };
            layers.push((m.id.clone(), files));
        }
        // Forget mods that were removed or renamed.
        let ids: std::collections::HashSet<&str> =
            self.mods.iter().chain(&self.others).map(|m| m.id.as_str()).collect();
        self.file_lists.retain(|id, _| ids.contains(id.as_str()));
        Ok(Conflicts::compute(&layers))
    }

    fn unique_id(&self, name: &str) -> String {
        let base = folder_name(name);
        let taken = |id: &str| self.all_mods().any(|m| m.id == id) || self.mod_dir(id).exists();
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
