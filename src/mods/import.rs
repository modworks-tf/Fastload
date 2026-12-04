//! Turning a folder, archive (`.zip`, `.rar`, `.7z`) or `.vpk` into mods ready to add to the library.
//!
//! Importing happens in two steps so the slow part can run off the UI
//! thread: [`prepare_import`] copies or extracts the files into the
//! library's staging folder, then [`super::Library::add`] moves them in.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::{Kind, ROOT_FOLDERS};
use crate::vpk::VpkReader;

/// How deep to look for a mod's content inside wrapper folders, as in
/// `Download/ModName/materials/...`.
const MAX_WRAPPER_DEPTH: usize = 3;

/// A mod whose files are staged and ready for [`super::Library::add`].
#[derive(Debug)]
pub struct PreparedMod {
    pub name: String,
    /// File or folder name it came from.
    pub source: String,
    /// Staging folder holding the files in TF2's layout.
    pub staged: PathBuf,
    pub files: usize,
    pub bytes: u64,
    pub kinds: Vec<Kind>,
}

/// File types Add mods accepts, besides folders.
pub const EXTENSIONS: &[&str] = &["zip", "rar", "7z", "vpk"];

/// Prepares everything in `path` (a folder, archive or `.vpk`) for adding to
/// the library at `library_root`. One path can hold several mods, for
/// example a zip of separate mod folders.
pub fn prepare_import(library_root: &Path, path: &Path) -> Result<Vec<PreparedMod>> {
    let staging = library_root.join(".staging");
    fs::create_dir_all(&staging)?;
    let source = file_name(path);

    if path.is_dir() {
        return prepare_dir(&staging, path, &source, &source);
    }
    match extension(path).as_str() {
        ext @ ("zip" | "rar" | "7z") => {
            let extracted = tempfile::Builder::new()
                .prefix("archive-")
                .tempdir_in(&staging)?;
            let started = std::time::Instant::now();
            match ext {
                "zip" => extract_zip(path, extracted.path()),
                "rar" => extract_rar(path, extracted.path()),
                _ => extract_7z(path, extracted.path()),
            }
            .with_context(|| format!("can't extract {source}"))?;
            log::debug!("extracted {source} in {:.2?}", started.elapsed());
            prepare_dir(&staging, extracted.path(), &stem(path), &source)
        }
        "vpk" => Ok(vec![prepare_vpk(&staging, path, &source)?]),
        "" => bail!("{source} isn't a folder, archive or .vpk"),
        other => bail!(
            "{source}: .{other} files aren't supported. Add a folder, .zip, .rar, .7z or .vpk"
        ),
    }
}

/// Finds the mods in a folder: folders with TF2 content, or VPKs.
fn prepare_dir(staging: &Path, dir: &Path, name: &str, source: &str) -> Result<Vec<PreparedMod>> {
    let mut roots = Vec::new();
    find_content_roots(dir, MAX_WRAPPER_DEPTH, &mut roots)?;
    if !roots.is_empty() {
        return roots
            .into_iter()
            .map(|root| {
                // The top folder takes the given name (a zip's own folder is
                // a temp dir); nested ones keep their folder name.
                let mod_name = if root == dir {
                    name.to_owned()
                } else {
                    file_name(&root)
                };
                stage_folder(staging, &root, &mod_name, source)
            })
            .collect();
    }

    let mut vpks = Vec::new();
    find_vpks(dir, MAX_WRAPPER_DEPTH, &mut vpks)?;
    if vpks.is_empty() {
        bail!(
            "{source} doesn't contain a TF2 mod: expected folders like materials, models, \
             particles or sound, or a .vpk file"
        );
    }
    vpks.iter()
        .map(|vpk| prepare_vpk(staging, vpk, source))
        .collect()
}

pub(super) fn find_content_roots(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) -> Result<()> {
    if has_root_folder(dir)? {
        out.push(dir.to_path_buf());
        return Ok(());
    }
    if depth == 0 {
        return Ok(());
    }
    for sub in sorted_entries(dir)?.into_iter().filter(|p| p.is_dir()) {
        find_content_roots(&sub, depth - 1, out)?;
    }
    Ok(())
}

fn has_root_folder(dir: &Path) -> Result<bool> {
    Ok(sorted_entries(dir)?
        .iter()
        .any(|p| p.is_dir() && is_root_folder(&file_name(p))))
}

pub(super) fn is_root_folder(name: &str) -> bool {
    ROOT_FOLDERS.contains(&name.to_ascii_lowercase().as_str())
}

/// VPKs to import: single-file ones and `_dir.vpk`s, not numbered archives.
pub(super) fn find_vpks(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in sorted_entries(dir)? {
        if entry.is_dir() {
            if depth > 0 {
                find_vpks(&entry, depth - 1, out)?;
            }
        } else if extension(&entry) == "vpk" && archive_base(&entry).is_none() {
            out.push(entry);
        }
    }
    Ok(())
}

