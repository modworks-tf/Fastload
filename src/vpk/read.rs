use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use md5::{Digest, Md5};

use super::{
    ENTRY_TERMINATOR, Entry, HEADER_LEN_V1, HEADER_LEN_V2, OTHER_MD5_SECTION_LEN, SIGNATURE,
    archive_path, archive_prefix, join_path, normalize_path,
};

/// Header fields that only exist in version 2.
#[derive(Debug, Clone, Copy)]
struct V2Sections {
    file_data_len: u32,
    archive_md5_len: u32,
    other_md5_len: u32,
}

/// An opened VPK. Opening reads the directory tree; file data is read on
/// demand with [`VpkReader::read`].
#[derive(Debug)]
pub struct VpkReader {
    dir_path: PathBuf,
    /// `.../foo` for `.../foo_dir.vpk`; `None` for a single-file VPK.
    archive_prefix: Option<PathBuf>,
    version: u32,
    tree_len: u32,
    v2: Option<V2Sections>,
    entries: BTreeMap<String, Entry>,
}

impl VpkReader {
    /// Opens a VPK: a single `name.vpk` or the `name_dir.vpk` of a split set.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let mut file =
            File::open(path).with_context(|| format!("can't open {}", path.display()))?;

        let mut header = [0u8; HEADER_LEN_V1 as usize];
        file.read_exact(&mut header)
            .context("file is too short to be a VPK")?;
        let [signature, version, tree_len] = read_u32s(&header);
        ensure!(
            signature == SIGNATURE,
            "{} is not a VPK (bad signature)",
            path.display()
        );

        let v2 = match version {
            1 => None,
            2 => {
                let mut extra = [0u8; (HEADER_LEN_V2 - HEADER_LEN_V1) as usize];
                file.read_exact(&mut extra)
                    .context("truncated VPK v2 header")?;
                let [
                    file_data_len,
                    archive_md5_len,
                    other_md5_len,
                    _signature_len,
                ] = read_u32s(&extra);
                Some(V2Sections {
                    file_data_len,
                    archive_md5_len,
                    other_md5_len,
                })
            }
            _ => bail!("unsupported VPK version {version} in {}", path.display()),
        };

        // A damaged header can claim a tree of gigabytes; don't allocate
        // more than the file holds.
        let file_len = file.metadata().map_or(u64::MAX, |m| m.len());
        ensure!(
            u64::from(tree_len) <= file_len,
            "truncated VPK directory tree in {}",
            path.display()
        );
        let mut tree = vec![0u8; tree_len as usize];
        file.read_exact(&mut tree)
            .context("truncated VPK directory tree")?;
        let entries =
            parse_tree(&tree).with_context(|| format!("corrupt tree in {}", path.display()))?;

