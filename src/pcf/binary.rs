//! TF2's binary DMX v2 wire format. Numeric and string payloads stay byte-exact.
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Link {
    Null,
    Local(usize),
    Effect(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Value {
    Bytes(Vec<u8>),
    Links(Vec<Link>),
}

#[derive(Clone, Debug)]
pub(super) struct Node {
    pub kind: String,
    pub name: String,
    pub uuid: [u8; 16],
    pub attrs: BTreeMap<String, (u8, Value)>,
}

struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (value, rest) = self.0.split_at_checked(len).context("truncated PCF")?;
        self.0 = rest;
        Ok(value)
    }

    fn short(&mut self) -> Result<usize> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into()?) as usize)
    }

    fn int(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into()?))
    }

    fn count(&mut self, minimum_bytes: usize) -> Result<usize> {
        let n = usize::try_from(self.int()?).context("negative DMX count")?;
        ensure!(n <= self.0.len() / minimum_bytes, "invalid DMX count {n}");
        Ok(n)
    }

    fn cstr(&mut self) -> Result<&'a [u8]> {
        let n = self
            .0
            .iter()
            .position(|&c| c == 0)
            .context("unterminated DMX string")?;
        Ok(&self.take(n + 1)?[..n])
    }

    fn symbol(&mut self, dict: &[String]) -> Result<String> {
        dict.get(self.short()?)
            .cloned()
            .context("invalid DMX dictionary index")
    }

    fn value(&mut self, tag: u8, nodes: usize) -> Result<Value> {
        ensure!(
            (1..=28).contains(&tag),
            "unsupported DMX attribute type {tag}"
        );
        let original = self.0;
        let count = if tag > 14 { self.count(1)? } else { 1 };
        let base = (tag - 1) % 14 + 1;
        match base {
            1 => {
                ensure!(count <= self.0.len() / 4, "truncated element references");
                let mut links = Vec::new();
                for _ in 0..count {
                    let index = self.int()?;
                    links.push(match index {
                        -1 => Link::Null,
                        n if n >= 0 && (n as usize) < nodes => Link::Local(n as usize),
                        _ => bail!("unsupported external or invalid DMX element reference {index}"),
                    });
                }
                return Ok(Value::Links(links));
            }
            5 => {
                for _ in 0..count {
                    self.cstr()?;
                }
            }
            6 => {
                for _ in 0..count {
                    let bytes = self.count(1)?;
                    self.take(bytes)?;
                }
            }
            _ => {
                let width = match base {
                    2 | 3 | 8 => 4,
                    4 => 1,
                    7 | 11 | 13 => 16,
                    9 => 8,
                    10 | 12 => 12,
                    14 => 64,
                    _ => unreachable!(),
                };
                self.take(
                    count
                        .checked_mul(width)
                        .context("DMX attribute too large")?,
                )?;
            }
        }
        Ok(Value::Bytes(
            original[..original.len() - self.0.len()].to_vec(),
        ))
    }
}

/// The header's format version and the symbol dictionary.
fn header(r: &mut Input) -> Result<(u8, Vec<String>)> {
    let version = match r.cstr()?.trim_ascii() {
        b"<!-- dmx encoding binary 2 format pcf 1 -->" => 1,
        b"<!-- dmx encoding binary 2 format pcf 2 -->" => 2,
        _ => bail!("unsupported PCF header (expected binary DMX 2, PCF 1 or 2)"),
    };
    let mut dict = Vec::new();
    for _ in 0..r.short()? {
        dict.push(
            std::str::from_utf8(r.cstr()?)
                .context("non-UTF8 DMX symbol")?
                .to_owned(),
        );
    }
    Ok((version, dict))
}

/// The names the root lists in `particleSystemDefinitions`, lowercased.
/// Reads only the element headers and the root's attributes, which come
/// first, so it skips most of the file.
pub(super) fn definition_names(bytes: &[u8]) -> Result<Vec<String>> {
    let mut r = Input(bytes);
    let (_, dict) = header(&mut r)?;
    let count = r.count(19)?;
    ensure!(count > 0, "missing particle collection root");
    let mut names = Vec::with_capacity(count);
    for _ in 0..count {
        r.short()?;
        names.push(String::from_utf8_lossy(r.cstr()?).to_ascii_lowercase());
        r.take(16)?;
    }
    for _ in 0..r.count(4)? {
        let key = r.symbol(&dict)?;
        let tag = r.take(1)?[0];
        let value = r.value(tag, count)?;
        if key == super::DEFINITIONS
            && let Value::Links(links) = value
        {
            return Ok(links
                .into_iter()
                .filter_map(|link| match link {
                    Link::Local(i) => Some(names[i].clone()),
                    _ => None,
                })
                .collect());
        }
    }
    Ok(Vec::new())
}

pub(super) fn decode(bytes: &[u8]) -> Result<(u8, Vec<Node>)> {
    let mut r = Input(bytes);
    let (version, dict) = header(&mut r)?;
    let count = r.count(19)?;
    ensure!(count > 0, "missing particle collection root");
    let mut nodes = Vec::new();
    for _ in 0..count {
        nodes.push(Node {
            kind: r.symbol(&dict)?,
            name: std::str::from_utf8(r.cstr()?)
                .context("non-UTF8 DMX name")?
                .to_owned(),
            uuid: r.take(16)?.try_into()?,
            attrs: BTreeMap::new(),
        });
    }
    for node in &mut nodes {
        for _ in 0..r.count(4)? {
            let key = r.symbol(&dict)?;
            let tag = r.take(1)?[0];
            let value = r.value(tag, count)?;
            ensure!(
                node.attrs.insert(key, (tag, value)).is_none(),
                "duplicate DMX attribute"
            );
        }
    }
    ensure!(r.0.is_empty(), "unexpected data after PCF");
    Ok((version, nodes))
}

fn put_count(out: &mut Vec<u8>, n: usize) -> Result<()> {
    out.extend(i32::try_from(n)?.to_le_bytes());
    Ok(())
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend(s.as_bytes());
    out.push(0);
}

pub(super) fn encode(version: u8, nodes: &[Node]) -> Result<Vec<u8>> {
    let mut dict = BTreeMap::new();
    for node in nodes {
        dict.insert(&node.kind, 0u16);
        for key in node.attrs.keys() {
            dict.insert(key, 0);
        }
    }
    let mut out = format!("<!-- dmx encoding binary 2 format pcf {version} -->\n\0").into_bytes();
    out.extend(
        i16::try_from(dict.len())
            .context("too many DMX symbols")?
            .to_le_bytes(),
    );
    for (i, (key, index)) in dict.iter_mut().enumerate() {
        *index = i as u16;
        put_str(&mut out, key);
    }
    put_count(&mut out, nodes.len())?;
    for node in nodes {
        out.extend(dict[&node.kind].to_le_bytes());
        put_str(&mut out, &node.name);
        out.extend(node.uuid);
    }
    for node in nodes {
        put_count(&mut out, node.attrs.len())?;
        for (key, (tag, value)) in &node.attrs {
            out.extend(dict[key].to_le_bytes());
            out.push(*tag);
            match value {
                Value::Bytes(bytes) => out.extend(bytes),
                Value::Links(refs) => {
                    if *tag == 15 {
                        put_count(&mut out, refs.len())?;
                    }
                    for link in refs {
                        let index = match link {
                            Link::Null => -1,
                            Link::Local(idx) => i32::try_from(*idx)?,
                            Link::Effect(name) => bail!("unresolved particle reference {name}"),
                        };
                        out.extend(index.to_le_bytes());
                    }
                }
            }
        }
    }
    Ok(out)
}
