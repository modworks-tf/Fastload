//! Patch `tf/gameinfo.txt` so custom assets can survive Valve casual servers.
//!
//! Commenting out `type multiplayer_only` (`//type multiplayer_only`, as
//! cueki does) lets custom files load there, and leaves the game type at
//! TF2's default so its other settings stay as they are. Older Fastload
//! versions changed it to `type singleplayer_only` instead; Apply switches
//! those over. Fastload does this as part of Apply and keeps a backup so the
//! user can restore the original file.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

pub(crate) const FILE_NAME: &str = "gameinfo.txt";
#[cfg_attr(test, allow(dead_code))]
const BACKUP_NAME: &str = "gameinfo.txt";

/// The game type TF2 ships with.
const STOCK_TYPE: &str = "multiplayer_only";
/// What older Fastload versions changed it to.
const OLD_PATCHED_TYPE: &str = "singleplayer_only";

/// Whether `gameinfo.txt` is in the stock or patched state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Still has `type multiplayer_only`.
    Stock,
    /// The `type` line is commented out, or (from older versions) says
    /// `type singleplayer_only`.
    Patched,
    /// No `type` line Fastload knows (user or another tool changed it).
    Unknown,
}

/// The `type` line of a `gameinfo.txt`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TypeLine {
    /// Byte range of the whole line, without its line ending.
    span: std::ops::Range<usize>,
    /// Commented out with `//`.
    commented: bool,
    /// The game type, lowercase and unquoted, like `multiplayer_only`.
    value: String,
}

/// Find the `type` line: an uncommented one wins over a commented one, as
/// that's the one TF2 reads.
fn type_line(text: &str) -> Option<TypeLine> {
    let mut found: Option<TypeLine> = None;
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\r', '\n']);
        let span = start..start + body.len();
        start += line.len();

        let trimmed = body.trim_start();
        let (commented, rest) = match trimmed.strip_prefix("//") {
            Some(rest) => (true, rest.trim_start()),
            None => (false, trimmed),
        };
        let mut words = rest
            .split_whitespace()
            .map(|w| w.trim_matches('"').to_ascii_lowercase());
        if words.next().as_deref() != Some("type") {
            continue;
        }
        let Some(value) = words.next() else {
            continue;
        };
        // A comment that only talks about the type isn't a commented-out line.
        if commented && value != STOCK_TYPE && value != OLD_PATCHED_TYPE {
            continue;
        }
        let candidate = TypeLine {
            span,
            commented,
            value,
        };
        if !commented {
            return Some(candidate);
        }
        found.get_or_insert(candidate);
    }
    found
}

/// What a `type` line means for the patch.
fn classify(line: Option<&TypeLine>) -> State {
    match line {
        Some(line) if line.commented => State::Patched,
        Some(line) if line.value == STOCK_TYPE => State::Stock,
        Some(line) if line.value == OLD_PATCHED_TYPE => State::Patched,
        _ => State::Unknown,
    }
}

/// `text` with its `type` line commented out as `//type multiplayer_only`,
/// keeping the line's indentation. `None` when it's commented out already.
fn patch(text: &str) -> Option<String> {
    let line = type_line(text)?;
    if line.commented {
        return None;
    }
    let body = &text[line.span.clone()];
    let indent = &body[..body.len() - body.trim_start().len()];
    let mut out = String::with_capacity(text.len() + 2);
    out.push_str(&text[..line.span.start]);
    out.push_str(indent);
    out.push_str("//type ");
    out.push_str(STOCK_TYPE);
    out.push_str(&text[line.span.end..]);
    Some(out)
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
    Some(super::data_dir()?.join("gameinfo-backup"))
}

/// Tests keep the backup next to their fake `gameinfo.txt` instead.
#[cfg_attr(test, allow(dead_code))]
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
    Ok(classify(type_line(&text).as_ref()))
}

