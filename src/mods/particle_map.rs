//! Which stock collection each particle effect lives in, read from the
//! user's own TF2 install.
//!
//! A mod may ship one PCF that mixes effects TF2 keeps in several
//! collections; this sends each effect back to its stock file, so edits and
//! in-place patches land where TF2 loads them. Read from TF2's own files, so
//! it's right for whatever TF2 version is installed.
//!
//! TF2 loads the collections `particles_manifest.txt` lists in order, and a
//! later definition replaces an earlier one with the same name, so a name
//! in two of them belongs to the later file. Cueki's published map agrees
//! on all but the few in [`CHOSEN`], which follow cueki. Other installed
//! `.pcf` files only load on demand, so
//! they're only a home for names the manifest's files don't have. The
//! `_dx80`, `_dx90_slow` and `_high` variants, which TF2 uses in place of a
//! base file on some settings, are never homes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};

use crate::check::vmt::{Token, tokenize};
use crate::pcf;
use crate::vpk::VpkReader;

const MANIFEST: &str = "particles/particles_manifest.txt";
const VARIANTS: [&str; 3] = ["_dx80", "_dx90_slow", "_high"];

/// Effects TF2 defines (differently) in more than one listed file, where
/// cueki's published map, presumably from testing in game, picks a file
/// other than the last.
const CHOSEN: [(&str, &str); 8] = [
    ("blood_decap", "particles/blood_impact.pcf"),
    ("cinefx_goldrush", "particles/cinefx.pcf"),
    ("cinefx_goldrush_burningbarrel", "particles/cinefx.pcf"),
    ("explosioncore_midair", "particles/explosion.pcf"),
    (
        "halloween_boss_foot_fire_customcolor",
        "particles/item_fx.pcf",
    ),
    ("rockettrail_airstrike_line", "particles/rockettrail.pcf"),
    ("speech_mediccall", "particles/speechbubbles.pcf"),
    ("taunt_gasblast_steam", "particles/harbor_fx.pcf"),
];

#[derive(Debug, Default)]
pub(super) struct EffectMap {
    homes: HashMap<String, String>,
}

impl EffectMap {
    /// The stock collection `effect` lives in (case doesn't matter).
    pub fn home(&self, effect: &str) -> Option<&str> {
        self.homes
            .get(&effect.to_ascii_lowercase())
            .map(String::as_str)
    }

    /// The map for the `tf2_misc` that `archive` opened. Kept in memory
    /// until TF2's particle files change, which the directory's checksums
    /// show without reading any of them.
    pub fn load(archive: &VpkReader) -> Arc<Self> {
        // By TF2 folder and particle files. Normally one entry; a few, so
        // switching TF2 folders (or tests in parallel) doesn't re-read.
        static CACHE: Mutex<BTreeMap<u64, Arc<EffectMap>>> = Mutex::new(BTreeMap::new());
        let (listed, others) = collections(archive);
        let mut hasher = DefaultHasher::new();
        archive.dir_path().hash(&mut hasher);
        for path in listed.iter().chain(&others) {
            if let Some(entry) = archive.get(path) {
                (path, entry.crc, entry.size()).hash(&mut hasher);
            }
        }
        let key = hasher.finish();
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(map) = cache.get(&key) {
            return Arc::clone(map);
        }
        let started = std::time::Instant::now();
        let map = Arc::new(Self::read(archive, &listed, &others));
        log::debug!(
            "read where {} particle effects live from {} files in {:.2?}",
            map.homes.len(),
            listed.len() + others.len(),
            started.elapsed()
        );
        if cache.len() >= 8 {
            cache.clear();
        }
        cache.insert(key, Arc::clone(&map));
        map
    }

