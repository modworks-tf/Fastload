//! Relocate custom materials under `materials/console/…` for TF2's pure-mode path rules.
//!
//! Cueki rewrites each model's `$cdmaterials` list to search `console/<old>`
//! first, then the original path, and moves the materials to match. Pure
//! checks often miss or treat `console/` more loosely, so skins survive
//! Valve casual after an offline preload.
//!
//! Only what the mods' models use moves: the VMTs they name, and the
//! textures and patch includes those VMTs use. Every mod VMT that points at
//! something that moved is rewritten to the new path, since TF2 would
//! otherwise still load its own texture at the old one.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Result, ensure};

use crate::check::mdl;
use crate::check::vmt::{Token, tokenize};
use crate::vpk::{VpkReader, VpkWriter};

const PREFIX: &str = "console/";
const NUM_CDTEXTURES: usize = 212;
const CDTEXTURE_INDEX: usize = 216;
const OFF_LENGTH: usize = 76;

/// Paths that are already under a pure-friendly root.
fn already_safe(dir: &str) -> bool {
    let d = dir.trim_start_matches('/').to_ascii_lowercase();
    d.is_empty() || d.starts_with("console/") || d.starts_with("vgui/replay/thumbnails/")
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
    let num =
        i32::from_le_bytes(out[NUM_CDTEXTURES..NUM_CDTEXTURES + 4].try_into().unwrap()) as usize;
    let table = i32::from_le_bytes(
        out[CDTEXTURE_INDEX..CDTEXTURE_INDEX + 4]
            .try_into()
            .unwrap(),
    ) as usize;
    ensure!(
        table + num * 4 <= out.len(),
        "mdl cdtexture table is damaged"
    );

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

    // Append the new dir strings and a new cdtexture table after them, then
    // point the header at that table. The old table and strings stay unused.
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

    out[NUM_CDTEXTURES..NUM_CDTEXTURES + 4].copy_from_slice(&(new_dirs.len() as i32).to_le_bytes());
    out[CDTEXTURE_INDEX..CDTEXTURE_INDEX + 4].copy_from_slice(&(new_table_at as i32).to_le_bytes());
    let length = out.len() as i32;
    out[OFF_LENGTH..OFF_LENGTH + 4].copy_from_slice(&length.to_le_bytes());

    Ok(Some(out))
}

/// What [`apply`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    /// Old VPK path → new one, for every material now under `console/`.
    pub relocated: BTreeMap<String, String>,
    /// How many of those were copied rather than moved, because something
    /// else may still need the original.
    pub copied: usize,
    /// Models now searching `console/` first.
    pub models: usize,
    /// VMTs whose paths were rewritten.
    pub rewritten: usize,
}

/// `materials/Models\X/hat.vmt` → `models/x/hat` (a material key).
fn key_of(path: &str) -> Option<String> {
    let path = path.replace('\\', "/").to_ascii_lowercase();
    let rest = path.strip_prefix("materials/")?;
    Some(
        rest.strip_suffix(".vmt")
            .or_else(|| rest.strip_suffix(".vtf"))
            .unwrap_or(rest)
            .to_owned(),
    )
}

