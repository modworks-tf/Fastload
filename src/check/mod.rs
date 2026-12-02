//! The compatibility checker: finds the usual reasons a mod doesn't show up
//! or shows up broken, and explains them in plain language.
//!
//! Each mod is checked against its own files, the user's other mods, and
//! TF2's own files (read from the game's VPKs). Checks never change a mod.

pub(crate) mod mdl;
mod vmt;

pub(crate) use mdl::is_animation_only;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::mods::walk_files;
use crate::vpk::VpkReader;

/// Every file path in TF2's own VPKs (lowercase, `/` separators).
#[derive(Debug, Default)]
pub struct GameIndex {
    paths: HashSet<String>,
}

impl GameIndex {
    /// Reads the directory trees of every `*_dir.vpk` in `tf/`, `hl2/` and
    /// `platform/`. Only the trees are read, not the file data.
    pub fn load(tf_dir: &Path) -> Result<Self> {
        let root = tf_dir
            .parent()
            .context("the tf folder has no parent folder")?;
        let mut paths = HashSet::new();
        for folder in [
            tf_dir.to_path_buf(),
            root.join("hl2"),
            root.join("platform"),
        ] {
            let Ok(entries) = fs::read_dir(&folder) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if !name.ends_with("_dir.vpk") {
                    continue;
                }
                let vpk = VpkReader::open(entry.path())
                    .with_context(|| format!("can't read TF2's {name}"))?;
                paths.extend(vpk.paths().map(str::to_owned));
            }
        }
        Ok(Self { paths })
    }

    pub fn from_paths<S: Into<String>>(paths: impl IntoIterator<Item = S>) -> Self {
        Self {
            paths: paths.into_iter().map(Into::into).collect(),
        }
    }

    pub fn contains(&self, path: &str) -> bool {
        self.paths.contains(path)
    }

    pub fn len(&self) -> usize {
        self.paths.len()
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }
}

/// How bad an issue is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// Something will visibly break (missing textures, models that won't load).
    Problem,
    /// Probably not doing what the author meant (files TF2 never looks at).
    Warning,
    /// Harmless, but worth knowing.
    Note,
}

/// One kind of issue in a mod, with the files it affects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub severity: Severity,
    pub title: String,
    pub explanation: &'static str,
    /// One line per affected file, e.g. `materials/a.vmt: missing models/x.vtf`.
    pub files: Vec<String>,
    /// What Fastload can do about it, if anything.
    pub fix: Option<Fix>,
}

/// A change to a mod's own files that resolves an [`Issue`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    /// Button text, like "Remove 3 unused textures".
    pub label: String,
    pub action: FixAction,
    /// The mod's files it changes (normalized VPK paths).
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixAction {
    /// Delete the files: TF2 never uses them.
    Remove,
    /// Move each file out of its doubled folder (`materials/materials/x`
    /// becomes `materials/x`).
    Unnest,
}

impl Fix {
    fn new(action: FixAction, label: String, files: &[String]) -> Option<Self> {
        (!files.is_empty()).then(|| Self {
            label,
            action,
            files: files.to_vec(),
        })
    }
}

impl Report {
    /// Every fix this report offers, most severe issue first.
    pub fn fixes(&self) -> impl Iterator<Item = &Fix> {
        self.issues.iter().filter_map(|i| i.fix.as_ref())
    }
}

/// Everything found in one mod.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub issues: Vec<Issue>,
}

impl Report {
    pub fn count(&self, severity: Severity) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == severity)
            .count()
    }

    pub fn is_clean(&self) -> bool {
        self.issues.is_empty()
    }
}

/// Extensions TF2 loads from each top-level folder. Other files there are
/// usually leftovers (source art, readmes) that only make the VPK bigger.
const LOADED_EXTENSIONS: &[(&str, &[&str])] = &[
    ("materials", &["vmt", "vtf"]),
    ("models", &["mdl", "vvd", "vtx", "phy", "ani"]),
    ("sound", &["wav", "mp3"]),
    ("particles", &["pcf", "txt"]),
];

/// What one mod contains and refers to, gathered before any checking so
/// references between mods can be resolved.
#[derive(Default)]
struct Scan {
    files: Vec<(String, PathBuf, u64)>,
    /// Each `.vmt` and what it refers to, or why it couldn't be read.
    materials: Vec<(String, std::result::Result<vmt::MaterialRefs, String>)>,
    /// Each `.mdl` and what it needs, or why it couldn't be read.
    models: Vec<(String, std::result::Result<mdl::ModelRefs, String>)>,
    /// Text of the mod's scripts, for finding which sounds they play.
    scripts: String,
}

