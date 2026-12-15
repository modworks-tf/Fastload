//! The compatibility checker: finds the usual reasons a mod doesn't show up
//! or shows up broken, and explains them in plain language.
//!
//! Each mod is checked against its own files, the user's other mods, and
//! TF2's own files (read from the game's VPKs). Checks never change a mod.

pub(crate) mod mdl;
pub(crate) mod vmt;

pub(crate) use mdl::is_animation_only;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

use anyhow::{Context, Result};

use crate::mods::walk_files;
use crate::vpk::{Entry, VpkReader};

/// Every file path in TF2's own VPKs (lowercase, `/` separators), and,
/// read only when a check needs it, what TF2's own files refer to.
#[derive(Debug, Default)]
pub struct GameIndex {
    paths: HashSet<String>,
    /// The VPKs `paths` came from.
    vpks: Vec<PathBuf>,
    /// TF2's item schema, which sits outside the VPKs.
    items_game: Option<PathBuf>,
    stock: OnceLock<StockRefs>,
}

/// What TF2's own materials, models, particles and scripts refer to. TF2
/// names plenty of files it doesn't ship (thousands of sounds in its sound
/// scripts, for example), and a mod that adds one of those is used even
/// though nothing in the mods names it.
#[derive(Debug)]
pub(crate) struct StockRefs {
    /// Path-like values in TF2's own materials, relative to `materials/`
    /// with no extension: the textures and materials they name.
    pub(crate) material_mentions: HashSet<String>,
    /// Materials TF2's own models and particles use, as `materials/….vmt`.
    pub(crate) materials: HashSet<String>,
    /// Models TF2's own models include, or its particles and scripts name,
    /// as `models/….mdl`.
    pub(crate) models: HashSet<String>,
    /// Sound files TF2's own scripts name, as `sound/…`.
    pub(crate) sounds: HashSet<String>,
    /// Textures TF2's own materials name but TF2 doesn't ship, as
    /// (`materials/….vmt`, parameter, texture) like a missing texture is
    /// reported. A mod that copies one of those materials to change something
    /// else names them too, and looks no different there than TF2 does.
    pub(crate) missing_textures: HashSet<(String, String, String)>,
    /// False when they couldn't all be read. Then nothing is offered for
    /// removal, since a file TF2 uses might look unused.
    pub(crate) complete: bool,
}

impl Default for StockRefs {
    fn default() -> Self {
        Self {
            material_mentions: HashSet::new(),
            materials: HashSet::new(),
            models: HashSet::new(),
            sounds: HashSet::new(),
            missing_textures: HashSet::new(),
            complete: true,
        }
    }
}

impl StockRefs {
    /// `paths` is every file in TF2's VPKs, to tell which textures it lacks.
    fn read(vpks: &[PathBuf], items_game: Option<&Path>, paths: &HashSet<String>) -> Result<Self> {
        let mut refs = Self::default();
        // Every item's models, sounds, and the materials and textures
        // its styles, paints and effects use.
        if let Some(path) = items_game {
            let text = fs::read(path).with_context(|| format!("can't read {}", path.display()))?;
            refs.add("scripts/items/items_game.txt", &text, paths);
            refs.material_mentions.extend(quoted_paths(&text));
        }
        for path in vpks {
            let vpk = VpkReader::open(path)?;
            let wanted = |p: &str| {
                p.ends_with(".vmt")
                    || p.ends_with(".mdl")
                    || p.ends_with(".pcf")
                    || p.ends_with(".txt")
            };
            read_each(&vpk, wanted, |path, bytes| refs.add(path, bytes, paths))
                .with_context(|| format!("can't read TF2's {}", path.display()))?;
        }
        Ok(refs)
    }

