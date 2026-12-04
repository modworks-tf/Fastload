use std::fs;
use std::path::{Path, PathBuf};

use super::*;

/// Deterministic pseudo-random bytes, so tests don't need a rand crate.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

/// A mix of awkward cases: root files, no extension, empty files, deep
/// paths, a file bigger than the read buffer.
fn sample_files() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("cfg/autoexec.cfg", b"echo hello\n".to_vec()),
        (
            "materials/test/a.vmt",
            b"\"VertexLitGeneric\"\n{\n}\n".to_vec(),
        ),
        ("materials/test/big.vtf", noise(1_000_003, 1)),
        ("particles/explosion.pcf", noise(70_000, 2)),
        ("readme", b"no extension".to_vec()),
        ("root.txt", b"in the root".to_vec()),
        ("sound/empty.wav", Vec::new()),
        ("a/b/c/d/e/deep.file.name.txt", b"several dots".to_vec()),
    ]
}

fn sample_writer() -> VpkWriter {
    let mut writer = VpkWriter::new();
    for (path, data) in sample_files() {
        writer.add_bytes(path, data).unwrap();
    }
    writer
}

fn assert_contents(reader: &VpkReader) {
    let files = sample_files();
    assert_eq!(reader.len(), files.len());
    for (path, data) in files {
        assert_eq!(reader.read(path).unwrap(), data, "contents of {path}");
    }
}

fn leftover_temp_files(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "tmp"))
        .collect()
}

#[test]
fn normalizes_paths() {
    assert_eq!(
        normalize_path(r"Materials\Models\A.VMT").unwrap(),
        "materials/models/a.vmt"
    );
    assert_eq!(normalize_path("/cfg/x.cfg").unwrap(), "cfg/x.cfg");
    assert_eq!(normalize_path("./cfg/x.cfg").unwrap(), "cfg/x.cfg");
    for bad in ["", "/", "a//b", "../x", "a/./b", "a\0b"] {
        assert!(normalize_path(bad).is_err(), "{bad:?} should be rejected");
    }
}

#[test]
fn splits_and_joins_paths() {
    for (path, _) in sample_files() {
        let (dir, name, ext) = split_path(path);
        assert!(
            !dir.is_empty() && !name.is_empty() && !ext.is_empty(),
            "{path}"
        );
        assert_eq!(join_path(dir, name, ext), path);
    }
    assert_eq!(split_path("root.txt"), (" ", "root", "txt"));
    assert_eq!(split_path("readme"), (" ", "readme", " "));
    assert_eq!(split_path("a/.hidden"), ("a", ".hidden", " "));
    assert_eq!(split_path("a/b.c.d"), ("a", "b.c", "d"));
    // Windows can't create "foo." on disk, so this case is only tested here.
    assert_eq!(split_path("a/foo."), ("a", "foo.", " "));
    assert_eq!(join_path("a", "foo.", " "), "a/foo.");
}

#[test]
fn single_file_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("test.vpk");
    sample_writer().write_single(&out).unwrap();

    let reader = VpkReader::open(&out).unwrap();
    assert_eq!(reader.version(), 2);
    assert!(reader.entries().all(|(_, e)| e.is_embedded()));
    reader.verify_md5().unwrap();
    assert_contents(&reader);
    assert!(leftover_temp_files(dir.path()).is_empty());
}

#[test]
fn lookups_ignore_case_and_slashes() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("test.vpk");
    sample_writer().write_single(&out).unwrap();
    let reader = VpkReader::open(&out).unwrap();
    assert!(reader.contains(r"Materials\Test\A.VMT"));
    assert_eq!(reader.read("CFG/AUTOEXEC.CFG").unwrap(), b"echo hello\n");
    assert!(!reader.contains("cfg/missing.cfg"));
    assert!(reader.read("cfg/missing.cfg").is_err());
}

#[test]
fn later_files_replace_earlier_ones() {
    let mut writer = VpkWriter::new();
    assert!(!writer.add_bytes("Materials/A.vmt", "first").unwrap());
    assert!(writer.add_bytes(r"materials\a.VMT", "second").unwrap());
    assert_eq!(writer.len(), 1);

    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("test.vpk");
    writer.write_single(&out).unwrap();
    assert_eq!(
        VpkReader::open(&out)
            .unwrap()
            .read("materials/a.vmt")
            .unwrap(),
        b"second"
    );
}

