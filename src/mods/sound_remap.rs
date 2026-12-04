//! Remap custom sounds under `sound/misc/…` for TF2's pure-mode path rules.
//! Rewrite sound scripts that reference the old paths (cueki's approach).
//!
//! - Mod-supplied scripts are rewritten.
//! - TF2's own sound scripts that name a moved sound are pulled from the
//!   install and rewritten too, unless a mod ships its own copy. That covers
//!   pure audio packs and mixed packs in the same build.
//! - When mods change the same sound entry in different ways (one replaces
//!   the file TF2's entry plays, another redefines the entry in its own
//!   script), the higher mod wins: every copy of that entry Apply writes is
//!   made the same, because TF2 keeps whichever copy it reads first.
//!
//! # Why every moved sound is in the VPK twice
//!
//! A moved sound keeps its original path too, so Fastload's VPK holds it
//! under both `sound/x.wav` and `sound/misc/x.wav`. That's on purpose; don't
//! drop the original to save space:
//!
//! - Only sound scripts can be rewritten. Plenty of things name a sound by
//!   its plain path and can't be: maps (`ambient_generic`s, soundscapes and
//!   level sounds compiled into the `.bsp`), choreographed scenes (`.vcd`)
//!   and response rules, `items_game.txt`, HUD `.res` files, `play` and
//!   `playgamesound` in configs, and sounds the game's code plays by path.
//!   They only find the original.
//! - Where pure doesn't apply (offline, the main menu, community servers
//!   with `sv_pure 0`), TF2 loads the original for all of those, so the mod
//!   works everywhere it did before Fastload. On Valve's servers the
//!   original is blocked and the rewritten scripts play the `misc/` copy.
//! - A script Fastload doesn't find (one no manifest lists, say) still
//!   plays the original where it's allowed, instead of falling silent.
//!
//! The cost is space in the VPK, not memory: both paths share one copy of
//! the bytes while Apply runs ([`VpkWriter::add_shared`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::ops::Range;
use std::path::Path;

use anyhow::Result;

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

/// The manifests listing TF2's sound scripts and soundscapes.
const MANIFESTS: [&str; 2] = [
    "scripts/game_sounds_manifest.txt",
    "scripts/soundscapes_manifest.txt",
];

/// The VPKs that hold TF2's scripts.
const SCRIPT_VPKS: [&str; 3] = [
    "tf2_misc_dir.vpk",
    "tf2_sound_misc_dir.vpk",
    "tf2_sound_vo_english_dir.vpk",
];

/// Whether a stock file at `rel` is a script that can name sound files:
/// `scripts/*sound*.txt` (game sounds, soundscapes, level sounds) and the
/// per-map `maps/*_level_sounds.txt`.
fn is_sound_script(rel: &str) -> bool {
    let rel = rel.replace('\\', "/").to_ascii_lowercase();
    if let Some(name) = rel.strip_prefix("scripts/") {
        return !name.contains('/') && name.ends_with(".txt") && name.contains("sound");
    }
    rel.strip_prefix("maps/")
        .is_some_and(|name| !name.contains('/') && name.ends_with("_level_sounds.txt"))
}

/// The `.txt` files a manifest lists, as paths under `tf`.
fn manifest_scripts(text: &str) -> Vec<String> {
    crate::check::vmt::tokenize(text)
        .into_iter()
        .filter_map(|token| match token {
            crate::check::vmt::Token::Word(word) => {
                let path = word.replace('\\', "/").to_ascii_lowercase();
                path.ends_with(".txt").then_some(path)
            }
            _ => None,
        })
        .collect()
}