    fn read(archive: &VpkReader, listed: &[String], others: &[String]) -> Self {
        let mut homes = HashMap::new();
        let mut defined: HashMap<String, Vec<String>> = HashMap::new();
        let mut names = |path: &String| {
            let names = super::patcher::read_stock(archive, path)
                .and_then(|bytes| pcf::effect_names(&bytes));
            if let Err(e) = &names {
                log::warn!("couldn't read the effects in {path}: {e:#}");
            }
            let names = names.unwrap_or_default();
            for name in &names {
                defined.entry(name.clone()).or_default().push(path.clone());
            }
            names
        };
        for path in listed {
            for name in names(path) {
                homes.insert(name, path.clone());
            }
        }
        for path in others {
            for name in names(path) {
                homes.entry(name).or_insert_with(|| path.clone());
            }
        }
        for (name, path) in CHOSEN {
            if defined
                .get(name)
                .is_some_and(|files| files.iter().any(|f| f == path))
            {
                homes.insert(name.to_owned(), path.to_owned());
            }
        }
        Self { homes }
    }
}

/// The stock collections that can be an effect's home: the ones the
/// manifest lists, in its order, and the other installed ones.
fn collections(archive: &VpkReader) -> (Vec<String>, Vec<String>) {
    let installed: Vec<String> = archive
        .paths()
        .filter(|p| p.starts_with("particles/") && p.ends_with(".pcf"))
        .map(str::to_owned)
        .collect();
    let set: HashSet<&str> = installed.iter().map(String::as_str).collect();
    let mut listed = Vec::new();
    let mut seen = HashSet::new();
    let manifest = super::patcher::read_stock(archive, MANIFEST)
        .map(|bytes| manifest_files(&String::from_utf8_lossy(&bytes)))
        .unwrap_or_default();
    for path in manifest {
        if set.contains(path.as_str()) && seen.insert(path.clone()) {
            listed.push(path);
        }
    }
    let mut others = Vec::new();
    for path in &installed {
        let stem = path.trim_end_matches(".pcf");
        let variant = VARIANTS.iter().any(|v| {
            stem.strip_suffix(v)
                .is_some_and(|base| set.contains(format!("{base}.pcf").as_str()))
        });
        if !variant && seen.insert(path.clone()) {
            others.push(path.clone());
        }
    }
    (listed, others)
}

