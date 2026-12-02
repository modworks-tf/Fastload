//! Nested-directory pure bypass: materials under `materials/console/…`.
//!
//! Cueki rewrites each model's `$cdmaterials` list to search `console/<old>`
//! first, then the original path, and moves the on-disk materials to match.
//! Pure checks often miss or treat `console/` more loosely, so skins survive
//! Valve casual after an offline preload.

use std::collections::BTreeMap;

use anyhow::{Result, ensure};

use crate::check::mdl;
use crate::vpk::VpkWriter;

const PREFIX: &str = "console/";
const NUM_CDTEXTURES: usize = 212;
const CDTEXTURE_INDEX: usize = 216;
const OFF_LENGTH: usize = 76;

/// Paths that are already under a pure-friendly root.
fn already_safe(dir: &str) -> bool {
    let d = dir.trim_start_matches('/').to_ascii_lowercase();
    d.is_empty()
        || d.starts_with("console/")
        || d.starts_with("vgui/replay/thumbnails/")
}

/// Rewrite one MDL's material search dirs so `console/<dir>` is tried first.
///
/// Appends new strings at the end of the file and updates the cdtexture table.
/// Keeps the original dirs as fallbacks (same as cueki).
pub fn rewrite_mdl_dirs(bytes: &[u8]) -> Result<Option<Vec<u8>>> {
    let refs = match mdl::parse(bytes) {
        Ok(r) => r,
        Err(_) => return Ok(None),
    };
    if refs.search_dirs.iter().all(|d| already_safe(d)) {
        return Ok(None);
    }

    let mut out = bytes.to_vec();
    let num = i32::from_le_bytes(out[NUM_CDTEXTURES..NUM_CDTEXTURES + 4].try_into().unwrap())
        as usize;
    let table = i32::from_le_bytes(out[CDTEXTURE_INDEX..CDTEXTURE_INDEX + 4].try_into().unwrap())
        as usize;
    ensure!(table + num * 4 <= out.len(), "mdl cdtexture table is damaged");

    // New dir list: prefixed first (for dirs that need it), then originals as fallback.
    let mut new_dirs: Vec<String> = Vec::new();
    let mut fallbacks: Vec<String> = Vec::new();
    for dir in &refs.search_dirs {
        let normalized = dir.replace('\\', "/");
        if already_safe(&normalized) {
            new_dirs.push(normalized);
            continue;
        }
        let stripped = normalized.trim_start_matches('/');
        let prefixed = format!("{PREFIX}{stripped}");
        new_dirs.push(prefixed);
        if !fallbacks.contains(&normalized) {
            fallbacks.push(normalized);
        }
    }
    new_dirs.extend(fallbacks);

    // Write string table at the end and point the cdtexture offsets at them.
    // We replace the whole cdtexture index array in place when the new count
    // fits; otherwise grow the file and update header counts.
    let strings_at = out.len();
    let mut offsets: Vec<i32> = Vec::with_capacity(new_dirs.len());
    for dir in &new_dirs {
        offsets.push(out.len() as i32);
        out.extend_from_slice(dir.as_bytes());
        out.push(0);
    }
    // Align to 4 bytes.
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }

    let new_table_at = out.len();
    for off in &offsets {
        out.extend_from_slice(&off.to_le_bytes());
    }

    out[NUM_CDTEXTURES..NUM_CDTEXTURES + 4]
        .copy_from_slice(&(new_dirs.len() as i32).to_le_bytes());
    out[CDTEXTURE_INDEX..CDTEXTURE_INDEX + 4]
        .copy_from_slice(&(new_table_at as i32).to_le_bytes());
    let length = out.len() as i32;
    out[OFF_LENGTH..OFF_LENGTH + 4].copy_from_slice(&length.to_le_bytes());

    // Silence unused warning if strings_at is only for docs.
    let _ = strings_at;

    Ok(Some(out))
}

/// After files are in `writer`, duplicate every `materials/…` path under
/// `materials/console/…` and rewrite MDLs so they search the prefixed path.
///
/// Returns how many material paths were duplicated and how many MDLs rewritten.
pub fn apply(writer: &mut VpkWriter, file_bytes: &BTreeMap<String, Vec<u8>>) -> Result<(usize, usize)> {
    let mut materials_copied = 0usize;
    let mut mdls_rewritten = 0usize;

    // Snapshot material paths first (writer may grow).
    let material_paths: Vec<String> = file_bytes
        .keys()
        .filter(|p| {
            let l = p.to_ascii_lowercase();
            l.starts_with("materials/")
                && !l.starts_with("materials/console/")
                && (l.ends_with(".vmt") || l.ends_with(".vtf"))
        })
        .cloned()
        .collect();

    for path in material_paths {
        let rest = &path["materials/".len()..];
        let dest = format!("materials/{PREFIX}{rest}");
        if writer.contains(&dest) {
            continue;
        }
        if let Some(data) = file_bytes.get(&path) {
            writer.add_bytes(&dest, data.clone())?;
            materials_copied += 1;
        }
    }

    let mdl_paths: Vec<String> = file_bytes
        .keys()
        .filter(|p| p.to_ascii_lowercase().ends_with(".mdl"))
        .cloned()
        .collect();

    for path in mdl_paths {
        let Some(data) = file_bytes.get(&path) else {
            continue;
        };
        if let Some(rewritten) = rewrite_mdl_dirs(data)? {
            writer.add_bytes(&path, rewritten)?;
            mdls_rewritten += 1;
        }
    }

    Ok((materials_copied, mdls_rewritten))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal IDST header with one cdmaterials entry.
    fn tiny_mdl(dir: &str) -> Vec<u8> {
        let mut b = vec![0u8; 240];
        b[..4].copy_from_slice(b"IDST");
        b[4..8].copy_from_slice(&48i32.to_le_bytes());
        // numcdtextures = 1, cdtextureindex = 240
        b[212..216].copy_from_slice(&1i32.to_le_bytes());
        b[216..220].copy_from_slice(&240i32.to_le_bytes());
        // offset to string at 244
        b.extend_from_slice(&244i32.to_le_bytes());
        b.extend_from_slice(dir.as_bytes());
        b.push(0);
        let length = b.len() as i32;
        b[76..80].copy_from_slice(&length.to_le_bytes());
        b
    }

    #[test]
    fn prefixes_search_dirs() {
        let mdl = tiny_mdl("models/player/scout/");
        let out = rewrite_mdl_dirs(&mdl).unwrap().expect("should rewrite");
        let refs = mdl::parse(&out).unwrap();
        assert!(
            refs.search_dirs.iter().any(|d| d.starts_with("console/")),
            "{:?}",
            refs.search_dirs
        );
        assert!(
            refs.search_dirs.iter().any(|d| d.contains("models/player")),
            "original kept as fallback: {:?}",
            refs.search_dirs
        );
    }

    #[test]
    fn skips_already_safe() {
        let mdl = tiny_mdl("console/models/foo/");
        assert!(rewrite_mdl_dirs(&mdl).unwrap().is_none());
    }
}