/// Apply sound remapping to files already staged for the VPK.
///
/// - Moves `sound/foo.wav` → `sound/misc/foo.wav` in the writer.
/// - Settles sound entries more than one mod changes (see [`resolve`]).
/// - Rewrites the mods' scripts, and TF2's own sound scripts no mod ships a
///   copy of, wherever they mention a moved sound.
///
/// `origins` says which mod each staged file comes from (lowercase path →
/// place in the load order, higher wins), and `names` names those mods.
/// `tf` is TF2's `tf` folder (the one holding `gameinfo.txt`), the same
/// `tf_dir` the rest of the build uses. Pass `None` only in unit tests that
/// don't need TF2's own scripts.
///
/// Returns how many sound files were relocated.
pub fn apply(
    writer: &mut VpkWriter,
    file_bytes: &super::Staged,
    origins: &BTreeMap<String, usize>,
    names: &[&str],
    tf: Option<&Path>,
) -> Result<usize> {
    let mut moved = 0usize;
    let mut mappings: Vec<(String, String)> = Vec::new(); // old wave path → new (no sound/ prefix)
    // Sound file (lowercase, under sound/) → the mod it comes from.
    let mut owners: BTreeMap<String, usize> = BTreeMap::new();

    for (path, data) in file_bytes {
        let lc = path.replace('\\', "/").to_ascii_lowercase();
        let Some(rest) = lc.strip_prefix("sound/") else {
            continue;
        };
        owners.insert(rest.to_owned(), origins.get(&lc).copied().unwrap_or(0));
        let Some(new_rest) = remap(rest) else {
            continue;
        };
        // The original stays as well: see "Why every moved sound is in the
        // VPK twice" at the top of this file.
        writer.add_shared(&format!("sound/{new_rest}"), data.clone())?;
        mappings.push((rest.to_owned(), new_rest));
        moved += 1;
    }

    // The mods' scripts.
    let mut scripts: Vec<Script> = file_bytes
        .iter()
        .filter_map(|(path, data)| {
            let lc = path.replace('\\', "/").to_ascii_lowercase();
            if !(lc.starts_with("scripts/") && lc.ends_with(".txt") || is_sound_script(&lc)) {
                return None;
            }
            let text = String::from_utf8(data.to_vec()).ok()?;
            let origin = origins.get(&lc).copied().unwrap_or(0);
            Some(Script::new(path.clone(), text, Some(origin)))
        })
        .collect();
    let mod_sound_scripts = scripts.iter().any(|s| is_sound_script(&s.path));
    if mappings.is_empty() && !mod_sound_scripts {
        return Ok(0);
    }

    // TF2's own, unless a mod ships a copy: TF2 then never reads it.
    if let Some(tf_dir) = tf {
        let shipped: BTreeSet<String> = scripts
            .iter()
            .map(|s| s.path.replace('\\', "/").to_ascii_lowercase())
            .collect();
        for (rel, text) in stock_sound_scripts(tf_dir) {
            if !shipped.contains(&rel) {
                scripts.push(Script::new(rel, text, None));
            }
        }
    }

    for settled in resolve(&mut scripts, &owners) {
        let name = |o: usize| names.get(o).copied().unwrap_or("a mod");
        let losers: Vec<&str> = settled.losers.iter().map(|&o| name(o)).collect();
        log::info!(
            "sound {}: {} wins over {}",
            settled.entry,
            name(settled.winner),
            losers.join(", ")
        );
    }

    let mut stock_rewritten = 0usize;
    for script in scripts {
        let rewritten = rewrite_script(&script.text, &mappings);
        if rewritten.is_none() && !script.changed {
            continue;
        }
        if script.origin.is_none() {
            stock_rewritten += 1;
        }
        writer.add_bytes(&script.path, rewritten.unwrap_or(script.text).into_bytes())?;
    }
    if stock_rewritten > 0 {
        log::debug!("rewrote {stock_rewritten} of TF2's sound scripts for {moved} moved sounds");
    }

    Ok(moved)
}

/// A sound script TF2 will read: a mod's, or TF2's own.
struct Script {
    /// Its path in the VPK: as the mod has it, or lowercase for TF2's own.
    path: String,
    text: String,
    /// The mod it comes from (its place in the load order, higher wins), or
    /// `None` for TF2's own.
    origin: Option<usize>,
    /// Whether [`resolve`] changed it.
    changed: bool,
}

impl Script {
    fn new(path: String, text: String, origin: Option<usize>) -> Self {
        Self {
            path,
            text,
            origin,
            changed: false,
        }
    }
}