/// Moves what the mods' models use under `materials/console/`, rewrites the
/// models to look there first, and rewrites every mod VMT that points at
/// something that moved.
///
/// `files` are the staged files (VPK path → bytes) and `origins` which mod
/// each came from (lowercase path → load order). A file another mod
/// shipped is copied rather than moved: it may be a retexture meant for
/// TF2's own models too. A texture also stays where it was when a VMT that
/// doesn't move still uses it.
///
/// `textures` are more material keys whose textures move no matter what
/// (the skybox textures the skybox VMTs now point at). VMTs in `written`
/// were already replaced in `writer` and are left alone.
pub fn apply(
    writer: &mut VpkWriter,
    files: &super::Staged,
    origins: &BTreeMap<String, usize>,
    textures: &BTreeSet<String>,
    written: &BTreeSet<String>,
) -> Result<Report> {
    let mut report = Report::default();
    // Lowercase path → the staged path as written.
    let by_lc: BTreeMap<String, &String> = files
        .keys()
        .map(|p| (p.replace('\\', "/").to_ascii_lowercase(), p))
        .collect();
    let origin = |lc: &str| origins.get(lc).copied();
    let shipped = |lc: &str| by_lc.contains_key(lc);

    // VMTs the models name, from folders that need moving, with the
    // origin of a model that uses each.
    let mut vmts: BTreeMap<String, Option<usize>> = BTreeMap::new();
    for (lc, path) in &by_lc {
        if !lc.ends_with(".mdl") {
            continue;
        }
        let data = &files[*path];
        let Ok(refs) = mdl::parse(data) else {
            continue;
        };
        for dir in refs.search_dirs.iter().filter(|d| !already_safe(d)) {
            let dir = dir.replace('\\', "/").to_ascii_lowercase();
            let dir = dir.trim_start_matches('/');
            for material in &refs.materials {
                let vmt = format!("materials/{dir}{}.vmt", material.to_ascii_lowercase());
                if shipped(&vmt) {
                    vmts.entry(vmt).or_insert(origin(lc));
                }
            }
        }
        if let Some(rewritten) = rewrite_mdl_dirs(data)? {
            writer.add_bytes(path, rewritten)?;
            report.models += 1;
        }
    }

    // What those VMTs use: patch includes (which move like VMTs) and
    // textures, with the origins of the VMTs using each texture.
    let parsed: BTreeMap<String, crate::check::vmt::MaterialRefs> = by_lc
        .iter()
        .filter(|(lc, _)| lc.ends_with(".vmt"))
        .filter_map(|(lc, path)| Some((lc.clone(), crate::check::vmt::parse(&files[*path]).ok()?)))
        .collect();
    let mut pending: Vec<String> = vmts.keys().cloned().collect();
    let mut used_by: BTreeMap<String, BTreeSet<Option<usize>>> = BTreeMap::new();
    while let Some(vmt) = pending.pop() {
        let Some(refs) = parsed.get(&vmt) else {
            continue;
        };
        let users = origin(&vmt);
        if let Some(include) = &refs.include {
            let included = format!("materials/{include}.vmt");
            if shipped(&included) && !vmts.contains_key(&included) {
                vmts.insert(included.clone(), users);
                pending.push(included);
            }
        }
        for (_, texture) in &refs.textures {
            let vtf = format!("materials/{texture}.vtf");
            if shipped(&vtf) {
                used_by.entry(vtf).or_default().insert(users);
            }
        }
    }
    // Textures that VMTs staying in place still use.
    let mut needed_in_place: BTreeSet<String> = BTreeSet::new();
    for (vmt, refs) in &parsed {
        if !vmts.contains_key(vmt) {
            needed_in_place.extend(
                refs.textures
                    .iter()
                    .map(|(_, texture)| format!("materials/{texture}.vtf")),
            );
        }
    }

    // Decide move or copy for every file, then do it.
    let mut relocate: BTreeMap<String, bool> = BTreeMap::new(); // lc → keep the original
    for (vmt, model_origin) in &vmts {
        relocate.insert(vmt.clone(), origin(vmt) != *model_origin);
    }
    for (vtf, users) in &used_by {
        let keep = needed_in_place.contains(vtf) || users.iter().any(|u| *u != origin(vtf));
        relocate.insert(vtf.clone(), keep);
    }
    for texture in textures {
        let vtf = format!("materials/{texture}.vtf");
        if shipped(&vtf) {
            relocate.entry(vtf).or_insert(false);
        }
    }
    for (lc, keep) in &relocate {
        if lc.starts_with(&format!("materials/{PREFIX}")) {
            continue;
        }
        let path = by_lc[lc.as_str()];
        let new = format!("materials/{PREFIX}{}", &lc["materials/".len()..]);
        if *keep {
            report.copied += 1;
        } else {
            writer.remove(path);
        }
        writer.add_shared(&new, files[path].clone())?;
        report.relocated.insert(path.clone(), new);
    }

    // Point every mod VMT at what moved.
    let moved_textures: BTreeSet<String> = report
        .relocated
        .keys()
        .filter(|p| p.to_ascii_lowercase().ends_with(".vtf"))
        .filter_map(|p| key_of(p))
        .collect();
    let moved_vmts: BTreeSet<String> = report
        .relocated
        .keys()
        .filter(|p| p.to_ascii_lowercase().ends_with(".vmt"))
        .filter_map(|p| key_of(p))
        .collect();
    for (lc, path) in &by_lc {
        if !lc.ends_with(".vmt") || written.contains(lc.as_str()) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&files[*path]) else {
            continue;
        };
        let rewritten = rewrite_values(text, |key, value| {
            let target = crate::check::vmt::normalize_ref(value);
            if crate::check::vmt::is_texture_param(key) && moved_textures.contains(&target) {
                Some(format!("{PREFIX}{target}"))
            } else if key == "include" && moved_vmts.contains(&target) {
                Some(format!("materials/{PREFIX}{target}.vmt"))
            } else {
                None
            }
        });
        let Some(rewritten) = rewritten else {
            continue;
        };
        report.rewritten += 1;
        // A moved VMT is rewritten where it went; a copied one keeps its
        // old paths at the old place.
        let target = report.relocated.get(*path).cloned();
        match target {
            Some(new) => {
                writer.add_bytes(&new, rewritten.into_bytes())?;
            }
            None => {
                writer.add_bytes(path, rewritten.into_bytes())?;
            }
        }
    }
    Ok(report)
}

