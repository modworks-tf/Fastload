//! Sound pure bypass: move custom sounds under `sound/misc/…` and rewrite
//! sound scripts that reference the old paths (cueki's approach).
//!
//! For sound-only packs (no scripts in the mod) we also look up stock sound
//! scripts from the TF2 install and rewrite those, so pure audio mods work.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use crate::vpk::{VpkReader, VpkWriter};

const KEEP_PREFIXES: &[&str] = &["misc/", "vo/", "ui/"];

/// Relative path under `sound/` → whether it should move under `misc/`.
fn remap(sound_rel: &str) -> Option<String> {
    let p = sound_rel.replace('\\', "/").to_ascii_lowercase();
    if KEEP_PREFIXES.iter().any(|k| p.starts_with(k)) {
        return None;
    }
    Some(format!("misc/{p}"))
}

/// Common stock sound-script names that reference the bulk of gameplay audio.
const STOCK_SOUND_SCRIPTS: &[&str] = &[
    "scripts/game_sounds.txt",
    "scripts/game_sounds_weapons.txt",
    "scripts/game_sounds_player.txt",
    "scripts/game_sounds_vo.txt",
    "scripts/game_sounds_vo_handmade.txt",
    "scripts/game_sounds_music.txt",
    "scripts/game_sounds_physics.txt",
    "scripts/game_sounds_ui.txt",
    "scripts/game_sounds_manifest.txt",
];

/// Apply sound remapping to files already staged for the VPK.
///
/// - Moves `sound/foo.wav` → `sound/misc/foo.wav` in the writer.
/// - Rewrites `scripts/*.txt` contents that mention the old wave paths.
/// - When the mod ships no scripts (sound-only pack), also pulls matching
///   stock scripts from the TF2 install / VPKs and rewrites those.
///
/// `tf` is TF2's `tf` folder (the one holding `gameinfo.txt`), the same
/// `tf_dir` the rest of the build uses. Pass `None` only in unit tests that
/// don't need stock-script fallback.
///
/// Returns how many sound files were relocated.
pub fn apply(
    writer: &mut VpkWriter,
    file_bytes: &BTreeMap<String, Vec<u8>>,
    tf: Option<&Path>,
) -> Result<usize> {
    let mut moved = 0usize;
    let mut mappings: Vec<(String, String)> = Vec::new(); // old wave path → new (no sound/ prefix)

    for path in file_bytes.keys() {
        let lower = path.to_ascii_lowercase();
        if !lower.starts_with("sound/") {
            continue;
        }
        let rest = &path[6..]; // after "sound/"
        let Some(new_rest) = remap(rest) else {
            continue;
        };
        let new_path = format!("sound/{new_rest}");
        if let Some(data) = file_bytes.get(path) {
            writer.add_bytes(&new_path, data.clone())?;
            // Leaving both old and new is fine for loading; pure cares about the misc path.
            mappings.push((rest.replace('\\', "/"), new_rest));
            moved += 1;
        }
    }

    if mappings.is_empty() {
        return Ok(0);
    }

    // First rewrite any scripts the mod itself supplied.
    let mut scripts_rewritten = 0usize;
    for (path, data) in file_bytes {
        let lower = path.to_ascii_lowercase();
        if !(lower.starts_with("scripts/") && lower.ends_with(".txt")) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(data) else {
            continue;
        };
        if let Some(new_text) = rewrite_script(text, &mappings) {
            writer.add_bytes(path, new_text.into_bytes())?;
            scripts_rewritten += 1;
        }
    }

    // Sound-only packs: no scripts in the mod, so pull stock ones that
    // reference the sounds we moved and rewrite those instead.
    if scripts_rewritten == 0
        && let Some(tf_dir) = tf
    {
        let stock_scripts = load_stock_sound_scripts(tf_dir, &mappings)?;
        for (path, text) in stock_scripts {
            if let Some(new_text) = rewrite_script(&text, &mappings) {
                writer.add_bytes(&path, new_text.into_bytes())?;
                scripts_rewritten += 1;
            }
        }
        if scripts_rewritten > 0 {
            log::info!(
                "sound-only pack: rewrote {scripts_rewritten} stock sound scripts for {moved} sounds"
            );
        }
    }

    Ok(moved)
}