        Ok(Self {
            dir_path: path.to_path_buf(),
            archive_prefix: archive_prefix(path),
            version,
            tree_len,
            v2,
            entries,
        })
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// All file paths, sorted.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    /// All entries, sorted by path.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &Entry)> {
        self.entries
            .iter()
            .map(|(path, entry)| (path.as_str(), entry))
    }

    /// Looks up a file. The path is matched case-insensitively, with either slash.
    pub fn get(&self, path: &str) -> Option<&Entry> {
        self.entries.get(&normalize_path(path).ok()?)
    }

    pub fn contains(&self, path: &str) -> bool {
        self.get(path).is_some()
    }

    /// Reads a file's contents and checks its CRC.
    pub fn read(&self, path: &str) -> Result<Vec<u8>> {
        let entry = self
            .get(path)
            .with_context(|| format!("{path} is not in the VPK"))?;
        let data = self.read_unchecked(path, entry)?;
        let crc = crc32fast::hash(&data);
        ensure!(
            crc == entry.crc,
            "{path} is corrupt (CRC {crc:#010x}, expected {:#010x})",
            entry.crc
        );
        Ok(data)
    }

    /// Reads an entry's bytes as they are, without checking its CRC.
    pub fn read_unchecked(&self, path: &str, entry: &Entry) -> Result<Vec<u8>> {
        let mut data = Vec::with_capacity(entry.size() as usize);
        data.extend_from_slice(&entry.preload);

        if entry.length > 0 {
            let (source, offset) = self.data_location(entry)?;
            let mut file =
                File::open(&source).with_context(|| format!("can't open {}", source.display()))?;
            file.seek(SeekFrom::Start(offset))?;
            let start = data.len();
            data.resize(start + entry.length as usize, 0);
            file.read_exact(&mut data[start..])
                .with_context(|| format!("{} ends before {path}'s data", source.display()))?;
        }
        Ok(data)
    }

    /// Path of the opened directory / single VPK file.
    pub fn dir_path(&self) -> &Path {
        &self.dir_path
    }

    /// Which file holds an entry's archive data, and where in it.
    pub fn data_location(&self, entry: &Entry) -> Result<(PathBuf, u64)> {
        if entry.is_embedded() {
            let start = self.header_len() + u64::from(self.tree_len);
            return Ok((self.dir_path.clone(), start + u64::from(entry.offset)));
        }
        let prefix = self.archive_prefix.as_ref().with_context(|| {
            format!(
                "entry refers to archive {} but {} isn't a _dir.vpk",
                entry.archive_index,
                self.dir_path.display()
            )
        })?;
        Ok((
            archive_path(prefix, entry.archive_index),
            u64::from(entry.offset),
        ))
    }

    fn header_len(&self) -> u64 {
        if self.version == 2 {
            HEADER_LEN_V2
        } else {
            HEADER_LEN_V1
        }
    }

    /// Checks the MD5 hashes of a version 2 VPK's directory file: the tree,
    /// the archive MD5 section and the whole file. Version 1 VPKs have no
    /// hashes, so this always succeeds for them.
    pub fn verify_md5(&self) -> Result<()> {
        let Some(v2) = self.v2 else { return Ok(()) };
        if v2.other_md5_len == 0 {
            return Ok(());
        }
        ensure!(
            v2.other_md5_len == OTHER_MD5_SECTION_LEN,
            "unexpected MD5 section size"
        );

        let tree_start = HEADER_LEN_V2 as usize;
        let tree_end = tree_start + self.tree_len as usize;
        let archive_md5_start = tree_end + v2.file_data_len as usize;
        let other_md5_start = archive_md5_start + v2.archive_md5_len as usize;
        let mut bytes = vec![0u8; other_md5_start + OTHER_MD5_SECTION_LEN as usize];
        File::open(&self.dir_path)?
            .read_exact(&mut bytes)
            .context("VPK ends before its MD5 section")?;

        let stored = &bytes[other_md5_start..];
        let checks = [
            (
                "directory tree",
                &bytes[tree_start..tree_end],
                &stored[0..16],
            ),
            (
                "archive MD5 section",
                &bytes[archive_md5_start..other_md5_start],
                &stored[16..32],
            ),
            (
                "whole file",
                &bytes[..other_md5_start + 32],
                &stored[32..48],
            ),
        ];
        for (what, data, expected) in checks {
            ensure!(
                Md5::digest(data).as_slice() == expected,
                "MD5 of the {what} doesn't match"
            );
        }
        Ok(())
    }
}

fn read_u32s<const N: usize>(bytes: &[u8]) -> [u32; N] {
    std::array::from_fn(|i| u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap()))
}

/// Parses the extension -> directory -> name tree into path -> entry.
fn parse_tree(tree: &[u8]) -> Result<BTreeMap<String, Entry>> {
    let mut cursor = Cursor {
        bytes: tree,
        pos: 0,
    };
    let mut entries = BTreeMap::new();
    loop {
        let ext = cursor.string()?;
        if ext.is_empty() {
            break;
        }
        loop {
            let dir = cursor.string()?;
            if dir.is_empty() {
                break;
            }
            loop {
                let name = cursor.string()?;
                if name.is_empty() {
                    break;
                }
                let crc = cursor.u32()?;
                let preload_len = cursor.u16()?;
                let archive_index = cursor.u16()?;
                let offset = cursor.u32()?;
                let length = cursor.u32()?;
                ensure!(
                    cursor.u16()? == ENTRY_TERMINATOR,
                    "missing entry terminator"
                );
                let preload = cursor.take(preload_len.into())?.to_vec();
                // Normalized (lowercase) so lookups through `get` always
                // match. A path with `..` or an empty part could point
                // outside the folder it's extracted to, so it's skipped.
                let joined = join_path(&dir, &name, &ext);
                let Ok(path) = normalize_path(&joined) else {
                    log::warn!("skipping unsafe path {joined:?} in a VPK");
                    continue;
                };
                entries.insert(
                    path,
                    Entry {
                        crc,
                        preload,
                        archive_index,
                        offset,
                        length,
                    },
                );
            }
        }
    }
    Ok(entries)
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&end| end <= self.bytes.len());
        let end = end.context("tree ends unexpectedly")?;
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn string(&mut self) -> Result<String> {
        let rest = &self.bytes[self.pos..];
        let len = rest
            .iter()
            .position(|&b| b == 0)
            .context("unterminated string in tree")?;
        let s = String::from_utf8_lossy(&rest[..len]).into_owned();
        self.pos += len + 1;
        Ok(s)
    }

    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
}
