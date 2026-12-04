use crate::pcf::{Collection, Fragment};
use crate::vpk::{VpkReader, VpkWriter};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::particle_map;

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
    /// Collection path, then (push order, layer, file). Push order is the
    /// layer priority, lowest first.
    groups: BTreeMap<String, Vec<(usize, &'a Layer, PathBuf)>>,
    pushed: usize,
}

/// One selected replacement (or explicit removal) destined for a stock collection.
enum Edit<'a> {
    Replace(&'a Fragment, &'a Collection),
    Remove,
}

/// The stock collection at `path`, or `None` when TF2 has no such file.
fn read_stock_collection(archive: &VpkReader, path: &str) -> Result<Option<Collection>> {
    if !archive.contains(path) {
        return Ok(None);
    }
    let bytes = super::patcher::read_stock(archive, path)?;
    Ok(Some(
        Collection::read(&bytes).context("stock collection")?,
    ))
}

/// "A", "A and B", "A, B and C".
fn join_names(names: &[String]) -> String {
    match names {
        [] => "your mods".to_owned(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// Records that the mod `name` feeds into the collection `dest`.
fn note_source(sources: &mut BTreeMap<String, Vec<String>>, dest: &str, name: &str) {
    let names = sources.entry(dest.to_owned()).or_default();
    if !names.iter().any(|n| n == name) {
        names.push(name.to_owned());
    }
}

impl<'a> ParticleInputs<'a> {
    pub fn new() -> Self {
        Self {
            groups: BTreeMap::new(),
            pushed: 0,
        }
    }

    /// Call in ascending priority (as for the VPK writer).
    pub fn push(&mut self, path: String, layer: &'a Layer, file: PathBuf) {
        self.groups
            .entry(path)
            .or_default()
            .push((self.pushed, layer, file));
        self.pushed += 1;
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
        let archive =
            VpkReader::open(tf.join("tf2_misc_dir.vpk")).context("reading stock TF2 particles")?;
        let homes = particle_map::EffectMap::load(&archive);

        // ---- Pass 1: read every mod PCF, collect edits by destination ----
        // Destination is the stock collection that owns the effect name
        // (cueki reverse index). Falls back to the mod's own path when the
        // name is unknown to stock.
        // Higher-priority layers run later and overwrite, so the docs are
        // sorted by push order: two files at different paths can now feed
        // the same destination, and path order says nothing about priority.
        let mut owned_docs: Vec<(usize, String, &'a Layer, Collection)> = Vec::new();

        for (path, group) in &self.groups {
            for (order, layer, file) in group {
                let data = fs::read(file).with_context(|| file.display().to_string())?;
                match Collection::read(&data) {
                    Ok(d) => owned_docs.push((*order, path.clone(), *layer, d)),
                    Err(e) => {
                        if let Some(view) = preview.as_deref_mut() {
                            view.errors
                                .insert(format!("{path} in {}", layer.name), format!("{e:#}"));
                        } else {
                            return Err(e).with_context(|| {
                                format!("particle collection {path} from {}", layer.name)
                            });
                        }
                    }
                }
            }
        }
        owned_docs.sort_by_key(|(order, ..)| *order);
        let owned_docs: Vec<(String, &'a Layer, Collection)> = owned_docs
            .into_iter()
            .map(|(_, path, layer, doc)| (path, layer, doc))
            .collect();

        // Each effect's destination: the stock collection that owns its
        // name, else the file the mod ships it in.
        let dest_of = |name: &str, path: &String| {
            homes
                .home(name)
                .map(str::to_owned)
                .unwrap_or_else(|| path.clone())
        };

        // Every stock collection either pass looks at, read and parsed once.
        let mut stocks: BTreeMap<String, Result<Option<Collection>>> = BTreeMap::new();
        for (path, _, doc) in &owned_docs {
            for wanted in doc
                .effects
                .keys()
                .map(|name| dest_of(name, path))
                .chain([path.clone()])
            {
                if let std::collections::btree_map::Entry::Vacant(slot) = stocks.entry(wanted) {
                    let stock = read_stock_collection(&archive, slot.key());
                    slot.insert(stock);
                }
            }
        }
        // Pass 1 tolerates a stock file it can't read (pass 2 reports it).
        let stock_of = |path: &str| stocks.get(path).and_then(|s| s.as_ref().ok()?.as_ref());

        let mut dest_edits: BTreeMap<String, BTreeMap<String, Edit<'_>>> = BTreeMap::new();
        // The mods that feed each destination, so an error there names them.
        let mut sources: BTreeMap<String, Vec<String>> = BTreeMap::new();

        // Parent / preview bookkeeping needs stock + mod docs.
        for (path, layer, doc) in &owned_docs {
            let stock = stock_of(path);
            if let Some(view) = preview.as_deref_mut() {
                let parents = view.parents.entry(path.clone()).or_default();
                for src in stock.into_iter().chain([doc]) {
                    for (name, effect) in &src.effects {
                        for child in effect.children() {
                            parents
                                .entry(child.to_owned())
                                .or_default()
                                .insert(name.clone());
                        }
                    }
                }
            }

            let picks = layer.selections.get(path);
            let mut options = Vec::new();
            for (name, effect) in &doc.effects {
                // Unchanged effects are no edit at all, so a mod that ships
                // a whole collection only overrides what it really changes.
                // Compare with the stock copy where the effect lives, which
                // isn't the mod's own file when that has another name.
                let dest = dest_of(name, path);
                if stock_of(&dest)
                    .and_then(|s| s.effects.get(name))
                    .is_some_and(|s| s.same(effect))
                {
                    continue;
                }
                let disabled = picks.is_some_and(|p| p.disabled.contains(name));
                if preview.is_some() {
                    options.push(EffectOption {
                        name: name.clone(),
                        removal: false,
                    });
                }
                if disabled {
                    continue;
                }
                note_source(&mut sources, &dest, &layer.name);
                dest_edits
                    .entry(dest)
                    .or_default()
                    .insert(name.clone(), Edit::Replace(effect, doc));
            }
            if let Some(stock) = stock {
                for name in stock.effects.keys().filter(|n| !doc.effects.contains_key(*n)) {
                    if picks.is_some_and(|p| p.removed.contains(name)) {
                        let dest = dest_of(name, path);
                        note_source(&mut sources, &dest, &layer.name);
                        dest_edits
                            .entry(dest)
                            .or_default()
                            .insert(name.clone(), Edit::Remove);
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

        // ---- Pass 2: rebuild each destination collection ----
        for (dest, edits) in &dest_edits {
            let result = (|| -> Result<()> {
                let stock = match stocks.get(dest) {
                    Some(Ok(stock)) => stock.as_ref(),
                    Some(Err(error)) => anyhow::bail!("{error:#}"),
                    None => None,
                };

                // Prefer stock as the write base so the result stays compact
                // and effects map back to their stock collections (cueki).
                // When there is no stock file, use the first mod doc that
                // contributed an edit to this dest as the structural base.
                let fallback_doc = owned_docs
                    .iter()
                    .find(|(p, _, doc)| {
                        p == dest
                            || doc.effects.keys().any(|n| edits.contains_key(n))
                    })
                    .map(|(_, _, d)| d);
                let base = stock
                    .or(fallback_doc)
                    .context("no base collection for particle edits")?;

                let mut winners: BTreeMap<String, &Fragment> = BTreeMap::new();
                if let Some(stock) = stock {
                    winners.extend(stock.effects.iter().map(|(n, f)| (n.clone(), f)));
                }

                let mut changed = false;
                for (name, edit) in edits {
                    match edit {
                        Edit::Remove => changed |= winners.remove(name).is_some(),
                        Edit::Replace(effect, source) => {
                            base.compatible(source)?;
                            winners.insert(name.clone(), effect);
                            changed = true;
                        }
                    }
                }
                // Also pull in private children referenced by the edited graphs
                // so write() can resolve Link::Effect names.
                let mut pending: Vec<String> = winners
                    .values()
                    .flat_map(|frag| frag.children().map(str::to_owned))
                    .collect();
                let mut seen = BTreeSet::new();
                while let Some(child) = pending.pop() {
                    if !seen.insert(child.clone()) {
                        continue;
                    }
                    // A child the user removed stays removed: write() then
                    // says which effect still needs it.
                    if winners.contains_key(&child)
                        || matches!(edits.get(&child), Some(Edit::Remove))
                    {
                        continue;
                    }
                    // A child that lives in another collection gets the
                    // version that wins there. TF2 finds children by name,
                    // so a copy here that differed could replace that one
                    // or be replaced by it, depending on load order.
                    if let Some(home) = homes.home(&child)
                        && home != dest.as_str()
                    {
                        match dest_edits.get(home).and_then(|edits| edits.get(&child)) {
                            Some(Edit::Remove) => continue,
                            Some(Edit::Replace(frag, doc)) => {
                                base.compatible(doc)?;
                                winners.insert(child.clone(), frag);
                                pending.extend(frag.children().map(str::to_owned));
                                continue;
                            }
                            None => {
                                if let Some(frag) =
                                    stock_of(home).and_then(|doc| doc.effects.get(&child))
                                {
                                    winners.insert(child.clone(), frag);
                                    pending.extend(frag.children().map(str::to_owned));
                                    continue;
                                }
                            }
                        }
                    }
                    // Otherwise this collection's stock, then the
                    // highest-priority mod that has it.
                    if let Some(frag) = stock.and_then(|doc| doc.effects.get(&child)) {
                        winners.insert(child.clone(), frag);
                        pending.extend(frag.children().map(str::to_owned));
                        continue;
                    }
                    for (_, _, doc) in owned_docs.iter().rev() {
                        if let Some(frag) = doc.effects.get(&child) {
                            base.compatible(doc)?;
                            winners.insert(child.clone(), frag);
                            pending.extend(frag.children().map(str::to_owned));
                            break;
                        }
                    }
                }

                if !changed {
                    return Ok(());
                }
                let bytes = base.write(&winners)?;
                if let Some(out) = writer.as_deref_mut() {
                    out.add_bytes(dest, bytes.clone())?;
                }
                if let Some(map) = merged_out.as_deref_mut() {
                    map.insert(dest.clone(), bytes);
                }
                if let Some(preload) = preload.as_deref_mut() {
                    preload.add_collection(dest, &winners, stock)?;
                }
                Ok(())
            })();
            if let Err(error) = result {
                let mods = join_names(sources.get(dest).map_or(&[][..], Vec::as_slice));
                if let Some(view) = preview.as_deref_mut() {
                    view.errors
                        .insert(format!("{dest} (from {mods})"), format!("{error:#}"));
                } else {
                    return Err(error).with_context(|| {
                        format!("couldn't combine the particle effects from {mods} into {dest}")
                    });
                }
            }
        }
        Ok(())
    }
}