fn rewrite_script(text: &str, mappings: &[(String, String)]) -> Option<String> {
    let mut owned = text.to_owned();
    let mut changed = false;
    for (old, new) in mappings {
        // Sound scripts use paths relative to sound/ without the prefix.
        // Match both slash styles and ignore case for the path itself.
        if let Some(replaced) = replace_ignore_ascii_case(&owned, old, new) {
            owned = replaced;
            changed = true;
        }
        // Also try the backslash form that some Valve scripts still carry.
        let old_bs = old.replace('/', "\\");
        if old_bs != *old {
            let new_bs = new.replace('/', "\\");
            if let Some(replaced) = replace_ignore_ascii_case(&owned, &old_bs, &new_bs) {
                owned = replaced;
                changed = true;
            }
        }
    }
    changed.then_some(owned)
}

/// Replace every match of `old` in `text`, ignoring ASCII case. Returns
/// `None` when nothing matched.
fn replace_ignore_ascii_case(text: &str, old: &str, new: &str) -> Option<String> {
    if old.is_empty() {
        return None;
    }
    // ASCII lowercasing keeps every byte offset, so indices found in `lower`
    // are valid char boundaries in `text` too.
    let lower = text.to_ascii_lowercase();
    let needle = old.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    let mut matched = false;
    for (i, _) in lower.match_indices(&needle) {
        out.push_str(&text[last..i]);
        out.push_str(new);
        last = i + needle.len();
        matched = true;
    }
    if !matched {
        return None;
    }
    out.push_str(&text[last..]);
    Some(out)
}