/// Ensure `gameinfo.txt` is patched for casual. Creates a backup the first
/// time, and switches an older `type singleplayer_only` patch to the
/// commented-out line. Returns `true` if the file was changed.
pub fn ensure_patched(tf_dir: &Path) -> Result<bool> {
    let p = path(tf_dir);
    let original =
        fs::read_to_string(&p).with_context(|| format!("can't read {}", p.display()))?;
    let line = type_line(&original);
    match classify(line.as_ref()) {
        State::Unknown => bail!(
            "gameinfo.txt has been changed by something else. \
             Restore it (or verify TF2's files in Steam) before applying."
        ),
        State::Patched if line.as_ref().is_some_and(|l| l.commented) => {
            log::debug!("gameinfo.txt already patched for casual");
            Ok(false)
        }
        state => {
            // Only a stock file is worth keeping as the backup. A TF2 update
            // can bring a new stock file, so the backup follows it: putting
            // back an older one could break the updated game.
            if state == State::Stock {
                let backup = backup_path_for_install(tf_dir)?;
                if let Some(parent) = backup.parent() {
                    fs::create_dir_all(parent)
                        .with_context(|| format!("can't create {}", parent.display()))?;
                }
                if fs::read(&backup).ok().as_deref() != Some(original.as_bytes()) {
                    fs::write(&backup, &original)
                        .with_context(|| format!("can't backup {}", p.display()))?;
                    log::info!("backed up gameinfo.txt to {}", backup.display());
                }
            }

            let patched = patch(&original)
                .context("couldn't find the 'type multiplayer_only' line in gameinfo.txt")?;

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

            if state == State::Stock {
                log::info!("patched gameinfo.txt for casual (//type multiplayer_only)");
            } else {
                log::info!(
                    "switched gameinfo.txt from type singleplayer_only to //type multiplayer_only"
                );
            }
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
    fn backup_follows_a_tf2_update() {
        let (_root, tf) = setup();
        ensure_patched(&tf).unwrap();
        // Steam puts a newer stock gameinfo.txt in place.
        let updated = "\"GameInfo\"\n{\n\tgame \"Team Fortress 2\"\n\ttype multiplayer_only\n\tnew 1\n}\n";
        fs::write(path(&tf), updated).unwrap();
        ensure_patched(&tf).unwrap();
        assert!(restore(&tf).unwrap());
        assert_eq!(fs::read_to_string(path(&tf)).unwrap(), updated);
    }

    #[test]
    fn comments_out_the_type_line_like_cueki() {
        let (_root, tf) = setup();
        ensure_patched(&tf).unwrap();
        let text = fs::read_to_string(path(&tf)).unwrap();
        assert_eq!(
            text,
            "\"GameInfo\"\n{\n\tgame \"Team Fortress 2\"\n\t//type multiplayer_only\n}\n"
        );
        // Windows line endings and other lines survive.
        let crlf = "\"GameInfo\"\r\n{\r\n\ttype multiplayer_only\r\n\tnomodels 1\r\n}\r\n";
        assert_eq!(
            patch(crlf).unwrap(),
            "\"GameInfo\"\r\n{\r\n\t//type multiplayer_only\r\n\tnomodels 1\r\n}\r\n"
        );
    }

    #[test]
    fn switches_the_old_singleplayer_patch() {
        let (_root, tf) = setup();
        let old = "\"GameInfo\"\n{\n\ttype singleplayer_only\n}\n";
        fs::write(path(&tf), old).unwrap();
        assert_eq!(state(&tf).unwrap(), State::Patched);
        assert!(ensure_patched(&tf).unwrap());
        assert_eq!(
            fs::read_to_string(path(&tf)).unwrap(),
            "\"GameInfo\"\n{\n\t//type multiplayer_only\n}\n"
        );
        // Not a stock file, so it isn't kept as the backup.
        assert!(!tf.join("gameinfo.txt.bak").exists());
        assert!(!ensure_patched(&tf).unwrap());
    }

    #[test]
    fn any_commented_out_type_counts_as_patched() {
        let (_root, tf) = setup();
        let hand_edited = "\"GameInfo\"\n{\n\t// type singleplayer_only\n}\n";
        fs::write(path(&tf), hand_edited).unwrap();
        assert_eq!(state(&tf).unwrap(), State::Patched);
        assert!(!ensure_patched(&tf).unwrap());
        assert_eq!(fs::read_to_string(path(&tf)).unwrap(), hand_edited);
        // An uncommented line is the one TF2 reads, whatever's above it.
        let both = "//type singleplayer_only\ntype multiplayer_only\n";
        assert_eq!(classify(type_line(both).as_ref()), State::Stock);
        // A comment that merely mentions the word isn't the type line.
        for comment in ["// the type of game\n", "// type of game\n"] {
            assert_eq!(classify(type_line(comment).as_ref()), State::Unknown);
        }
    }

    #[test]
    fn unknown_state_is_refused() {
        let (_root, tf) = setup();
        fs::write(path(&tf), "type something_else\n").unwrap();
        let err = ensure_patched(&tf).unwrap_err();
        assert!(err.to_string().contains("changed by something else"));
    }
}
