//! Lossless shrinking of a particle collection before it's written.
//!
//! "Lossless" means TF2 builds the same particle systems from the result.
//! Only data the engine never reads, or would fill back in by itself, goes:
//!
//! 1. Element names it never looks at. Operators are found by
//!    `functionName`, and a `DmeParticleChild` is only read for its `child`
//!    link and `delay`. Particle system names are kept: effects and their
//!    children are found by name.
//! 2. Attributes that hold exactly the engine's default. The engine fills a
//!    missing attribute in with that same default.
//! 3. Duplicate elements. Operators and child links that are identical in
//!    every attribute (red and blu variants share most of them) are written
//!    once and referenced from every place that used a copy. The engine
//!    builds a separate operator for each reference either way. Particle
//!    systems and the root are never merged, since their names and GUIDs
//!    are how they're found.
//!
//! Elements that differ in anything (kind, name, any attribute, or what
//! they link to) always stay separate.

use super::binary::{Link, Node, Value};
use std::collections::HashMap;
use std::collections::hash_map::Entry;

#[cfg(test)]
use std::cell::Cell;

const OPERATOR: &str = "DmeParticleOperator";
const CHILD: &str = "DmeParticleChild";

/// Which steps run. Apply always uses `Full`; tests turn steps off to
/// measure what each one saves.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Level {
    Off,
    /// Names and defaults only, without merging duplicates.
    Strip,
    Full,
}

#[cfg(test)]
pub(super) use test_level::LEVEL;

/// Shrinks `nodes` in place. Node 0 stays the root, and every remaining link
/// points at an element with the same content as before.
pub(super) fn compact(nodes: &mut Vec<Node>) {
    #[cfg(test)]
    let level = LEVEL.get();
    #[cfg(test)]
    if level == Level::Off {
        return;
    }
    strip(nodes);
    #[cfg(test)]
    if level == Level::Strip {
        return;
    }
    merge_duplicates(nodes);
}

fn strip(nodes: &mut [Node]) {
    for node in nodes {
        if node.kind == OPERATOR || node.kind == CHILD {
            node.name.clear();
        }
        let kind = node.kind.as_str();
        node.attrs
            .retain(|key, (tag, value)| !is_default_attr(kind, key, *tag, value));
    }
}

pub(super) fn is_default_attr(kind: &str, key: &str, tag: u8, value: &Value) -> bool {
    // Element-reference values are structural and never stripped.
    let Value::Bytes(bytes) = value else {
        return false;
    };
    let bytes = bytes.as_slice();
    // Scalar tags: 2 int, 3 float, 4 bool, 5 string (null-terminated in the
    // stream). Arrays are tag + 14 and are never stripped.
    let int = |n: i32| tag == 2 && bytes == n.to_le_bytes();
    let float = |f: f32| tag == 3 && bytes == f.to_le_bytes();
    let boolean = |b: u8| tag == 4 && bytes == [b];
    let string = |s: &[u8]| tag == 5 && bytes.strip_suffix(&[0]) == Some(s);
    match kind {
        // CParticleSystemDefinition's unpack defaults.
        "DmeParticleSystemDefinition" => match key {
            "max_particles" => int(1000),
            "initial_particles"
            | "cull_control_point"
            | "sequence_number"
            | "sequence_number 1"
            | "sequence_number1"
            | "group id"
            | "minimum rendered frames" => int(0),
            "control point to disable rendering if it is the camera" => int(-1),
            "material" => string(b"vgui/white"),
            "cull_replacement_definition" => string(b""),
            "cull_radius"
            | "rotation"
            | "rotation_speed"
            | "maximum sim tick rate"
            | "minimum sim tick rate" => float(0.0),
            "cull_cost" => float(1.0),
            "radius" => float(5.0),
            "maximum time step" => float(0.1),
            "maximum draw distance" => float(100000.0),
            "time to sleep when not drawn" => float(8.0),
            "Sort particles" => boolean(1),
            // Read with GetValue<bool>, which is false when missing.
            "batch particle systems" | "view model effect" | "preventNameBasedLookup" => boolean(0),
            _ => false,
        },
        // CParticleOperatorInstance's base unpack defaults, shared by every
        // operator, renderer, initializer and emitter.
        OPERATOR => match key {
            "operator start fadein"
            | "operator end fadein"
            | "operator start fadeout"
            | "operator end fadeout"
            | "operator fade oscillate"
            | "Visibility input minimum"
            | "Visibility Alpha Scale minimum"
            | "Visibility Camera Depth Bias" => float(0.0),
            "Visibility Proxy Input Control Point Number" => int(-1),
            "Visibility Proxy Radius"
            | "Visibility input maximum"
            | "Visibility Alpha Scale maximum"
            | "Visibility Radius Scale minimum"
            | "Visibility Radius Scale maximum" => float(1.0),
            _ => false,
        },
        CHILD => key == "delay" && float(0.0),
        _ => false,
    }
}

/// Everything that makes two elements the same, with links already pointing
/// at representatives. The GUID is left out: nothing looks operators or
/// child links up by GUID.
type Key = (String, String, Vec<(String, u8, Value)>);