/// A sound entry more than one mod changed, and who got it.
#[derive(Debug, PartialEq, Eq)]
struct Settled {
    /// The entry's name as the script writes it, like `Weapon_RPG.Single`.
    entry: String,
    winner: usize,
    losers: Vec<usize>,
}

/// Settle sound entries that more than one mod changes.
///
/// A mod changes an entry by defining it in its own script, or by replacing
/// a sound file TF2's own definition of it plays. The entry the highest of
/// those mods would give is written over every other copy of it, in the mods'
/// scripts and TF2's alike: TF2 keeps the first copy it reads (the manifest
/// lists `game_sounds_physics.txt` before `game_sounds_weapons.txt`, for
/// example), so copies that disagree would leave the winner to file order.
///
/// When the winner only replaces sound files, its entry is the highest mod
/// definition that still plays one of them, or else TF2's own.
fn resolve(scripts: &mut [Script], owners: &BTreeMap<String, usize>) -> Vec<Settled> {
    // Lowercase entry name → every copy of it: (script, span of the block).
    let mut copies: BTreeMap<String, Vec<(usize, Range<usize>)>> = BTreeMap::new();
    for (i, script) in scripts.iter().enumerate() {
        if !is_sound_script(&script.path) {
            continue;
        }
        for (name, span) in entries(&script.text) {
            copies
                .entry(name.to_ascii_lowercase())
                .or_default()
                .push((i, span));
        }
    }

    let mut edits: Vec<Vec<(Range<usize>, String)>> = vec![Vec::new(); scripts.len()];
    let mut settled = Vec::new();
    for found in copies.values() {
        let block = |(i, span): &(usize, Range<usize>)| &scripts[*i].text[span.clone()];
        // (mod, its block), highest mod first.
        let mut defined: Vec<(usize, &str)> = found
            .iter()
            .filter_map(|copy| scripts[copy.0].origin.map(|o| (o, block(copy))))
            .collect();
        if defined.is_empty() {
            continue;
        }
        defined.sort_by_key(|&(o, _)| std::cmp::Reverse(o));
        let stock: Vec<&str> = found
            .iter()
            .filter(|copy| scripts[copy.0].origin.is_none())
            .map(block)
            .collect();
        let replaced_by = |text: &str| -> Vec<usize> {
            waves(text)
                .iter()
                .filter_map(|w| owners.get(w).copied())
                .collect()
        };

        let mut mods: BTreeSet<usize> = defined.iter().map(|&(o, _)| o).collect();
        for text in &stock {
            mods.extend(replaced_by(text));
        }
        let Some(&winner) = mods.last() else {
            continue;
        };
        if mods.len() < 2 {
            continue;
        }
        let plays_winner = |text: &str| replaced_by(text).contains(&winner);
        let Some(text) = defined
            .iter()
            .find(|&&(o, _)| o == winner)
            .map(|&(_, text)| text)
            .or_else(|| {
                defined
                    .iter()
                    .map(|&(_, text)| text)
                    .find(|t| plays_winner(t))
            })
            .or_else(|| stock.iter().copied().find(|t| plays_winner(t)))
        else {
            continue;
        };

        for copy in found {
            if block(copy) != text {
                edits[copy.0].push((copy.1.clone(), text.to_owned()));
            }
        }
        let name_span = &found[0];
        let entry = entries(&scripts[name_span.0].text[name_span.1.clone()])
            .into_iter()
            .next()
            .map_or_else(String::new, |(name, _)| name);
        settled.push(Settled {
            entry,
            winner,
            losers: mods.into_iter().filter(|&o| o != winner).collect(),
        });
    }

    for (script, mut edits) in scripts.iter_mut().zip(edits) {
        if edits.is_empty() {
            continue;
        }
        // Back to front, so earlier spans stay valid.
        edits.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
        for (span, text) in edits {
            script.text.replace_range(span, &text);
        }
        script.changed = true;
    }
    settled
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Word,
    Open,
    Close,
}

/// A KeyValues token with where it sits in the text.
struct Token {
    kind: TokenKind,
    /// The whole token, quotes included.
    outer: Range<usize>,
    /// A word without its quotes.
    inner: Range<usize>,
}

