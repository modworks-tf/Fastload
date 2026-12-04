//! `cfg/valve.rc`: what TF2 runs when it starts.
//!
//! TF2 runs only the first `cfg/valve.rc` it finds. `tf/custom` comes
//! before TF2's own files, and its VPKs and folders are mounted in
//! alphabetical order, so a mod's copy replaces TF2's. TF2's own copy ends
//! with `stuffcmds`, which is what runs the `+` commands in the Steam
//! launch options, `+exec fastload_preload.cfg` among them. A mod whose
//! copy leaves `stuffcmds` out (Lilith's runs only `exec autoexec.cfg` and
//! `exec lilith.cfg`) stops the preload, and every other launch option.
//!
//! So when any mod has a `valve.rc`, Fastload writes its own into its VPK,
//! which sorts first in `tf/custom`. It runs every line of the other copies,
//! highest priority first and each line once, then `stuffcmds` if none of
//! them had it. When no mod has one, TF2's own runs and Fastload adds none.

use std::fs;
use std::path::Path;

use anyhow::Result;

use crate::vpk::{VpkReader, VpkWriter};

use super::build::OUTPUT_NAME;

/// Where TF2 looks for it.
pub const PATH: &str = "cfg/valve.rc";

/// A `valve.rc` that isn't Fastload's, and where it's from (a mod's name,
/// or a file or folder in `tf/custom`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copy {
    pub from: String,
    pub text: String,
}

/// What [`add_to_vpk`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// Whether Fastload wrote its own `valve.rc`.
    pub written: bool,
    /// Entries in `tf/custom` with a `valve.rc` that TF2 may mount before
    /// Fastload's VPK, so theirs could run instead of Fastload's.
    pub ahead_of_fastload: Vec<String>,
}

/// Every `valve.rc` in `tf/custom` except Fastload's own, in the order TF2
/// mounts them, then a loose `tf/cfg/valve.rc` (which comes after
/// `tf/custom` and before TF2's VPKs).
pub fn custom_copies(tf_dir: &Path) -> Vec<Copy> {
    let mut entries: Vec<(String, std::path::PathBuf)> = fs::read_dir(tf_dir.join("custom"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_owned();
            Some((name, e.path()))
        })
        .filter(|(name, _)| !name.to_ascii_lowercase().starts_with("_fastload"))
        .collect();
    entries.sort_by_key(|(name, _)| name.to_ascii_lowercase());

    let mut copies = Vec::new();
    for (name, path) in entries {
        let lower = name.to_ascii_lowercase();
        let text = if path.is_dir() {
            find_in_folder(&path)
        } else if lower.ends_with(".vpk") && !is_numbered_archive(&lower) {
            read_from_vpk(&path, &name)
        } else {
            None
        };
        if let Some(text) = text {
            copies.push(Copy { from: name, text });
        }
    }
    if let Some(text) = find_in_folder(tf_dir) {
        copies.push(Copy {
            from: "tf/cfg".to_owned(),
            text,
        });
    }
    copies
}

/// `cfg/valve.rc` in a folder, in any letter case.
fn find_in_folder(dir: &Path) -> Option<String> {
    let cfg = child(dir, "cfg")?;
    let file = child(&cfg, "valve.rc")?;
    let bytes = fs::read(&file)
        .inspect_err(|e| log::warn!("couldn't read {}: {e}", file.display()))
        .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn child(dir: &Path, name: &str) -> Option<std::path::PathBuf> {
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name))
        .map(|e| e.path())
}