#[test]
fn split_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let dir_vpk = dir.path().join("mods_dir.vpk");
    let max = 100_000;
    let archives = sample_writer().write_split(&dir_vpk, max).unwrap();

    // big.vtf (1 MB) is alone in its archive; the rest share.
    assert!(archives.len() >= 3, "{archives:?}");
    for (i, archive) in archives.iter().enumerate() {
        assert_eq!(archive, &dir.path().join(format!("mods_{i:03}.vpk")));
    }

    let reader = VpkReader::open(&dir_vpk).unwrap();
    reader.verify_md5().unwrap();
    assert!(reader.entries().all(|(_, e)| !e.is_embedded()));
    assert_contents(&reader);

    // No archive goes over the limit unless one file alone is bigger.
    for archive in &archives {
        let size = fs::metadata(archive).unwrap().len();
        let index = archives.iter().position(|a| a == archive).unwrap() as u16;
        let files = reader
            .entries()
            .filter(|(_, e)| e.archive_index == index)
            .count();
        assert!(
            size <= max || files == 1,
            "{} is {size} bytes with {files} files",
            archive.display()
        );
    }
    assert!(leftover_temp_files(dir.path()).is_empty());
}

#[test]
fn split_rebuild_removes_stale_archives() {
    let dir = tempfile::tempdir().unwrap();
    let dir_vpk = dir.path().join("mods_dir.vpk");
    let many = sample_writer().write_split(&dir_vpk, 1_000).unwrap();
    assert!(many.len() > 2);

    let one = sample_writer()
        .write_split(&dir_vpk, DEFAULT_ARCHIVE_SIZE)
        .unwrap();
    assert_eq!(one.len(), 1);
    for stale in &many[1..] {
        assert!(!stale.exists(), "{} should be gone", stale.display());
    }
    assert_contents(&VpkReader::open(&dir_vpk).unwrap());
}

#[test]
fn split_requires_dir_suffix() {
    let dir = tempfile::tempdir().unwrap();
    assert!(
        sample_writer()
            .write_split(dir.path().join("mods.vpk"), 1000)
            .is_err()
    );
}

#[test]
fn adds_a_directory_tree() {
    let src = tempfile::tempdir().unwrap();
    for (path, data) in sample_files() {
        let disk = src.path().join(path);
        fs::create_dir_all(disk.parent().unwrap()).unwrap();
        fs::write(disk, data).unwrap();
    }
    let mut writer = VpkWriter::new();
    assert_eq!(writer.add_dir(src.path()).unwrap(), sample_files().len());

    let out = tempfile::tempdir().unwrap();
    let vpk = out.path().join("dir.vpk");
    writer.write_single(&vpk).unwrap();
    assert_contents(&VpkReader::open(&vpk).unwrap());
}

#[test]
fn add_dir_skips_dotfiles() {
    let src = tempfile::tempdir().unwrap();
    fs::create_dir_all(src.path().join(".git/objects")).unwrap();
    fs::write(src.path().join(".git/objects/abc"), b"git").unwrap();
    fs::create_dir_all(src.path().join("materials")).unwrap();
    fs::write(src.path().join("materials/.DS_Store"), b"mac").unwrap();
    fs::write(src.path().join("materials/a.vmt"), b"kept").unwrap();

    let mut writer = VpkWriter::new();
    assert_eq!(writer.add_dir(src.path()).unwrap(), 1);
    assert!(writer.contains("materials/a.vmt"));
}

#[test]
fn dotfiles_can_still_be_added_explicitly() {
    let mut writer = VpkWriter::new();
    writer.add_bytes("scripts/.hidden", "dotfile").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("test.vpk");
    writer.write_single(&out).unwrap();
    let reader = VpkReader::open(&out).unwrap();
    assert_eq!(reader.paths().collect::<Vec<_>>(), ["scripts/.hidden"]);
    assert_eq!(reader.read("scripts/.hidden").unwrap(), b"dotfile");
}

#[test]
fn empty_vpk() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("empty.vpk");
    VpkWriter::new().write_single(&out).unwrap();
    let reader = VpkReader::open(&out).unwrap();
    assert!(reader.is_empty());
    reader.verify_md5().unwrap();
}

#[test]
fn detects_corrupt_data() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("test.vpk");
    sample_writer().write_single(&out).unwrap();

    let mut bytes = fs::read(&out).unwrap();
    let reader = VpkReader::open(&out).unwrap();
    let entry = reader.get("root.txt").unwrap();
    let tree_len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let at = HEADER_LEN_V2 as usize + tree_len + entry.offset as usize;
    bytes[at] ^= 0xFF;
    fs::write(&out, &bytes).unwrap();

    let reader = VpkReader::open(&out).unwrap();
    let err = reader.read("root.txt").unwrap_err().to_string();
    assert!(err.contains("corrupt"), "{err}");
    assert!(reader.verify_md5().is_err());
    // Other files are still readable.
    assert_eq!(reader.read("readme").unwrap(), b"no extension");
}