    fn add(&mut self, path: &str, bytes: &[u8], paths: &HashSet<String>) {
        if path.ends_with(".vmt") {
            if let Ok(refs) = vmt::parse(bytes) {
                for (param, texture) in refs.textures {
                    if !paths.contains(&format!("materials/{texture}.vtf")) {
                        self.missing_textures
                            .insert((path.to_owned(), param, texture));
                    }
                }
                self.material_mentions.extend(refs.mentions);
            }
        } else if path.ends_with(".mdl") {
            if let Ok(refs) = mdl::parse(bytes) {
                for material in &refs.materials {
                    self.materials.extend(refs.candidates(material));
                }
                self.models.extend(refs.includes);
            }
        } else if path.ends_with(".pcf") {
            self.materials.extend(particle_materials(bytes));
            self.models.extend(
                names_ending(bytes, ".mdl")
                    .iter()
                    .map(|n| mdl::model_path(n)),
            );
        } else {
            self.sounds.extend(sound_files(bytes));
            self.models.extend(
                names_ending(bytes, ".mdl")
                    .iter()
                    .map(|n| mdl::model_path(n)),
            );
        }
    }
}

/// Reads every file in `vpk` that `wanted` picks, in the order they sit on
/// disk, keeping each archive open while it's read. CRCs aren't checked:
/// Fastload's own patches inside `tf2_misc` don't match them.
fn read_each(
    vpk: &VpkReader,
    wanted: impl Fn(&str) -> bool,
    mut each: impl FnMut(&str, &[u8]),
) -> Result<()> {
    let mut list: Vec<(&str, &Entry)> = vpk.entries().filter(|(p, _)| wanted(p)).collect();
    list.sort_by_key(|(_, e)| (e.archive_index, e.offset));
    let mut open: Option<(PathBuf, File)> = None;
    let mut bytes = Vec::new();
    for (path, entry) in list {
        bytes.clear();
        bytes.extend_from_slice(&entry.preload);
        if entry.length > 0 {
            let (source, offset) = vpk.data_location(entry)?;
            if open.as_ref().is_none_or(|(p, _)| *p != source) {
                let file = File::open(&source)
                    .with_context(|| format!("can't open {}", source.display()))?;
                open = Some((source, file));
            }
            let (source, file) = open.as_mut().expect("just opened");
            file.seek(SeekFrom::Start(offset))?;
            let start = bytes.len();
            bytes.resize(start + entry.length as usize, 0);
            file.read_exact(&mut bytes[start..])
                .with_context(|| format!("{} ends before {path}'s data", source.display()))?;
        }
        each(path, &bytes);
    }
    Ok(())
}

/// Every name ending in `ext` (like `.vmt`) in a text or binary file: the
/// run of printable characters before it, back to a quote or a space.
fn names_ending(bytes: &[u8], ext: &str) -> Vec<String> {
    let ext = ext.as_bytes();
    let is_name = |b: u8| b.is_ascii_graphic() && b != b'"';
    let mut names = Vec::new();
    let mut at = 0;
    while at + ext.len() <= bytes.len() {
        if !bytes[at..at + ext.len()].eq_ignore_ascii_case(ext) {
            at += 1;
            continue;
        }
        let end = at + ext.len();
        let mut start = at;
        while start > 0 && is_name(bytes[start - 1]) {
            start -= 1;
        }
        if start < at {
            names.push(String::from_utf8_lossy(&bytes[start..end]).into_owned());
        }
        at = end;
    }
    names
}

/// Every quoted value with a `/` in it, normalized like a material value.
fn quoted_paths(text: &[u8]) -> impl Iterator<Item = String> {
    text.split(|&b| b == b'"')
        .skip(1)
        .step_by(2)
        .filter(|value| value.contains(&b'/') || value.contains(&b'\\'))
        .map(|value| vmt::normalize_ref(&String::from_utf8_lossy(value)))
}

/// The materials a particle file uses, as `materials/….vmt`.
fn particle_materials(bytes: &[u8]) -> impl Iterator<Item = String> {
    names_ending(bytes, ".vmt")
        .into_iter()
        .map(|name| format!("materials/{}.vmt", vmt::normalize_ref(&name)))
}