/// For `name_000.vpk`, returns `name`.
pub(super) fn archive_base(path: &Path) -> Option<String> {
    let stem = stem(path);
    let (base, number) = stem.rsplit_once('_')?;
    (number.len() == 3 && number.bytes().all(|b| b.is_ascii_digit())).then(|| base.to_owned())
}

/// Copies a folder's TF2 content (its known top-level folders) into staging.
fn stage_folder(staging: &Path, root: &Path, name: &str, source: &str) -> Result<PreparedMod> {
    let dest = new_stage_dir(staging)?;
    let mut files = 0;
    let mut bytes = 0;
    for entry in sorted_entries(root)? {
        let folder = file_name(&entry);
        if entry.is_dir() && is_root_folder(&folder) {
            copy_tree(
                &entry,
                &dest.join(folder.to_ascii_lowercase()),
                &mut files,
                &mut bytes,
            )?;
        }
    }
    if files == 0 {
        bail!("{name} has no files in its mod folders");
    }
    Ok(PreparedMod {
        name: name.to_owned(),
        source: source.to_owned(),
        kinds: detect_kinds(&dest)?,
        staged: dest,
        files,
        bytes,
    })
}

fn copy_tree(from: &Path, to: &Path, files: &mut usize, bytes: &mut u64) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in sorted_entries(from)? {
        let name = file_name(&entry);
        // Dotfiles, and sound caches, which TF2 makes itself at launch.
        if name.starts_with('.') || name.to_ascii_lowercase().ends_with(".cache") {
            continue;
        }
        let target = to.join(&name);
        if entry.is_dir() {
            copy_tree(&entry, &target, files, bytes)?;
        } else {
            *bytes += fs::copy(&entry, &target)
                .with_context(|| format!("can't copy {}", entry.display()))?;
            *files += 1;
        }
    }
    Ok(())
}

/// Extracts a VPK's TF2 content into staging.
fn prepare_vpk(staging: &Path, path: &Path, source: &str) -> Result<PreparedMod> {
    // Someone may pick an archive (`name_000.vpk`) instead of `name_dir.vpk`.
    let path = match archive_base(path) {
        Some(base) => {
            let dir = path.with_file_name(format!("{base}_dir.vpk"));
            if !dir.is_file() {
                bail!(
                    "{} is part of a split VPK; add {base}_dir.vpk instead",
                    file_name(path)
                );
            }
            dir
        }
        None => path.to_path_buf(),
    };
    let name = stem(&path);
    let name = name.strip_suffix("_dir").unwrap_or(&name).to_owned();

    let reader = VpkReader::open(&path)?;
    let content: Vec<&str> = reader
        .paths()
        .filter(|p| p.split('/').next().is_some_and(is_root_folder) && p.contains('/'))
        // TF2 makes sound caches itself at launch.
        .filter(|p| !p.ends_with(".cache"))
        .collect();
    if content.is_empty() {
        bail!(
            "{} doesn't contain TF2 content (materials, models, sound, …)",
            file_name(&path)
        );
    }

    let dest = new_stage_dir(staging)?;
    let mut bytes = 0;
    for vpk_path in &content {
        let data = reader.read(vpk_path)?;
        let target = dest.join(vpk_path);
        fs::create_dir_all(target.parent().unwrap())?;
        fs::write(&target, &data)?;
        bytes += data.len() as u64;
    }
    Ok(PreparedMod {
        name,
        source: source.to_owned(),
        kinds: detect_kinds(&dest)?,
        staged: dest,
        files: content.len(),
        bytes,
    })
}

/// Extracts a zip, refusing entries that would land outside `to`.
fn extract_zip(zip_path: &Path, to: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(File::open(zip_path)?)?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        if entry.is_symlink() {
            continue;
        }
        let Some(relative) = entry.enclosed_name() else {
            bail!("{:?} would be extracted outside the folder", entry.name());
        };
        let target = to.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
        } else {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            io::copy(&mut entry, &mut File::create(&target)?)?;
        }
    }
    Ok(())
}

/// Extracts a RAR archive (any version). Links are skipped and every file
/// stays inside `to`.
fn extract_rar(path: &Path, to: &Path) -> Result<()> {
    let archive = rars::ArchiveReader::read_path(path).map_err(rar_error)?;
    let options = rars::ExtractDirOptions::default()
        .with_symlinks(rars::SymlinkPolicy::Skip)
        .with_restore_times(false);
    archive.extract_to_dir(to, &options).map_err(rar_error)?;
    Ok(())
}

fn rar_error(error: rars::Error) -> anyhow::Error {
    match error.kind() {
        rars::ErrorKind::BadPassword | rars::ErrorKind::PasswordRequired => {
            anyhow::anyhow!("it's password protected. Extract it yourself, then add the folder")
        }
        _ => anyhow::anyhow!("{error}"),
    }
}