/// Split KeyValues text into tokens. Backslashes are plain characters, as in
/// Valve's sound scripts (`"weapons\foo.wav"`).
fn tokens(text: &str) -> Vec<Token> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    // Only ASCII bytes end a token, so every index is a char boundary.
    while i < bytes.len() {
        let start = i;
        match bytes[i] {
            c if c.is_ascii_whitespace() => i += 1,
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'{' | b'}' => {
                i += 1;
                let kind = if bytes[start] == b'{' {
                    TokenKind::Open
                } else {
                    TokenKind::Close
                };
                out.push(Token {
                    kind,
                    outer: start..i,
                    inner: start..i,
                });
            }
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += 1;
                }
                let inner = start + 1..i;
                i = (i + 1).min(bytes.len());
                out.push(Token {
                    kind: TokenKind::Word,
                    outer: start..i,
                    inner,
                });
            }
            _ => {
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && !matches!(bytes[i], b'{' | b'}' | b'"')
                {
                    i += 1;
                }
                out.push(Token {
                    kind: TokenKind::Word,
                    outer: start..i,
                    inner: start..i,
                });
            }
        }
    }
    out
}

/// The top-level `"Name" { … }` blocks of a sound script: (name as written,
/// span from the name to the closing brace).
fn entries(text: &str) -> Vec<(String, Range<usize>)> {
    let tokens = tokens(text);
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut open: Option<(String, usize)> = None;
    for (k, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::Word => {}
            TokenKind::Open => {
                if depth == 0 {
                    open = k
                        .checked_sub(1)
                        .map(|p| &tokens[p])
                        .filter(|name| name.kind == TokenKind::Word)
                        .map(|name| (text[name.inner.clone()].to_owned(), name.outer.start));
                }
                depth += 1;
            }
            TokenKind::Close => {
                depth = depth.saturating_sub(1);
                if depth == 0
                    && let Some((name, start)) = open.take()
                {
                    out.push((name, start..token.outer.end));
                }
            }
        }
    }
    out
}