/// Rewrites values in KeyValues text and keeps everything else exactly as
/// written. `change(key, value)` gets every key (lowercased) and value pair
/// and returns a new value, or `None` to keep it. Returns `None` when
/// nothing changed.
fn rewrite_values(text: &str, change: impl Fn(&str, &str) -> Option<String>) -> Option<String> {
    let bytes = text.as_bytes();
    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    let mut key: Option<String> = None;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if c == b'{' || c == b'}' {
            key = None;
            i += 1;
        } else {
            // A quoted or bare token; `range` is its text without quotes.
            let range = if c == b'"' {
                let start = i + 1;
                let end = bytes[start..]
                    .iter()
                    .position(|&b| b == b'"')
                    .map_or(bytes.len(), |n| start + n);
                i = (end + 1).min(bytes.len());
                start..end
            } else {
                let start = i;
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && !matches!(bytes[i], b'{' | b'}' | b'"')
                {
                    i += 1;
                }
                start..i
            };
            let token = &text[range.clone()];
            match key.take() {
                Some(k) => {
                    if let Some(new) = change(&k, token) {
                        edits.push((range, new));
                    }
                }
                None => key = Some(token.to_ascii_lowercase()),
            }
        }
    }
    if edits.is_empty() {
        return None;
    }
    let mut out = text.to_owned();
    for (range, new) in edits.into_iter().rev() {
        out.replace_range(range, &new);
    }
    Some(out)
}

const SKYBOX: &str = "materials/skybox/";
/// A sky is six faces: `sky_x_01up.vmt`, `sky_x_01dn.vmt` and so on.
const FACES: [&str; 6] = ["up", "dn", "lf", "rt", "ft", "bk"];

/// The sky and face of a skybox face file, such as
/// `materials/skybox/sky_well_01up.vtf` → (`sky_well_01`, `up`). Clouds,
/// cards and other skybox props aren't faces.
pub fn sky_face(path: &str) -> Option<(String, &'static str)> {
    let path = path.replace('\\', "/").to_ascii_lowercase();
    let name = path.strip_prefix(SKYBOX)?;
    let stem = name
        .strip_suffix(".vmt")
        .or_else(|| name.strip_suffix(".vtf"))?;
    if stem.contains('/') || !stem.starts_with("sky") {
        return None;
    }
    FACES.iter().find_map(|&face| {
        let sky = stem.strip_suffix(face)?;
        (!sky.is_empty()).then(|| (sky.to_owned(), face))
    })
}

/// The sky to put on every map: from the highest-priority mod that has
/// skybox faces (`skies` is (layer, sky), lowest priority first), its
/// sky with the most faces.
pub fn top_sky(skies: &[(usize, String)]) -> Option<String> {
    let top = skies.iter().map(|(layer, _)| *layer).max()?;
    let mut faces: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, sky) in skies.iter().filter(|(layer, _)| *layer == top) {
        *faces.entry(sky.as_str()).or_default() += 1;
    }
    // Most faces wins; on a tie, the first name.
    faces
        .into_iter()
        .rev()
        .max_by_key(|(_, count)| *count)
        .map(|(sky, _)| sky.to_owned())
}

