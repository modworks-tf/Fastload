//! Mods added from `tf/custom` still sit there after being added, so they'd
//! load twice: once from `tf/custom` and once from Fastload's VPK. When
//! Fastload applies, it moves those originals into a backup folder instead
//! of deleting them, and can put them back.
//!
//! Backups live in `<backup root>/<unix time>/`, one folder per Apply, each
//! holding the moved folders and VPK files under their original names.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

use super::import::archive_base;

/// One Apply's worth of moved originals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSet {
    pub dir: PathBuf,
    /// Unix seconds when the originals were moved.
    pub when: u64,
    /// The mods in it, by their name in `tf/custom` (folders and VPKs;
    /// archives and caches that belong to them aren't listed).
    pub items: Vec<String>,
}

/// Moves the `tf/custom` items named in `names` (folder or VPK names, as
/// recorded when the mods were added) into a new backup set. A split VPK
/// takes its numbered archives with it, and sound caches go too. Items
/// that are no longer there are skipped. Returns the names moved.
pub fn move_originals(tf_dir: &Path, names: &[String], backup_root: &Path) -> Result<Vec<String>> {
    let custom = tf_dir.join("custom");
    let set_dir = backup_root.join(unix_now().to_string());
    let mut moved = Vec::new();
    for name in names {
        let files = item_files(&custom, name);
        if files.is_empty() {
            continue;
        }
        fs::create_dir_all(&set_dir)
            .with_context(|| format!("can't create {}", set_dir.display()))?;
        for file in files {
            let target = set_dir.join(file.file_name().unwrap());
            move_path(&file, &target).with_context(|| {
                format!(
                    "can't move {} out of tf/custom (is TF2 running?)",
                    file.display()
                )
            })?;
        }
        moved.push(name.clone());
    }
    Ok(moved)
}

/// Backup sets, newest first.
pub fn list_backups(backup_root: &Path) -> Vec<BackupSet> {
    let Ok(entries) = fs::read_dir(backup_root) else {
        return Vec::new();
    };
    let mut sets: Vec<BackupSet> = entries
        .flatten()
        .filter_map(|e| {
            let when = e.file_name().to_string_lossy().parse().ok()?;
            let items = top_level_items(&e.path());
            (!items.is_empty()).then(|| BackupSet {
                dir: e.path(),
                when,
                items,
            })
        })
        .collect();
    sets.sort_by_key(|s| std::cmp::Reverse(s.when));
    sets
}

/// Puts a backup set's items back into `tf/custom`. Anything whose name is
/// taken there again is left in the backup. Returns (restored, left behind).
pub fn restore(set: &BackupSet, tf_dir: &Path) -> Result<(Vec<String>, Vec<String>)> {
    let custom = tf_dir.join("custom");
    fs::create_dir_all(&custom)?;
    let (mut restored, mut kept) = (Vec::new(), Vec::new());
    for name in &set.items {
        let files = item_files(&set.dir, name);
        if files
            .iter()
            .any(|f| custom.join(f.file_name().unwrap()).exists())
        {
            kept.push(name.clone());
            continue;
        }
        for file in files {
            let target = custom.join(file.file_name().unwrap());
            move_path(&file, &target)
                .with_context(|| format!("can't put {} back (is TF2 running?)", file.display()))?;
        }
        restored.push(name.clone());
    }
    // Drop the set once it's empty.
    if top_level_items(&set.dir).is_empty() {
        let _ = fs::remove_dir_all(&set.dir);
    }
    Ok((restored, kept))
}

/// Deletes a backup set for good. Slow for big mods, so call it off the UI
/// thread.
pub fn delete_backup(set: &BackupSet) -> Result<()> {
    fs::remove_dir_all(&set.dir).with_context(|| format!("can't delete {}", set.dir.display()))
}

/// The files in `dir` that make up the item `name`: a folder, or a VPK with
/// its archives and sound caches.
fn item_files(dir: &Path, name: &str) -> Vec<PathBuf> {
    let path = dir.join(name);
    if path.is_dir() {
        return vec![path];
    }
    let mut files = Vec::new();
    if path.is_file() {
        files.push(path.clone());
    }
    if let Some(base) = name.strip_suffix("_dir.vpk") {
        for i in 0..1000 {
            let archive = dir.join(format!("{base}_{i:03}.vpk"));
            if !archive.is_file() {
                break;
            }
            files.push(archive);
        }
        files.push(dir.join(format!("{base}.vpk.sound.cache")));
    }
    if !files.is_empty() {
        files.push(dir.join(format!("{name}.sound.cache")));
    }
    files.retain(|f| f.exists());
    files
}

/// Folders and VPKs in `dir`, without archives and caches.
fn top_level_items(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items: Vec<String> = entries
        .flatten()
        .filter(|e| {
            let path = e.path();
            path.is_dir()
                || (e
                    .file_name()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .ends_with(".vpk")
                    && archive_base(&path).is_none())
        })
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    items.sort();
    items
}

/// Renames, or copies then deletes when the two are on different drives.
/// Any other failure (usually TF2 or another program holding a file open)
/// is returned as it is: copying, then failing to delete halfway, would
/// leave the original half there.
fn move_path(from: &Path, to: &Path) -> Result<()> {
    match fs::rename(from, to) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {}
        Err(e) => return Err(e.into()),
    }
    if let Err(e) = copy_recursive(from, to) {
        // Don't leave a partial copy behind.
        let _ = if to.is_dir() {
            fs::remove_dir_all(to)
        } else {
            fs::remove_file(to)
        };
        return Err(e);
    }
    if from.is_dir() {
        fs::remove_dir_all(from)?;
    } else {
        fs::remove_file(from)?;
    }
    Ok(())
}

fn copy_recursive(from: &Path, to: &Path) -> Result<()> {
    if from.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else {
        fs::copy(from, to)?;
    }
    Ok(())
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