/// The sound files a block of a sound script plays, as lowercase paths under
/// `sound/` without Source's sound characters (`)weapons\foo.wav` →
/// `weapons/foo.wav`).
fn waves(block: &str) -> Vec<String> {
    tokens(block)
        .into_iter()
        .filter(|t| t.kind == TokenKind::Word)
        .filter_map(|t| {
            let path = block[t.inner]
                .trim_start_matches([
                    '*', '#', '@', '<', '>', '^', ')', '(', '}', '$', '!', '?', '&', '~',
                ])
                .replace('\\', "/")
                .to_ascii_lowercase();
            [".wav", ".mp3", ".ogg"]
                .iter()
                .any(|ext| path.ends_with(ext))
                .then_some(path)
        })
        .collect()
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

/// TF2's own sound scripts: (lowercase path under `tf`, text).
///
/// Looks at every script TF2's sound manifests list, every
/// `scripts/*sound*.txt` and every map's `*_level_sounds.txt`, in loose files
/// under `tf` first and then in TF2's VPKs, so a reference anywhere in
/// TF2's own scripts is found.
fn stock_sound_scripts(tf: &Path) -> Vec<(String, String)> {
    let archives: Vec<VpkReader> = SCRIPT_VPKS
        .iter()
        .map(|name| tf.join(name))
        .filter(|path| path.is_file())
        .filter_map(|path| match VpkReader::open(&path) {
            Ok(archive) => Some(archive),
            Err(e) => {
                log::warn!("couldn't open {}: {e:#}", path.display());
                None
            }
        })
        .collect();
    // A loose file wins over the VPKs, like in TF2.
    let read = |rel: &str| -> Option<String> {
        if let Ok(text) = fs::read_to_string(tf.join(rel)) {
            return Some(text);
        }
        let archive = archives.iter().find(|a| a.contains(rel))?;
        let bytes = archive.read(rel).ok()?;
        String::from_utf8(bytes).ok()
    };

    let mut candidates: BTreeSet<String> = BTreeSet::new();
    for folder in ["scripts", "maps"] {
        let Ok(listing) = fs::read_dir(tf.join(folder)) else {
            continue;
        };
        for entry in listing.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                let rel = format!("{folder}/{}", name.to_ascii_lowercase());
                if is_sound_script(&rel) {
                    candidates.insert(rel);
                }
            }
        }
    }
    for archive in &archives {
        candidates.extend(
            archive
                .paths()
                .filter(|p| is_sound_script(p))
                .map(str::to_owned),
        );
    }
    for manifest in MANIFESTS {
        if let Some(text) = read(manifest) {
            candidates.extend(manifest_scripts(&text));
        }
    }

    candidates
        .into_iter()
        .filter_map(|rel| read(&rel).map(|text| (rel, text)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TF2's sound scripts that name any of the old paths.
    fn mentioning(tf: &Path, mappings: &[(String, String)]) -> Vec<(String, String)> {
        stock_sound_scripts(tf)
            .into_iter()
            .filter(|(_, text)| rewrite_script(text, mappings).is_some())
            .collect()
    }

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
        files.insert("sound/weapons/foo.wav".into(), b"RIFF".to_vec());
        files.insert(
            "scripts/game_sounds_weapons.txt".into(),
            b"\"wave\" \"weapons/foo.wav\"\n".to_vec(),
        );
        let mut writer = VpkWriter::new();
        for (p, d) in &files {
            writer.add_bytes(p, d.clone()).unwrap();
        }
        let n = apply(&mut writer, &super::super::staged(&files), &BTreeMap::new(), &[], None).unwrap();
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
        let found = mentioning(&tf, &mappings);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "scripts/game_sounds_weapons.txt");

        let mut files = BTreeMap::<String, Vec<u8>>::new();
        files.insert("sound/weapons/foo.wav".into(), b"RIFF".to_vec());
        let mut writer = VpkWriter::new();
        for (p, d) in &files {
            writer.add_bytes(p, d.clone()).unwrap();
        }
        assert_eq!(
            apply(&mut writer, &super::super::staged(&files), &BTreeMap::new(), &[], Some(&tf)).unwrap(),
            1
        );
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
        assert_eq!(
            rewrite_script("\"wave\" \"weapons/bar.wav\"\n", &mappings),
            None
        );
    }

    #[test]
    fn finds_references_in_every_stock_sound_script() {
        let dir = tempfile::tempdir().unwrap();
        let tf = dir.path().join("tf");
        fs::create_dir_all(tf.join("maps")).unwrap();
        let mut stock = VpkWriter::new();
        // Listed by the manifest, though its name doesn't say "sound".
        stock
            .add_bytes(
                "scripts/game_sounds_manifest.txt",
                "game_sounds_manifest\n{\n\t\"precache_file\" \"scripts/game_sounds.txt\"\n\t\"precache_file\" \"scripts/items_extra.txt\"\n}\n",
            )
            .unwrap();
        stock
            .add_bytes("scripts/items_extra.txt", "\"wave\" \"weapons/a.wav\"\n")
            .unwrap();
        // Not in the manifest, and not on the old list.
        stock
            .add_bytes(
                "scripts/game_sounds_taunt_workshop.txt",
                "\"wave\" \")weapons\\b.wav\"\n",
            )
            .unwrap();
        stock
            .add_bytes(
                "scripts/soundscapes_dustbowl.txt",
                "\"wave\" \"ambient/c.wav\"\n",
            )
            .unwrap();
        // Mentions none of them.
        stock
            .add_bytes(
                "scripts/game_sounds.txt",
                "\"wave\" \"weapons/other.wav\"\n",
            )
            .unwrap();
        // Not a sound script, even though it names a sound.
        stock
            .add_bytes(
                "scripts/items/items_game.txt",
                "\"sound\" \"weapons/a.wav\"\n",
            )
            .unwrap();
        stock
            .write_split(tf.join("tf2_misc_dir.vpk"), 1 << 20)
            .unwrap();
        // A loose map script.
        fs::write(
            tf.join("maps/cp_test_level_sounds.txt"),
            "\"wave\" \"ambient/d.wav\"\n",
        )
        .unwrap();

        let mappings: Vec<(String, String)> = [
            "weapons/a.wav",
            "weapons/b.wav",
            "ambient/c.wav",
            "ambient/d.wav",
        ]
        .iter()
        .map(|old| ((*old).to_owned(), format!("misc/{old}")))
        .collect();
        let found = mentioning(&tf, &mappings);
        let names: Vec<&str> = found.iter().map(|(rel, _)| rel.as_str()).collect();
        assert_eq!(
            names,
            [
                "maps/cp_test_level_sounds.txt",
                "scripts/game_sounds_taunt_workshop.txt",
                "scripts/items_extra.txt",
                "scripts/soundscapes_dustbowl.txt",
            ]
        );

        // A sound-only pack gets all four rewritten.
        let mut files = BTreeMap::<String, Vec<u8>>::new();
        for (old, _) in &mappings {
            files.insert(format!("sound/{old}"), b"RIFF".to_vec());
        }
        let mut writer = VpkWriter::new();
        assert_eq!(
            apply(&mut writer, &super::super::staged(&files), &BTreeMap::new(), &[], Some(&tf)).unwrap(),
            4
        );
        for name in names {
            assert!(writer.contains(name), "{name}");
        }
        assert!(!writer.contains("scripts/game_sounds.txt"));
    }
    #[test]
    fn finds_top_level_entries_and_their_sounds() {
        let text = "// a comment { not a block }\n\
                    #base \"other.txt\"\n\
                    \"Weapon_A.Single\"\n{\n\t\"wave\"\t\")weapons\\A.wav\" // trailing\n}\n\
                    \"Weapon_B.Single\" {\n\t\"rndwave\"\n\t{\n\t\t\"wave\" \"^weapons/b1.wav\"\n\t\t\"wave\" \"weapons/b2.mp3\"\n\t}\n}\n";
        let found = entries(text);
        let names: Vec<&str> = found.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["Weapon_A.Single", "Weapon_B.Single"]);
        assert!(text[found[0].1.clone()].starts_with("\"Weapon_A.Single\""));
        assert!(text[found[1].1.clone()].ends_with("}\n}"));
        assert_eq!(waves(&text[found[0].1.clone()]), ["weapons/a.wav"]);
        assert_eq!(
            waves(&text[found[1].1.clone()]),
            ["weapons/b1.wav", "weapons/b2.mp3"]
        );
    }

    /// TF2 defines the entry in game_sounds_weapons.txt; one mod replaces the
    /// file it plays, the other redefines it in game_sounds_physics.txt (which
    /// TF2 reads first) to play a file of its own. `replacer` is the place in
    /// the load order of the mod replacing the file, the other one is 0 or 1.
    fn rocket_clash(replacer: usize) -> (String, String, Vec<Settled>) {
        let dir = tempfile::tempdir().unwrap();
        let tf = dir.path().join("tf");
        fs::create_dir_all(tf.join("scripts")).unwrap();
        fs::write(
            tf.join("scripts/game_sounds_weapons.txt"),
            "\"Weapon_Other\"\n{\n\t\"wave\"\t\"weapons\\other.wav\"\n}\n\n\
             \"Weapon_QuakeRPG.Single\"\n{\n\t\"wave\"\t\"weapons\\quake_rpg_fire_remastered.wav\"\n}\n",
        )
        .unwrap();
        let redefiner = 1 - replacer;
        let files: BTreeMap<String, Vec<u8>> = [
            ("sound/weapons/quake_rpg_fire_remastered.wav", "RIFF"),
            ("sound/misc/weapons/rocket_dm_shoot.wav", "RIFF"),
            (
                "scripts/game_sounds_physics.txt",
                "\"Default.StepLeft\"\n{\n\t\"wave\"\t\"player/footsteps/concrete1.wav\"\n}\n\n\
                 \"Weapon_QuakeRPG.Single\"\n{\n\t\"wave\"\t\"misc\\weapons\\rocket_dm_shoot.wav\"\n}\n",
            ),
        ]
        .into_iter()
        .map(|(p, d)| (p.to_owned(), d.as_bytes().to_vec()))
        .collect();
        let origins: BTreeMap<String, usize> = files
            .keys()
            .map(|p| {
                let replaces = p.contains("quake_rpg");
                (p.clone(), if replaces { replacer } else { redefiner })
            })
            .collect();

        let mut writer = VpkWriter::new();
        for (p, d) in &files {
            writer.add_bytes(p, d.clone()).unwrap();
        }
        apply(&mut writer, &super::super::staged(&files), &origins, &["low", "high"], Some(&tf)).unwrap();
        let out = dir.path().join("out.vpk");
        writer.write_single(&out).unwrap();
        let vpk = VpkReader::open(&out).unwrap();
        let read = |p: &str| String::from_utf8(vpk.read(p).unwrap()).unwrap();

        // The same, run straight through resolve, for who won.
        let mut scripts = vec![
            Script::new(
                "scripts/game_sounds_physics.txt".into(),
                String::from_utf8(files["scripts/game_sounds_physics.txt"].clone()).unwrap(),
                Some(redefiner),
            ),
            Script::new(
                "scripts/game_sounds_weapons.txt".into(),
                fs::read_to_string(tf.join("scripts/game_sounds_weapons.txt")).unwrap(),
                None,
            ),
        ];
        let owners = BTreeMap::from([
            ("weapons/quake_rpg_fire_remastered.wav".to_owned(), replacer),
            ("misc/weapons/rocket_dm_shoot.wav".to_owned(), redefiner),
        ]);
        let settled = resolve(&mut scripts, &owners);
        (
            read("scripts/game_sounds_physics.txt"),
            read("scripts/game_sounds_weapons.txt"),
            settled,
        )
    }

    #[test]
    fn higher_mod_replacing_the_sound_beats_a_lower_script() {
        let (physics, weapons, settled) = rocket_clash(1);
        assert_eq!(
            settled,
            [Settled {
                entry: "Weapon_QuakeRPG.Single".into(),
                winner: 1,
                losers: vec![0],
            }]
        );
        // Both copies play the replaced file, moved under misc/.
        for script in [&physics, &weapons] {
            assert!(
                script.contains(r"misc\weapons\quake_rpg_fire_remastered.wav"),
                "{script}"
            );
            assert!(!script.contains("rocket_dm_shoot"), "{script}");
        }
        // The rest of each script is left alone.
        assert!(physics.contains("\"Default.StepLeft\""));
        assert!(weapons.contains("\"Weapon_Other\""));
    }

    #[test]
    fn higher_script_beats_a_lower_mod_replacing_the_sound() {
        let (physics, weapons, settled) = rocket_clash(0);
        assert_eq!(settled[0].winner, 1);
        assert_eq!(settled[0].losers, [0]);
        // TF2's copy is written over too, so file order can't matter.
        for script in [&physics, &weapons] {
            assert!(
                script.contains(r"misc\weapons\rocket_dm_shoot.wav"),
                "{script}"
            );
            assert!(!script.contains("quake_rpg_fire_remastered"), "{script}");
        }
        assert!(weapons.contains(r"weapons\other.wav"));
    }

    #[test]
    fn one_mod_alone_changes_nothing_extra() {
        // A script mod with nothing else touching its entries: TF2's own
        // scripts stay as they are.
        let mut scripts = vec![
            Script::new(
                "scripts/game_sounds_physics.txt".into(),
                "\"Weapon_X\"\n{\n\t\"wave\"\t\"misc/x.wav\"\n}\n".into(),
                Some(0),
            ),
            Script::new(
                "scripts/game_sounds_weapons.txt".into(),
                "\"Weapon_X\"\n{\n\t\"wave\"\t\"weapons/x.wav\"\n}\n".into(),
                None,
            ),
        ];
        let owners = BTreeMap::from([("misc/x.wav".to_owned(), 0)]);
        assert!(resolve(&mut scripts, &owners).is_empty());
        assert!(scripts.iter().all(|s| !s.changed));
    }
}
