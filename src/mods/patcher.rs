//! In-place patches into TF2's own `tf2_misc` VPK, and putting them back.
//!
//! On pure servers TF2 only trusts its own VPKs for some files, so a mod in
//! tf/custom doesn't load there. Cueki's trick, used here for particles and
//! skybox materials: when the modded file isn't larger than TF2's, write it
//! over TF2's bytes (padded with spaces to the same size) inside the
//! numbered archive, and keep the original in a backup.
//!
//! Only the numbered archives (`tf2_misc_NNN.vpk`) are written. The directory
//! file `tf2_misc_dir.vpk` is signed by Valve; touching it (even to fix the
//! CRCs) makes TF2 distrust the whole VPK on pure servers, so stock models show
//! as ERROR and stock materials as checkerboards.
//!
//! That untouched directory is also the record of what's stock: it holds the
//! CRC of every original file. So instead of guessing from sizes:
//!
//! - TF2's bytes are stock when they match that CRC. Otherwise a backup that
//!   matches it is stock. Otherwise something else changed the file and the
//!   user is told to verify TF2's files.
//! - A backup is only written back when it matches the CRC, and is only
//!   deleted once the archive matches it again.
//! - A backup whose entry already matches the CRC means Steam put TF2's file
//!   back (an update or "Verify integrity"), so the patch is gone and Apply
//!   needs to run again.
//!
//! Backups live in `tf2-backup` in Fastload's data folder, at the same path
//! as inside the VPK (`tf2-backup/particles/crit.pcf`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

use crate::vpk::{Entry, VpkReader};

const DIR_NAME: &str = "tf2_misc_dir.vpk";
const BACKUP_DIR: &str = "tf2-backup";

/// What [`apply`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    /// Written into `tf2_misc`.
    pub patched: usize,
    /// Larger than TF2's file (or stored where it can't be patched), so only
    /// in the custom VPK.
    pub too_large: usize,
    /// TF2 has no file at that path, so only in the custom VPK.
    pub missing_stock: usize,
    /// Earlier patches put back because no mod changes them any more.
    pub restored: Restored,
}

/// What putting TF2's files back did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Restored {
    /// Written back from Fastload's backup.
    pub restored: usize,
    /// Already TF2's own again (Steam put it back), so the backup was dropped.
    pub already_stock: usize,
    /// Changed by something else since, and the backup no longer matches:
    /// only verifying TF2's files in Steam fixes these.
    pub stuck: Vec<String>,
}

/// Where the backups live. `None` in tests: Apply tests run against fake
/// TF2 folders and must never read or change the real backups. This
/// module's own tests pass a temporary folder instead.
#[cfg(test)]
fn backup_root() -> Option<PathBuf> {
    None
}

#[cfg(not(test))]
fn backup_root() -> Option<PathBuf> {
    static MIGRATED: std::sync::Once = std::sync::Once::new();
    let base = super::data_dir()?;
    let root = base.join(BACKUP_DIR);
    MIGRATED.call_once(|| migrate_old_backups(&base, &root));
    Some(root)
}

/// Moves backups from before `patcher.rs` (`particle-backup/particles_x.pcf`
/// and `skybox-backup/x.vmt`) into `tf2-backup`, so earlier patches can
/// still be put back.
#[cfg_attr(test, allow(dead_code))]
fn migrate_old_backups(base: &Path, root: &Path) {
    let old = [
        ("particle-backup", None),
        ("skybox-backup", Some("materials/skybox/")),
    ];
    for (folder, prefix) in old {
        let dir = base.join(folder);
        let Ok(listing) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in listing.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let vpk_path = match prefix {
                // particles/foo.pcf was saved as particles_foo.pcf.
                None => name.replacen('_', "/", 1),
                Some(prefix) => format!("{prefix}{name}"),
            };
            let to = root.join(&vpk_path);
            let moved = to.exists()
                || to.parent().is_some_and(|p| fs::create_dir_all(p).is_ok())
                    && fs::rename(entry.path(), &to).is_ok();
            if moved {
                log::info!("moved backup of {vpk_path} into {}", root.display());
            } else {
                log::warn!("couldn't move backup {}", entry.path().display());
            }
        }
        // Only removes it once it's empty.
        let _ = fs::remove_dir(&dir);
    }
}