/// More skybox VMTs, by VPK path, so a mod's sky also shows where TF2 loads
/// a different VMT than the one the mod replaced:
///
/// - the `_hdr` faces of every sky in `sky_vmts`: TF2 loads
///   `sky_x_01_hdrup` instead of `sky_x_01up` when HDR is on;
/// - with `everywhere`, every face of every other sky TF2 has, so that sky
///   shows on every map. A face the mod doesn't change keeps that sky's
///   own VMT.
///
/// `sky_vmts` is what [`skybox_vmts`] made; nothing in it is repeated.
pub fn spread_skyboxes(
    tf_dir: &Path,
    sky_vmts: &BTreeMap<String, Vec<u8>>,
    everywhere: Option<&str>,
) -> Result<BTreeMap<String, Vec<u8>>> {
    let dir = tf_dir.join("tf2_misc_dir.vpk");
    if sky_vmts.is_empty() || !dir.is_file() {
        return Ok(BTreeMap::new());
    }
    let reader = VpkReader::open(&dir)?;
    let stock_faces: Vec<(String, String, &str)> = reader
        .paths()
        .filter(|p| p.ends_with(".vmt"))
        .filter_map(|p| {
            let (sky, face) = sky_face(p)?;
            Some((p.to_owned(), sky, face))
        })
        .collect();
    let face_vmt = |sky: &str, face: &str| sky_vmts.get(&format!("{SKYBOX}{sky}{face}.vmt"));

    let mut out = BTreeMap::new();
    // HDR faces of the skies the mods change.
    for (path, sky, face) in &stock_faces {
        if sky_vmts.contains_key(path) {
            continue;
        }
        if let Some(base) = sky.strip_suffix("_hdr")
            && let Some(vmt) = face_vmt(base, face)
        {
            out.insert(path.clone(), vmt.clone());
        }
    }
    // Every other sky's faces.
    if let Some(source) = everywhere {
        for face in FACES {
            let vmt = match face_vmt(source, face) {
                Some(vmt) => vmt.clone(),
                // A face the mod didn't ship: the sky's own, so every map
                // still shows the whole sky.
                None => {
                    let path = format!("{SKYBOX}{source}{face}.vmt");
                    if !reader.contains(&path) {
                        continue;
                    }
                    let stock = super::patcher::read_stock(&reader, &path)?;
                    let text = String::from_utf8_lossy(&stock);
                    rewrite_vmt(&text, &|_| false).0.into_bytes()
                }
            };
            for (path, _, target_face) in &stock_faces {
                if *target_face == face && !sky_vmts.contains_key(path) {
                    out.insert(path.clone(), vmt.clone());
                }
            }
        }
    }
    Ok(out)
}

/// Skybox materials that work on casual, by VPK path.
///
/// A skybox mod mostly ships textures under the stock names, but on pure
/// servers TF2 takes those textures from its own VPKs. So, for each skybox
/// face a mod touches, this writes a VMT that points at the `console/` copy
/// of every texture the mod ships ([`apply`] makes those copies). The VMT is
/// the mod's own, or TF2's when the mod ships only the texture. Apply puts
/// the result in the custom VPK and patches it over TF2's VMT in place, which
/// pure accepts.
///
/// The text is written compactly (no comments, no editor-only `%` keys) so
/// it still fits in TF2's file, which is what an in-place patch needs.
pub fn skybox_vmts(
    tf_dir: &Path,
    files: &super::Staged,
) -> Result<BTreeMap<String, Vec<u8>>> {
    let by_path: BTreeMap<String, &[u8]> = files
        .iter()
        .map(|(path, data)| (path.replace('\\', "/").to_ascii_lowercase(), data.as_slice()))
        .collect();
    let faces: BTreeSet<String> = by_path
        .keys()
        .filter_map(|path| {
            let name = path.strip_prefix(SKYBOX)?;
            let stem = name
                .strip_suffix(".vmt")
                .or_else(|| name.strip_suffix(".vtf"))?;
            (!stem.contains('/')).then(|| format!("{SKYBOX}{stem}.vmt"))
        })
        .collect();
    if faces.is_empty() {
        return Ok(BTreeMap::new());
    }
    let dir = tf_dir.join("tf2_misc_dir.vpk");
    let stock = if dir.is_file() {
        Some(VpkReader::open(&dir)?)
    } else {
        None
    };
    let ships_texture = |texture: &str| by_path.contains_key(&format!("materials/{texture}.vtf"));

    let mut out = BTreeMap::new();
    for vmt in faces {
        let shipped = by_path.get(&vmt).copied();
        let source = match (shipped, &stock) {
            (Some(data), _) => data.to_vec(),
            (None, Some(reader)) if reader.contains(&vmt) => {
                super::patcher::read_stock(reader, &vmt)?
            }
            // A new face TF2 doesn't have: nothing points at it.
            (None, _) => continue,
        };
        let Ok(text) = std::str::from_utf8(&source) else {
            log::warn!("{vmt} isn't text; leaving it as it is");
            continue;
        };
        let (compact, rewritten) = rewrite_vmt(text, &ships_texture);
        if rewritten == 0 && shipped.is_none() {
            continue;
        }
        log::debug!(
            "skybox {vmt}: {rewritten} texture {} now under console/",
            if rewritten == 1 {
                "reference"
            } else {
                "references"
            }
        );
        out.insert(vmt, compact.into_bytes());
    }
    Ok(out)
}

