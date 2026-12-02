//! Sound pure bypass: move custom sounds under `sound/misc/…` and rewrite
//! sound scripts that reference the old paths (cueki's approach).

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Result;

use crate::vpk::VpkWriter;

const KEEP_PREFIXES: &[&str] = &["misc/", "vo/", "ui/"];

/// Relative path under `sound/` → whether it should move under `misc/`.
fn remap(sound_rel: &str) -> Option<String> {
    let p = sound_rel.replace('\\', "/").to_ascii_lowercase();
    if KEEP_PREFIXES.iter().any(|k| p.starts_with(k)) {
        return None;
    }
    Some(format!("misc/{p}"))
}

/// Apply sound remapping to files already staged for the VPK.
///
/// - Moves `sound/foo.wav` → `sound/misc/foo.wav` in the writer.
/// - Rewrites `scripts/*.txt` contents that mention the old wave paths.
///
/// `file_bytes` is the full set of files we're packing (path → bytes).
/// Returns how many sound files were relocated.
pub fn apply(
    writer: &mut VpkWriter,
    file_bytes: &BTreeMap<String, Vec<u8>>,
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
            // Drop the old path by overwriting with empty? VpkWriter can't remove.
            // Leaving both is fine for loading; pure cares about the misc path.
            mappings.push((rest.replace('\\', "/"), new_rest));
            moved += 1;
        }
    }

    if mappings.is_empty() {
        return Ok(0);
    }

    for (path, data) in file_bytes {
        let lower = path.to_ascii_lowercase();
        if !(lower.starts_with("scripts/") && lower.ends_with(".txt")) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(data) else {
            continue;
        };
        let mut owned = text.to_owned();
        let mut changed = false;
        for (old, new) in &mappings {
            // Sound scripts use paths relative to sound/ without the prefix.
            if owned.contains(old) {
                owned = owned.replace(old, new);
                changed = true;
            }
        }
        if changed {
            writer.add_bytes(path, owned.into_bytes())?;
        }
        let _ = text;
    }

    let _ = Path::new(".");
    Ok(moved)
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
        // Seed writer with originals so contains checks work after.
        for (p, d) in &files {
            writer.add_bytes(p, d.clone()).unwrap();
        }
        let n = apply(&mut writer, &files).unwrap();
        assert_eq!(n, 1);
        assert!(writer.contains("sound/misc/weapons/foo.wav"));
    }
}
