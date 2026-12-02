//! Size-matched in-place particle patches into TF2's official `tf2_misc` VPK.
//!
//! Cueki pads a modified `.pcf` to the stock size and overwrites the bytes in
//! the game VPK so pure still "sees" the official path. We do the same when the
//! merged particle is **not larger** than stock, and keep a backup under
//! Fastload's data dir so restore is possible.
//!
//! Only the numbered archives (`tf2_misc_NNN.vpk`) are written. The directory
//! file `tf2_misc_dir.vpk` is signed by Valve; touching it (even to fix the
//! CRCs) makes TF2 distrust the whole VPK on pure servers, so stock models show
//! as ERROR and stock materials as checkerboards. The tree's CRC therefore no
//! longer matches a patched entry, which is why stock reads go through
//! [`read_stock`].
//!
//! Files that don't fit stay only in the custom Apply VPK (existing behaviour).
//! Collection matching is by exact `.pcf` path against stock — the same rule
//! cueki uses for in-place patches. Oversized replacements are still registered
//! in the particle manifest and served from the custom VPK on casual.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use crate::vpk::{Entry, VpkReader};

const DIR_NAME: &str = "tf2_misc_dir.vpk";

/// Where Fastload keeps original particle bytes before patching the game VPK.
///
/// `None` in tests: Apply tests run against fake TF2 folders and must never
/// read or delete the real backups. This module's own tests pass a temp dir.
#[cfg(test)]
fn backup_dir() -> Option<PathBuf> {
    None
}

#[cfg(not(test))]
fn backup_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("FASTLOAD_SETTINGS") {
        return Some(PathBuf::from(dir).join("particle-backup"));
    }
    let base = if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?).join("Fastload")
    } else if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        PathBuf::from(xdg).join("fastload")
    } else {
        PathBuf::from(std::env::var_os("HOME")?).join(".local/share/fastload")
    };
    Some(base.join("particle-backup"))
}

fn backup_path_for(backups: &Path, vpk_path: &str) -> PathBuf {
    // particles/foo.pcf -> particles_foo.pcf
    backups.join(vpk_path.replace(['/', '\\'], "_"))
}

/// Result of trying to patch official particle files.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    /// Successfully size-matched and written into `tf2_misc`.
    pub patched: usize,
    /// Skipped because the merged file was larger than stock (still in custom VPK).
    pub too_large: usize,
    /// Skipped because the path wasn't in `tf2_misc` (new collections).
    pub missing_stock: usize,
    /// Earlier patches put back to stock because no mod changes them now.
    pub restored: usize,
}

/// The stock bytes of `path`: Fastload's backup when it has patched that
/// entry, otherwise what `tf2_misc` holds.
///
/// After a patch the archive holds the merged file, so reading it as "stock"
/// would merge mods on top of last Apply's result.
pub fn read_stock(reader: &VpkReader, path: &str) -> Result<Vec<u8>> {
    match backup_dir() {
        Some(backups) => read_stock_in(&backups, reader, path),
        None => reader.read(path),
    }
}

fn read_stock_in(backups: &Path, reader: &VpkReader, path: &str) -> Result<Vec<u8>> {
    if let Some(entry) = reader.get(path)
        && let bak = backup_path_for(backups, path)
        && let Ok(data) = fs::read(&bak)
    {
        if data.len() as u64 == entry.size() {
            return Ok(data);
        }
        log::warn!(
            "particle backup {} doesn't match TF2's {path} (TF2 updated?); ignoring it",
            bak.display()
        );
    }
    reader.read(path)
}

/// Patch stock particle entries in `tf2_misc` with `merged` (path → bytes),
/// and put back any entry patched before that `merged` no longer covers.
///
/// Only the archive data is written. `tf2_misc_dir.vpk` is signed by Valve,
/// and changing it (even just the CRCs) makes TF2 distrust the whole VPK on
/// pure servers: every model in it turns into an ERROR and every material
/// into a checkerboard.
pub fn apply(tf_dir: &Path, merged: &BTreeMap<String, Vec<u8>>) -> Result<Report> {
    let Some(backups) = backup_dir() else {
        log::warn!("nowhere to keep particle backups; skipping particle in-place patch");
        return Ok(Report::default());
    };
    apply_in(tf_dir, &backups, merged)
}