#[test]
fn rejects_non_vpk_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nope.vpk");
    fs::write(&path, b"definitely not a vpk file").unwrap();
    assert!(VpkReader::open(&path).is_err());
    fs::write(&path, b"").unwrap();
    assert!(VpkReader::open(&path).is_err());
}

#[test]
fn skips_paths_that_climb_out_of_the_folder() {
    // A hand-made v1 VPK: one safe entry and one under `materials/../..`,
    // which an import would otherwise write outside its staging folder.
    let mut tree = Vec::new();
    let entry = |tree: &mut Vec<u8>, dir: &str, data: &[u8], offset: u32| {
        tree.extend_from_slice(dir.as_bytes());
        tree.push(0);
        tree.extend_from_slice(b"x\0");
        tree.extend_from_slice(&crc32fast::hash(data).to_le_bytes());
        tree.extend_from_slice(&0u16.to_le_bytes()); // preload
        tree.extend_from_slice(&EMBEDDED_ARCHIVE.to_le_bytes());
        tree.extend_from_slice(&offset.to_le_bytes());
        tree.extend_from_slice(&(data.len() as u32).to_le_bytes());
        tree.extend_from_slice(&ENTRY_TERMINATOR.to_le_bytes());
        tree.push(0); // end of names
    };
    tree.extend_from_slice(b"vmt\0");
    entry(&mut tree, "materials", b"safe", 0);
    entry(&mut tree, "materials/../..", b"evil", 4);
    tree.extend_from_slice(b"\0\0"); // end of directories, then extensions

    let mut vpk = Vec::new();
    vpk.extend_from_slice(&SIGNATURE.to_le_bytes());
    vpk.extend_from_slice(&1u32.to_le_bytes());
    vpk.extend_from_slice(&(tree.len() as u32).to_le_bytes());
    vpk.extend_from_slice(&tree);
    vpk.extend_from_slice(b"safeevil");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("climb.vpk");
    fs::write(&path, vpk).unwrap();

    let reader = VpkReader::open(&path).unwrap();
    assert_eq!(reader.paths().collect::<Vec<_>>(), ["materials/x.vmt"]);
    assert_eq!(reader.read("materials/x.vmt").unwrap(), b"safe");
}

#[test]
fn refuses_a_tree_longer_than_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("huge.vpk");
    let mut vpk = Vec::new();
    vpk.extend_from_slice(&SIGNATURE.to_le_bytes());
    vpk.extend_from_slice(&1u32.to_le_bytes());
    vpk.extend_from_slice(&u32::MAX.to_le_bytes());
    fs::write(&path, vpk).unwrap();
    assert!(VpkReader::open(&path).is_err());
}

#[test]
fn reads_version_1() {
    // Turn a v2 single-file VPK into v1: shorter header, no MD5 sections.
    let dir = tempfile::tempdir().unwrap();
    let v2 = dir.path().join("v2.vpk");
    sample_writer().write_single(&v2).unwrap();
    let bytes = fs::read(&v2).unwrap();
    let tree_len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let data_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let mut v1 = Vec::new();
    v1.extend_from_slice(&SIGNATURE.to_le_bytes());
    v1.extend_from_slice(&1u32.to_le_bytes());
    v1.extend_from_slice(&(tree_len as u32).to_le_bytes());
    v1.extend_from_slice(&bytes[28..28 + tree_len + data_len]);
    let v1_path = dir.path().join("v1.vpk");
    fs::write(&v1_path, v1).unwrap();

    let reader = VpkReader::open(&v1_path).unwrap();
    assert_eq!(reader.version(), 1);
    reader.verify_md5().unwrap();
    assert_contents(&reader);
}

// ---- Tests against the TF2 install on this machine --------------------------
// Run with `cargo test -- --ignored`.

fn tf2_root() -> PathBuf {
    let install = crate::tf2::detect().expect("TF2 must be installed for this test");
    install.tf_dir.parent().unwrap().to_path_buf()
}

fn valve_vpk_exe() -> PathBuf {
    let exe = tf2_root().join("bin").join("x64").join("vpk.exe");
    assert!(exe.is_file(), "{} not found", exe.display());
    exe
}

/// Runs Valve's vpk.exe, returning its output with colour codes removed.
fn run_valve_vpk(args: &[&std::ffi::OsStr], cwd: &Path) -> (bool, String) {
    let output = std::process::Command::new(valve_vpk_exe())
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    let mut clean = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            clean.push(c);
        }
    }
    (output.status.success(), clean)
}