impl Scan {
    fn of(dir: &Path) -> Result<Self> {
        let mut scan = Scan::default();
        for (rel, path) in walk_files(dir)? {
            let size = fs::metadata(&path)?.len();
            if rel.ends_with(".vmt") {
                let bytes = fs::read(&path)?;
                scan.materials
                    .push((rel.clone(), vmt::parse(&bytes).map_err(|e| e.to_string())));
            } else if rel.ends_with(".mdl") {
                let bytes = fs::read(&path)?;
                scan.models.push((rel.clone(), mdl::parse(&bytes)));
            } else if rel.starts_with("scripts/") && rel.ends_with(".txt") {
                let text = fs::read_to_string(&path).unwrap_or_default();
                scan.scripts
                    .push_str(&text.replace('\\', "/").to_ascii_lowercase());
                scan.scripts.push('\n');
            }
            scan.files.push((rel, path, size));
        }
        Ok(scan)
    }
}

/// Checks every mod in `mods` (id, folder). References are resolved against
/// the mod itself, all the other mods given, and TF2's own files.
pub fn check_library(
    mods: &[(String, PathBuf)],
    game: &GameIndex,
) -> Result<HashMap<String, Report>> {
    let mut scans = Vec::new();
    for (id, dir) in mods {
        scans.push((
            id.clone(),
            Scan::of(dir).with_context(|| format!("can't read {id}"))?,
        ));
    }

    // What all mods together provide and refer to.
    let mut all_files = HashSet::new();
    let mut used_textures = HashSet::new();
    let mut used_materials = HashSet::new();
    let mut all_scripts = String::new();
    for (_, scan) in &scans {
        all_files.extend(scan.files.iter().map(|(rel, _, _)| rel.clone()));
        for (_, refs) in &scan.materials {
            if let Ok(refs) = refs {
                used_textures.extend(
                    refs.textures
                        .iter()
                        .map(|(_, t)| format!("materials/{t}.vtf")),
                );
            }
        }
        for (_, refs) in &scan.models {
            if let Ok(refs) = refs {
                for material in &refs.materials {
                    used_materials.extend(refs.candidates(material));
                }
            }
        }
        all_scripts.push_str(&scan.scripts);
    }
    let exists = |path: &str| all_files.contains(path) || game.contains(path);

    let checker = Checker {
        game,
        exists: &exists,
        used_textures,
        used_materials,
        all_scripts,
    };
    Ok(scans
        .into_iter()
        .map(|(id, scan)| (id, checker.check(&scan)))
        .collect())
}

struct Checker<'a> {
    game: &'a GameIndex,
    exists: &'a dyn Fn(&str) -> bool,
    used_textures: HashSet<String>,
    used_materials: HashSet<String>,
    all_scripts: String,
}

