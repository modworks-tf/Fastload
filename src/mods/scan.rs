//! Finds mods sitting in `tf/custom` that aren't in the library yet, so they
//! can be added (copied) into Fastload.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use super::import::{archive_base, find_content_roots, find_vpks, is_root_folder};
use super::{Library, walk_files};
use crate::vpk::VpkReader;

/// How deep to look for mod content inside a folder in `tf/custom`.
const MAX_DEPTH: usize = 3;

/// Files and folders in `tf/custom` made by tools rather than added by the
/// user: Fastload's and Casual Preloader's output. Compared lowercase.
const GENERATED_PREFIXES: &[&str] = &[
    "_fastload",
    "_casual_preloader",
    "_quickprecache",
    "zz_run_preloader",
];

/// Whether Fastload should never touch this `tf/custom` entry: tool output,
/// files TF2 makes itself (the workshop folder, readme.txt, sound caches),
/// and configs other apps manage (mastercomfig and anything "comfig",
/// _VenomCrosshairsConfig).
pub fn is_left_alone(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    lower.starts_with('.')
        || GENERATED_PREFIXES.iter().any(|p| lower.starts_with(p))
        || lower == "workshop"
        || lower == "readme.txt"
        || lower == "_venomcrosshairsconfig"
        || lower.contains("comfig")
        || lower.ends_with(".cache")
}

/// A mod in `tf/custom` that isn't in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unmanaged {
    pub path: PathBuf,
    /// The name it would get in the library.
    pub name: String,
    pub is_vpk: bool,
}

/// Lists folders and VPKs in `tf_dir/custom` that contain TF2 content and
/// don't match a mod in the library (by name, or by the file or folder name
/// it was added from).
pub fn scan_custom(tf_dir: &Path, library: &Library) -> Result<Vec<Unmanaged>> {
    let custom = tf_dir.join("custom");
    let mut entries: Vec<PathBuf> = match fs::read_dir(&custom) {
        Ok(entries) => entries.flatten().map(|e| e.path()).collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("can't read {}", custom.display())),
    };
    entries.sort();

    let known = |name: &str, file_name: &str| {
        library
            .mods()
            .iter()
            .any(|m| m.name.eq_ignore_ascii_case(name) || m.source.eq_ignore_ascii_case(file_name))
    };

    let mut found = Vec::new();
    for path in entries {
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let lower = file_name.to_ascii_lowercase();
        if is_left_alone(&file_name) {
            continue;
        }

        let (name, is_vpk) = if path.is_dir() {
            if !folder_has_content(&path)? {
                continue;
            }
            (file_name.clone(), false)
        } else if lower.ends_with(".vpk") && archive_base(&path).is_none() {
            if !vpk_has_content(&path) {
                continue;
            }
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            (stem.strip_suffix("_dir").unwrap_or(&stem).to_owned(), true)
        } else {
            // Sound caches, readmes, numbered VPK archives and so on.
            continue;
        };

        if !known(&name, &file_name) {
            found.push(Unmanaged { path, name, is_vpk });
        }
    }
    Ok(found)
}

/// HUDs stay in tf/custom: Fastload doesn't manage them.
fn is_hud_path(path: &str) -> bool {
    path.starts_with("resource/ui/") || path == "scripts/hudlayout.res"
}

fn folder_has_content(dir: &Path) -> Result<bool> {
    let mut roots = Vec::new();
    find_content_roots(dir, MAX_DEPTH, &mut roots)?;
    for root in &roots {
        if walk_files(root)?.iter().any(|(path, _)| is_hud_path(path)) {
            return Ok(false);
        }
    }
    // Only real files count. TF2's own custom/workshop folder, for example,
    // holds nothing but a generated sound/sound.cache.
    for root in &roots {
        let has_files = walk_files(root)?.iter().any(|(path, _)| {
            path.split('/').next().is_some_and(is_root_folder) && !path.ends_with(".cache")
        });
        if has_files {
            return Ok(true);
        }
    }
    let mut vpks = Vec::new();
    find_vpks(dir, MAX_DEPTH, &mut vpks)?;
    Ok(!vpks.is_empty())
}

fn vpk_has_content(path: &Path) -> bool {
    VpkReader::open(path).is_ok_and(|vpk| {
        !vpk.paths().any(is_hud_path)
            && vpk
                .paths()
                .any(|p| p.contains('/') && p.split('/').next().is_some_and(is_root_folder))
    })
}