#[test]
#[ignore]
fn reads_tf2_misc_vpk() {
    let reader = VpkReader::open(tf2_root().join("tf").join("tf2_misc_dir.vpk")).unwrap();
    assert_eq!(reader.version(), 2);
    reader.verify_md5().unwrap();
    let pcfs = reader
        .paths()
        .filter(|p| p.starts_with("particles/") && p.ends_with(".pcf"))
        .count();
    println!("{} files, {pcfs} particle files", reader.len());
    assert!(pcfs > 100);
    let pcf = reader.read("particles/explosion.pcf").unwrap();
    assert!(pcf.starts_with(b"<!-- dmx encoding binary"));
}

/// Valve's `vpk.exe L` must parse our tree and report the same CRC, size,
/// archive and offset for every file. (Its `checkhash` command isn't used:
/// it reports OK even for corrupted files, and its extract command doesn't
/// write any files, even for VPKs Valve's own tool made.)
#[test]
#[ignore]
fn valve_tool_reads_our_vpks() {
    let dir = tempfile::tempdir().unwrap();
    let single = dir.path().join("ours.vpk");
    let split = dir.path().join("oursplit_dir.vpk");
    sample_writer().write_single(&single).unwrap();
    sample_writer().write_split(&split, 100_000).unwrap();

    for vpk in [&single, &split] {
        let ours = VpkReader::open(vpk).unwrap();
        let (ok, out) = run_valve_vpk(&["L".as_ref(), vpk.as_os_str()], dir.path());
        assert!(ok, "{out}");

        // Lines look like: cfg/autoexec.cfg crc=0x.. metadatasz=0 fnumber=32767 ofs=0x0 sz=12
        let mut listed = 0;
        for line in out.lines().filter(|l| l.contains(" crc=0x")) {
            let mut parts = line.split_whitespace();
            let path = parts.next().unwrap();
            let field = |name: &str| {
                line.split_whitespace()
                    .find_map(|p| p.strip_prefix(name))
                    .unwrap_or_else(|| panic!("no {name} in {line:?}"))
                    .to_owned()
            };
            let hex = |s: String| u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap();
            let entry = ours
                .get(path)
                .unwrap_or_else(|| panic!("vpk.exe lists unknown {path}"));
            assert_eq!(hex(field("crc=")), entry.crc, "{path} crc");
            assert_eq!(
                field("sz=").parse::<u64>().unwrap(),
                entry.size(),
                "{path} size"
            );
            assert_eq!(
                field("fnumber=").parse::<u16>().unwrap(),
                entry.archive_index,
                "{path} archive"
            );
            assert_eq!(hex(field("ofs=")), entry.offset, "{path} offset");
            listed += 1;
        }
        assert_eq!(
            listed,
            sample_files().len(),
            "vpk.exe listing:
{out}"
        );
    }
}

#[test]
#[ignore]
fn we_read_valve_tool_vpks() {
    let work = tempfile::tempdir().unwrap();
    for name in ["valvesingle", "valvesplit"] {
        let src = work.path().join(name);
        for (path, data) in sample_files() {
            let disk = src.join(path);
            fs::create_dir_all(disk.parent().unwrap()).unwrap();
            fs::write(disk, data).unwrap();
        }
    }
    let (ok, out) = run_valve_vpk(&["valvesingle".as_ref()], work.path());
    assert!(ok, "{out}");
    let (ok, out) = run_valve_vpk(
        &[
            "-M".as_ref(),
            "-c".as_ref(),
            "1".as_ref(),
            "valvesplit".as_ref(),
        ],
        work.path(),
    );
    assert!(ok, "{out}");

    for vpk in ["valvesingle.vpk", "valvesplit_dir.vpk"] {
        let reader = VpkReader::open(work.path().join(vpk)).unwrap();
        reader.verify_md5().unwrap();
        assert_contents(&reader);
    }
}

/// TF2 keeps its VPKs open without sharing, like this. A build then has to
/// fail up front and leave the old VPK untouched.
#[cfg(windows)]
#[test]
fn split_build_fails_cleanly_when_locked() {
    use std::os::windows::fs::OpenOptionsExt;

    let dir = tempfile::tempdir().unwrap();
    let dir_vpk = dir.path().join("mods_dir.vpk");
    sample_writer().write_split(&dir_vpk, 1_000).unwrap();
    let before: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    let dir_bytes = fs::read(&dir_vpk).unwrap();

    let archive = dir.path().join("mods_001.vpk");
    let _lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&archive)
        .unwrap();

    let mut writer = VpkWriter::new();
    writer.add_bytes("cfg/new.cfg", "new").unwrap();
    let err = format!("{:#}", writer.write_split(&dir_vpk, 1_000).unwrap_err());
    assert!(err.contains("TF2 running"), "{err}");

    let after: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(before, after, "no files added or removed");
    assert_eq!(fs::read(&dir_vpk).unwrap(), dir_bytes);
}