/// The sound files a script names, as `sound/…`. Sound scripts put marks
/// in front of a file name (`)weapons/x.wav`, `#music/y.mp3`); those go.
fn sound_files(bytes: &[u8]) -> impl Iterator<Item = String> {
    let mut names = names_ending(bytes, ".wav");
    names.extend(names_ending(bytes, ".mp3"));
    names.into_iter().map(|name| {
        let name = name.replace('\\', "/").to_ascii_lowercase();
        let name = name.trim_start_matches(|c: char| "*#@<>^)(}$!?&~`+%/".contains(c));
        let name = name.strip_prefix("sound/").unwrap_or(name);
        format!("sound/{name}")
    })
}

impl GameIndex {
    /// Reads the directory trees of every `*_dir.vpk` in `tf/`, `hl2/` and
    /// `platform/`. Only the trees are read, not the file data.
    pub fn load(tf_dir: &Path) -> Result<Self> {
        let root = tf_dir
            .parent()
            .context("the tf folder has no parent folder")?;
        let mut paths = HashSet::new();
        let mut vpks = Vec::new();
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
                vpks.push(entry.path());
            }
        }
        let items_game = tf_dir.join("scripts/items/items_game.txt");
        Ok(Self {
            paths,
            vpks,
            items_game: items_game.is_file().then_some(items_game),
            stock: OnceLock::new(),
        })
    }

    pub fn from_paths<S: Into<String>>(paths: impl IntoIterator<Item = S>) -> Self {
        Self {
            paths: paths.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    /// Stands in for what TF2's own files refer to, for tests.
    #[cfg(test)]
    pub(crate) fn with_stock(self, refs: StockRefs) -> Self {
        let _ = self.stock.set(refs);
        self
    }

    /// What TF2's own files refer to. Read the first time it's needed (a
    /// few seconds: every material, model, particle and script) and kept.
    pub(crate) fn stock(&self) -> &StockRefs {
        self.stock.get_or_init(|| {
            let started = Instant::now();
            match StockRefs::read(&self.vpks, self.items_game.as_deref(), &self.paths) {
                Ok(refs) => {
                    log::debug!(
                        "read what TF2's own files refer to in {:.2?}: {} material values, \
                         {} model materials, {} models, {} sounds",
                        started.elapsed(),
                        refs.material_mentions.len(),
                        refs.materials.len(),
                        refs.models.len(),
                        refs.sounds.len()
                    );
                    refs
                }
                Err(e) => {
                    log::warn!(
                        "couldn't read what TF2's own files refer to, so no files are \
                         offered for removal as unused: {e:#}"
                    );
                    StockRefs {
                        complete: false,
                        ..StockRefs::default()
                    }
                }
            }
        })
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
    /// For [`FixAction::MissingTextures`]: each material and what changes in it.
    pub edits: Vec<(String, vmt::TextureEdit)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixAction {
    /// Delete the files: TF2 never uses them.
    Remove,
    /// Move each file out of its doubled folder (`materials/materials/x`
    /// becomes `materials/x`).
    Unnest,
    /// Change the materials so they stop naming textures nobody has (see
    /// [`missing_texture_edit`]).
    MissingTextures,
}

/// TF2's own all-black texture (one pixel, in `hl2_textures_dir.vpk`). An
/// `$additive` material draws nothing with it.
pub const BLACK_TEXTURE: &str = "cable/black";

/// How a material can stop naming a missing texture without looking worse,
/// or `None` if it can't.
///
/// Most parameters are optional extras (a bump map, a detail texture, an
/// environment map mask) that shaders skip when they're not there, so they
/// come out. Without a base texture, though, a glowing (`$additive`) sprite
/// would draw as a solid square, so it gets TF2's black texture instead and
/// draws nothing. `VertexLitGeneric` and `UnlitGeneric` draw untextured
/// (plain white, or the particle's colour) instead of the checkerboard.
/// Other shaders' handling of a missing base texture is unknown, so those
/// are left alone. `has_black` is whether TF2 has [`BLACK_TEXTURE`].
fn missing_texture_edit(
    refs: &vmt::MaterialRefs,
    param: &str,
    texture: &str,
    has_black: bool,
) -> Option<vmt::TextureEdit> {
    let base = param.starts_with("$basetexture")
        || param.starts_with("$texture")
        || param == "$iris";
    let to = if !base {
        None
    } else if refs.additive {
        if !has_black {
            return None;
        }
        Some(BLACK_TEXTURE.to_owned())
    } else if matches!(refs.shader.as_str(), "vertexlitgeneric" | "unlitgeneric") {
        None
    } else {
        return None;
    };
    Some(vmt::TextureEdit {
        param: param.to_owned(),
        texture: texture.to_owned(),
        to,
    })
}

impl Fix {
    fn new(action: FixAction, label: String, files: &[String]) -> Option<Self> {
        (!files.is_empty()).then(|| Self {
            label,
            action,
            files: files.to_vec(),
            edits: Vec::new(),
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
    /// Text of the mod's scripts (and map level sounds and `.res` files),
    /// for finding which sounds and models they name.
    scripts: String,
    /// Materials the mod's particles use, as `materials/….vmt`.
    particle_materials: Vec<String>,
    /// Models the mod's particles name, as `models/….mdl`.
    particle_models: Vec<String>,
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
            } else if rel.ends_with(".pcf") {
                let bytes = fs::read(&path)?;
                scan.particle_materials.extend(particle_materials(&bytes));
                scan.particle_models.extend(
                    names_ending(&bytes, ".mdl")
                        .iter()
                        .map(|n| mdl::model_path(n)),
                );
            } else if (rel.starts_with("scripts/") || rel.starts_with("maps/"))
                && rel.ends_with(".txt")
                || rel.starts_with("resource/") && rel.ends_with(".res")
            {
                let bytes = fs::read(&path)?;
                let text = String::from_utf8_lossy(&bytes);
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
    // Any value in any material counts as naming a texture or material, not
    // just the parameters TF2 is known to read: proxies can copy a texture
    // from any variable, and removing a texture that's used breaks the mod.
    let mut material_mentions = HashSet::new();
    // The same, minus each material's mentions of its own name: hat.vmt
    // naming hat.vtf uses the texture, not itself.
    let mut materials_named = HashSet::new();
    let mut used_materials = HashSet::new();
    let mut used_models = HashSet::new();
    let mut all_scripts = String::new();
    for (_, scan) in &scans {
        all_files.extend(scan.files.iter().map(|(rel, _, _)| rel.clone()));
        for (path, refs) in &scan.materials {
            if let Ok(refs) = refs {
                let own = vmt::normalize_ref(path);
                materials_named.extend(refs.mentions.iter().filter(|m| **m != own).cloned());
                material_mentions.extend(refs.mentions.iter().cloned());
            }
        }
        for (_, refs) in &scan.models {
            if let Ok(refs) = refs {
                for material in &refs.materials {
                    used_materials.extend(refs.candidates(material));
                }
                used_models.extend(refs.includes.iter().cloned());
            }
        }
        used_materials.extend(scan.particle_materials.iter().cloned());
        used_models.extend(scan.particle_models.iter().cloned());
        all_scripts.push_str(&scan.scripts);
    }
    let exists = |path: &str| all_files.contains(path) || game.contains(path);

    let checker = Checker {
        game,
        exists: &exists,
        material_mentions,
        materials_named,
        used_materials,
        used_models,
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
    /// Path-like values in the mods' materials (see `vmt::MaterialRefs`).
    material_mentions: HashSet<String>,
    /// The same, minus each material's mentions of itself.
    materials_named: HashSet<String>,
    /// `materials/….vmt` the mods' models and particles use.
    used_materials: HashSet<String>,
    /// `models/….mdl` the mods' models include and particles name.
    used_models: HashSet<String>,
    all_scripts: String,
}

/// Files a map brings with it (cubemaps, patched materials). They're used
/// by the map, which Fastload doesn't read.
fn is_map_file(path: &str) -> bool {
    path.starts_with("materials/maps/")
}

/// `materials/a/b.vtf` -> `a/b`, as a material would name it. A `.hdr.vtf`
/// gives both `a/b.hdr` and `a/b`: TF2 loads `b.hdr.vtf` for `b` in HDR.
fn texture_names(path: &str) -> Vec<&str> {
    let name = path
        .strip_prefix("materials/")
        .unwrap_or(path)
        .trim_end_matches(".vtf");
    match name.strip_suffix(".hdr") {
        Some(plain) => vec![name, plain],
        None => vec![name],
    }
}

impl Checker<'_> {
    /// Whether anything in the mods or TF2 names this texture.
    fn texture_used(&self, path: &str) -> bool {
        let names = texture_names(path);
        names.iter().any(|n| self.material_mentions.contains(*n))
            || names
                .iter()
                .any(|n| self.game.stock().material_mentions.contains(*n))
    }

    /// Whether anything in the mods or TF2 uses this material.
    fn material_used(&self, path: &str) -> bool {
        let name = path
            .strip_prefix("materials/")
            .unwrap_or(path)
            .trim_end_matches(".vmt");
        self.used_materials.contains(path)
            || self.materials_named.contains(name)
            || self.game.stock().materials.contains(path)
            || self.game.stock().material_mentions.contains(name)
    }

    /// Whether anything in the mods or TF2 loads this model.
    fn model_used(&self, path: &str) -> bool {
        let short = path.strip_prefix("models/").unwrap_or(path);
        self.used_models.contains(path)
            || self.all_scripts.contains(short)
            || self.game.stock().models.contains(path)
    }

    /// Whether anything in the mods or TF2 plays this sound.
    fn sound_used(&self, path: &str) -> bool {
        self.all_scripts.contains(&path["sound/".len()..])
            || self.game.stock().sounds.contains(path)
    }

    /// Whether TF2's own copy of this material names the same missing
    /// texture, so the mod looks no different there than TF2 itself does.
    fn missing_in_tf2_too(&self, path: &str, param: &str, texture: &str) -> bool {
        self.game.stock().missing_textures.contains(&(
            path.to_owned(),
            param.to_owned(),
            texture.to_owned(),
        ))
    }

    /// Unused files are only offered for removal when everything TF2
    /// refers to could be read.
    fn removable(&self) -> bool {
        self.game.stock().complete
    }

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
        let mut texture_edits = Vec::new();
        let has_black = self.game.contains(&format!("materials/{BLACK_TEXTURE}.vtf"));
        let mut broken_materials = Vec::new();
        for (path, refs) in &scan.materials {
            match refs {
                Ok(refs) => {
                    for (param, texture) in &refs.textures {
                        if !exists(&format!("materials/{texture}.vtf"))
                            && !self.missing_in_tf2_too(path, param, texture)
                        {
                            missing_textures.push(format!("{path}: {param} {texture}"));
                            if let Some(edit) =
                                missing_texture_edit(refs, param, texture, has_black)
                            {
                                texture_edits.push((path.clone(), edit));
                            }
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
            missing_textures_fix(texture_edits),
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

        let unused_models: Vec<String> = scan
            .models
            .iter()
            .map(|(p, _)| p.clone())
            .filter(|p| !self.game.contains(p) && !self.model_used(p))
            .collect();
        // Removing a model removes the files that go with it too.
        let model_files: Vec<String> = unused_models
            .iter()
            .flat_map(|mdl| {
                let base = mdl.trim_end_matches(".mdl");
                scan.files
                    .iter()
                    .map(|(p, _, _)| p)
                    .filter(move |p| {
                        *p == mdl
                            || p.strip_prefix(base).is_some_and(|ext| {
                                [
                                    ".vvd",
                                    ".dx90.vtx",
                                    ".dx80.vtx",
                                    ".sw.vtx",
                                    ".vtx",
                                    ".phy",
                                    ".ani",
                                ]
                                .contains(&ext)
                            })
                    })
                    .cloned()
            })
            .collect();
        let fix = Fix::new(
            FixAction::Remove,
            count_label(
                &unused_models,
                "Remove 1 unused model",
                "Remove {} unused models",
            ),
            &model_files,
        )
        .filter(|_| self.removable());
        add(
            Severity::Warning,
            count_title(
                unused_models.len(),
                "model isn't",
                "models aren't",
                "used by anything",
                "used by anything",
            ),
            "TF2 has no model at these paths, and no model, particle or script in your mods \
             or TF2 loads them, so they have no effect. Mods usually need to use the exact \
             path of the model they replace. The mod may use the wrong folder names.",
            unused_models,
            fix,
        );

        let unused_materials: Vec<String> = scan
            .materials
            .iter()
            .map(|(p, _)| p.clone())
            .filter(|p| p.starts_with("materials/models/"))
            .filter(|p| !self.game.contains(p) && !self.material_used(p))
            .collect();
        let fix = Fix::new(
            FixAction::Remove,
            count_label(
                &unused_materials,
                "Remove 1 unused material",
                "Remove {} unused materials",
            ),
            &unused_materials,
        )
        .filter(|_| self.removable());
        add(
            Severity::Warning,
            count_title(
                unused_materials.len(),
                "model material isn't",
                "model materials aren't",
                "used by anything",
                "used by anything",
            ),
            "TF2 has no material at these paths, and no model, particle or material in your \
             mods or TF2 uses them, so they have no effect. They may be in the wrong folder.",
            unused_materials,
            fix,
        );

        let unused_textures: Vec<String> = scan
            .files
            .iter()
            .map(|(p, _, _)| p.clone())
            .filter(|p| p.ends_with(".vtf") && !is_map_file(p))
            .filter(|p| !self.game.contains(p) && !self.texture_used(p))
            .collect();
        let fix = Fix::new(
            FixAction::Remove,
            count_label(
                &unused_textures,
                "Remove 1 unused texture",
                "Remove {} unused textures",
            ),
            &unused_textures,
        )
        .filter(|_| self.removable());
        add(
            Severity::Warning,
            count_title(
                unused_textures.len(),
                "texture isn't",
                "textures aren't",
                "used by anything",
                "used by anything",
            ),
            "TF2 has no texture at these paths, and no material in your mods or TF2 uses them, \
             so they have no effect. They may be in the wrong folder, or a .vmt is missing.",
            unused_textures,
            fix,
        );

        let unused_sounds: Vec<String> = scan
            .files
            .iter()
            .map(|(p, _, _)| p.clone())
            .filter(|p| p.starts_with("sound/") && (p.ends_with(".wav") || p.ends_with(".mp3")))
            .filter(|p| !self.game.contains(p) && !self.sound_used(p))
            .collect();
        let fix = Fix::new(
            FixAction::Remove,
            count_label(
                &unused_sounds,
                "Remove 1 unused sound",
                "Remove {} unused sounds",
            ),
            &unused_sounds,
        )
        .filter(|_| self.removable());
        add(
            Severity::Warning,
            count_title(
                unused_sounds.len(),
                "sound isn't",
                "sounds aren't",
                "played by anything",
                "played by anything",
            ),
            "TF2 has no sound at these paths, and no sound script in your mods or TF2 plays \
             them, so you won't hear them. They may be in the wrong folder or need their \
             script.",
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
            count_label(
                &nested,
                "Move 1 file to the right folder",
                "Move {} files to the right folders",
            ),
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
            count_label(
                &unloaded,
                "Remove 1 file TF2 doesn't load",
                "Remove {} files TF2 doesn't load",
            ),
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

/// The fix that takes missing textures out of the materials, if any can be.
fn missing_textures_fix(edits: Vec<(String, vmt::TextureEdit)>) -> Option<Fix> {
    if edits.is_empty() {
        return None;
    }
    let mut files: Vec<String> = edits.iter().map(|(file, _)| file.clone()).collect();
    files.dedup();
    let label = if edits.len() == 1 {
        "Take out 1 missing texture".to_owned()
    } else {
        format!("Take out {} missing textures", edits.len())
    };
    Some(Fix {
        label,
        action: FixAction::MissingTextures,
        files,
        edits,
    })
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
