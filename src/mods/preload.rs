//! Level-start particle manifests for named local maps.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Result, ensure};
use crate::pcf::{Collection, Fragment};
use crate::vpk::{VpkReader, VpkWriter, normalize_path};

pub fn parse_preload_maps(input: &str) -> Result<Vec<String>> {
    let mut maps = BTreeSet::new();
    for map in input.split(|c: char| c == ',' || c.is_whitespace()).filter(|s| !s.is_empty()) {
        ensure!(map.len() <= 128 && map.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b,b'_'|b'-')),
            "use a map name such as cp_badlands without a path or .bsp extension: {map}");
        maps.insert(map.to_ascii_lowercase());
    }
    Ok(maps.into_iter().collect())
}

#[derive(Default)]
pub(super) struct Preload {
    collections: BTreeSet<String>,
    pub missing_materials: BTreeSet<String>,
}

impl Preload {
    pub fn add_collection(&mut self, path: &str, winners: &BTreeMap<String,&Fragment>,
        stock: Option<&Collection>, tf: &Path, archive: &VpkReader, output: &VpkWriter) -> Result<()> {
        ensure!(!path.contains(['"', '\n', '\r']) && !path.bytes().any(|b| b.is_ascii_control()), "invalid particle manifest entry {path:?}");
        self.collections.insert(path.to_owned());
        // Include stock child definitions reached from an edit and the private
        // children stored inside each fragment. Use a visited set for cycles.
        let mut pending: Vec<&String> = winners.iter().filter(|(name,effect)| {
            !stock.and_then(|doc| doc.effects.get(*name)).is_some_and(|s| s.same(effect))
        }).map(|(name,_)| name).collect();
        let mut visited = BTreeSet::new();
        while let Some(name) = pending.pop() {
            if !visited.insert(name) {continue;}
            let fragment = winners[name];
            for child in fragment.children() {
                if let Some((key,_)) = winners.get_key_value(child) {pending.push(key);}
            }
            for material in fragment.materials() {
                let rel = material.replace('\\', "/").to_ascii_lowercase();
                let rel = rel.strip_prefix("materials/").unwrap_or(&rel);
                let file = format!("materials/{}.vmt", rel.strip_suffix(".vmt").unwrap_or(rel));
                let file = normalize_path(&file)?;
                if !output.contains(&file) && !archive.contains(&file) && !tf.join(&file).is_file() {
                    self.missing_materials.insert(format!("{name}: {file}"));
                }
            }
        }
        Ok(())
    }

    pub fn add_manifests(&self, tf: &Path, maps: &[String], output: &mut VpkWriter) -> Result<usize> {
        if self.collections.is_empty() || maps.is_empty() {return Ok(0);}
        let mut manifest = String::from("particles_manifest\n{\n");
        for path in &self.collections {
            manifest.push_str(&format!("    \"file\" \"!{path}\"\n"));
        }
        manifest.push_str("}\n");
        let stock = VpkReader::open(tf.join("tf2_misc_dir.vpk"))?;
        for map in maps {
            let dest = format!("maps/{map}_particles.txt");
            ensure!(!output.contains(&dest) && !tf.join(&dest).exists() && !stock.contains(&dest),
                "{dest} already has a particle manifest. Remove {map} from the local preload list to keep its manifest");
            output.add_bytes(&dest, manifest.as_bytes())?;
        }
        Ok(maps.len())
    }
}