/// Extracts a 7-Zip archive, refusing entries that would land outside `to`.
fn extract_7z(path: &Path, to: &Path) -> Result<()> {
    let root = to.to_path_buf();
    sevenz_rust2::decompress_file_with_extract_fn(path, to, |entry, reader, dest| {
        let inside = dest.starts_with(&root)
            && !dest
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir));
        if !inside {
            return Err(sevenz_rust2::Error::Other(Cow::Owned(format!(
                "{:?} would be extracted outside the folder",
                entry.name()
            ))));
        }
        sevenz_rust2::default_entry_extract_fn(entry, reader, dest)
    })
    .map_err(|e| match e {
        sevenz_rust2::Error::PasswordRequired | sevenz_rust2::Error::MaybeBadPassword(_) => {
            anyhow::anyhow!("it's password protected. Extract it yourself, then add the folder")
        }
        e => anyhow::anyhow!("{e}"),
    })
}

/// Works out what a mod changes from its file paths (and, for models,
/// whether they're animation-only). Folder names follow TF2's layout, so
/// this is a good guess but not a guarantee.
///
/// When these rules change, bump `LABELS_VERSION` in `mods/mod.rs` so
/// mods already in a library get the new labels.
pub(super) fn detect_kinds(dir: &Path) -> Result<Vec<Kind>> {
    let files = super::walk_files(dir)?;
    let is_hud = files
        .iter()
        .any(|(p, _)| p.starts_with("resource/ui/") || p == "scripts/hudlayout.res");
    let mut kinds = BTreeSet::new();
    if is_hud {
        kinds.insert(Kind::Hud);
    }
    for (path, disk) in &files {
        if let Some(kind) = kind_of(path, disk, is_hud) {
            kinds.insert(kind);
        }
    }
    Ok(kinds.into_iter().collect())
}

fn kind_of(path: &str, disk: &Path, is_hud: bool) -> Option<Kind> {
    // A HUD's own resource files, scripts and menu images are part of the HUD.
    if is_hud
        && [
            "resource/",
            "scripts/hud",
            "materials/vgui/",
            "materials/console/",
        ]
        .iter()
        .any(|p| path.starts_with(p))
    {
        return None;
    }
    let ext = path.rsplit_once('.').map_or("", |(_, e)| e);
    let (top, rest) = path.split_once('/').unwrap_or((path, ""));
    // Lightwarps are the shading ramps players, weapons and buildings use
    // (`materials/models/lightwarps/…`, `pyro_lightwarp.vtf`).
    let file = path.rsplit('/').next().unwrap_or(path);
    if top == "materials" && (file.contains("lightwarp") || file.contains("lightmap")) {
        return Some(Kind::Lightmap);
    }
    Some(match top {
        "particles" => Kind::Particles,
        "models" => {
            let file = rest.rsplit('/').next().unwrap_or(rest);
            let animation = ext == "ani"
                || (ext == "mdl" && (file.contains("animations") || is_animation_model(disk)));
            if animation {
                Kind::Animations
            } else {
                model_area(rest).unwrap_or(Kind::Models)
            }
        }
        "materials" => {
            if rest.starts_with("skybox/") {
                Kind::Skybox
            } else if rest.starts_with("vgui/crosshairs/") {
                Kind::Crosshairs
            } else {
                rest.strip_prefix("models/")
                    .and_then(model_area)
                    .unwrap_or(Kind::Textures)
            }
        }
        "sound" => {
            if rest.starts_with("vo/") {
                Kind::VoiceLines
            } else if rest.starts_with("ui/hitsound") || rest.starts_with("ui/killsound") {
                Kind::Hitsounds
            } else {
                Kind::Sounds
            }
        }
        "scripts" => Kind::Scripts,
        "cfg" => Kind::Config,
        _ => Kind::Other,
    })
}

/// Which part of the game a path under `models/` (or `materials/models/`)
/// belongs to, if it's one with its own label.
fn model_area(path: &str) -> Option<Kind> {
    let path = path
        .strip_prefix("workshop_partner/")
        .or_else(|| path.strip_prefix("workshop/"))
        .unwrap_or(path);
    if path.starts_with("player/items/") {
        Some(Kind::Cosmetics)
    } else if path.starts_with("weapons/") {
        Some(Kind::Weapons)
    } else if path.starts_with("player/") {
        Some(Kind::Players)
    } else {
        None
    }
}

/// Whether a `.mdl` holds only animations (no meshes to draw).
fn is_animation_model(path: &Path) -> bool {
    use std::io::Read;
    let mut header = Vec::with_capacity(256);
    File::open(path)
        .and_then(|f| f.take(256).read_to_end(&mut header))
        .is_ok_and(|_| crate::check::is_animation_only(&header))
}

fn new_stage_dir(staging: &Path) -> Result<PathBuf> {
    Ok(tempfile::Builder::new()
        .prefix("mod-")
        .tempdir_in(staging)?
        .keep())
}

fn sorted_entries(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut entries = fs::read_dir(dir)
        .with_context(|| format!("can't read {}", dir.display()))?
        .map(|e| e.map(|e| e.path()))
        .collect::<io::Result<Vec<_>>>()?;
    entries.sort();
    Ok(entries)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn extension(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}
