//! Named particle systems in a TF2 PCF. A child system is referenced by name
//! across fragments, while operators and renderers keep fragment-local indices.
mod binary;
mod compact;

use anyhow::{Context, Result, bail, ensure};
use binary::{Link, Node, Value};
use md5::{Digest, Md5};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

const SYSTEM: &str = "DmeParticleSystemDefinition";
const DEFINITIONS: &str = "particleSystemDefinitions";

#[derive(Debug)]
pub(crate) struct Fragment {
    nodes: Vec<Node>,
    // Copies of a private element reached from several roots in this source
    // must resolve to one output element, even when roots are mixed with mods.
    source: Rc<()>,
    source_indices: Vec<usize>,
}

impl Fragment {
    /// Traverse in attribute-name and array order, so element indices, GUIDs,
    /// dictionary order and attribute storage order do not affect comparison.
    fn collect(
        nodes: &[Node],
        start: usize,
        names: &HashMap<usize, String>,
        source: &Rc<()>,
    ) -> Result<Self> {
        let mut order = vec![start];
        let mut local = HashMap::from([(start, 0)]);
        let mut result = Vec::new();
        while result.len() < order.len() {
            let mut node = nodes[order[result.len()]].clone();
            for (_, value) in node.attrs.values_mut() {
                if let Value::Links(links) = value {
                    for link in links {
                        if let Link::Local(i) = link {
                            if let Some(name) = names.get(i) {
                                *link = Link::Effect(name.clone());
                            } else {
                                ensure!(*i != 0, "unexpected reference to the PCF root");
                                *i = *local.entry(*i).or_insert_with(|| {
                                    order.push(*i);
                                    order.len() - 1
                                });
                            }
                        }
                    }
                }
            }
            result.push(node);
        }
        Ok(Self {
            nodes: result,
            source: Rc::clone(source),
            source_indices: order,
        })
    }

    pub(crate) fn children(&self) -> impl Iterator<Item = &str> {
        self.nodes
            .iter()
            .flat_map(|node| node.attrs.values())
            .filter_map(|(_, value)| {
                if let Value::Links(links) = value {
                    Some(links)
                } else {
                    None
                }
            })
            .flatten()
            .filter_map(|link| {
                if let Link::Effect(name) = link {
                    Some(name.as_str())
                } else {
                    None
                }
            })
    }

    pub(crate) fn materials(&self) -> impl Iterator<Item=&str> {
        self.nodes.iter().filter_map(|node| {
            let (5, Value::Bytes(data)) = node.attrs.get("material")? else {return None;};
            std::str::from_utf8(data.strip_suffix(&[0])?).ok().filter(|s| !s.is_empty())
        })
    }

    /// Whether TF2 builds the same effect from both. Element names the
    /// engine never reads, default values, GUIDs and shared elements don't
    /// count, so a compacted copy of an effect is the same as the original.
    pub(crate) fn same(&self, other: &Self) -> bool {
        compact::meaning(&self.nodes, 0) == compact::meaning(&other.nodes, 0)
    }
}

/// The effects a PCF declares, lowercased, without reading the whole file.
pub(crate) fn effect_names(bytes: &[u8]) -> Result<Vec<String>> {
    binary::definition_names(bytes)
}

pub(crate) struct Collection {
    version: u8,
    root: Fragment,
    pub effects: BTreeMap<String, Fragment>,
    order: Vec<String>,
}

impl Collection {
    pub fn read(bytes: &[u8]) -> Result<Self> {
        let (version, nodes) = binary::decode(bytes)?;
        let Some((15, Value::Links(links))) = nodes[0].attrs.get(DEFINITIONS) else {
            bail!("missing particleSystemDefinitions element array");
        };
        let mut names = HashMap::new();
        let mut order = Vec::new();
        for link in links {
            let Link::Local(i) = link else {
                bail!("null entry in particleSystemDefinitions")
            };
            let node = &nodes[*i];
            ensure!(
                node.kind == SYSTEM && !node.name.is_empty(),
                "invalid particle definition"
            );
            let name = node.name.to_ascii_lowercase();
            ensure!(
                names.insert(*i, name.clone()).is_none(),
                "repeated particle definition {name}"
            );
            order.push(name);
        }
        // Only the root array declares independently selectable effects. A
        // system reached through a child link can be private to this pack.
        let source = Rc::new(());
        let mut effects = BTreeMap::new();
        for (i, name) in &names {
            ensure!(
                effects
                    .insert(
                        name.clone(),
                        Fragment::collect(&nodes, *i, &names, &source)?
                    )
                    .is_none(),
                "ambiguous particle name {name}"
            );
        }
        Ok(Self {
            version,
            root: Fragment::collect(&nodes, 0, &names, &source)?,
            effects,
            order,
        })
    }

    pub fn compatible(&self, other: &Self) -> Result<()> {
        ensure!(
            self.version == other.version,
            "mixed PCF format versions in one collection"
        );
        Ok(())
    }

    pub fn write(&self, winners: &BTreeMap<String, &Fragment>) -> Result<Vec<u8>> {
        let mut order: Vec<_> = self
            .order
            .iter()
            .filter(|n| winners.contains_key(*n))
            .cloned()
            .collect();
        let original: HashSet<_> = self.order.iter().collect();
        order.extend(winners.keys().filter(|n| !original.contains(n)).cloned());
        let mut nodes = Vec::new();
        let mut emitted = HashMap::new();
        let mut indices = HashMap::new();
        let mut append = |fragment: &Fragment| {
            // Assign all indices before copying links, including forward and cyclic links.
            let first_new = nodes.len();
            let mut next = first_new;
            let remap: Vec<_> = fragment
                .source_indices
                .iter()
                .map(|&original| {
                    *emitted
                        .entry((Rc::as_ptr(&fragment.source), original))
                        .or_insert_with(|| {
                            let index = next;
                            next += 1;
                            index
                        })
                })
                .collect();
            for (node, &index) in fragment.nodes.iter().zip(&remap) {
                if index < first_new {
                    continue;
                }
                let mut copy = node.clone();
                for (_, value) in copy.attrs.values_mut() {
                    if let Value::Links(links) = value {
                        for link in links {
                            if let Link::Local(i) = link {
                                *i = remap[*i];
                            }
                        }
                    }
                }
                nodes.push(copy);
            }
            remap[0]
        };
        append(&self.root);
        for name in &order {
            indices.insert(name.clone(), append(winners[name]));
        }
        nodes[0].attrs.insert(
            DEFINITIONS.into(),
            (
                15,
                Value::Links(order.into_iter().map(Link::Effect).collect()),
            ),
        );
        let mut ids = HashSet::new();
        for (i, node) in nodes.iter_mut().enumerate() {
            // Edited copies of the same operator can legitimately share a source GUID.
            while !ids.insert(node.uuid) {
                let mut hash = Md5::new();
                hash.update(node.uuid);
                hash.update((i as u64).to_le_bytes());
                node.uuid = hash.finalize().into();
            }
            for (_, value) in node.attrs.values_mut() {
                if let Value::Links(links) = value {
                    for link in links {
                        if let Link::Effect(name) = link {
                            let index = indices.get(name).with_context(|| format!("{} needs particle '{name}'; enable a provider or keep its stock definition", node.name))?;
                            *link = Link::Local(*index);
                        }
                    }
                }
            }
        }
        compact::compact(&mut nodes);
        binary::encode(self.version, &nodes)
    }
}

#[cfg(test)]
mod tests;
