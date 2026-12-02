//! Finding and validating a Team Fortress 2 installation.
//!
//! Detection order:
//! 1. Steam itself: the install path from the registry (or the usual Linux
//!    locations), then every library listed in `libraryfolders.vdf`, looking
//!    for app 440. This finds TF2 on any drive and in any library folder.
//! 2. A fallback scan of common Steam locations on every drive letter, for
//!    the rare case where Steam's own config can't be read.

use std::fmt;
use std::path::{Path, PathBuf};

/// Steam app id of Team Fortress 2.
pub const TF2_APP_ID: u32 = 440;

/// Name of TF2's game folder inside the install directory.
const GAME_DIR: &str = "tf";

/// Files that must exist in a real `tf/` folder.
const REQUIRED_FILES: &[&str] = &["gameinfo.txt", "tf2_misc_dir.vpk"];

/// Where a TF2 path came from, shown to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Found through Steam's library folders.
    Steam,
    /// Found by scanning common install locations.
    CommonPath,
    /// Picked by the user (now or in an earlier session).
    Manual,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Source::Steam => "found through Steam",
            Source::CommonPath => "found in a common install location",
            Source::Manual => "chosen manually",
        })
    }
}

/// A validated TF2 installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tf2Install {
    /// The `tf/` game folder (the one holding `gameinfo.txt`).
    pub tf_dir: PathBuf,
    pub source: Source,
}

/// Why a folder isn't a usable `tf/` folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidReason {
    NotADirectory,
    MissingFile(&'static str),
}

impl fmt::Display for InvalidReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InvalidReason::NotADirectory => f.write_str("that folder doesn't exist"),
            InvalidReason::MissingFile(name) => {
                write!(f, "{name} is missing, so this isn't a TF2 game folder")
            }
        }
    }
}

/// Checks that `tf_dir` is TF2's `tf/` folder.
pub fn validate(tf_dir: &Path) -> Result<(), InvalidReason> {
    if !tf_dir.is_dir() {
        return Err(InvalidReason::NotADirectory);
    }
    for name in REQUIRED_FILES {
        if !tf_dir.join(name).is_file() {
            return Err(InvalidReason::MissingFile(name));
        }
    }
    Ok(())
}

/// Turns a folder the user picked into the `tf/` folder, if it is or
/// contains one. Accepts the `Team Fortress 2` folder, `tf/` itself, or
/// `tf/custom`, so the user doesn't have to pick exactly the right level.
pub fn resolve_user_choice(picked: &Path) -> Result<PathBuf, InvalidReason> {
    let candidates = [
        Some(picked.to_path_buf()),
        Some(picked.join(GAME_DIR)),
        picked.parent().map(Path::to_path_buf),
    ];
    let mut first_error = None;
    for candidate in candidates.into_iter().flatten() {
        match validate(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) => {
                first_error.get_or_insert(e);
            }
        }
    }
    Err(first_error.unwrap_or(InvalidReason::NotADirectory))
}

/// Finds TF2 without asking the user. Returns `None` if nothing valid is found.
///
/// The `FASTLOAD_TF2` environment variable, if set to a valid folder, is used
/// instead (handy for testing against a copy rather than the real game).
pub fn detect() -> Option<Tf2Install> {
    if let Some(dir) = std::env::var_os("FASTLOAD_TF2") {
        return resolve_user_choice(Path::new(&dir))
            .ok()
            .map(|tf_dir| Tf2Install {
                tf_dir,
                source: Source::Manual,
            });
    }
    if let Some(tf_dir) = detect_via_steam() {
        return Some(Tf2Install {
            tf_dir,
            source: Source::Steam,
        });
    }
    common_install_dirs()
        .into_iter()
        .map(|install| install.join(GAME_DIR))
        .find(|tf_dir| validate(tf_dir).is_ok())
        .map(|tf_dir| Tf2Install {
            tf_dir,
            source: Source::CommonPath,
        })
}

/// TF2's executables (64-bit, 32-bit, Linux).
const GAME_EXES: &[&str] = &["tf_win64.exe", "tf.exe", "tf_linux64"];

/// Whether TF2 is running. Fastload can't replace its VPK while the game
/// has it open.
pub fn is_running() -> bool {
    running_processes()
        .iter()
        .any(|name| GAME_EXES.contains(&name.as_str()))
}