/// Load stock sound scripts that mention any of the remapped paths.
fn load_stock_sound_scripts(
    tf: &Path,
    mappings: &[(String, String)],
) -> Result<Vec<(String, String)>> {
    let mut needed: BTreeSet<String> = BTreeSet::new();
    let needles: Vec<String> = mappings
        .iter()
        .map(|(old, _)| old.to_ascii_lowercase())
        .collect();

    // Prefer loose files under tf/scripts if present (some installs extract them).
    let scripts_dir = tf.join("scripts");
    if scripts_dir.is_dir() {
        for entry in fs::read_dir(&scripts_dir).context("reading tf/scripts")? {
            let entry = entry?;
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !name.to_ascii_lowercase().contains("sound") || !name.ends_with(".txt") {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path) {
                let lower = text.to_ascii_lowercase();
                if needles.iter().any(|n| lower.contains(n)) {
                    let rel = format!("scripts/{name}");
                    needed.insert(rel);
                }
            }
        }
    }

    // Also try the packed VPKs (tf2_sound_misc_dir.vpk, tf2_misc_dir.vpk, etc.).
    let vpk_candidates = [
        tf.join("tf2_sound_misc_dir.vpk"),
        tf.join("tf2_sound_vo_english_dir.vpk"),
        tf.join("tf2_misc_dir.vpk"),
    ];
    for vpk_path in &vpk_candidates {
        if !vpk_path.exists() {
            continue;
        }
        let Ok(archive) = VpkReader::open(vpk_path) else {
            continue;
        };
        for &script in STOCK_SOUND_SCRIPTS {
            if needed.contains(script) {
                continue;
            }
            if !archive.contains(script) {
                continue;
            }
            if let Ok(bytes) = archive.read(script)
                && let Ok(text) = std::str::from_utf8(&bytes)
            {
                let lower = text.to_ascii_lowercase();
                if needles.iter().any(|n| lower.contains(n)) {
                    needed.insert(script.to_owned());
                }
            }
        }
    }

    // Materialise the chosen scripts.
    let mut out = Vec::new();
    for rel in needed {
        // Prefer loose file, then any VPK that has it.
        let loose = tf.join(&rel);
        if loose.is_file()
            && let Ok(text) = fs::read_to_string(&loose)
        {
            out.push((rel, text));
            continue;
        }
        for vpk_path in &vpk_candidates {
            if !vpk_path.exists() {
                continue;
            }
            let Ok(archive) = VpkReader::open(vpk_path) else {
                continue;
            };
            if archive.contains(&rel)
                && let Ok(bytes) = archive.read(&rel)
                && let Ok(text) = std::str::from_utf8(&bytes)
            {
                out.push((rel.clone(), text.to_owned()));
                break;
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remaps_weapons_keeps_misc() {
        assert_eq!(
            remap("weapons/shotgun_fire.wav").as_deref(),
            Some("misc/weapons/shotgun_fire.wav")
        );
        assert!(remap("misc/already.wav").is_none());
        assert!(remap("vo/line.wav").is_none());
    }

    #[test]
    fn apply_moves_and_rewrites_script() {
        let mut files = BTreeMap::<String, Vec<u8>>::new();
        files.insert(
            "sound/weapons/foo.wav".into(),
            b"RIFF".to_vec(),
        );
        files.insert(
            "scripts/game_sounds_weapons.txt".into(),
            b"\"wave\" \"weapons/foo.wav\"\n".to_vec(),
        );
        let mut writer = VpkWriter::new();
        for (p, d) in &files {
            writer.add_bytes(p, d.clone()).unwrap();
        }
        let n = apply(&mut writer, &files, None).unwrap();
        assert_eq!(n, 1);
        assert!(writer.contains("sound/misc/weapons/foo.wav"));
    }

    #[test]
    fn rewrite_handles_backslash() {
        let mappings = vec![("weapons/foo.wav".into(), "misc/weapons/foo.wav".into())];
        let text = "\"wave\" \"weapons\\foo.wav\"\n";
        let out = rewrite_script(text, &mappings).unwrap();
        assert!(out.contains("misc/weapons/foo.wav") || out.contains("misc\\weapons\\foo.wav"));
    }

    #[test]
    fn sound_only_pack_pulls_stock_scripts_from_tf_dir() {
        // `tf` here is TF2's tf folder, as BuildPlan::run passes it.
        let dir = tempfile::tempdir().unwrap();
        let tf = dir.path().join("tf");
        fs::create_dir_all(tf.join("scripts")).unwrap();
        fs::write(
            tf.join("scripts").join("game_sounds_weapons.txt"),
            "\"wave\" \"weapons/foo.wav\"\n",
        )
        .unwrap();

        let mappings = vec![("weapons/foo.wav".into(), "misc/weapons/foo.wav".into())];
        let found = load_stock_sound_scripts(&tf, &mappings).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "scripts/game_sounds_weapons.txt");

        let mut files = BTreeMap::<String, Vec<u8>>::new();
        files.insert("sound/weapons/foo.wav".into(), b"RIFF".to_vec());
        let mut writer = VpkWriter::new();
        for (p, d) in &files {
            writer.add_bytes(p, d.clone()).unwrap();
        }
        assert_eq!(apply(&mut writer, &files, Some(&tf)).unwrap(), 1);
        assert!(writer.contains("scripts/game_sounds_weapons.txt"));
    }

    #[test]
    fn rewrite_ignores_case() {
        let mappings = vec![("weapons/foo.wav".into(), "misc/weapons/foo.wav".into())];
        let text = "\"wave\" \")Weapons/Foo.wav\"\n\"wave\" \"WEAPONS\\FOO.WAV\"\n";
        let out = rewrite_script(text, &mappings).unwrap();
        assert_eq!(
            out,
            "\"wave\" \")misc/weapons/foo.wav\"\n\"wave\" \"misc\\weapons\\foo.wav\"\n"
        );
    }

    #[test]
    fn rewrite_leaves_unrelated_scripts() {
        let mappings = vec![("weapons/foo.wav".into(), "misc/weapons/foo.wav".into())];
        assert_eq!(rewrite_script("\"wave\" \"weapons/bar.wav\"\n", &mappings), None);
    }
}