fn normalize(path: &str) -> String {
    path.replace('\\', "/").to_ascii_lowercase()
}

fn backup_path(backups: &Path, vpk_path: &str) -> PathBuf {
    backups.join(normalize(vpk_path))
}

fn crc_matches(entry: &Entry, data: &[u8]) -> bool {
    data.len() as u64 == entry.size() && crc32fast::hash(data) == entry.crc
}

fn changed_elsewhere(path: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "TF2's {path} was changed by something other than Fastload. In Steam, right-click \
         Team Fortress 2, then Properties, Installed Files, Verify integrity of game files, \
         and apply again"
    )
}

/// TF2's original bytes of `path` in `tf2_misc`: what the archive holds when
/// that matches TF2's checksum, otherwise Fastload's backup.
pub fn read_stock(reader: &VpkReader, path: &str) -> Result<Vec<u8>> {
    read_stock_in(backup_root().as_deref(), reader, path)
}

fn read_stock_in(backups: Option<&Path>, reader: &VpkReader, path: &str) -> Result<Vec<u8>> {
    let entry = reader
        .get(path)
        .with_context(|| format!("{path} is not in {DIR_NAME}"))?;
    let data = reader.read_unchecked(path, entry)?;
    if crc_matches(entry, &data) {
        return Ok(data);
    }
    if let Some(backups) = backups
        && let Ok(backup) = fs::read(backup_path(backups, path))
        && crc_matches(entry, &backup)
    {
        return Ok(backup);
    }
    Err(changed_elsewhere(path))
}

/// Patches `files` (VPK path → bytes) into `tf2_misc` where they fit, and
/// puts back every earlier patch that `files` no longer covers.
pub fn apply(tf_dir: &Path, files: &BTreeMap<String, Vec<u8>>) -> Result<Report> {
    let Some(backups) = backup_root() else {
        log::warn!("nowhere to keep backups of TF2's files; skipping in-place patches");
        return Ok(Report::default());
    };
    apply_in(tf_dir, &backups, files)
}

fn apply_in(tf_dir: &Path, backups: &Path, files: &BTreeMap<String, Vec<u8>>) -> Result<Report> {
    let dir_path = tf_dir.join(DIR_NAME);
    if !dir_path.is_file() {
        log::warn!("no {} — skipping in-place patches", dir_path.display());
        return Ok(Report::default());
    }
    let reader = VpkReader::open(&dir_path)?;
    let mut report = Report::default();
    let mut patched = BTreeSet::new();

    for (path, data) in files {
        let path = normalize(path);
        let Some(entry) = reader.get(&path) else {
            report.missing_stock += 1;
            continue;
        };
        if !entry.preload.is_empty() || entry.is_embedded() {
            // Both live in the signed directory file.
            log::warn!("{path} is stored in {DIR_NAME} itself; custom VPK only");
            report.too_large += 1;
            continue;
        }
        let size = entry.size() as usize;
        if data.len() > size {
            log::info!(
                "{path}: {} bytes > TF2's {size}; custom VPK only",
                data.len()
            );
            report.too_large += 1;
            continue;
        }

        // Back up the original before touching the archive.
        let stock = read_stock_in(Some(backups), &reader, &path)?;
        let backup = backup_path(backups, &path);
        if fs::read(&backup).ok().as_deref() != Some(&stock[..]) {
            write_backup(&backup, &stock)?;
        }

        let mut padded = data.clone();
        padded.resize(size, b' ');
        if reader.read_unchecked(&path, entry)? != padded {
            write_entry_data(&reader, entry, &padded)
                .with_context(|| format!("couldn't patch {path} in {DIR_NAME}"))?;
            log::info!("patched {path} in {DIR_NAME} ({size} bytes)");
        }
        patched.insert(path);
        report.patched += 1;
    }

    report.restored = restore_except(backups, &reader, &patched)?;
    Ok(report)
}

/// Writes a backup through a temporary file, so a failure never leaves a
/// half-written one behind.
fn write_backup(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path.parent().context("backup path has no folder")?;
    fs::create_dir_all(parent).with_context(|| format!("can't create {}", parent.display()))?;
    let temp = path.with_extension("tmp");
    fs::write(&temp, data).with_context(|| format!("can't back up to {}", temp.display()))?;
    fs::rename(&temp, path).with_context(|| format!("can't back up to {}", path.display()))?;
    Ok(())
}