/// Lowercase executable names of the running processes.
#[cfg(windows)]
pub(crate) fn running_processes() -> Vec<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    let mut names = Vec::new();
    // SAFETY: plain Win32 calls; the entry struct is zeroed with its size set
    // as the API requires, and the snapshot handle is closed before returning.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return names;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            names.push(String::from_utf16_lossy(&entry.szExeFile[..len]).to_ascii_lowercase());
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    names
}

#[cfg(not(windows))]
pub(crate) fn running_processes() -> Vec<String> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| std::fs::read_to_string(e.path().join("comm")).ok())
        .map(|name| name.trim().to_ascii_lowercase())
        .collect()
}

fn detect_via_steam() -> Option<PathBuf> {
    let steam = steamlocate::SteamDir::locate().ok()?;
    let (app, library) = steam.find_app(TF2_APP_ID).ok()??;
    let tf_dir = library.resolve_app_dir(&app).join(GAME_DIR);
    validate(&tf_dir).is_ok().then_some(tf_dir)
}

/// Common `Team Fortress 2` install folders to try when Steam can't tell us.
fn common_install_dirs() -> Vec<PathBuf> {
    let mut steam_roots: Vec<PathBuf> = Vec::new();

    #[cfg(windows)]
    for drive in 'C'..='Z' {
        let root = PathBuf::from(format!("{drive}:\\"));
        if !root.exists() {
            continue;
        }
        for sub in [
            r"Program Files (x86)\Steam",
            r"Program Files\Steam",
            r"Steam",
            r"SteamLibrary",
            r"Games\Steam",
            r"Games\SteamLibrary",
        ] {
            steam_roots.push(root.join(sub));
        }
    }

    #[cfg(not(windows))]
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for sub in [
            ".steam/steam",
            ".local/share/Steam",
            ".var/app/com.valvesoftware.Steam/.local/share/Steam",
            ".var/app/com.valvesoftware.Steam/data/Steam",
        ] {
            steam_roots.push(home.join(sub));
        }
    }

    steam_roots
        .into_iter()
        .map(|root| {
            root.join("steamapps")
                .join("common")
                .join("Team Fortress 2")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Builds a fake `Team Fortress 2/tf` folder and returns (install, tf).
    fn fake_install() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let tf = root.path().join("Team Fortress 2").join("tf");
        fs::create_dir_all(tf.join("custom")).unwrap();
        for name in REQUIRED_FILES {
            fs::write(tf.join(name), b"").unwrap();
        }
        (root, tf)
    }

    #[test]
    fn validates_real_layout() {
        let (_root, tf) = fake_install();
        assert_eq!(validate(&tf), Ok(()));
    }

    #[test]
    fn rejects_missing_folder() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            validate(&root.path().join("nope")),
            Err(InvalidReason::NotADirectory)
        );
    }

    #[test]
    fn rejects_folder_without_gameinfo() {
        let (_root, tf) = fake_install();
        fs::remove_file(tf.join("gameinfo.txt")).unwrap();
        assert_eq!(
            validate(&tf),
            Err(InvalidReason::MissingFile("gameinfo.txt"))
        );
    }

    #[test]
    fn rejects_other_source_games() {
        // Another Source game has gameinfo.txt but not TF2's VPKs.
        let (_root, tf) = fake_install();
        fs::remove_file(tf.join("tf2_misc_dir.vpk")).unwrap();
        assert_eq!(
            validate(&tf),
            Err(InvalidReason::MissingFile("tf2_misc_dir.vpk"))
        );
    }

    #[test]
    fn user_can_pick_any_nearby_level() {
        let (_root, tf) = fake_install();
        let install = tf.parent().unwrap();
        assert_eq!(resolve_user_choice(&tf).unwrap(), tf);
        assert_eq!(resolve_user_choice(install).unwrap(), tf);
        assert_eq!(resolve_user_choice(&tf.join("custom")).unwrap(), tf);
    }

    #[test]
    fn user_choice_reports_why_it_failed() {
        let root = tempfile::tempdir().unwrap();
        assert!(matches!(
            resolve_user_choice(root.path()),
            Err(InvalidReason::MissingFile("gameinfo.txt"))
        ));
    }

    #[test]
    fn lists_running_processes() {
        // This test process itself is running.
        assert!(!running_processes().is_empty());
    }

    /// Run with `cargo test -- --ignored` on a machine with TF2 installed.
    #[test]
    #[ignore]
    fn detects_this_machines_install() {
        let found = detect().expect("TF2 should be installed on this machine");
        println!("{found:?}");
        assert_eq!(validate(&found.tf_dir), Ok(()));
    }
}
