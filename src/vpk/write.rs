use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use md5::{Digest, Md5};

use super::{
    EMBEDDED_ARCHIVE, ENTRY_TERMINATOR, OTHER_MD5_SECTION_LEN, SIGNATURE, archive_path,
    archive_prefix, normalize_path, split_path,
};

/// Archive size Valve's `vpk.exe -M` uses by default (200 MB).
pub const DEFAULT_ARCHIVE_SIZE: u64 = 200 * 1024 * 1024;

#[derive(Debug, Clone)]
enum Source {
    /// Shared, so the same bytes can go in under several paths, or be read
    /// elsewhere while waiting to be written, without a copy.
    Bytes(Arc<Vec<u8>>),
    File(PathBuf),
}

impl Source {
    fn open(&self) -> Result<Box<dyn Read + '_>> {
        Ok(match self {
            Source::Bytes(bytes) => Box::new(bytes.as_slice()),
            Source::File(path) => Box::new(BufReader::new(
                File::open(path).with_context(|| format!("can't open {}", path.display()))?,
            )),
        })
    }

    fn len(&self) -> Result<u64> {
        Ok(match self {
            Source::Bytes(bytes) => bytes.len() as u64,
            Source::File(path) => fs::metadata(path)
                .with_context(|| format!("can't read {}", path.display()))?
                .len(),
        })
    }

    fn describe(&self, vpk_path: &str) -> String {
        match self {
            Source::Bytes(_) => vpk_path.to_owned(),
            Source::File(path) => path.display().to_string(),
        }
    }
}

/// Where an entry's data ended up.
#[derive(Debug, Clone, Copy)]
struct Placed {
    crc: u32,
    archive_index: u16,
    offset: u32,
    length: u32,
}

/// Builds a VPK in the same version 2 layout Valve's `vpk.exe` writes.
///
/// Files are added in memory or by disk path (read only while writing).
/// Adding a path that's already present replaces it, so later mods in a
/// load order win. Output is written to a temporary file and renamed into
/// place, so a failed write never leaves a half-written VPK behind.
#[derive(Debug, Default)]
pub struct VpkWriter {
    files: BTreeMap<String, Source>,
}