/// A texture path as written in a VMT, normalised the way TF2 reads it:
/// `Skybox\Sky_Up` and `materials/skybox/sky_up.vtf` both become
/// `skybox/sky_up`.
fn texture_key(value: &str) -> String {
    crate::check::vmt::normalize_ref(value)
}

/// Appends a quoted token, with a space only between two words.
fn push_word(out: &mut String, last_was_word: &mut bool, word: &str) {
    if *last_was_word {
        out.push(' ');
    }
    out.push('"');
    out.push_str(word);
    out.push('"');
    *last_was_word = true;
}

/// Rewrites every value naming a texture that `ships` has to its `console/`
/// copy, and writes the VMT back compactly. Returns the text and how many
/// values changed.
fn rewrite_vmt(text: &str, ships: &dyn Fn(&str) -> bool) -> (String, usize) {
    let tokens = tokenize(text);
    let mut out = String::new();
    let mut rewritten = 0;
    let mut last_was_word = false;
    let mut i = 0;
    while i < tokens.len() {
        match &tokens[i] {
            Token::Open => {
                out.push('{');
                last_was_word = false;
            }
            Token::Close => {
                out.push('}');
                last_was_word = false;
            }
            // Inside a block, two words in a row are a key and its value.
            Token::Word(key) if !out.is_empty() => {
                if let Some(Token::Word(value)) = tokens.get(i + 1) {
                    // `%` keys are only read by Valve's editing tools.
                    if !key.starts_with('%') {
                        let texture = texture_key(value);
                        let value = if !texture.starts_with(PREFIX) && ships(&texture) {
                            rewritten += 1;
                            format!("{PREFIX}{texture}")
                        } else {
                            value.clone()
                        };
                        push_word(&mut out, &mut last_was_word, key);
                        push_word(&mut out, &mut last_was_word, &value);
                    }
                    i += 2;
                    continue;
                }
                push_word(&mut out, &mut last_was_word, key);
            }
            // The shader name.
            Token::Word(word) => push_word(&mut out, &mut last_was_word, word),
        }
        i += 1;
    }
    (out, rewritten)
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

    #[test]
    fn skybox_vmts_point_at_console_copies_and_fill_missing_faces() {
        let dir = tempfile::tempdir().unwrap();
        let tf = dir.path();
        let stock_vmt = |face: &str| {
            format!(
                "\"sky\"\n{{\n\t\"$hdrbasetexture\" \"Skybox/sky_night_{face}\"\n\t\"$nofog\" \"1\"\n\t\"$baseTexture\" \"Skybox/sky_night_{face}\"\n\t\"%keywords\" \"tf\"\n}}\n"
            )
        };
        let mut stock = VpkWriter::new();
        for face in ["up", "bk", "dn"] {
            stock
                .add_bytes(
                    &format!("materials/skybox/sky_night_{face}.vmt"),
                    stock_vmt(face),
                )
                .unwrap();
        }
        stock
            .write_split(tf.join("tf2_misc_dir.vpk"), 1 << 20)
            .unwrap();

        let files = BTreeMap::from([
            // The mod's own VMT, with a comment, borrowing another face.
            (
                "materials/skybox/sky_night_up.vmt".to_owned(),
                b"\"sky\"\n{\n// big sky\n\"$basetexture\" \"Skybox/sky_night_up\"\n\"$hdrbasetexture\" \"skybox/sky_night_bk\"\n}\n".to_vec(),
            ),
            ("materials/skybox/sky_night_up.vtf".to_owned(), vec![1]),
            // Only the texture: TF2's VMT is the base.
            ("materials/skybox/sky_night_bk.vtf".to_owned(), vec![2]),
            // A new face TF2 doesn't have, with no VMT anywhere.
            ("materials/skybox/sky_custom_rt.vtf".to_owned(), vec![3]),
        ]);
        let vmts = skybox_vmts(tf, &super::super::staged(&files)).unwrap();
        assert_eq!(
            vmts.keys().collect::<Vec<_>>(),
            [
                "materials/skybox/sky_night_bk.vmt",
                "materials/skybox/sky_night_up.vmt"
            ]
        );
        assert_eq!(
            vmts["materials/skybox/sky_night_up.vmt"],
            br#""sky"{"$basetexture" "console/skybox/sky_night_up" "$hdrbasetexture" "console/skybox/sky_night_bk"}"#
        );
        let bk = &vmts["materials/skybox/sky_night_bk.vmt"];
        assert_eq!(
            bk,
            br#""sky"{"$hdrbasetexture" "console/skybox/sky_night_bk" "$nofog" "1" "$baseTexture" "console/skybox/sky_night_bk"}"#
        );
        // Small enough to patch over TF2's file.
        assert!(bk.len() <= stock_vmt("bk").len());
        // And Fastload's own checker still reads it.
        let refs = crate::check::vmt::parse(bk).unwrap();
        assert_eq!(refs.textures.len(), 2);
    }

    #[test]
    fn sky_faces_and_the_top_sky() {
        assert_eq!(
            sky_face("materials/skybox/sky_well_01up.vtf"),
            Some(("sky_well_01".to_owned(), "up"))
        );
        assert_eq!(
            sky_face("Materials\\Skybox\\Sky_Dustbowl_01_HDRbk.vmt"),
            Some(("sky_dustbowl_01_hdr".to_owned(), "bk"))
        );
        // Skybox props aren't faces.
        assert_eq!(sky_face("materials/skybox/cloud001a.vmt"), None);
        assert_eq!(sky_face("materials/skybox/sky_fakeblue.vmt"), None);
        assert_eq!(sky_face("materials/models/sky_up.vtf"), None);

        let skies = [
            (0, "sky_low".to_owned()),
            (1, "sky_b".to_owned()),
            (1, "sky_a".to_owned()),
            (1, "sky_a".to_owned()),
        ];
        // The highest layer wins, then the sky with the most faces.
        assert_eq!(top_sky(&skies).as_deref(), Some("sky_a"));
        assert_eq!(top_sky(&skies[..2]).as_deref(), Some("sky_b"));
        assert_eq!(top_sky(&[]), None);
    }

    #[test]
    fn rewrites_values_and_keeps_the_rest() {
        let text = "\"VertexLitGeneric\"\n{\n\t// keep me\n\t\"$baseTexture\" \"Models/X/Hat\"\n\t$bumpmap models/x/hat_n\n\t\"$color\" \"[1 1 1]\"\n\t\"Proxies\" { \"x\" { \"resultVar\" \"$color\" } }\n}\n";
        let out = rewrite_values(text, |key, value| {
            (key == "$basetexture" || key == "$bumpmap").then(|| format!("console/{value}"))
        })
        .unwrap();
        assert_eq!(
            out,
            "\"VertexLitGeneric\"\n{\n\t// keep me\n\t\"$baseTexture\" \"console/Models/X/Hat\"\n\t$bumpmap console/models/x/hat_n\n\t\"$color\" \"[1 1 1]\"\n\t\"Proxies\" { \"x\" { \"resultVar\" \"$color\" } }\n}\n"
        );
        assert_eq!(rewrite_values(text, |_, _| None), None);
    }

    #[test]
    fn moves_only_what_models_use_and_points_vmts_at_it() {
        use crate::check::mdl::tests::fake_mdl;
        let vmt =
            |texture: &str| format!("\"VertexLitGeneric\" {{ \"$basetexture\" \"{texture}\" }}");
        let files: BTreeMap<String, Vec<u8>> = [
            // Mod 0: a hat model, its material and texture.
            (
                "models/player/items/scout/hat.mdl",
                fake_mdl(&["hat"], &["models/player/items/scout/"], 1),
            ),
            (
                "materials/models/player/items/scout/hat.vmt",
                vmt("models/player/items/scout/hat").into_bytes(),
            ),
            (
                "materials/models/player/items/scout/hat.vtf",
                b"vtf".to_vec(),
            ),
            // Mod 0: a texture a VMT that stays also uses.
            (
                "materials/models/player/items/scout/band.vtf",
                b"band".to_vec(),
            ),
            (
                "materials/models/shared/band.vmt",
                vmt("models/player/items/scout/band").into_bytes(),
            ),
            // Mod 1: a retexture of another material the hat uses.
            (
                "models/player/items/scout/cap.mdl",
                fake_mdl(&["cap"], &["models/player/items/scout/"], 1),
            ),
            (
                "materials/models/player/items/scout/cap.vmt",
                vmt("models/player/items/scout/band").into_bytes(),
            ),
            // Not used by any model: stays.
            (
                "materials/effects/glow.vmt",
                vmt("effects/glow").into_bytes(),
            ),
            ("materials/effects/glow.vtf", b"glow".to_vec()),
        ]
        .into_iter()
        .map(|(p, d)| (p.to_owned(), d))
        .collect();
        let origins: BTreeMap<String, usize> = files
            .keys()
            .map(|p| (p.clone(), usize::from(p.contains("cap."))))
            .collect();
        let mut writer = VpkWriter::new();
        for (p, d) in &files {
            writer.add_bytes(p, d.clone()).unwrap();
        }
        let report = apply(
            &mut writer,
            &super::super::staged(&files),
            &origins,
            &BTreeSet::new(),
            &BTreeSet::new(),
        )
        .unwrap();

        // The hat's own material and texture moved.
        assert!(!writer.contains("materials/models/player/items/scout/hat.vmt"));
        assert!(!writer.contains("materials/models/player/items/scout/hat.vtf"));
        assert!(writer.contains("materials/console/models/player/items/scout/hat.vmt"));
        assert!(writer.contains("materials/console/models/player/items/scout/hat.vtf"));
        // cap.vmt is mod 1's but its model is mod 1's too, so it moves; the
        // band texture it uses is mod 0's and a VMT staying put uses it, so
        // it's copied.
        assert!(writer.contains("materials/console/models/player/items/scout/cap.vmt"));
        assert!(writer.contains("materials/models/player/items/scout/band.vtf"));
        assert!(writer.contains("materials/console/models/player/items/scout/band.vtf"));
        // Unused by models: untouched.
        assert!(writer.contains("materials/effects/glow.vmt"));
        assert!(!writer.contains("materials/console/effects/glow.vmt"));
        assert_eq!(report.models, 2);
        assert_eq!(report.copied, 1);
        assert_eq!(report.relocated.len(), 4);

        // The VMTs point at the moved textures; the one that stayed too.
        let dir = tempfile::tempdir().unwrap();
        writer.write_single(dir.path().join("out.vpk")).unwrap();
        let vpk = VpkReader::open(dir.path().join("out.vpk")).unwrap();
        let read = |p: &str| String::from_utf8(vpk.read(p).unwrap()).unwrap();
        assert!(
            read("materials/console/models/player/items/scout/hat.vmt")
                .contains("\"console/models/player/items/scout/hat\"")
        );
        assert!(
            read("materials/console/models/player/items/scout/cap.vmt")
                .contains("\"console/models/player/items/scout/band\"")
        );
        assert!(
            read("materials/models/shared/band.vmt")
                .contains("\"console/models/player/items/scout/band\"")
        );
        assert!(read("materials/effects/glow.vmt").contains("\"effects/glow\""));
    }
}