/// The files a `particles_manifest.txt` lists, lowercased, without the `!`
/// that marks a file to precache.
fn manifest_files(text: &str) -> Vec<String> {
    let tokens = tokenize(text);
    tokens
        .windows(2)
        .filter_map(|pair| match pair {
            [Token::Word(key), Token::Word(value)] if key.eq_ignore_ascii_case("file") => Some(
                value
                    .trim_start_matches('!')
                    .replace('\\', "/")
                    .to_ascii_lowercase(),
            ),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vpk::VpkWriter;

    /// A collection declaring `names`, with nothing else in it.
    fn pcf(names: &[&str]) -> Vec<u8> {
        let mut out = b"<!-- dmx encoding binary 2 format pcf 1 -->\n\0".to_vec();
        let symbols = [
            "DmElement",
            "DmeParticleSystemDefinition",
            "particleSystemDefinitions",
        ];
        out.extend((symbols.len() as u16).to_le_bytes());
        for s in symbols {
            out.extend(s.as_bytes());
            out.push(0);
        }
        out.extend((names.len() as i32 + 1).to_le_bytes());
        for (i, name) in std::iter::once("root")
            .chain(names.iter().copied())
            .enumerate()
        {
            out.extend(u16::from(i > 0).to_le_bytes());
            out.extend(name.as_bytes());
            out.push(0);
            out.extend([i as u8; 16]);
        }
        // The root: one attribute listing every system.
        out.extend(1i32.to_le_bytes());
        out.extend(2u16.to_le_bytes());
        out.push(15);
        out.extend((names.len() as i32).to_le_bytes());
        for i in 1..=names.len() as i32 {
            out.extend(i.to_le_bytes());
        }
        // The systems have no attributes.
        for _ in names {
            out.extend(0i32.to_le_bytes());
        }
        out
    }

    #[test]
    fn homes_follow_tf2s_load_order() {
        let dir = tempfile::tempdir().unwrap();
        let mut stock = VpkWriter::new();
        stock
            .add_bytes(
                MANIFEST,
                "particles_manifest\n{\n\t\"file\"\t\"!particles/b.pcf\"\n\t\"file\" \"particles/a.pcf\"\n}\n",
            )
            .unwrap();
        stock
            .add_bytes("particles/a.pcf", pcf(&["Shared", "only_a"]))
            .unwrap();
        stock
            .add_bytes("particles/b.pcf", pcf(&["shared", "only_b"]))
            .unwrap();
        // Not in the manifest, but installed.
        stock
            .add_bytes("particles/extra.pcf", pcf(&["only_extra", "only_a"]))
            .unwrap();
        // A variant TF2 swaps in for b.pcf on some settings.
        stock
            .add_bytes("particles/b_dx80.pcf", pcf(&["only_dx80"]))
            .unwrap();
        stock
            .write_split(dir.path().join("tf2_misc_dir.vpk"), 1 << 20)
            .unwrap();
        let archive = VpkReader::open(dir.path().join("tf2_misc_dir.vpk")).unwrap();

        let map = EffectMap::load(&archive);
        // a.pcf loads after b.pcf and replaces its definition.
        assert_eq!(map.home("SHARED"), Some("particles/a.pcf"));
        assert_eq!(map.home("only_b"), Some("particles/b.pcf"));
        // A file outside the manifest never takes a name from one in it.
        assert_eq!(map.home("only_a"), Some("particles/a.pcf"));
        assert_eq!(map.home("only_extra"), Some("particles/extra.pcf"));
        assert_eq!(map.home("only_dx80"), None);
        assert_eq!(map.home("nothing"), None);
        // The second load comes from memory.
        assert!(Arc::ptr_eq(&map, &EffectMap::load(&archive)));
    }

    #[test]
    fn cueki_choices_win_where_the_file_has_the_effect() {
        let dir = tempfile::tempdir().unwrap();
        let mut stock = VpkWriter::new();
        stock
            .add_bytes(
                MANIFEST,
                "particles_manifest { \"file\" \"particles/blood_impact.pcf\" \"file\" \"particles/halloween.pcf\" \"file\" \"particles/bigboom.pcf\" }",
            )
            .unwrap();
        stock
            .add_bytes("particles/blood_impact.pcf", pcf(&["blood_decap"]))
            .unwrap();
        stock
            .add_bytes(
                "particles/halloween.pcf",
                pcf(&["blood_decap", "explosioncore_midair"]),
            )
            .unwrap();
        stock
            .add_bytes("particles/bigboom.pcf", pcf(&["explosioncore_midair"]))
            .unwrap();
        stock
            .write_split(dir.path().join("tf2_misc_dir.vpk"), 1 << 20)
            .unwrap();
        let archive = VpkReader::open(dir.path().join("tf2_misc_dir.vpk")).unwrap();
        let map = EffectMap::load(&archive);
        assert_eq!(map.home("blood_decap"), Some("particles/blood_impact.pcf"));
        // explosion.pcf isn't installed here, so load order decides.
        assert_eq!(
            map.home("explosioncore_midair"),
            Some("particles/bigboom.pcf")
        );
    }

    /// Well-known effects in the installed TF2 live where they should.
    #[test]
    #[ignore = "requires installed TF2"]
    fn installed_tf2_has_the_known_homes() {
        let tf = crate::tf2::detect().expect("TF2 install").tf_dir;
        let archive = VpkReader::open(tf.join("tf2_misc_dir.vpk")).unwrap();
        let map = EffectMap::load(&archive);
        let known = [
            ("crit_text", "particles/crit.pcf"),
            ("pipebombtrail_blue", "particles/stickybomb.pcf"),
            ("explosioncore_midair", "particles/explosion.pcf"),
            ("blood_decap", "particles/blood_impact.pcf"),
            ("rockettrail", "particles/rockettrail.pcf"),
        ];
        let mut checked = 0;
        for (effect, file) in known {
            // Tests can't use Fastload's real backups, so a file Apply
            // patched in place can't be read here.
            if archive.read(file).is_err() {
                println!("skipped {effect}: {file} is patched in place");
                continue;
            }
            assert_eq!(map.home(effect), Some(file), "{effect}");
            checked += 1;
        }
        assert!(checked > 0);
        println!("{} effects have a home", map.homes.len());
    }
}
