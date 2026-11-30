//! Reading and writing Valve VPK archives (versions 1 and 2).
//!
//! Layout of a version 2 VPK, as written by Valve's `vpk.exe`:
//!
//! ```text
//! header (28 bytes)
//! directory tree          extension -> directory -> file name -> entry
//! embedded file data      only in single-file VPKs (archive index 0x7fff)
//! archive MD5 section     per-chunk hashes; empty unless built with `vpk -P`
//! other MD5 section       md5(tree), md5(archive MD5 section),
//!                         md5(everything from byte 0 up to this hash)
//! signature section       optional, unused by Fastload
//! ```
//!
//! A VPK is either a single `name.vpk` holding all data, or a split set:
//! `name_dir.vpk` (tree only) plus `name_000.vpk`, `name_001.vpk`, … with the
//! file data. Paths inside a VPK are lowercase and use `/`.

mod read;
mod write;

#[cfg(test)]
mod tests;

pub use read::VpkReader;
pub use write::{DEFAULT_ARCHIVE_SIZE, VpkWriter};

use anyhow::{Result, bail};

const SIGNATURE: u32 = 0x55AA_1234;
const HEADER_LEN_V1: u64 = 12;
const HEADER_LEN_V2: u64 = 28;
/// Archive index meaning "the data is in this file, after the tree".
const EMBEDDED_ARCHIVE: u16 = 0x7FFF;
const ENTRY_TERMINATOR: u16 = 0xFFFF;
/// Placeholder Valve uses for "no directory" and "no extension".
const BLANK: &str = " ";
const OTHER_MD5_SECTION_LEN: u32 = 48;

/// One file in a VPK's directory tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub crc: u32,
    /// Bytes stored directly in the tree, before the archive data.
    pub preload: Vec<u8>,
    pub archive_index: u16,
    pub offset: u32,
    /// Length of the archive data (not counting `preload`).
    pub length: u32,
}

impl Entry {
    /// Total size of the file once read.
    pub fn size(&self) -> u64 {
        self.preload.len() as u64 + u64::from(self.length)
    }

    pub fn is_embedded(&self) -> bool {
        self.archive_index == EMBEDDED_ARCHIVE
    }
}

/// Normalizes a path to how it is stored in a VPK: lowercase, `/`
/// separators, no leading slash. Rejects paths that can't be stored.
pub fn normalize_path(path: &str) -> Result<String> {
    let path = path.replace('\\', "/").to_ascii_lowercase();
    let path = path.trim_start_matches("./").trim_start_matches('/');
    if path.is_empty() {
        bail!("empty path");
    }
    if path.contains('\0') {
        bail!("path contains a NUL byte: {path:?}");
    }
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            bail!("path has an empty, '.' or '..' part: {path:?}");
        }
    }
    Ok(path.to_owned())
}

/// Splits a normalized path into the tree's (directory, name, extension).
fn split_path(path: &str) -> (&str, &str, &str) {
    let (dir, file) = match path.rsplit_once('/') {
        Some((dir, file)) => (dir, file),
        None => (BLANK, path),
    };
    match file.rsplit_once('.') {
        // A name or extension can't be empty: an empty string ends a list in
        // the tree. Files like ".hidden" or "foo." are stored with no extension.
        Some((name, ext)) if !name.is_empty() && !ext.is_empty() => (dir, name, ext),
        _ => (dir, file, BLANK),
    }
}

/// Inverse of [`split_path`].
fn join_path(dir: &str, name: &str, ext: &str) -> String {
    let file = if ext == BLANK {
        name.to_owned()
    } else {
        format!("{name}.{ext}")
    };
    if dir == BLANK || dir.is_empty() {
        file
    } else {
        format!("{dir}/{file}")
    }
}

/// For `foo_dir.vpk`, the path prefix of its numbered archives (`foo`).
fn archive_prefix(dir_vpk: &std::path::Path) -> Option<std::path::PathBuf> {
    let stem = dir_vpk.file_stem()?.to_str()?;
    let base = stem.strip_suffix("_dir")?;
    Some(dir_vpk.with_file_name(base))
}

/// Deletes a split VPK: `dir_vpk` and its numbered archives. Returns whether
/// anything was there. Missing files are not an error.
pub fn remove_split(dir_vpk: &std::path::Path) -> Result<bool> {
    use anyhow::Context;
    let prefix = archive_prefix(dir_vpk).context("not a _dir.vpk path")?;
    let mut removed = false;
    let paths = std::iter::once(dir_vpk.to_path_buf())
        .chain((0..EMBEDDED_ARCHIVE).map(|i| archive_path(&prefix, i)));
    for (i, path) in paths.enumerate() {
        match std::fs::remove_file(&path) {
            Ok(()) => removed = true,
            // Archives are numbered without gaps, so stop at the first missing one.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && i > 0 => break,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("can't remove {} (is TF2 running?)", path.display()));
            }
        }
    }
    Ok(removed)
}

/// Path of archive `index` for a split VPK with the given prefix.
fn archive_path(prefix: &std::path::Path, index: u16) -> std::path::PathBuf {
    let mut name = prefix.file_name().unwrap_or_default().to_os_string();
    name.push(format!("_{index:03}.vpk"));
    prefix.with_file_name(name)
}