/// Puts every patched file back into `tf2_misc`.
pub fn restore_all(tf_dir: &Path) -> Result<Restored> {
    let dir_path = tf_dir.join(DIR_NAME);
    let Some(backups) = backup_root() else {
        return Ok(Restored::default());
    };
    if !dir_path.is_file() {
        return Ok(Restored::default());
    }
    restore_except(&backups, &VpkReader::open(&dir_path)?, &BTreeSet::new())
}

/// Patched files that are TF2's own again: Steam put them back (it does
/// that when TF2 updates, or on "Verify integrity"), so Apply needs to run
/// again to bring the mods back.
pub fn reverted(tf_dir: &Path) -> Result<Vec<String>> {
    let Some(backups) = backup_root() else {
        return Ok(Vec::new());
    };
    reverted_in(tf_dir, &backups)
}

fn reverted_in(tf_dir: &Path, backups: &Path) -> Result<Vec<String>> {
    let dir_path = tf_dir.join(DIR_NAME);
    let paths = backed_up(backups);
    if paths.is_empty() || !dir_path.is_file() {
        return Ok(Vec::new());
    }
    let reader = VpkReader::open(&dir_path)?;
    let mut reverted = Vec::new();
    for path in paths {
        if let Some(entry) = reader.get(&path)
            && crc_matches(entry, &reader.read_unchecked(&path, entry)?)
        {
            reverted.push(path);
        }
    }
    Ok(reverted)
}

/// Every VPK path with a backup.
fn backed_up(backups: &Path) -> Vec<String> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
        let Ok(listing) = fs::read_dir(dir) else {
            return;
        };
        for entry in listing.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, root, out);
            } else if path.extension().is_none_or(|e| e != "tmp")
                && let Ok(rel) = path.strip_prefix(root)
            {
                out.push(normalize(&rel.to_string_lossy()));
            }
        }
    }
    let mut out = Vec::new();
    walk(backups, backups, &mut out);
    out.sort();
    out
}

/// Puts backed-up files back into `tf2_misc`, except those in `keep`, and
/// drops their backups.
fn restore_except(backups: &Path, reader: &VpkReader, keep: &BTreeSet<String>) -> Result<Restored> {
    let mut done = Restored::default();
    for path in backed_up(backups) {
        if keep.contains(&path) {
            continue;
        }
        let backup = backup_path(backups, &path);
        let Some(entry) = reader.get(&path) else {
            log::warn!("TF2 no longer has {path}; dropping its backup");
            remove_backup(backups, &backup)?;
            continue;
        };
        if crc_matches(entry, &reader.read_unchecked(&path, entry)?) {
            log::info!("TF2's {path} is already back; dropping its backup");
            done.already_stock += 1;
            remove_backup(backups, &backup)?;
            continue;
        }
        let data = fs::read(&backup).with_context(|| format!("can't read {}", backup.display()))?;
        if !crc_matches(entry, &data) {
            log::warn!(
                "{path} was changed by something else and its backup doesn't match TF2's \
                 checksum; keeping the backup"
            );
            done.stuck.push(path);
            continue;
        }
        write_entry_data(reader, entry, &data)
            .with_context(|| format!("couldn't put back {path}"))?;
        ensure!(
            crc_matches(entry, &reader.read_unchecked(&path, entry)?),
            "{path} still doesn't match TF2's checksum after putting it back"
        );
        log::info!("put TF2's own {path} back in {DIR_NAME}");
        done.restored += 1;
        remove_backup(backups, &backup)?;
    }
    Ok(done)
}

/// Deletes a backup and any folders it leaves empty.
fn remove_backup(backups: &Path, backup: &Path) -> Result<()> {
    fs::remove_file(backup).with_context(|| format!("can't remove {}", backup.display()))?;
    let mut dir = backup.parent();
    while let Some(d) = dir
        && d != backups
        && fs::remove_dir(d).is_ok()
    {
        dir = d.parent();
    }
    Ok(())
}