fn apply_in(tf_dir: &Path, backups: &Path, merged: &BTreeMap<String, Vec<u8>>) -> Result<Report> {
    let dir_path = tf_dir.join(DIR_NAME);
    if !dir_path.is_file() {
        log::warn!(
            "no {} — skipping particle in-place patch",
            dir_path.display()
        );
        return Ok(Report::default());
    }

    let reader = VpkReader::open(&dir_path)?;
    let mut report = Report::default();
    let mut patched = BTreeSet::new();

    for (path, data) in merged {
        let Some(entry) = reader.get(path) else {
            report.missing_stock += 1;
            continue;
        };
        if !entry.preload.is_empty() || entry.is_embedded() {
            // Both live in the signed directory file.
            log::warn!("particle {path}: stored in {DIR_NAME} itself; custom VPK only");
            report.too_large += 1;
            continue;
        }
        let stock_size = entry.size() as usize;
        if data.len() > stock_size {
            log::info!(
                "particle {path}: merged {} bytes > stock {stock_size}; custom VPK only",
                data.len()
            );
            report.too_large += 1;
            continue;
        }

        let bak = backup_path_for(backups, path);
        let stock = read_stock_in(backups, &reader, path)?;
        if fs::read(&bak).ok().as_deref() != Some(&stock[..]) {
            if let Some(parent) = bak.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&bak, &stock).with_context(|| format!("can't back up {}", bak.display()))?;
        }

        let mut padded = data.clone();
        padded.resize(stock_size, b' ');
        write_entry_data(&reader, entry, &padded)
            .with_context(|| format!("writing particle data for {path}"))?;
        patched.insert(path.as_str());
        report.patched += 1;
        log::info!("patched {path} in {DIR_NAME} ({} bytes)", padded.len());
    }

    report.restored = restore_except(backups, &reader, &patched)?;
    Ok(report)
}

/// Put every backed-up particle back into `tf2_misc`.
#[expect(dead_code, reason = "particle backup restoration has no caller yet")]
pub fn restore(tf_dir: &Path) -> Result<usize> {
    let dir_path = tf_dir.join(DIR_NAME);
    if !dir_path.is_file() {
        return Ok(0);
    }
    let Some(backups) = backup_dir() else {
        return Ok(0);
    };
    restore_except(&backups, &VpkReader::open(&dir_path)?, &BTreeSet::new())
}

/// Put backed-up particles back into `tf2_misc`, except those in `keep`, and
/// drop their backups.
fn restore_except(backups: &Path, reader: &VpkReader, keep: &BTreeSet<&str>) -> Result<usize> {
    let Ok(listing) = fs::read_dir(backups) else {
        return Ok(0);
    };
    let mut restored = 0;
    for entry in listing {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let vpk_path = name.replacen('_', "/", 1);
        if keep.contains(vpk_path.as_str()) || !path.is_file() {
            continue;
        }
        let data = fs::read(&path)?;
        match reader.get(&vpk_path) {
            Some(vpk_entry) if data.len() as u64 == vpk_entry.size() => {
                write_entry_data(reader, vpk_entry, &data)
                    .with_context(|| format!("restoring {vpk_path}"))?;
                restored += 1;
                log::info!("put TF2's own {vpk_path} back in {DIR_NAME}");
            }
            _ => log::warn!(
                "backup {} doesn't match TF2's files; dropping it",
                path.display()
            ),
        }
        fs::remove_file(&path).with_context(|| format!("can't remove {}", path.display()))?;
    }
    Ok(restored)
}

