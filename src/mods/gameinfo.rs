//! Patch `tf/gameinfo.txt` so custom assets can survive Valve casual servers.
//!
//! Changing `type multiplayer_only` to `type singleplayer_only` weakens large
//! parts of multiplayer `sv_pure`. Fastload does this as part of Apply and
//! keeps a backup so the user can restore the original file.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

const FILE_NAME: &str = "gameinfo.txt";
const BACKUP_NAME: &str = "gameinfo.txt";

const STOCK: &str = "type multiplayer_only";
const PATCHED: &str = "type singleplayer_only";

/// Whether `gameinfo.txt` is in the stock or patched state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Still has `type multiplayer_only`.
    Stock,
    /// Already has `type singleplayer_only`.
    Patched,
    /// Neither line is present (user or another tool changed it).
    Unknown,
}

/// Path to TF2's `gameinfo.txt`.
pub fn path(tf_dir: &Path) -> PathBuf {
    tf_dir.join(FILE_NAME)
}

/// Where Fastload keeps the original `gameinfo.txt`.
///
/// Lives under the same root as the mod library (`%APPDATA%\Fastload` on
/// Windows), so a Steam "Verify integrity" does not delete the backup.
pub fn backup_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("FASTLOAD_SETTINGS") {
        return Some(PathBuf::from(dir).join("gameinfo-backup"));
    }
    let base = if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?).join("Fastload")
    } else if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        PathBuf::from(xdg).join("fastload")
    } else {
        PathBuf::from(std::env::var_os("HOME")?).join(".local/share/fastload")
    };
    Some(base.join("gameinfo-backup"))
}

fn backup_path() -> Result<PathBuf> {
    let dir = backup_dir().context("can't find a place to keep the gameinfo.txt backup")?;
    Ok(dir.join(BACKUP_NAME))
}

fn backup_path_for_install(_tf_dir: &Path) -> Result<PathBuf> {
    #[cfg(test)]
    {
        Ok(_tf_dir.join("gameinfo.txt.bak"))
    }
    #[cfg(not(test))]
    {
        backup_path()
    }
}

#[cfg(test)]
pub(crate) fn write_test_gameinfo(tf_dir: &Path) {
    fs::write(
        path(tf_dir),
        "\"GameInfo\"\n{\n\tgame \"Team Fortress 2\"\n\ttype multiplayer_only\n}\n",
    )
    .unwrap();
}

/// Read the current state of `tf/gameinfo.txt`.
pub fn state(tf_dir: &Path) -> Result<State> {
    let text = fs::read_to_string(path(tf_dir))
        .with_context(|| format!("can't read {}", path(tf_dir).display()))?;
    // Check the patched form first so a file that somehow has both is treated
    // as already patched.
    if text.contains(PATCHED) {
        Ok(State::Patched)
    } else if text.contains(STOCK) {
        Ok(State::Stock)
    } else {
        Ok(State::Unknown)
    }
}

/// Ensure `gameinfo.txt` is patched for casual. Creates a backup the first
/// time. Returns `true` if the file was changed.
pub fn ensure_patched(tf_dir: &Path) -> Result<bool> {
    match state(tf_dir)? {
        State::Patched => {
            log::debug!("gameinfo.txt already patched for casual");
            Ok(false)
        }
        State::Unknown => bail!(
            "gameinfo.txt has been changed by something else. \
             Restore it (or verify TF2's files in Steam) before applying."
        ),
        State::Stock => {
            let p = path(tf_dir);
            let backup = backup_path_for_install(tf_dir)?;
            if let Some(parent) = backup.parent() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("can't create {}", parent.display()))?;
            }
            if !backup.exists() {
                fs::copy(&p, &backup)
                    .with_context(|| format!("can't backup {}", p.display()))?;
                log::info!("backed up gameinfo.txt to {}", backup.display());
            }

            let original = fs::read_to_string(&p)
                .with_context(|| format!("can't read {}", p.display()))?;
            let patched = original.replacen(STOCK, PATCHED, 1);
            ensure!(
                patched != original,
                "couldn't find the 'type multiplayer_only' line in gameinfo.txt"
            );

            // Write to a temp file next to the target, then rename.
            let tmp = p.with_extension("txt.tmp");
            fs::write(&tmp, &patched)
                .with_context(|| format!("can't write {}", tmp.display()))?;
            fs::rename(&tmp, &p).with_context(|| {
                format!(
                    "can't replace {} (is TF2 running, or is the file read-only?)",
                    p.display()
                )
            })?;

            log::info!("patched gameinfo.txt for casual (type singleplayer_only)");
            Ok(true)
        }
    }
}

/// Restore the original `gameinfo.txt` from Fastload's backup.
/// Returns `true` if a restore happened.
pub fn restore(tf_dir: &Path) -> Result<bool> {
    let backup = backup_path_for_install(tf_dir)?;
    if !backup.exists() {
        log::debug!("no gameinfo.txt backup to restore");
        return Ok(false);
    }
    let p = path(tf_dir);
    fs::copy(&backup, &p).with_context(|| {
        format!(
            "can't restore {} (is TF2 running, or is the file read-only?)",
            p.display()
        )
    })?;
    log::info!("restored gameinfo.txt from backup");
    Ok(true)
}

/// Whether Fastload currently has a backup of the original file.
pub fn has_backup() -> bool {
    backup_path().is_ok_and(|p| p.exists())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn setup() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let tf = root.path().join("tf");
        fs::create_dir_all(&tf).unwrap();
        write_test_gameinfo(&tf);
        (root, tf)
    }

    #[test]
    fn detects_stock_and_patched() {
        let (_root, tf) = setup();
        assert_eq!(state(&tf).unwrap(), State::Stock);
        ensure_patched(&tf).unwrap();
        assert_eq!(state(&tf).unwrap(), State::Patched);
    }

    #[test]
    fn patch_is_idempotent() {
        let (_root, tf) = setup();
        assert!(ensure_patched(&tf).unwrap());
        assert!(!ensure_patched(&tf).unwrap());
    }

    #[test]
    fn restore_puts_stock_back() {
        let (_root, tf) = setup();
        ensure_patched(&tf).unwrap();
        assert_eq!(state(&tf).unwrap(), State::Patched);
        assert!(restore(&tf).unwrap());
        assert_eq!(state(&tf).unwrap(), State::Stock);
    }

    #[test]
    fn unknown_state_is_refused() {
        let (_root, tf) = setup();
        fs::write(path(&tf), "type something_else\n").unwrap();
        let err = ensure_patched(&tf).unwrap_err();
        assert!(err.to_string().contains("changed by something else"));
    }
}