impl VpkWriter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn contains(&self, path: &str) -> bool {
        normalize_path(path).is_ok_and(|p| self.files.contains_key(&p))
    }

    /// Takes a file out again. Returns `true` if it was there.
    pub fn remove(&mut self, path: &str) -> bool {
        normalize_path(path).is_ok_and(|p| self.files.remove(&p).is_some())
    }

    /// Adds a file from memory. Returns `true` if it replaced an earlier one.
    pub fn add_bytes(&mut self, vpk_path: &str, data: impl Into<Vec<u8>>) -> Result<bool> {
        self.insert(vpk_path, Source::Bytes(Arc::new(data.into())))
    }

    /// Adds a file from memory that's shared with the caller, without
    /// copying it. Returns `true` if it replaced an earlier one.
    pub fn add_shared(&mut self, vpk_path: &str, data: Arc<Vec<u8>>) -> Result<bool> {
        self.insert(vpk_path, Source::Bytes(data))
    }

    /// Adds a file from disk. Returns `true` if it replaced an earlier one.
    pub fn add_file(&mut self, vpk_path: &str, disk_path: impl Into<PathBuf>) -> Result<bool> {
        self.insert(vpk_path, Source::File(disk_path.into()))
    }

    /// Adds every file under `root`, keeping paths relative to it
    /// (`root/materials/x.vmt` becomes `materials/x.vmt`). Returns the count.
    ///
    /// Like Valve's `vpk.exe`, files and folders whose names start with `.`
    /// are skipped, so things like `.git` or `.DS_Store` never get packed.
    pub fn add_dir(&mut self, root: impl AsRef<Path>) -> Result<usize> {
        let root = root.as_ref();
        let mut count = 0;
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for item in
                fs::read_dir(&dir).with_context(|| format!("can't read {}", dir.display()))?
            {
                let item = item?;
                if item.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                let path = item.path();
                if item.file_type()?.is_dir() {
                    pending.push(path);
                    continue;
                }
                let relative = path.strip_prefix(root).expect("walked path is under root");
                let relative = relative
                    .to_str()
                    .with_context(|| format!("{} isn't valid Unicode", path.display()))?;
                self.add_file(relative, path.clone())?;
                count += 1;
            }
        }
        Ok(count)
    }

    fn insert(&mut self, vpk_path: &str, source: Source) -> Result<bool> {
        let path = normalize_path(vpk_path)?;
        Ok(self.files.insert(path, source).is_some())
    }

    /// Writes a single-file VPK (`name.vpk`) with all data embedded. Total
    /// data must be under 4 GiB; use [`Self::write_split`] beyond that.
    pub fn write_single(&self, out: impl AsRef<Path>) -> Result<()> {
        let out = out.as_ref();

        // Pass 1: CRCs and offsets, which the tree needs before the data.
        let mut placed = BTreeMap::new();
        let mut data_len: u64 = 0;
        for (path, source) in &self.files {
            let (crc, length) = crc_and_len(source, path)?;
            let offset = u32::try_from(data_len)
                .ok()
                .context("over 4 GiB of data; write a split VPK instead")?;
            placed.insert(
                path.as_str(),
                Placed {
                    crc,
                    archive_index: EMBEDDED_ARCHIVE,
                    offset,
                    length,
                },
            );
            data_len += u64::from(length);
        }
        let data_len = u32::try_from(data_len)
            .ok()
            .context("over 4 GiB of data; write a split VPK instead")?;
        let tree = build_tree(&placed);

        // Pass 2: header, tree, data, hashes.
        write_atomically(out, |file| {
            let mut out = Md5Writer::new(file);
            write_header(&mut out, &tree, data_len)?;
            out.write_all(&tree)?;
            for (path, source) in &self.files {
                let expected = placed[path.as_str()];
                let (crc, length) = copy_with_crc(source, &mut out)?;
                ensure!(
                    crc == expected.crc && length == u64::from(expected.length),
                    "{} changed while the VPK was being written",
                    source.describe(path)
                );
            }
            write_md5_sections(out, &tree)
        })
    }

    /// Writes a split VPK: `dir_vpk` (must end in `_dir.vpk`) holds the tree,
    /// and `name_000.vpk`, `name_001.vpk`, … hold the data, each at most
    /// `max_archive_size` bytes unless one file is bigger on its own.
    /// Leftover numbered archives from an earlier, bigger build are deleted.
    /// Returns the archive paths written.
    pub fn write_split(
        &self,
        dir_vpk: impl AsRef<Path>,
        max_archive_size: u64,
    ) -> Result<Vec<PathBuf>> {
        let dir_vpk = dir_vpk.as_ref();
        let prefix = archive_prefix(dir_vpk)
            .with_context(|| format!("{} must end in _dir.vpk", dir_vpk.display()))?;
        ensure!(max_archive_size > 0, "archive size must be above zero");

        // Fail before writing anything if a file we'd replace is locked (TF2
        // keeps its VPKs open while running), so a build never ends half-done.
        let mut existing = vec![dir_vpk.to_path_buf()];
        existing.extend(
            (0..EMBEDDED_ARCHIVE)
                .map(|i| archive_path(&prefix, i))
                .take_while(|p| p.exists()),
        );
        for path in existing.iter().filter(|p| p.exists()) {
            fs::OpenOptions::new()
                .write(true)
                .open(path)
                .with_context(|| format!("can't replace {} (is TF2 running?)", path.display()))?;
        }

        let mut placed = BTreeMap::new();
        let mut archives: Vec<(PathBuf, PathBuf)> = Vec::new(); // (temp, final)
        let mut current: Option<BufWriter<File>> = None;
        let mut current_len: u64 = 0;

        let result = (|| -> Result<PathBuf> {
            for (path, source) in &self.files {
                let length = source.len()?;
                let fits = current_len == 0 || current_len + length <= max_archive_size;
                if current.is_none() || !fits {
                    if let Some(mut done) = current.take() {
                        done.flush()?;
                    }
                    let index = u16::try_from(archives.len())
                        .ok()
                        .filter(|&i| i < EMBEDDED_ARCHIVE)
                        .context("too many archives; raise the archive size")?;
                    let final_path = archive_path(&prefix, index);
                    let temp = temp_path(&final_path);
                    current =
                        Some(BufWriter::new(File::create(&temp).with_context(|| {
                            format!("can't create {}", temp.display())
                        })?));
                    archives.push((temp, final_path));
                    current_len = 0;
                }

                let offset = u32::try_from(current_len)
                    .ok()
                    .context("archive is over 4 GiB")?;
                let writer = current.as_mut().expect("archive was just opened");
                let (crc, copied) = copy_with_crc(source, writer)?;
                ensure!(
                    copied == length,
                    "{} changed while the VPK was being written",
                    source.describe(path)
                );
                let length = u32::try_from(length)
                    .ok()
                    .with_context(|| format!("{} is over 4 GiB", source.describe(path)))?;
                let archive_index = (archives.len() - 1) as u16;
                placed.insert(
                    path.as_str(),
                    Placed {
                        crc,
                        archive_index,
                        offset,
                        length,
                    },
                );
                current_len += u64::from(length);
            }
            if let Some(mut done) = current.take() {
                done.flush()?;
            }

            let tree = build_tree(&placed);
            write_temp(dir_vpk, |file| {
                let mut out = Md5Writer::new(file);
                write_header(&mut out, &tree, 0)?;
                out.write_all(&tree)?;
                write_md5_sections(out, &tree)
            })
        })();

        let dir_temp = match result {
            Ok(temp) => temp,
            Err(e) => {
                for (temp, _) in &archives {
                    let _ = fs::remove_file(temp);
                }
                return Err(e);
            }
        };

        // Archives first, the directory file last: until it's replaced, TF2
        // still sees a complete (old) VPK.
        let mut written = Vec::with_capacity(archives.len());
        for (temp, final_path) in archives {
            fs::rename(&temp, &final_path)
                .with_context(|| format!("can't replace {}", final_path.display()))?;
            written.push(final_path);
        }
        fs::rename(&dir_temp, dir_vpk)
            .with_context(|| format!("can't replace {}", dir_vpk.display()))?;
        remove_stale_archives(&prefix, written.len())?;
        Ok(written)
    }
}