/// Overwrite an entry's bytes in its numbered archive (`tf2_misc_NNN.vpk`).
fn write_entry_data(reader: &VpkReader, entry: &Entry, data: &[u8]) -> Result<()> {
    ensure!(
        data.len() as u64 == entry.size(),
        "patched data must match entry size"
    );
    ensure!(
        entry.preload.is_empty() && !entry.is_embedded(),
        "only entries in the numbered archives can be patched"
    );
    let (file_path, offset) = reader.data_location(entry)?;
    ensure!(
        file_path != reader.dir_path(),
        "refusing to write into {}",
        file_path.display()
    );
    let mut file = OpenOptions::new()
        .write(true)
        .open(&file_path)
        .with_context(|| format!("can't open {} for write", file_path.display()))?;
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(data)?;
    file.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vpk::VpkWriter;

    const STOCK: &[u8] = b"stock crit particle bytes";
    const OTHER: &[u8] = b"a neighbouring file";

    /// A split `tf2_misc` with a particle and a neighbour, plus a backup dir.
    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let tf = dir.path().join("tf");
        let backups = dir.path().join("backups");
        fs::create_dir_all(&tf).unwrap();
        let mut writer = VpkWriter::new();
        writer.add_bytes("particles/crit.pcf", STOCK).unwrap();
        writer.add_bytes("models/other.mdl", OTHER).unwrap();
        writer.write_split(tf.join(DIR_NAME), 1 << 20).unwrap();
        (dir, tf, backups)
    }

    fn raw(reader: &VpkReader, path: &str) -> Vec<u8> {
        let entry = reader.get(path).unwrap();
        let (file, offset) = reader.data_location(entry).unwrap();
        let data = fs::read(file).unwrap();
        data[offset as usize..][..entry.size() as usize].to_vec()
    }

    fn merged(data: &[u8]) -> BTreeMap<String, Vec<u8>> {
        BTreeMap::from([("particles/crit.pcf".to_owned(), data.to_vec())])
    }

    #[test]
    fn patches_archive_only_and_restores() {
        let (_dir, tf, backups) = setup();
        let dir_before = fs::read(tf.join(DIR_NAME)).unwrap();

        let report = apply_in(&tf, &backups, &merged(b"modded")).unwrap();
        assert_eq!(report.patched, 1);
        // The signed directory file is never touched.
        assert_eq!(fs::read(tf.join(DIR_NAME)).unwrap(), dir_before);
        let reader = VpkReader::open(tf.join(DIR_NAME)).unwrap();
        // Raw bytes: the tree's CRC still describes stock, so `read` refuses.
        let patched = raw(&reader, "particles/crit.pcf");
        assert_eq!(patched.len(), STOCK.len());
        assert!(patched.starts_with(b"modded"));
        assert_eq!(reader.read("models/other.mdl").unwrap(), OTHER);
        // Stock comes from the backup, not the patched archive.
        let stock = read_stock_in(&backups, &reader, "particles/crit.pcf").unwrap();
        assert_eq!(stock, STOCK);

        // Applying again keeps the real stock as the backup.
        apply_in(&tf, &backups, &merged(b"modded again")).unwrap();
        let stock = read_stock_in(&backups, &reader, "particles/crit.pcf").unwrap();
        assert_eq!(stock, STOCK);

        // No mod changes it any more: TF2's own file goes back.
        let report = apply_in(&tf, &backups, &BTreeMap::new()).unwrap();
        assert_eq!(report.restored, 1);
        assert_eq!(reader.read("particles/crit.pcf").unwrap(), STOCK);
        assert_eq!(fs::read(tf.join(DIR_NAME)).unwrap(), dir_before);
        assert_eq!(fs::read_dir(&backups).unwrap().count(), 0);
    }

    #[test]
    fn leaves_larger_files_alone() {
        let (_dir, tf, backups) = setup();
        let big = vec![b'x'; STOCK.len() + 1];
        let report = apply_in(&tf, &backups, &merged(&big)).unwrap();
        assert_eq!((report.patched, report.too_large), (0, 1));
        let reader = VpkReader::open(tf.join(DIR_NAME)).unwrap();
        assert_eq!(reader.read("particles/crit.pcf").unwrap(), STOCK);
    }
}
