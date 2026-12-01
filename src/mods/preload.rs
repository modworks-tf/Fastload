//! Register merged PCFs in TF2's ordinary particle manifest.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::check::GameIndex;
use crate::pcf::{Collection, Fragment};
use crate::vpk::{VpkReader, VpkWriter, normalize_path};
use anyhow::{Context, Result, ensure};
use keyvalues_parser::{Parser, Value};

pub(super) const MANIFEST: &str = "particles/particles_manifest.txt";

#[derive(Default)]
pub(super) struct Preload {
    collections: BTreeSet<String>,
    material_refs: BTreeSet<(String, String)>,
}

impl Preload {
    pub fn add_collection(
        &mut self,
        path: &str,
        winners: &BTreeMap<String, &Fragment>,
        stock: Option<&Collection>,
    ) -> Result<()> {
        ensure!(
            !path.contains(['"', '\n', '\r']) && !path.bytes().any(|b| b.is_ascii_control()),
            "invalid particle manifest entry {path:?}"
        );
        self.collections.insert(path.to_owned());
        // Include stock child definitions reached from an edit and the private
        // children stored inside each fragment. Use a visited set for cycles.
        let mut pending: Vec<&String> = winners
            .iter()
            .filter(|(name, effect)| {
                !stock
                    .and_then(|doc| doc.effects.get(*name))
                    .is_some_and(|s| s.same(effect))
            })
            .map(|(name, _)| name)
            .collect();
        let mut visited = BTreeSet::new();
        while let Some(name) = pending.pop() {
            if !visited.insert(name) {
                continue;
            }
            let fragment = winners[name];
            for child in fragment.children() {
                if let Some((key, _)) = winners.get_key_value(child) {
                    pending.push(key);
                }
            }
            for material in fragment.materials() {
                let rel = material.replace('\\', "/").to_ascii_lowercase();
                let rel = rel.strip_prefix("materials/").unwrap_or(&rel);
                let file = format!("materials/{}.vmt", rel.strip_suffix(".vmt").unwrap_or(rel));
                self.material_refs.insert((name.clone(), file));
            }
        }
        Ok(())
    }

    pub fn finish(
        mut self,
        tf: &Path,
        mod_manifest: Option<&Path>,
        output: &mut VpkWriter,
    ) -> Result<Vec<String>> {
        if self.collections.is_empty() {
            return Ok(Vec::new());
        }
        let (content, higher_mount) = load_manifest(tf, mod_manifest)?;
        let text = std::str::from_utf8(&content)?.trim_start_matches('\u{feff}');
        let mut manifest = Parser::new()
            .literal_special_chars(true)
            .parse(text)
            .with_context(|| format!("reading {MANIFEST}"))?;
        ensure!(
            manifest.key.eq_ignore_ascii_case("particles_manifest"),
            "unexpected root in {MANIFEST}"
        );
        let entries = manifest
            .value
            .get_mut_obj()
            .context("particle manifest must be an object")?;
        for (_, values) in entries
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case("file"))
        {
            for value in values {
                let path = value
                    .get_str()
                    .context("expected a file path in particle manifest")?;
                if let Ok(path) = normalize_path(path.trim_start_matches('!')) {
                    self.collections.remove(&path);
                }
            }
        }
        if !self.collections.is_empty() {
            if let Some(path) = higher_mount {
                anyhow::bail!(
                    "{} supplies a particle manifest earlier in TF2's load order. Import that mod into Fastload and remove its separate install to register the additional collections.",
                    path.display()
                );
            }
            let files = entries.entry("file".into()).or_default();
            files.extend(self.collections.into_iter().map(|p| Value::Str(p.into())));
            output.add_bytes(MANIFEST, manifest.to_string().into_bytes())?;
        }
        if self.material_refs.is_empty() {
            return Ok(Vec::new());
        }
        let stock = GameIndex::load(tf)?;
        let mut missing = Vec::new();
        for (effect, path) in self.material_refs {
            let found = normalize_path(&path).is_ok_and(|rel| {
                output.contains(&rel) || stock.contains(&rel) || tf.join(&rel).is_file()
            });
            if !found {
                missing.push(format!("{effect}: {path}"));
            }
        }
        Ok(missing)
    }
}

// Choose the same baseline on repeat Apply by skipping Fastload's installed
// output. Other custom folders and VPKs precede the game's stock archives.
fn load_manifest(tf: &Path, supplied: Option<&Path>) -> Result<(Vec<u8>, Option<PathBuf>)> {
    let custom = tf.join("custom");
    let mut mounts = fs::read_dir(&custom)?.collect::<std::io::Result<Vec<_>>>()?;
    mounts.sort_by_key(|entry| entry.file_name().to_string_lossy().to_ascii_lowercase());
    for entry in mounts {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let precedes_output = name.as_str() < super::OUTPUT_NAME;
        if supplied.is_some() && !precedes_output {
            break;
        }
        let path = entry.path();
        let content = if path.is_dir() {
            let manifest = path.join(MANIFEST);
            if !manifest.is_file() {
                continue;
            }
            fs::read(&manifest).with_context(|| manifest.display().to_string())?
        } else if let Some(stem) = name.strip_suffix(".vpk") {
            // Numbered archives hold payloads. Their directory VPK holds the index.
            if name == super::OUTPUT_NAME
                || stem.rsplit_once('_').is_some_and(|(base, suffix)| {
                    suffix.len() >= 3
                        && suffix.bytes().all(|b| b.is_ascii_digit())
                        && custom.join(format!("{base}_dir.vpk")).is_file()
                })
            {
                continue;
            }
            let vpk = VpkReader::open(&path)?;
            if !vpk.contains(MANIFEST) {
                continue;
            }
            vpk.read(MANIFEST)?
        } else {
            continue;
        };
        return Ok((content, precedes_output.then_some(path)));
    }
    if let Some(path) = supplied {
        return Ok((
            fs::read(path).with_context(|| path.display().to_string())?,
            None,
        ));
    }
    let stock = VpkReader::open(tf.join("tf2_misc_dir.vpk"))?;
    if stock.contains(MANIFEST) {
        return Ok((stock.read(MANIFEST)?, None));
    }
    let loose = tf.join(MANIFEST);
    Ok((
        fs::read(&loose).with_context(|| loose.display().to_string())?,
        None,
    ))
}
