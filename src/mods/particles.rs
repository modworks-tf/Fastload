use crate::pcf::Collection;
use crate::vpk::{VpkReader, VpkWriter};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EffectChoices {
    /// Names are case-insensitive. Missing definitions in a partial mod are
    /// retained from stock unless the user explicitly requests their removal.
    pub disabled: BTreeSet<String>,
    pub removed: BTreeSet<String>,
}

pub type Selections = BTreeMap<String, EffectChoices>;

pub(super) fn is_collection(path: &str) -> bool {
    path.starts_with("particles/") && path.ends_with(".pcf")
}

#[derive(Debug, Clone)]
pub(super) struct Layer {
    pub id: String,
    pub name: String,
    pub dir: PathBuf,
    pub selections: Selections,
}

#[derive(Clone, Debug)]
pub struct EffectOption {
    pub name: String,
    pub removal: bool,
}

impl EffectOption {
    pub fn selected(&self, choices: Option<&EffectChoices>) -> bool {
        if self.removal {
            choices.is_some_and(|p| p.removed.contains(&self.name))
        } else {
            !choices.is_some_and(|p| p.disabled.contains(&self.name))
        }
    }
}

#[derive(Default)]
pub struct ParticlePreview {
    /// Mod ID, collection path, then candidate effects.
    pub packs: BTreeMap<String, BTreeMap<String, Vec<EffectOption>>>,
    /// Collection -> child effect -> systems that reference it in the source packs or stock.
    pub parents: BTreeMap<String, BTreeMap<String, BTreeSet<String>>>,
    pub errors: BTreeMap<String, String>,
    /// Winner of every other file provided by each particle pack.
    pub files: BTreeMap<String, Vec<(String, String)>>,
}

pub(super) struct ParticleInputs<'a> {
    groups: BTreeMap<String, Vec<(&'a Layer, PathBuf)>>,
}

impl<'a> ParticleInputs<'a> {
    pub fn new() -> Self {
        Self {
            groups: BTreeMap::new(),
        }
    }

    /// Call in ascending priority (as for the VPK writer).
    pub fn push(&mut self, path: String, layer: &'a Layer, file: PathBuf) {
        self.groups.entry(path).or_default().push((layer, file));
    }

    pub fn process(
        self,
        tf: &Path,
        mut writer: Option<&mut VpkWriter>,
        mut preview: Option<&mut ParticlePreview>,
        mut preload: Option<&mut super::preload::Preload>,
        mut merged_out: Option<&mut BTreeMap<String, Vec<u8>>>,
    ) -> Result<()> {
        if self.groups.is_empty() {
            return Ok(());
        }
        // Match collections by exact filename against stock (cueki style), map
        // every effect back onto the stock collection, and compact so only
        // changed systems are written.
        let archive =
            VpkReader::open(tf.join("tf2_misc_dir.vpk")).context("reading stock TF2 particles")?;
        for (path, group) in self.groups {
            let result = (|| -> Result<()> {
                let stock = if archive.contains(&path) {
                    Some(
                        Collection::read(&super::particle_patch::read_stock(&archive, &path)?)
                            .context("stock collection")?,
                    )
                } else {
                    // No exact stock file — still process the mod PCF, but we
                    // cannot compact against a parent collection.
                    None
                };
                let mut sources = Vec::new();
                for (layer, file) in group {
                    let data = fs::read(&file).with_context(|| file.display().to_string())?;
                    let doc = Collection::read(&data).with_context(|| layer.name.clone())?;
                    sources.push((layer, doc));
                }
                // Prefer stock as the write base so the result stays compact
                // and effects map back to their stock collections.
                let base = stock.as_ref().unwrap_or(&sources[0].1);
                if let Some(view) = preview.as_deref_mut() {
                    let parents = view.parents.entry(path.clone()).or_default();
                    for doc in stock.iter().chain(sources.iter().map(|(_, doc)| doc)) {
                        for (name, effect) in &doc.effects {
                            for child in effect.children() {
                                parents
                                    .entry(child.to_owned())
                                    .or_default()
                                    .insert(name.clone());
                            }
                        }
                    }
                }
                let mut winners = BTreeMap::new();
                if let Some(stock) = &stock {
                    winners.extend(stock.effects.iter().map(|(n, f)| (n.clone(), f)));
                }
                let mut changed = false;
                for (layer, doc) in &sources {
                    base.compatible(doc)?;
                    let picks = layer.selections.get(&path);
                    let mut options = Vec::new();
                    for (name, effect) in &doc.effects {
                        if stock
                            .as_ref()
                            .and_then(|s| s.effects.get(name))
                            .is_some_and(|s| s.same(effect))
                        {
                            continue;
                        }
                        if !picks.is_some_and(|p| p.disabled.contains(name)) {
                            winners.insert(name.clone(), effect);
                            changed = true;
                        }
                        if preview.is_some() {
                            options.push(EffectOption {
                                name: name.clone(),
                                removal: false,
                            });
                        }
                    }
                    if let Some(stock) = &stock {
                        for name in stock
                            .effects
                            .keys()
                            .filter(|n| !doc.effects.contains_key(*n))
                        {
                            if picks.is_some_and(|p| p.removed.contains(name)) {
                                winners.remove(name);
                                changed = true;
                            }
                            if preview.is_some() {
                                options.push(EffectOption {
                                    name: name.clone(),
                                    removal: true,
                                });
                            }
                        }
                    }
                    if let Some(view) = preview.as_deref_mut() {
                        view.packs
                            .entry(layer.id.clone())
                            .or_default()
                            .insert(path.clone(), options);
                    }
                }
                if changed {
                    let bytes = base.write(&winners)?;
                    if let Some(out) = writer.as_deref_mut() {
                        out.add_bytes(&path, bytes.clone())?;
                    }
                    if let Some(map) = merged_out.as_deref_mut() {
                        map.insert(path.clone(), bytes);
                    }
                    if let Some(preload) = preload.as_deref_mut() {
                        preload.add_collection(&path, &winners, stock.as_ref())?;
                    }
                }
                Ok(())
            })();
            if let Err(error) = result {
                if let Some(view) = preview.as_deref_mut() {
                    view.errors.insert(path.clone(), format!("{error:#}"));
                } else {
                    return Err(error).with_context(|| format!("particle collection {path}"));
                }
            }
        }
        Ok(())
    }
}