fn key(node: &Node, rep: &[usize]) -> Key {
    let attrs = node
        .attrs
        .iter()
        .map(|(name, (tag, value))| {
            let value = match value {
                Value::Links(links) => Value::Links(
                    links
                        .iter()
                        .map(|link| match link {
                            Link::Local(i) => Link::Local(rep[*i]),
                            other => other.clone(),
                        })
                        .collect(),
                ),
                bytes => bytes.clone(),
            };
            (name.clone(), *tag, value)
        })
        .collect();
    (node.kind.clone(), node.name.clone(), attrs)
}

/// Replaces identical operators and child links with one shared element.
///
/// Starts with every element on its own and repeatedly merges elements whose
/// content matches once links are compared by representative, until nothing
/// changes. Elements only merge when equal, so it never joins distinct ones,
/// and it settles because each pass can only merge more.
fn merge_duplicates(nodes: &mut Vec<Node>) {
    let mergeable = |node: &Node| node.kind == OPERATOR || node.kind == CHILD;
    let mut rep: Vec<usize> = (0..nodes.len()).collect();
    loop {
        let mut first: HashMap<Key, usize> = HashMap::new();
        let mut changed = false;
        for (i, node) in nodes.iter().enumerate() {
            if i == 0 || !mergeable(node) {
                continue;
            }
            match first.entry(key(node, &rep)) {
                Entry::Occupied(e) => {
                    if rep[i] != *e.get() {
                        rep[i] = *e.get();
                        changed = true;
                    }
                }
                Entry::Vacant(e) => {
                    e.insert(i);
                }
            }
        }
        if !changed {
            break;
        }
    }
    if rep.iter().enumerate().all(|(i, &r)| i == r) {
        return;
    }

    // Representatives keep their relative order; everything else follows
    // its representative's new index.
    let mut new_index = vec![usize::MAX; nodes.len()];
    let mut next = 0;
    for i in 0..nodes.len() {
        if rep[i] == i {
            new_index[i] = next;
            next += 1;
        }
    }
    for i in 0..nodes.len() {
        new_index[i] = new_index[rep[i]];
    }
    let mut i = 0;
    nodes.retain(|_| {
        let keep = rep[i] == i;
        i += 1;
        keep
    });
    for node in nodes.iter_mut() {
        for (_, value) in node.attrs.values_mut() {
            if let Value::Links(links) = value {
                for link in links {
                    if let Link::Local(target) = link {
                        *target = new_index[*target];
                    }
                }
            }
        }
    }
}

/// What the engine builds from element `start`, as bytes that are equal
/// exactly when two element graphs build the same thing.
///
/// Leaves out what compaction leaves out (unread names, default values,
/// GUIDs, and whether references share one element), so a compacted file
/// and the original compare equal. Links are unfolded into a tree; a link
/// back to an element already on the current path is written as how far
/// up it points, so cycles stay finite.
pub(super) fn meaning(nodes: &[Node], start: usize) -> Vec<u8> {
    let mut out = Vec::new();
    unfold(nodes, start, &mut Vec::new(), &mut out);
    out
}

fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend((bytes.len() as u32).to_le_bytes());
    out.extend(bytes);
}

fn unfold(nodes: &[Node], i: usize, path: &mut Vec<usize>, out: &mut Vec<u8>) {
    let node = &nodes[i];
    path.push(i);
    put(out, node.kind.as_bytes());
    let name_is_read = node.kind != OPERATOR && node.kind != CHILD;
    put(
        out,
        if name_is_read {
            node.name.as_bytes()
        } else {
            b""
        },
    );
    let attrs: Vec<_> = node
        .attrs
        .iter()
        .filter(|(key, (tag, value))| !is_default_attr(&node.kind, key, *tag, value))
        .collect();
    out.extend((attrs.len() as u32).to_le_bytes());
    for (key, (tag, value)) in attrs {
        put(out, key.as_bytes());
        out.push(*tag);
        match value {
            Value::Bytes(bytes) => {
                out.push(0);
                put(out, bytes);
            }
            Value::Links(links) => {
                out.push(1);
                out.extend((links.len() as u32).to_le_bytes());
                for link in links {
                    match link {
                        Link::Null => out.push(0),
                        Link::Effect(name) => {
                            out.push(1);
                            put(out, name.as_bytes());
                        }
                        Link::Local(j) => match path.iter().rposition(|p| p == j) {
                            Some(at) => {
                                out.push(2);
                                out.extend(((path.len() - at) as u32).to_le_bytes());
                            }
                            None => {
                                out.push(3);
                                unfold(nodes, *j, path, out);
                            }
                        },
                    }
                }
            }
        }
    }
    path.pop();
}

#[cfg(test)]
mod test_level {
    // `allow`, not `expect`: older clippy misreads the macro and warns,
    // newer clippy doesn't, and an unmet `expect` fails the build.
    #![allow(
        clippy::missing_const_for_thread_local,
        reason = "the initializer is already const; older clippy misreads the macro"
    )]
    use super::{Cell, Level};

    thread_local! {
        pub(in crate::pcf) static LEVEL: Cell<Level> = const { Cell::new(Level::Full) };
    }
}