impl Checker<'_> {
    fn check(&self, scan: &Scan) -> Report {
        let exists = self.exists;
        let mut issues = Vec::new();
        let mut add =
            |severity, title: String, explanation, files: Vec<String>, fix: Option<Fix>| {
                if !files.is_empty() {
                    issues.push(Issue {
                        severity,
                        title,
                        explanation,
                        files,
                        fix,
                    });
                }
            };

        // ---- Problems ----

        let mut missing_textures = Vec::new();
        let mut broken_materials = Vec::new();
        for (path, refs) in &scan.materials {
            match refs {
                Ok(refs) => {
                    for (param, texture) in &refs.textures {
                        if !exists(&format!("materials/{texture}.vtf")) {
                            missing_textures.push(format!("{path}: {param} {texture}"));
                        }
                    }
                    if let Some(include) = &refs.include
                        && !exists(&format!("materials/{include}.vmt"))
                    {
                        missing_textures.push(format!("{path}: include {include}"));
                    }
                }
                Err(why) => broken_materials.push(format!("{path} {why}")),
            }
        }
        add(
            Severity::Problem,
            count_title(
                missing_textures.len(),
                "texture",
                "textures",
                "is missing",
                "are missing",
            ),
            "These materials point at files that aren't in the mod, your other mods or TF2. \
             In game they show as a purple and black checkerboard. The mod is probably missing \
             files, or the material uses the wrong path.",
            missing_textures,
            None,
        );
        add(
            Severity::Problem,
            count_title(
                broken_materials.len(),
                "material",
                "materials",
                "can't be read",
                "can't be read",
            ),
            "TF2 can't read these .vmt files, so whatever uses them shows as a checkerboard \
             or not at all.",
            broken_materials,
            None,
        );

        let mut missing_meshes = Vec::new();
        let mut missing_model_materials = Vec::new();
        let mut broken_models = Vec::new();
        for (path, refs) in &scan.models {
            let base = path.trim_end_matches(".mdl");
            match refs {
                Ok(refs) => {
                    if refs.has_meshes {
                        let mut missing = Vec::new();
                        if !exists(&format!("{base}.vvd")) {
                            missing.push(".vvd");
                        }
                        let has_vtx = ["dx90.vtx", "dx80.vtx", "sw.vtx", "vtx"]
                            .iter()
                            .any(|ext| exists(&format!("{base}.{ext}")));
                        if !has_vtx {
                            missing.push(".dx90.vtx");
                        }
                        if !missing.is_empty() {
                            missing_meshes.push(format!("{path}: no {}", missing.join(" or ")));
                        }
                    }
                    for material in &refs.materials {
                        if !refs.candidates(material).any(|c| exists(&c)) {
                            let tried = refs.candidates(material).next().unwrap_or_default();
                            missing_model_materials
                                .push(format!("{path}: {material} (looked for {tried})"));
                        }
                    }
                }
                Err(why) => broken_models.push(format!("{path} {why}")),
            }
        }
        add(
            Severity::Problem,
            count_title(
                missing_meshes.len(),
                "model is",
                "models are",
                "missing its mesh files",
                "missing their mesh files",
            ),
            "A model needs its .vvd and .vtx files next to the .mdl. Without them TF2 shows \
             an ERROR model or nothing.",
            missing_meshes,
            None,
        );
        add(
            Severity::Problem,
            count_title(
                missing_model_materials.len(),
                "model material",
                "model materials",
                "is missing",
                "are missing",
            ),
            "These models use materials that aren't in the mod, your other mods or TF2, so \
             they show as a purple and black checkerboard. The mod is probably missing its \
             .vmt files, or the model was compiled with different material folders.",
            missing_model_materials,
            None,
        );
        add(
            Severity::Problem,
            count_title(
                broken_models.len(),
                "model",
                "models",
                "can't be read",
                "can't be read",
            ),
            "These .mdl files are damaged or from another Source game, so TF2 can't load them.",
            broken_models,
            None,
        );

        // ---- Warnings ----

        let new_models: Vec<String> = scan
            .models
            .iter()
            .map(|(p, _)| p.clone())
            .filter(|p| !self.game.contains(p))
            .collect();
        add(
            Severity::Warning,
            count_title(
                new_models.len(),
                "model doesn't",
                "models don't",
                "replace anything in TF2",
                "replace anything in TF2",
            ),
            "TF2 has no model at these paths, so it won't show them unless something else \
             points to them. Mods usually need to use the exact path of the model they \
             replace. The mod may use the wrong folder names.",
            new_models,
            None,
        );

        let unused_materials: Vec<String> = scan
            .materials
            .iter()
            .map(|(p, _)| p.clone())
            .filter(|p| p.starts_with("materials/models/"))
            .filter(|p| !self.game.contains(p) && !self.used_materials.contains(p))
            .collect();
        let fix = Fix::new(
            FixAction::Remove,
            count_label(&unused_materials, "Remove 1 unused material", "Remove {} unused materials"),
            &unused_materials,
        );
        add(
            Severity::Warning,
            count_title(
                unused_materials.len(),
                "model material isn't",
                "model materials aren't",
                "used by anything",
                "used by anything",
            ),
            "TF2 has no material at these paths and no model in your mods uses them, so they \
             have no effect. They may be in the wrong folder.",
            unused_materials,
            fix,
        );

        let unused_textures: Vec<String> = scan
            .files
            .iter()
            .map(|(p, _, _)| p.clone())
            .filter(|p| p.ends_with(".vtf"))
            .filter(|p| !self.game.contains(p) && !self.used_textures.contains(p))
            .collect();
        let fix = Fix::new(
            FixAction::Remove,
            count_label(&unused_textures, "Remove 1 unused texture", "Remove {} unused textures"),
            &unused_textures,
        );
        add(
            Severity::Warning,
            count_title(
                unused_textures.len(),
                "texture isn't",
                "textures aren't",
                "used by anything",
                "used by anything",
            ),
            "TF2 has no texture at these paths and no material in your mods uses them, so \
             they have no effect. They may be in the wrong folder, or a .vmt is missing.",
            unused_textures,
            fix,
        );

        let unused_sounds: Vec<String> = scan
            .files
            .iter()
            .map(|(p, _, _)| p.clone())
            .filter(|p| p.starts_with("sound/") && (p.ends_with(".wav") || p.ends_with(".mp3")))
            .filter(|p| !self.game.contains(p) && !self.all_scripts.contains(&p["sound/".len()..]))
            .collect();
        let fix = Fix::new(
            FixAction::Remove,
            count_label(&unused_sounds, "Remove 1 unused sound", "Remove {} unused sounds"),
            &unused_sounds,
        );
        add(
            Severity::Warning,
            count_title(
                unused_sounds.len(),
                "sound isn't",
                "sounds aren't",
                "played by anything",
                "played by anything",
            ),
            "TF2 has no sound at these paths and no sound script in your mods plays them, so \
             you won't hear them. They may be in the wrong folder or need their script.",
            unused_sounds,
            fix,
        );

        let nested: Vec<String> = scan
            .files
            .iter()
            .map(|(p, _, _)| p.clone())
            .filter(|p| {
                let mut parts = p.split('/');
                matches!((parts.next(), parts.next()), (Some(a), Some(b)) if a == b)
            })
            .collect();
        let fix = Fix::new(
            FixAction::Unnest,
            count_label(&nested, "Move 1 file to the right folder", "Move {} files to the right folders"),
            &nested,
        );
        add(
            Severity::Warning,
            count_title(
                nested.len(),
                "file is",
                "files are",
                "one folder too deep",
                "one folder too deep",
            ),
            "These sit in a folder inside a folder of the same name (like materials/materials), \
             so TF2 looks in the wrong place for them.",
            nested,
            fix,
        );

        let empty: Vec<String> = scan
            .files
            .iter()
            .filter(|(_, _, size)| *size == 0)
            .map(|(p, _, _)| p.clone())
            .collect();
        let fix = Fix::new(
            FixAction::Remove,
            count_label(&empty, "Remove 1 empty file", "Remove {} empty files"),
            &empty,
        );
        add(
            Severity::Warning,
            count_title(empty.len(), "file is", "files are", "empty", "empty"),
            "Empty files replace TF2's versions with nothing, which can make things invisible \
             or silent.",
            empty,
            fix,
        );

        // ---- Notes ----

        let unloaded: Vec<String> = scan
            .files
            .iter()
            .map(|(p, _, _)| p.clone())
            .filter(|p| {
                let top = p.split('/').next().unwrap_or_default();
                let ext = p.rsplit_once('.').map(|(_, e)| e).unwrap_or_default();
                LOADED_EXTENSIONS
                    .iter()
                    .find(|(folder, _)| *folder == top)
                    .is_some_and(|(_, exts)| !exts.contains(&ext))
            })
            .collect();
        let fix = Fix::new(
            FixAction::Remove,
            count_label(&unloaded, "Remove 1 file TF2 doesn't load", "Remove {} files TF2 doesn't load"),
            &unloaded,
        );
        add(
            Severity::Note,
            count_title(
                unloaded.len(),
                "file",
                "files",
                "TF2 doesn't load",
                "TF2 doesn't load",
            ),
            "These are file types TF2 doesn't read from this folder, usually source art or \
             readmes. They're harmless but make the VPK bigger.",
            unloaded,
            fix,
        );

        issues.sort_by_key(|i| i.severity);
        Report { issues }
    }
}

/// `one` for a single file, else `many` with `{}` replaced by the count.
fn count_label(files: &[String], one: &str, many: &str) -> String {
    if files.len() == 1 {
        one.to_owned()
    } else {
        many.replace("{}", &files.len().to_string())
    }
}

/// "1 texture is missing" / "3 textures are missing".
fn count_title(n: usize, one: &str, many: &str, verb_one: &str, verb_many: &str) -> String {
    if n == 1 {
        format!("1 {one} {verb_one}")
    } else {
        format!("{n} {many} {verb_many}")
    }
}