fn read_from_vpk(path: &Path, name: &str) -> Option<String> {
    let vpk = VpkReader::open(path)
        .inspect_err(|e| log::warn!("couldn't read {name} to look for a valve.rc: {e:#}"))
        .ok()?;
    let entry = vpk.get(PATH)?;
    let bytes = vpk
        .read_unchecked(PATH, entry)
        .inspect_err(|e| log::warn!("couldn't read the valve.rc in {name}: {e:#}"))
        .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// `foo_000.vpk`: data for `foo_dir.vpk`, not a VPK of its own.
fn is_numbered_archive(name: &str) -> bool {
    name.strip_suffix(".vpk")
        .and_then(|stem| stem.rsplit_once('_'))
        .is_some_and(|(_, n)| n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Entries that could be mounted before Fastload's VPK. TF2 sorts them
/// alphabetically; whether capitals count as lowercase isn't documented, so
/// a name that comes first either way counts.
fn ahead_of_fastload(copies: &[Copy]) -> Vec<String> {
    copies
        .iter()
        .filter(|c| c.from != "tf/cfg")
        .filter(|c| {
            c.from.as_str() < OUTPUT_NAME || c.from.to_ascii_lowercase().as_str() < OUTPUT_NAME
        })
        .map(|c| c.from.clone())
        .collect()
}

/// The commands on a line, split at `;` outside quotes, with any `//`
/// comment (outside quotes) dropped.
fn commands(line: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut quoted = false;
    let mut start = 0;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => quoted = !quoted,
            b';' if !quoted => {
                parts.push(&line[start..i]);
                start = i + 1;
            }
            b'/' if !quoted && bytes.get(i + 1) == Some(&b'/') => {
                parts.push(&line[start..i]);
                return parts
                    .into_iter()
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .collect();
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(&line[start..]);
    parts
        .into_iter()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect()
}

/// A command's name, lowercase.
fn command_name(command: &str) -> String {
    command
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .trim_matches('"')
        .to_ascii_lowercase()
}

/// `exec valve.rc` (or `exec valve`): would run Fastload's copy again, forever.
fn runs_valve_rc(command: &str) -> bool {
    let mut words = command.split_whitespace();
    command_name(command) == "exec"
        && words.nth(1).is_some_and(|file| {
            let file = file.trim_matches('"').to_ascii_lowercase();
            file == "valve.rc" || file == "valve"
        })
}

/// Fastload's `valve.rc`: every command of `copies` once, in order, then
/// `stuffcmds` if none of them runs it.
pub fn merge(copies: &[Copy]) -> String {
    let mut out = String::from(
        "// Written by Fastload. TF2 runs only the first valve.rc it finds, and Fastload's\n\
         // VPK comes first in tf/custom, so this one runs the other mods' copies.\n",
    );
    let mut seen = std::collections::HashSet::new();
    let mut has_stuffcmds = false;
    for copy in copies {
        let mut lines = Vec::new();
        for line in copy.text.lines() {
            let kept: Vec<&str> = commands(line)
                .into_iter()
                .filter(|c| !runs_valve_rc(c))
                .filter(|c| {
                    seen.insert(
                        c.split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ")
                            .to_ascii_lowercase(),
                    )
                })
                .collect();
            if kept.is_empty() {
                continue;
            }
            has_stuffcmds |= kept.iter().any(|c| command_name(c) == "stuffcmds");
            lines.push(kept.join("; "));
        }
        if !lines.is_empty() {
            out.push_str(&format!("\n// From {}\n", copy.from));
            for line in lines {
                out.push_str(&line);
                out.push('\n');
            }
        }
    }
    if !has_stuffcmds {
        out.push_str(
            "\n// Added by Fastload: runs the Steam launch options, like +exec fastload_preload.cfg\n\
             stuffcmds\n",
        );
    }
    out
}

/// Writes Fastload's `valve.rc` into the VPK when any mod has one.
/// `from_mods` are the enabled mods' own copies, highest priority first:
/// they're built into Fastload's VPK, so they'd come first.
pub fn add_to_vpk(writer: &mut VpkWriter, tf_dir: &Path, from_mods: Vec<Copy>) -> Result<Outcome> {
    let custom = custom_copies(tf_dir);
    let ahead = ahead_of_fastload(&custom);
    let copies: Vec<Copy> = from_mods.into_iter().chain(custom).collect();
    if copies.is_empty() {
        return Ok(Outcome::default());
    }
    let names: Vec<&str> = copies.iter().map(|c| c.from.as_str()).collect();
    log::info!(
        "other mods have a valve.rc ({}); Fastload's runs them, then the launch options",
        names.join(", ")
    );
    if !ahead.is_empty() {
        log::warn!(
            "{} may load before Fastload's VPK, so its valve.rc could run instead of Fastload's",
            ahead.join(", ")
        );
    }
    writer.add_bytes(PATH, merge(&copies).into_bytes())?;
    Ok(Outcome {
        written: true,
        ahead_of_fastload: ahead,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy(from: &str, text: &str) -> Copy {
        Copy {
            from: from.to_owned(),
            text: text.to_owned(),
        }
    }

    /// The lines that run, without comments.
    fn commands_of(merged: &str) -> Vec<&str> {
        merged
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with("//"))
            .collect()
    }

    #[test]
    fn lilith_gets_stuffcmds_after_its_own_lines() {
        let merged = merge(&[copy(
            "lilith.vpk",
            "exec autoexec.cfg\r\nexec lilith.cfg\r\n",
        )]);
        assert_eq!(
            commands_of(&merged),
            ["exec autoexec.cfg", "exec lilith.cfg", "stuffcmds"]
        );
        assert!(merged.contains("// From lilith.vpk"));
    }

    #[test]
    fn every_copy_runs_once_in_order() {
        let merged = merge(&[
            copy(
                "a_mod",
                "exec autoexec.cfg // comment\nexec a.cfg; echo \"a; b\"\n",
            ),
            copy(
                "b_mod",
                "EXEC  autoexec.cfg\nexec b.cfg\nstuffcmds\nstartupmenu\n",
            ),
        ]);
        assert_eq!(
            commands_of(&merged),
            [
                "exec autoexec.cfg",
                "exec a.cfg; echo \"a; b\"",
                "exec b.cfg",
                "stuffcmds",
                "startupmenu"
            ]
        );
    }

    #[test]
    fn never_runs_itself() {
        let merged = merge(&[copy(
            "x",
            "exec valve.rc\nexec \"valve\"\nexec x.cfg\nstuffcmds",
        )]);
        assert_eq!(commands_of(&merged), ["exec x.cfg", "stuffcmds"]);
    }

    #[test]
    fn finds_copies_in_folders_and_vpks_in_mount_order() {
        let tf = tempfile::tempdir().unwrap();
        let custom = tf.path().join("custom");
        fs::create_dir_all(custom.join("Zed/CFG")).unwrap();
        fs::write(custom.join("Zed/CFG/Valve.rc"), "exec zed.cfg").unwrap();
        let mut vpk = VpkWriter::new();
        vpk.add_bytes(PATH, b"exec autoexec.cfg\nexec lilith.cfg".to_vec())
            .unwrap();
        vpk.write_single(custom.join("lilith.vpk")).unwrap();
        // Fastload's own copy isn't one of the others.
        let mut own = VpkWriter::new();
        own.add_bytes(PATH, b"stuffcmds".to_vec()).unwrap();
        own.write_split(custom.join(OUTPUT_NAME), 1 << 20).unwrap();
        // A mod without one.
        fs::create_dir_all(custom.join("hats/materials")).unwrap();

        let copies = custom_copies(tf.path());
        let names: Vec<&str> = copies.iter().map(|c| c.from.as_str()).collect();
        assert_eq!(names, ["lilith.vpk", "Zed"]);
        assert_eq!(copies[1].text, "exec zed.cfg");
        // "Zed" sorts before "_fastload" when capitals count as capitals.
        assert_eq!(ahead_of_fastload(&copies), ["Zed"]);
    }

    #[test]
    fn nothing_is_written_when_no_mod_has_one() {
        let tf = tempfile::tempdir().unwrap();
        fs::create_dir_all(tf.path().join("custom/hats")).unwrap();
        let mut writer = VpkWriter::new();
        let outcome = add_to_vpk(&mut writer, tf.path(), Vec::new()).unwrap();
        assert!(!outcome.written);
        assert!(!writer.contains(PATH));

        let mods = vec![copy("Lilith", "exec lilith.cfg")];
        let outcome = add_to_vpk(&mut writer, tf.path(), mods).unwrap();
        assert!(outcome.written);
        assert!(writer.contains(PATH));
    }

    /// What Fastload would write for this machine's `tf/custom`.
    #[test]
    #[ignore]
    fn merges_this_machines_tf_custom() {
        let tf = crate::tf2::detect().expect("TF2 must be installed").tf_dir;
        let copies = custom_copies(&tf);
        for c in &copies {
            println!("{}", c.from);
        }
        println!("{}", merge(&copies));
        println!("ahead of Fastload: {:?}", ahead_of_fastload(&copies));
    }
}