/// Deletes `prefix_NNN.vpk` for every index from `first` upwards that exists.
fn remove_stale_archives(prefix: &Path, first: usize) -> Result<()> {
    for index in first..usize::from(EMBEDDED_ARCHIVE) {
        let path = archive_path(prefix, index as u16);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) => {
                return Err(e).with_context(|| format!("can't remove old {}", path.display()));
            }
        }
    }
    Ok(())
}

fn crc_and_len(source: &Source, vpk_path: &str) -> Result<(u32, u32)> {
    let (crc, len) = copy_with_crc(source, &mut io::sink())?;
    let len = u32::try_from(len)
        .ok()
        .with_context(|| format!("{} is over 4 GiB", source.describe(vpk_path)))?;
    Ok((crc, len))
}

/// Copies a source into `out`, returning its CRC32 and length.
fn copy_with_crc(source: &Source, out: &mut impl Write) -> Result<(u32, u64)> {
    let mut reader = source.open()?;
    let mut hasher = crc32fast::Hasher::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])?;
        total += n as u64;
    }
    Ok((hasher.finalize(), total))
}

/// Files in one directory: (name, entry).
type DirFiles<'a> = Vec<(&'a str, Placed)>;

/// Builds the extension -> directory -> name tree.
fn build_tree(placed: &BTreeMap<&str, Placed>) -> Vec<u8> {
    let mut grouped: BTreeMap<&str, BTreeMap<&str, DirFiles>> = BTreeMap::new();
    for (path, entry) in placed {
        let (dir, name, ext) = split_path(path);
        grouped
            .entry(ext)
            .or_default()
            .entry(dir)
            .or_default()
            .push((name, *entry));
    }

    let mut tree = Vec::new();
    let push_str = |tree: &mut Vec<u8>, s: &str| {
        tree.extend_from_slice(s.as_bytes());
        tree.push(0);
    };
    for (ext, dirs) in &grouped {
        push_str(&mut tree, ext);
        for (dir, names) in dirs {
            push_str(&mut tree, dir);
            for (name, entry) in names {
                push_str(&mut tree, name);
                tree.extend_from_slice(&entry.crc.to_le_bytes());
                tree.extend_from_slice(&0u16.to_le_bytes()); // no preload data
                tree.extend_from_slice(&entry.archive_index.to_le_bytes());
                tree.extend_from_slice(&entry.offset.to_le_bytes());
                tree.extend_from_slice(&entry.length.to_le_bytes());
                tree.extend_from_slice(&ENTRY_TERMINATOR.to_le_bytes());
            }
            tree.push(0); // end of names
        }
        tree.push(0); // end of directories
    }
    tree.push(0); // end of extensions
    tree
}

fn write_header(out: &mut impl Write, tree: &[u8], file_data_len: u32) -> Result<()> {
    let tree_len = u32::try_from(tree.len())
        .ok()
        .context("directory tree is over 4 GiB")?;
    let fields = [
        SIGNATURE,
        2,
        tree_len,
        file_data_len,
        0,
        OTHER_MD5_SECTION_LEN,
        0,
    ];
    for field in fields {
        out.write_all(&field.to_le_bytes())?;
    }
    Ok(())
}

/// Writes the (empty) archive MD5 section and the three hashes after it.
fn write_md5_sections<W: Write>(mut out: Md5Writer<W>, tree: &[u8]) -> Result<()> {
    out.write_all(&Md5::digest(tree))?;
    out.write_all(&Md5::digest(b""))?; // archive MD5 section is empty
    let whole = out.md5.clone().finalize();
    out.inner.write_all(&whole)?;
    out.inner.flush()?;
    Ok(())
}

/// Passes writes through while hashing everything written.
struct Md5Writer<W> {
    inner: W,
    md5: Md5,
}

impl<W: Write> Md5Writer<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            md5: Md5::new(),
        }
    }
}

impl<W: Write> Write for Md5Writer<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.md5.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    path.with_file_name(name)
}

/// Writes through `write` into a temp file next to `path`, then renames it
/// over `path`. The temp file is removed if anything fails.
fn write_atomically(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<File>) -> Result<()>,
) -> Result<()> {
    let temp = write_temp(path, write)?;
    fs::rename(&temp, path).with_context(|| {
        let _ = fs::remove_file(&temp);
        format!("can't replace {}", path.display())
    })
}

/// Writes through `write` into a temp file next to `path` and returns the
/// temp file's path. The temp file is removed if anything fails.
fn write_temp(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<File>) -> Result<()>,
) -> Result<PathBuf> {
    let temp = temp_path(path);
    let result = (|| {
        let file =
            File::create(&temp).with_context(|| format!("can't create {}", temp.display()))?;
        let mut file = BufWriter::new(file);
        write(&mut file)?;
        file.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        Ok(())
    })();
    match result {
        Ok(()) => Ok(temp),
        Err(e) => {
            let _ = fs::remove_file(&temp);
            Err(e)
        }
    }
}