/// Overwrites an entry's bytes in its numbered archive (`tf2_misc_NNN.vpk`).
fn write_entry_data(reader: &VpkReader, entry: &Entry, data: &[u8]) -> Result<()> {
    ensure!(
        data.len() as u64 == entry.size(),
        "patched data must match the entry's size"
    );
    if !entry.preload.is_empty() || entry.is_embedded() {
        bail!("only entries in the numbered archives can be patched");
    }
    let (file_path, offset) = reader.data_location(entry)?;
    ensure!(
        file_path != reader.dir_path(),
        "refusing to write into {}",
        file_path.display()
    );
    let mut file = OpenOptions::new()
        .write(true)
        .open(&file_path)
        .with_context(|| format!("can't open {} for writing", file_path.display()))?;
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
    const SKY: &[u8] = b"\"sky\"{\"$basetexture\" \"skybox/sky_tf2_01_up\"}";
    const OTHER: &[u8] = b"a neighbouring file";
    const CRIT: &str = "particles/crit.pcf";
    const SKY_PATH: &str = "materials/skybox/sky_tf2_01_up.vmt";

    /// A split `tf2_misc` with a particle, a skybox and a neighbour, plus a
    /// backup folder.
    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let tf = dir.path().join("tf");
        let backups = dir.path().join(BACKUP_DIR);
        fs::create_dir_all(&tf).unwrap();
        let mut writer = VpkWriter::new();
        writer.add_bytes(CRIT, STOCK).unwrap();
        writer.add_bytes(SKY_PATH, SKY).unwrap();
        writer.add_bytes("models/other.mdl", OTHER).unwrap();
        writer.write_split(tf.join(DIR_NAME), 1 << 20).unwrap();
        (dir, tf, backups)
    }

    fn reader(tf: &Path) -> VpkReader {
        VpkReader::open(tf.join(DIR_NAME)).unwrap()
    }

    fn raw(tf: &Path, path: &str) -> Vec<u8> {
        let reader = reader(tf);
        reader
            .read_unchecked(path, reader.get(path).unwrap())
            .unwrap()
    }

    fn files(entries: &[(&str, &[u8])]) -> BTreeMap<String, Vec<u8>> {
        entries
            .iter()
            .map(|(p, d)| ((*p).to_owned(), d.to_vec()))
            .collect()
    }

    /// Writes bytes into an entry the way another tool would.
    fn tamper(tf: &Path, path: &str, data: &[u8]) {
        let reader = reader(tf);
        let entry = reader.get(path).unwrap();
        let mut padded = data.to_vec();
        padded.resize(entry.size() as usize, b'!');
        write_entry_data(&reader, entry, &padded).unwrap();
    }

    #[test]
    fn patches_archive_only_and_puts_it_back() {
        let (_dir, tf, backups) = setup();
        let dir_before = fs::read(tf.join(DIR_NAME)).unwrap();

        let report = apply_in(
            &tf,
            &backups,
            &files(&[(CRIT, b"modded"), (SKY_PATH, b"sky")]),
        )
        .unwrap();
        assert_eq!(report.patched, 2);
        // The signed directory file is never touched.
        assert_eq!(fs::read(tf.join(DIR_NAME)).unwrap(), dir_before);
        assert!(raw(&tf, CRIT).starts_with(b"modded"));
        assert_eq!(raw(&tf, CRIT).len(), STOCK.len());
        assert_eq!(reader(&tf).read("models/other.mdl").unwrap(), OTHER);
        // Backups mirror the VPK path.
        assert_eq!(fs::read(backups.join(CRIT)).unwrap(), STOCK);
        assert_eq!(fs::read(backups.join(SKY_PATH)).unwrap(), SKY);
        // Stock comes from the backup, not the patched archive.
        assert_eq!(
            read_stock_in(Some(&backups), &reader(&tf), CRIT).unwrap(),
            STOCK
        );

        // Applying again keeps the real stock as the backup.
        apply_in(&tf, &backups, &files(&[(CRIT, b"modded again")])).unwrap();
        assert_eq!(fs::read(backups.join(CRIT)).unwrap(), STOCK);
        // ...and the skybox nobody changes any more went back.
        assert_eq!(reader(&tf).read(SKY_PATH).unwrap(), SKY);
        assert!(!backups.join(SKY_PATH).exists());

        // Nothing changes it any more: TF2's own file goes back.
        let report = apply_in(&tf, &backups, &BTreeMap::new()).unwrap();
        assert_eq!(report.restored.restored, 1);
        assert_eq!(reader(&tf).read(CRIT).unwrap(), STOCK);
        assert_eq!(fs::read(tf.join(DIR_NAME)).unwrap(), dir_before);
        assert!(backed_up(&backups).is_empty());
        assert_eq!(fs::read_dir(&backups).unwrap().count(), 0);
    }

    #[test]
    fn leaves_larger_files_alone() {
        let (_dir, tf, backups) = setup();
        let big = vec![b'x'; STOCK.len() + 1];
        let report = apply_in(&tf, &backups, &files(&[(CRIT, &big)])).unwrap();
        assert_eq!((report.patched, report.too_large), (0, 1));
        assert_eq!(reader(&tf).read(CRIT).unwrap(), STOCK);
        assert!(backed_up(&backups).is_empty());
    }

    #[test]
    fn notices_when_steam_puts_files_back() {
        let (_dir, tf, backups) = setup();
        apply_in(&tf, &backups, &files(&[(CRIT, b"modded")])).unwrap();
        assert!(reverted_in(&tf, &backups).unwrap().is_empty());

        // "Verify integrity" writes TF2's own bytes back.
        tamper(&tf, CRIT, STOCK);
        assert_eq!(reverted_in(&tf, &backups).unwrap(), [CRIT]);

        // Applying again patches it again from the (still right) backup.
        apply_in(&tf, &backups, &files(&[(CRIT, b"modded")])).unwrap();
        assert!(raw(&tf, CRIT).starts_with(b"modded"));
        assert!(reverted_in(&tf, &backups).unwrap().is_empty());

        // Putting everything back after a verify just drops the backup.
        tamper(&tf, CRIT, STOCK);
        let done = restore_except(&backups, &reader(&tf), &BTreeSet::new()).unwrap();
        assert_eq!((done.restored, done.already_stock), (0, 1));
        assert!(backed_up(&backups).is_empty());
    }

    #[test]
    fn refuses_files_another_tool_changed() {
        let (_dir, tf, backups) = setup();
        tamper(&tf, CRIT, b"someone else's crits");
        let error = apply_in(&tf, &backups, &files(&[(CRIT, b"modded")])).unwrap_err();
        assert!(
            format!("{error:#}").contains("Verify integrity"),
            "{error:#}"
        );
        // Nothing was backed up or written.
        assert!(backed_up(&backups).is_empty());
        assert!(raw(&tf, CRIT).starts_with(b"someone else's crits"));
    }

    #[test]
    fn keeps_a_backup_it_cant_use() {
        let (_dir, tf, backups) = setup();
        apply_in(&tf, &backups, &files(&[(CRIT, b"modded")])).unwrap();
        // The backup gets damaged, and then something else rewrites the file.
        fs::write(backups.join(CRIT), b"not the stock bytes at all").unwrap();
        tamper(&tf, CRIT, b"another tool");
        let done = restore_except(&backups, &reader(&tf), &BTreeSet::new()).unwrap();
        assert_eq!(done.stuck, [CRIT]);
        assert!(backups.join(CRIT).exists());
        assert!(raw(&tf, CRIT).starts_with(b"another tool"));
    }

    #[test]
    fn moves_old_backups_across() {
        let (dir, tf, _) = setup();
        let base = dir.path().join("data");
        let root = base.join(BACKUP_DIR);
        fs::create_dir_all(base.join("particle-backup")).unwrap();
        fs::create_dir_all(base.join("skybox-backup")).unwrap();
        fs::write(base.join("particle-backup/particles_crit.pcf"), STOCK).unwrap();
        fs::write(base.join("skybox-backup/sky_tf2_01_up.vmt"), SKY).unwrap();
        migrate_old_backups(&base, &root);
        assert_eq!(backed_up(&root), [SKY_PATH, CRIT]);
        assert!(!base.join("particle-backup").exists());
        assert!(!base.join("skybox-backup").exists());

        // And they still put patched files back.
        tamper(&tf, CRIT, b"patched");
        tamper(&tf, SKY_PATH, b"patched");
        let done = restore_except(&root, &reader(&tf), &BTreeSet::new()).unwrap();
        assert_eq!(done.restored, 2);
        assert_eq!(reader(&tf).read(CRIT).unwrap(), STOCK);
        assert_eq!(reader(&tf).read(SKY_PATH).unwrap(), SKY);
    }
}
