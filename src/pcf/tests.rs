use super::*;
use crate::mods::gameinfo::write_test_gameinfo;
use crate::mods::{Library, OUTPUT_NAME, prepare_import};
use crate::vpk::{VpkReader, VpkWriter};
use std::collections::HashSet;
use std::{fs, path::Path};

const MANIFEST: &str = "particles/particles_manifest.txt";
const STOCK_MANIFEST: &[u8] = br#"particles_manifest { file "!particles/stock.pcf" }"#;
const PATH: &str = "particles/pack.pcf";

fn node(kind: &str, name: &str, id: u8) -> Node {
    Node {
        kind: kind.into(),
        name: name.into(),
        uuid: [id; 16],
        attrs: BTreeMap::new(),
    }
}

// Both effects reference the same child. Reverse traversal and change GUIDs
// in one pack so numerical indices alone would misidentify untouched effects.
fn fixture(values: [i32; 4], reverse: bool, partial: bool) -> Vec<u8> {
    let mut names = vec!["trail", "burst", "child", "stock"];
    if partial {
        names.pop();
    }
    if reverse {
        names.reverse();
    }
    let child = names.iter().position(|n| *n == "child").unwrap() + 1;
    let mut root = node("DmeElement", "root", 0);
    root.attrs.insert(
        DEFINITIONS.into(),
        (
            15,
            Value::Links((1..=names.len()).map(Link::Local).collect()),
        ),
    );
    let mut nodes = vec![root];
    for (i, name) in names.into_iter().enumerate() {
        let mut n = node(
            SYSTEM,
            name,
            if reverse { 100 + i as u8 } else { i as u8 + 1 },
        );
        let index = ["trail", "burst", "child", "stock"]
            .iter()
            .position(|k| *k == name)
            .unwrap();
        n.attrs.insert(
            "count".into(),
            (2, Value::Bytes(values[index].to_le_bytes().to_vec())),
        );
        if index < 2 {
            n.attrs
                .insert("child".into(), (1, Value::Links(vec![Link::Local(child)])));
        }
        nodes.push(n);
    }
    binary::encode(1, &nodes).unwrap()
}

fn add_pack(lib: &mut Library, parent: &Path, name: &str, bytes: &[u8]) {
    let dir = parent.join(name);
    fs::create_dir_all(dir.join("particles")).unwrap();
    fs::create_dir_all(dir.join("materials")).unwrap();
    fs::write(dir.join(PATH), bytes).unwrap();
    fs::write(dir.join("materials/shared.vmt"), name).unwrap();
    lib.add(prepare_import(lib.root(), &dir).unwrap()).unwrap();
}

fn check_output(lib: &Library, tf: &Path, values: [i32; 4], removed: bool) {
    lib.build_plan().run(tf).unwrap();
    let vpk = VpkReader::open(tf.join("custom").join(OUTPUT_NAME)).unwrap();
    let bytes = vpk.read(PATH).unwrap();
    let actual = Collection::read(&bytes).unwrap();
    let expected = Collection::read(&fixture(values, false, removed)).unwrap();
    assert_eq!(actual.effects.len(), expected.effects.len());
    for (name, effect) in expected.effects {
        assert!(effect.same(&actual.effects[&name]), "{name}");
    }
    let (_, nodes) = binary::decode(&bytes).unwrap();
    let child = nodes.iter().position(|n| n.name == "child").unwrap();
    for n in nodes
        .iter()
        .filter(|n| n.name == "trail" || n.name == "burst")
    {
        assert_eq!(n.attrs["child"].1, Value::Links(vec![Link::Local(child)]));
    }
}

#[test]
fn apply_merges_selected_edits_against_stock_and_preserves_shared_children() {
    let dir = tempfile::tempdir().unwrap();
    let tf = dir.path().join("tf");
    fs::create_dir(&tf).unwrap();
    write_test_gameinfo(&tf);
    let mut stock = VpkWriter::new();
    stock.add_bytes(MANIFEST, STOCK_MANIFEST).unwrap();
    stock
        .add_bytes(PATH, fixture([1, 2, 3, 4], false, false))
        .unwrap();
    stock
        .write_split(tf.join("tf2_misc_dir.vpk"), 1024)
        .unwrap();
    let root = dir.path().join("library");
    let mut lib = Library::open(&root).unwrap();
    add_pack(
        &mut lib,
        dir.path(),
        "Low",
        &fixture([10, 2, 30, 4], false, false),
    );
    add_pack(
        &mut lib,
        dir.path(),
        "High",
        &fixture([1, 20, 31, 4], true, true),
    );
    let plan = lib.build_plan();
    let view = plan.particle_preview(&tf).unwrap();
    let opts = &view.packs["high"][PATH];
    assert_eq!(
        opts.iter()
            .map(|o| (o.name.as_str(), o.removal))
            .collect::<Vec<_>>(),
        [("burst", false), ("child", false), ("stock", true)]
    );
    assert_eq!(
        view.files["low"],
        [("materials/shared.vmt".into(), "high".into())]
    );
    check_output(&lib, &tf, [10, 20, 31, 4], false);
    lib.mark_built(&plan, true).unwrap();
    lib.select_particle("high", PATH, "child", false, false)
        .unwrap();
    assert!(lib.needs_build());
    lib.select_particle("high", PATH, "stock", true, true)
        .unwrap();
    let mut lib = Library::open(&root).unwrap();
    check_output(&lib, &tf, [10, 20, 30, 4], true);
    lib.select_particle("high", PATH, "child", false, true)
        .unwrap();
    lib.move_to("low", 0).unwrap();
    check_output(&lib, &tf, [10, 20, 30, 4], true);
    lib.select_particle("low", PATH, "trail", false, false)
        .unwrap();
    check_output(&lib, &tf, [1, 20, 30, 4], true);

    let output = tf.join("custom").join(OUTPUT_NAME);
    let before = VpkReader::open(&output).unwrap().read(PATH).unwrap();
    fs::write(lib.mod_dir("high").join(PATH), b"unsupported").unwrap();
    let error = lib.build_plan().run(&tf).unwrap_err();
    let message = format!("{error:#}");
    assert!(message.contains(PATH) && message.contains("High"));
    assert_eq!(VpkReader::open(output).unwrap().read(PATH).unwrap(), before);
}

#[test]
fn missing_selected_child_is_an_actionable_error() {
    let doc = Collection::read(&fixture([1, 2, 3, 4], false, false)).unwrap();
    let choices = doc
        .effects
        .iter()
        .filter(|(n, _)| n.as_str() != "child")
        .map(|(n, e)| (n.clone(), e))
        .collect();
    assert!(
        doc.write(&choices)
            .unwrap_err()
            .to_string()
            .contains("child")
    );
}

#[test]
fn apply_registers_particles_without_map_setup_and_upgrades_old_installs() {
    let temp = tempfile::tempdir().unwrap();
    let tf = temp.path().join("tf");
    fs::create_dir(&tf).unwrap();
    write_test_gameinfo(&tf);
    let mut stock = VpkWriter::new();
    stock.add_bytes(MANIFEST, STOCK_MANIFEST).unwrap();
    stock
        .add_bytes(PATH, fixture([1, 2, 3, 4], false, false))
        .unwrap();
    stock
        .write_split(tf.join("tf2_misc_dir.vpk"), 1024)
        .unwrap();
    // Shared game assets can come from a different stock VPK.
    let mut other = VpkWriter::new();
    other
        .add_bytes("materials/particle/common.vmt", b"stock")
        .unwrap();
    other.write_split(tf.join("other_dir.vpk"), 1024).unwrap();

    let (_, mut nodes) = binary::decode(&fixture([7, 2, 3, 4], false, false)).unwrap();
    nodes[1].attrs.insert(
        "material".into(),
        (5, Value::Bytes(b"particle/common\0".to_vec())),
    );
    nodes[3].attrs.insert(
        "material".into(),
        (5, Value::Bytes(b"particle/missing\0".to_vec())),
    );
    let mut lib = Library::open(temp.path().join("library")).unwrap();
    add_pack(
        &mut lib,
        temp.path(),
        "Pack",
        &binary::encode(1, &nodes).unwrap(),
    );
    // Simulate an installation from the old map-specific build.
    let settings = lib.root().join("library.json");
    let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    old["preload_maps"] = serde_json::json!(["cp_badlands"]);
    old["last_build"] = "pack@1|maps:cp_badlands".into();
    fs::write(&settings, serde_json::to_vec(&old).unwrap()).unwrap();
    let mut lib = Library::open(lib.root()).unwrap();
    assert!(lib.needs_build());
    let output = tf.join("custom").join(OUTPUT_NAME);
    fs::create_dir(tf.join("custom")).unwrap();
    let old_path = "maps/cp_badlands_particles.txt";
    let mut legacy = VpkWriter::new();
    legacy.add_bytes(old_path, b"old").unwrap();
    legacy.write_split(&output, 1024).unwrap();

    let plan = lib.build_plan();
    let report = plan.run(&tf).unwrap();
    lib.mark_built(&plan, true).unwrap();
    assert_eq!(
        report.missing_materials,
        ["child: materials/particle/missing.vmt"]
    );
    let reader = VpkReader::open(&output).unwrap();
    assert!(!reader.contains(old_path));
    let before = reader.read(MANIFEST).unwrap();
    let text = std::str::from_utf8(&before).unwrap();
    let doc = keyvalues_parser::parse(text).unwrap();
    let files = &doc.value.get_obj().unwrap()["file"];
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].get_str(), Some("!particles/stock.pcf"));
    assert_eq!(files[1].get_str(), Some(PATH));
    drop(reader);

    let supplied = lib.mod_dir("pack").join(MANIFEST);
    fs::write(&supplied, b"bad manifest").unwrap();
    assert!(lib.build_plan().run(&tf).is_err());
    assert_eq!(
        VpkReader::open(&output).unwrap().read(MANIFEST).unwrap(),
        before
    );
    let complete = br#"particles_manifest { file "!PARTICLES/pack.pcf" }"#;
    fs::write(&supplied, complete).unwrap();
    lib.build_plan().run(&tf).unwrap();
    assert_eq!(
        VpkReader::open(&output).unwrap().read(MANIFEST).unwrap(),
        complete
    );
    fs::remove_file(supplied).unwrap();
    // An independently installed mod's manifest also precedes stock.
    let other_mod = tf.join("custom/z_other.vpk");
    let mut external = VpkWriter::new();
    external
        .add_bytes(
            MANIFEST,
            br#"particles_manifest { file "particles/external.pcf" }"#,
        )
        .unwrap();
    external.write_single(&other_mod).unwrap();
    lib.build_plan().run(&tf).unwrap();
    let shared = VpkReader::open(&output).unwrap().read(MANIFEST).unwrap();
    let text = std::str::from_utf8(&shared).unwrap();
    assert!(text.contains("particles/external.pcf") && text.contains(PATH));
    fs::rename(other_mod, tf.join("custom/000_first.vpk")).unwrap();
    assert!(
        lib.build_plan()
            .run(&tf)
            .unwrap_err()
            .to_string()
            .contains("000_first.vpk")
    );
    assert_eq!(
        VpkReader::open(&output).unwrap().read(MANIFEST).unwrap(),
        shared
    );

    for name in ["trail", "child"] {
        lib.select_particle("pack", PATH, name, false, false)
            .unwrap();
    }
    let report = lib.build_plan().run(&tf).unwrap();
    assert!(!VpkReader::open(&output).unwrap().contains(MANIFEST));
    assert!(report.missing_materials.is_empty());
    let reader = VpkReader::open(output).unwrap();
    assert!(!reader.contains(PATH));
    assert!(reader.contains("materials/shared.vmt"));
}

#[test]
#[ignore = "requires installed TF2 stock VPKs"]
fn installed_collections_survive_round_trip() {
    let tf = crate::tf2::detect().expect("TF2 install").tf_dir;
    let archive = VpkReader::open(tf.join("tf2_misc_dir.vpk")).unwrap();
    let (mut count, mut modified, mut before, mut after) = (0, Vec::new(), 0, 0);
    for path in archive
        .paths()
        .filter(|p| p.starts_with("particles/") && p.ends_with(".pcf"))
    {
        // Patched in place (by Fastload or another tool): not stock to test.
        let Ok(bytes) = archive.read(path) else {
            modified.push(path);
            continue;
        };
        let doc = Collection::read(&bytes).unwrap_or_else(|e| panic!("{path}: {e:#}"));
        let winners = doc.effects.iter().map(|(n, e)| (n.clone(), e)).collect();
        let written = doc.write(&winners).unwrap();
        before += bytes.len();
        after += written.len();
        let result = Collection::read(&written).unwrap();
        assert_eq!(doc.order, result.order, "{path}");
        // Compaction renames and shares elements, so compare what each
        // effect means rather than its exact elements.
        let (before, after) = (effect_meanings(&doc), effect_meanings(&result));
        for name in doc.effects.keys() {
            assert_eq!(before[name], after[name], "{path}: {name}");
        }
        count += 1;
    }
    assert!(count > 0);
    println!(
        "Verified {count} installed particle collections, {before} bytes written as {after}"
    );
    if !modified.is_empty() {
        println!("Skipped files that no longer match TF2's checksums: {modified:?}");
    }
}

#[test]
fn new_collection_can_be_deselected_without_dropping_its_materials() {
    let dir = tempfile::tempdir().unwrap();
    let tf = dir.path().join("tf");
    fs::create_dir(&tf).unwrap();
    write_test_gameinfo(&tf);
    let mut stock = VpkWriter::new();
    stock.add_bytes(MANIFEST, STOCK_MANIFEST).unwrap();
    stock
        .write_split(tf.join("tf2_misc_dir.vpk"), 1024)
        .unwrap();
    let mut lib = Library::open(dir.path().join("library")).unwrap();
    add_pack(
        &mut lib,
        dir.path(),
        "Pack",
        &fixture([1, 2, 3, 4], false, false),
    );
    check_output(&lib, &tf, [1, 2, 3, 4], false);
    for name in ["trail", "burst", "child", "stock"] {
        lib.select_particle("pack", PATH, name, false, false)
            .unwrap();
    }
    lib.build_plan().run(&tf).unwrap();
    let out = VpkReader::open(tf.join("custom").join(OUTPUT_NAME)).unwrap();
    assert!(!out.contains(PATH));
    assert_eq!(out.read("materials/shared.vmt").unwrap(), b"Pack");
}

/// TF2's crit.pcf in a fake install: crit_text, as no test mod ships it.
fn stock_crit() -> Vec<u8> {
    let mut root = node("DmeElement", "root", 0);
    root.attrs.insert(
        DEFINITIONS.into(),
        (15, Value::Links(vec![Link::Local(1)])),
    );
    let mut crit = node(SYSTEM, "crit_text", 1);
    crit.attrs.insert(
        "max_particles".into(),
        (2, Value::Bytes(3i32.to_le_bytes().to_vec())),
    );
    binary::encode(1, &[root, crit]).unwrap()
}

#[test]
fn mixed_collection_keeps_only_selected_unmapped_effects_in_the_original_path() {
    let dir = tempfile::tempdir().unwrap();
    let tf = dir.path().join("tf");
    fs::create_dir(&tf).unwrap();
    write_test_gameinfo(&tf);
    let mut stock = VpkWriter::new();
    stock.add_bytes(MANIFEST, STOCK_MANIFEST).unwrap();
    stock.add_bytes("particles/crit.pcf", stock_crit()).unwrap();
    stock.write_split(tf.join("tf2_misc_dir.vpk"), 1024).unwrap();

    let mut root = node("DmeElement", "root", 0);
    root.attrs.insert(
        DEFINITIONS.into(),
        (15, Value::Links(vec![Link::Local(1), Link::Local(2), Link::Local(3)])),
    );
    let pack = binary::encode(
        1,
        &[
            root,
            node(SYSTEM, "crit_text", 1),
            node(SYSTEM, "fastload_test_enabled", 2),
            node(SYSTEM, "fastload_test_disabled", 3),
        ],
    )
    .unwrap();
    let mut lib = Library::open(dir.path().join("library")).unwrap();
    add_pack(&mut lib, dir.path(), "Pack", &pack);
    lib.select_particle("pack", PATH, "fastload_test_disabled", false, false)
        .unwrap();

    lib.build_plan().run(&tf).unwrap();
    let output = VpkReader::open(tf.join("custom").join(OUTPUT_NAME)).unwrap();
    let fallback = Collection::read(&output.read(PATH).unwrap()).unwrap();
    assert_eq!(fallback.order, ["fastload_test_enabled"]);
    let routed = Collection::read(&output.read("particles/crit.pcf").unwrap()).unwrap();
    assert_eq!(routed.order, ["crit_text"]);
}

#[test]
fn routed_effects_follow_mod_priority_not_file_names() {
    let dir = tempfile::tempdir().unwrap();
    let tf = dir.path().join("tf");
    fs::create_dir(&tf).unwrap();
    write_test_gameinfo(&tf);
    let mut stock = VpkWriter::new();
    stock.add_bytes(MANIFEST, STOCK_MANIFEST).unwrap();
    stock.add_bytes("particles/crit.pcf", stock_crit()).unwrap();
    stock.write_split(tf.join("tf2_misc_dir.vpk"), 1024).unwrap();

    // Both mods change crit_text, each in a file of its own name. Path order
    // puts the high-priority mod's file first.
    let pack = |max: i32| {
        let mut root = node("DmeElement", "root", 0);
        root.attrs.insert(
            DEFINITIONS.into(),
            (15, Value::Links(vec![Link::Local(1)])),
        );
        let mut effect = node(SYSTEM, "crit_text", 1);
        effect.attrs.insert(
            "max_particles".into(),
            (2, Value::Bytes(max.to_le_bytes().to_vec())),
        );
        binary::encode(1, &[root, effect]).unwrap()
    };
    let mut lib = Library::open(dir.path().join("library")).unwrap();
    for (name, file, max) in [("Low", "zz_low.pcf", 7), ("High", "aa_high.pcf", 9)] {
        let mod_dir = dir.path().join(name);
        fs::create_dir_all(mod_dir.join("particles")).unwrap();
        fs::write(mod_dir.join("particles").join(file), pack(max)).unwrap();
        // Added last, so it lands on top of the list.
        lib.add(prepare_import(lib.root(), &mod_dir).unwrap()).unwrap();
    }

    lib.build_plan().run(&tf).unwrap();
    let output = VpkReader::open(tf.join("custom").join(OUTPUT_NAME)).unwrap();
    let (_, nodes) = binary::decode(&output.read("particles/crit.pcf").unwrap()).unwrap();
    let crit = nodes.iter().find(|n| n.name == "crit_text").unwrap();
    assert_eq!(
        crit.attrs["max_particles"].1,
        Value::Bytes(9i32.to_le_bytes().to_vec())
    );
}

#[cfg(windows)]
#[test]
#[ignore = "requires installed TF2 and its dmxconvert.exe"]
fn valve_reads_merged_real_explosion_effects() {
    let tf = crate::tf2::detect().expect("TF2 install").tf_dir;
    let archive = VpkReader::open(tf.join("tf2_misc_dir.vpk")).unwrap();
    let stock = archive.read("particles/explosion.pcf").unwrap();
    let doc = Collection::read(&stock).unwrap();
    let names: Vec<_> = doc
        .order
        .iter()
        .filter(|n| doc.effects[*n].nodes[0].attrs.contains_key("radius"))
        .take(2)
        .collect();
    assert_eq!(names.len(), 2);
    let temp = tempfile::tempdir().unwrap();
    let fake = temp.path().join("tf");
    fs::create_dir(&fake).unwrap();
    write_test_gameinfo(&fake);
    let mut writer = VpkWriter::new();
    writer
        .add_bytes(MANIFEST, archive.read(MANIFEST).unwrap())
        .unwrap();
    // The packs ship under their own name; their edits route back here.
    let home = "particles/explosion.pcf";
    writer.add_bytes(home, stock.clone()).unwrap();
    writer
        .write_split(fake.join("tf2_misc_dir.vpk"), 1024 * 1024)
        .unwrap();
    let mut lib = Library::open(temp.path().join("library")).unwrap();
    for (i, name) in names.iter().enumerate() {
        let mut copy = Collection::read(&stock).unwrap();
        let value = Value::Bytes((41.5_f32 + i as f32).to_le_bytes().to_vec());
        copy.effects.get_mut(*name).unwrap().nodes[0]
            .attrs
            .insert("radius".into(), (3, value));
        let edited = copy
            .write(&copy.effects.iter().map(|(n, e)| (n.clone(), e)).collect())
            .unwrap();
        add_pack(&mut lib, temp.path(), &format!("Pack{i}"), &edited);
    }
    lib.build_plan().run(&fake).unwrap();
    let output = VpkReader::open(fake.join("custom").join(OUTPUT_NAME))
        .unwrap()
        .read(home)
        .unwrap();
    assert!(output.len() < stock.len(), "{} vs {}", output.len(), stock.len());
    let input = temp.path().join("merged.pcf");
    fs::write(&input, &output).unwrap();
    let result = Collection::read(&output).unwrap();
    assert_eq!(result.effects.len(), doc.effects.len());
    // Compaction renames and shares elements, so compare what each effect
    // means rather than its exact elements.
    let (before, after) = (effect_meanings(&doc), effect_meanings(&result));
    for (name, effect) in &result.effects {
        if let Some(i) = names.iter().position(|&n| n == name) {
            assert_eq!(
                effect.nodes[0].attrs["radius"].1,
                Value::Bytes((41.5_f32 + i as f32).to_le_bytes().to_vec())
            );
        } else {
            assert_eq!(after[name], before[name], "{name}");
        }
    }
    let tool = tf.parent().unwrap().join("bin/x64/dmxconvert.exe");
    let kv = temp.path().join("merged.kv2");
    let run = std::process::Command::new(tool)
        .current_dir(temp.path())
        .arg("-game")
        .arg(&tf)
        .arg("-i")
        .arg(&input)
        .arg("-o")
        .arg(&kv)
        .args(["-oe", "keyvalues2"])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let text = fs::read_to_string(&kv).unwrap();
    for name in names {
        assert!(text.contains(&doc.effects[name].nodes[0].name));
    }
    println!(
        "Valve decoded a merged explosion PCF with {} named effects",
        result.effects.len()
    );
}

/// Prints what compaction saves on a real mod, against this machine's stock
/// TF2 particles. Only reads the real install: Apply runs on a temporary
/// copy of the stock collections the mod touches.
///
/// `FASTLOAD_REPORT_MOD=<mod folder> cargo test pcf_size_report -- --ignored --nocapture`
#[cfg(windows)]
#[test]
#[ignore = "requires installed TF2 and a mod folder in FASTLOAD_REPORT_MOD"]
fn pcf_size_report() {
    let Some(source) = std::env::var_os("FASTLOAD_REPORT_MOD") else {
        println!("FASTLOAD_REPORT_MOD isn't set; nothing to report");
        return;
    };
    let source = Path::new(&source);
    let tf = crate::tf2::detect().expect("TF2 install").tf_dir;
    let archive = VpkReader::open(tf.join("tf2_misc_dir.vpk")).unwrap();

    // A copy of the mod, and of every stock particle file, so effects route
    // exactly as they would in the real TF2.
    let temp = tempfile::tempdir().unwrap();
    let mod_dir = temp.path().join("mod");
    let mut inputs = Vec::new();
    for entry in walkdir(source) {
        let rel = entry.strip_prefix(source).unwrap();
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let copy = mod_dir.join(rel);
        fs::create_dir_all(copy.parent().unwrap()).unwrap();
        fs::copy(&entry, &copy).unwrap();
        if rel_str.ends_with(".pcf") {
            inputs.push((rel_str, fs::metadata(&entry).unwrap().len()));
        }
    }
    let fake = temp.path().join("tf");
    fs::create_dir(&fake).unwrap();
    write_test_gameinfo(&fake);
    let mut writer = VpkWriter::new();
    let mut stock_sizes = BTreeMap::new();
    for path in archive.paths().filter(|p| p.starts_with("particles/")) {
        let bytes = installed_stock(&archive, path);
        stock_sizes.insert(path.to_owned(), bytes.len());
        writer.add_bytes(path, bytes).unwrap();
    }
    writer
        .write_split(fake.join("tf2_misc_dir.vpk"), 64 << 20)
        .unwrap();
    let mut lib = Library::open(temp.path().join("library")).unwrap();
    lib.add(prepare_import(lib.root(), &mod_dir).unwrap())
        .unwrap();

    let run = |level| {
        at_level(level, || lib.build_plan().run(&fake).unwrap());
        let vpk = VpkReader::open(fake.join("custom").join(OUTPUT_NAME)).unwrap();
        vpk.paths()
            .filter(|p| p.starts_with("particles/") && p.ends_with(".pcf"))
            .map(|path| (path.to_owned(), vpk.read(path).unwrap()))
            .collect::<BTreeMap<_, _>>()
    };
    let off = run(compact::Level::Off);
    let strip = run(compact::Level::Strip);
    let full = run(compact::Level::Full);

    for (path, size) in &inputs {
        println!("mod file {path}: {size} bytes");
    }
    let dmxconvert = tf.parent().unwrap().join("bin/x64/dmxconvert.exe");
    for (path, raw) in &off {
        let (stripped, compact) = (&strip[path], &full[path]);
        let (_, raw_nodes) = binary::decode(raw).unwrap();
        let (_, nodes) = binary::decode(compact).unwrap();
        assert_eq!(meanings(compact), meanings(raw), "{path}");
        let effects = Collection::read(compact).unwrap().order.len();
        let percent = |n: usize| 100.0 * (raw.len() - n) as f64 / raw.len() as f64;
        println!("output {path} ({effects} effects):");
        if let Some(stock) = stock_sizes.get(path) {
            println!("  stock TF2 file      {stock:>8} bytes");
        }
        println!(
            "  no compaction       {:>8} bytes, {} elements",
            raw.len(),
            raw_nodes.len()
        );
        println!(
            "  names + defaults    {:>8} bytes (-{:.1}%)",
            stripped.len(),
            percent(stripped.len())
        );
        println!(
            "  + shared duplicates {:>8} bytes (-{:.1}%), {} elements",
            compact.len(),
            percent(compact.len()),
            nodes.len()
        );
        if let Some(stock) = stock_sizes.get(path) {
            let fits = |n: usize| if n <= *stock { "fits" } else { "too large" };
            println!(
                "  in-place patch: {} before, {} after",
                fits(raw.len()),
                fits(compact.len())
            );
        }
        if dmxconvert.is_file() {
            let input = temp.path().join("check.pcf");
            let output = temp.path().join("check.kv2");
            fs::write(&input, compact).unwrap();
            let result = std::process::Command::new(&dmxconvert)
                .current_dir(temp.path())
                .arg("-game")
                .arg(&tf)
                .arg("-i")
                .arg(&input)
                .arg("-o")
                .arg(&output)
                .args(["-oe", "keyvalues2"])
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "dmxconvert couldn't read {path}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            println!("  Valve's dmxconvert reads it");
        }
    }
}

/// TF2's original bytes of `path`: from the VPK, or from Fastload's backup
/// when Apply patched it in place (checked against TF2's checksum).
fn installed_stock(archive: &VpkReader, path: &str) -> Vec<u8> {
    if let Ok(bytes) = archive.read(path) {
        return bytes;
    }
    let entry = archive.get(path).unwrap();
    let data = std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap()).join("Fastload");
    let backups = [
        data.join("tf2-backup").join(path),
        data.join("particle-backup").join(path.replacen('/', "_", 1)),
    ];
    backups
        .iter()
        .filter_map(|b| fs::read(b).ok())
        .find(|b| crc32fast::hash(b) == entry.crc)
        .unwrap_or_else(|| panic!("{path} is changed and has no matching backup"))
}

fn walkdir(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(walkdir(&path));
        } else {
            out.push(path);
        }
    }
    out
}

#[test]
fn private_indicator_stays_shared_by_both_selected_trails() {
    let (_, mut nodes) = binary::decode(&fixture([1, 2, 3, 4], false, false)).unwrap();
    let child = 3;
    nodes[child].name = "white_sticky_indicator".into();
    let (_, Value::Links(roots)) = nodes[0].attrs.get_mut(DEFINITIONS).unwrap() else {
        panic!()
    };
    roots.retain(|r| r != &Link::Local(child));
    let source = Collection::read(&binary::encode(1, &nodes).unwrap()).unwrap();
    assert!(!source.effects.contains_key("white_sticky_indicator"));

    // Start with a different pack and take the two trail parents from this one.
    let base = Collection::read(&fixture([9, 9, 9, 9], true, false)).unwrap();
    let mut picks: BTreeMap<_, _> = base.effects.iter().map(|(n, e)| (n.clone(), e)).collect();
    for name in ["trail", "burst"] {
        picks.insert(name.into(), &source.effects[name]);
    }
    let out = base.write(&picks).unwrap();
    let (_, merged) = binary::decode(&out).unwrap();
    let indicators: Vec<_> = merged
        .iter()
        .enumerate()
        .filter(|(_, n)| n.name == "white_sticky_indicator")
        .collect();
    assert_eq!(indicators.len(), 1);
    let private = Link::Local(indicators[0].0);
    let (_, Value::Links(roots)) = &merged[0].attrs[DEFINITIONS] else {
        panic!()
    };
    assert!(!roots.contains(&private));
    for name in ["trail", "burst"] {
        let parent = merged.iter().find(|n| n.name == name).unwrap();
        assert_eq!(parent.attrs["child"].1, Value::Links(vec![private.clone()]));
    }
    let reread = Collection::read(&out).unwrap();
    assert!(reread.effects["trail"].same(&source.effects["trail"]));
}

// ---- Compaction ----

fn bytes_attr(tag: u8, bytes: &[u8]) -> (u8, Value) {
    (tag, Value::Bytes(bytes.to_vec()))
}

fn string_attr(s: &str) -> (u8, Value) {
    let mut bytes = s.as_bytes().to_vec();
    bytes.push(0);
    (5, Value::Bytes(bytes))
}

fn float_attr(f: f32) -> (u8, Value) {
    bytes_attr(3, &f.to_le_bytes())
}

fn links_attr(links: &[usize]) -> (u8, Value) {
    (
        15,
        Value::Links(links.iter().copied().map(Link::Local).collect()),
    )
}

fn link_attr(target: usize) -> (u8, Value) {
    (1, Value::Links(vec![Link::Local(target)]))
}

/// A small PCF built the way Valve's tools write one: every system has its
/// own copy of each operator, child link and default value.
struct Builder {
    nodes: Vec<Node>,
    declared: Vec<usize>,
}

impl Builder {
    fn new() -> Self {
        Self {
            nodes: vec![node("DmeElement", "root", 0)],
            declared: Vec::new(),
        }
    }

    fn add(&mut self, kind: &str, name: &str, attrs: Vec<(&str, (u8, Value))>) -> usize {
        let index = self.nodes.len();
        let mut n = node(kind, name, 0);
        n.uuid[0] = index as u8;
        n.uuid[1] = 0x5A;
        n.attrs = attrs.into_iter().map(|(k, v)| (k.into(), v)).collect();
        self.nodes.push(n);
        index
    }

    fn operator(&mut self, name: &str, function: &str, extra: Vec<(&str, (u8, Value))>) -> usize {
        let mut attrs = vec![
            ("functionName", string_attr(function)),
            ("operator start fadein", float_attr(0.0)),
            ("Visibility Proxy Radius", float_attr(1.0)),
        ];
        attrs.extend(extra);
        self.add("DmeParticleOperator", name, attrs)
    }

    /// A private system: reached only as a child, not listed in the root.
    fn private_system(&mut self, name: &str) -> usize {
        let render = self.operator("render_sprites", "render_animated_sprites", vec![]);
        self.add(
            SYSTEM,
            name,
            vec![
                ("material", string_attr("effects/softglow")),
                ("max_particles", bytes_attr(2, &1000i32.to_le_bytes())),
                ("renderers", links_attr(&[render])),
            ],
        )
    }

    /// A trail with three operators, a renderer and an optional child link.
    /// Only the colour and radius differ between teams.
    fn trail(&mut self, name: &str, radius: f32, color: [u8; 4], child: Option<usize>) -> usize {
        let lifetime = self.operator(
            "Lifetime Random",
            "Lifetime Random",
            vec![
                ("lifetime_min", float_attr(0.5)),
                ("lifetime_max", float_attr(0.8)),
            ],
        );
        let fade = self.operator(
            "Alpha Fade Out",
            "Alpha Fade Out Random",
            vec![("fade out time min", float_attr(0.25))],
        );
        let tint = self.operator(
            "Color Random",
            "Color Random",
            vec![("color1", bytes_attr(8, &color))],
        );
        let render = self.operator("render_sprites", "render_animated_sprites", vec![]);
        let mut attrs = vec![
            ("material", string_attr("effects/sticky_trail")),
            ("radius", float_attr(radius)),
            ("max_particles", bytes_attr(2, &1000i32.to_le_bytes())),
            ("Sort particles", bytes_attr(4, &[1])),
            ("view model effect", bytes_attr(4, &[0])),
            ("operators", links_attr(&[lifetime, fade, tint])),
            ("renderers", links_attr(&[render])),
        ];
        if let Some(child) = child {
            let link = self.add(
                "DmeParticleChild",
                "sticky_glow",
                vec![("child", link_attr(child)), ("delay", float_attr(0.0))],
            );
            attrs.push(("children", links_attr(&[link])));
        }
        let system = self.add(SYSTEM, name, attrs);
        self.declared.push(system);
        system
    }

    fn bytes(mut self) -> Vec<u8> {
        self.nodes[0]
            .attrs
            .insert(DEFINITIONS.into(), links_attr(&self.declared));
        binary::encode(1, &self.nodes).unwrap()
    }
}

/// Runs `f` with compaction at `level`, then puts it back to `Full`.
fn at_level<T>(level: compact::Level, f: impl FnOnce() -> T) -> T {
    compact::LEVEL.set(level);
    let result = f();
    compact::LEVEL.set(compact::Level::Full);
    result
}

/// What the engine builds from element `i`, unfolded into a tree: kind,
/// system names, every attribute that isn't an engine default, and links
/// followed to what they point at. Element names the engine never reads,
/// GUIDs, and whether two references share one element are left out.
///
/// Links to declared effects (`Link::Effect` in a fragment) show as their
/// name, since each declared effect is compared on its own. Private child
/// systems are unfolded like any other element.
fn meaning(nodes: &[Node], i: usize, depth: usize) -> String {
    assert!(depth < 32, "reference cycle");
    let n = &nodes[i];
    let mut out = format!("({}", n.kind);
    if n.kind == SYSTEM {
        out += &format!(" '{}'", n.name);
    }
    for (key, (tag, value)) in &n.attrs {
        if compact::is_default_attr(&n.kind, key, *tag, value) {
            continue;
        }
        match value {
            Value::Bytes(bytes) => out += &format!(" {key}:{tag}={bytes:?}"),
            Value::Links(links) => {
                out += &format!(" {key}:{tag}=[");
                for link in links {
                    out += &match link {
                        Link::Null => "null".to_owned(),
                        Link::Effect(name) => format!("@{name}"),
                        Link::Local(j) => meaning(nodes, *j, depth + 1),
                    };
                }
                out += "]";
            }
        }
    }
    out + ")"
}

/// `meaning` of every declared effect in a collection, by effect name.
fn effect_meanings(doc: &Collection) -> BTreeMap<String, String> {
    doc.effects
        .iter()
        .map(|(name, effect)| (name.clone(), meaning(&effect.nodes, 0, 0)))
        .collect()
}

/// `effect_meanings` of a PCF file.
fn meanings(bytes: &[u8]) -> BTreeMap<String, String> {
    effect_meanings(&Collection::read(bytes).unwrap())
}

fn count(nodes: &[Node], kind: &str) -> usize {
    nodes.iter().filter(|n| n.kind == kind).count()
}

fn sticky_pack(radius: f32) -> Vec<u8> {
    let mut b = Builder::new();
    let glow = b.private_system("sticky_glow");
    b.trail("stickybombtrail_red", radius, [255, 64, 64, 255], Some(glow));
    b.trail("stickybombtrail_blue", radius, [64, 64, 255, 255], Some(glow));
    b.bytes()
}

#[test]
fn compaction_shrinks_and_keeps_every_effect_and_reference() {
    let source = Collection::read(&sticky_pack(4.0)).unwrap();
    let all: BTreeMap<_, _> = source.effects.iter().map(|(n, e)| (n.clone(), e)).collect();
    let raw = at_level(compact::Level::Off, || source.write(&all).unwrap());
    let stripped = at_level(compact::Level::Strip, || source.write(&all).unwrap());
    let full = source.write(&all).unwrap();
    assert!(stripped.len() < raw.len(), "{} vs {}", stripped.len(), raw.len());
    assert!(full.len() < stripped.len(), "{} vs {}", full.len(), stripped.len());

    // It decodes, with the same effects in the same order, and every effect
    // means the same as before.
    let reread = Collection::read(&full).unwrap();
    assert_eq!(reread.order, source.order);
    assert_eq!(meanings(&full), meanings(&raw));

    // Per team only the colour operator differs, so the lifetime, fade and
    // renderer operators and the child link are written once. The glow's
    // renderer matches the trails' renderer too: 9 operators become 5.
    let (_, before) = binary::decode(&raw).unwrap();
    let (_, nodes) = binary::decode(&full).unwrap();
    assert_eq!(count(&before, "DmeParticleOperator"), 9);
    assert_eq!(count(&nodes, "DmeParticleOperator"), 5);
    assert_eq!(count(&before, "DmeParticleChild"), 2);
    assert_eq!(count(&nodes, "DmeParticleChild"), 1);
    // Systems are never merged, and both trails still reach the one glow.
    assert_eq!(count(&nodes, SYSTEM), 3);
    let glow = nodes.iter().position(|n| n.name == "sticky_glow").unwrap();
    for trail in ["stickybombtrail_red", "stickybombtrail_blue"] {
        let system = nodes.iter().find(|n| n.name == trail).unwrap();
        let (_, Value::Links(children)) = &system.attrs["children"] else {
            panic!("{trail} lost its children")
        };
        let Link::Local(link) = children[0] else {
            panic!("{trail} has an unresolved child")
        };
        assert_eq!(nodes[link].attrs["child"], link_attr(glow));
    }
    // Defaults are gone, set values stay.
    let red = nodes
        .iter()
        .find(|n| n.name == "stickybombtrail_red")
        .unwrap();
    for key in ["max_particles", "Sort particles", "view model effect"] {
        assert!(!red.attrs.contains_key(key), "{key}");
    }
    assert_eq!(red.attrs["radius"], float_attr(4.0));
    assert_eq!(red.attrs["material"], string_attr("effects/sticky_trail"));
    // GUIDs are still unique.
    let ids: HashSet<_> = nodes.iter().map(|n| n.uuid).collect();
    assert_eq!(ids.len(), nodes.len());
}

#[test]
fn compaction_keeps_distinct_elements_distinct() {
    let mut b = Builder::new();
    let lifetime = |b: &mut Builder, extra| b.operator("op", "Lifetime Random", extra);
    // Each of these differs from `base` in exactly one way, except the
    // renamed copy: operator names aren't read, so that one merges.
    let base = lifetime(&mut b, vec![("lifetime_min", float_attr(1.0))]);
    let renamed_copy = b.operator(
        "another name",
        "Lifetime Random",
        vec![("lifetime_min", float_attr(1.0))],
    );
    let other_value = lifetime(&mut b, vec![("lifetime_min", float_attr(2.0))]);
    let other_type = lifetime(
        &mut b,
        vec![("lifetime_min", bytes_attr(2, &1.0f32.to_le_bytes()))],
    );
    let extra_attr = lifetime(
        &mut b,
        vec![
            ("lifetime_min", float_attr(1.0)),
            ("lifetime_max", float_attr(1.0)),
        ],
    );
    let other_function = b.operator(
        "op",
        "Lifetime From Sequence",
        vec![("lifetime_min", float_attr(1.0))],
    );
    // Not a kind Fastload merges, even when identical.
    let unknown_a = b.add("DmeSomethingNew", "x", vec![("a", float_attr(1.0))]);
    let unknown_b = b.add("DmeSomethingNew", "x", vec![("a", float_attr(1.0))]);
    // Identical systems apart from the name stay separate.
    let glow_a = b.private_system("glow_a");
    let glow_b = b.private_system("glow_b");
    let child = |b: &mut Builder, target: usize, delay: f32| {
        b.add(
            "DmeParticleChild",
            "",
            vec![("child", link_attr(target)), ("delay", float_attr(delay))],
        )
    };
    let to_a = child(&mut b, glow_a, 0.0);
    let to_a_again = child(&mut b, glow_a, 0.0);
    let to_b = child(&mut b, glow_b, 0.0);
    let to_a_later = child(&mut b, glow_a, 0.5);
    // Operators that only match once the elements they link to have merged,
    // and one that links somewhere else.
    let via = |b: &mut Builder, target: usize| {
        b.operator("op", "Linked", vec![("target", link_attr(target))])
    };
    let via_a = via(&mut b, to_a);
    let via_a_again = via(&mut b, to_a_again);
    let via_b = via(&mut b, to_b);
    let user = b.add(
        SYSTEM,
        "user",
        vec![
            (
                "operators",
                links_attr(&[
                    base,
                    renamed_copy,
                    other_value,
                    other_type,
                    extra_attr,
                    other_function,
                    unknown_a,
                    unknown_b,
                    via_a,
                    via_a_again,
                    via_b,
                ]),
            ),
            (
                "children",
                links_attr(&[to_a, to_a_again, to_b, to_a_later]),
            ),
        ],
    );
    b.declared.push(user);
    let bytes = b.bytes();
    let (_, mut nodes) = binary::decode(&bytes).unwrap();
    let before = meaning(&nodes, user, 0);
    let total = nodes.len();
    compact::compact(&mut nodes);

    // The two glows' renderers merge as well, so four pairs merge in all:
    // the renamed copy, the renderers, the two child links to glow_a, and
    // (only because of those) the two operators linking through them.
    assert_eq!(nodes.len(), total - 4);
    let user = nodes.iter().position(|n| n.name == "user").unwrap();
    assert_eq!(meaning(&nodes, user, 0), before);
    let distinct = |links: &[Link]| links.iter().collect::<HashSet<_>>().len();
    let (_, Value::Links(ops)) = &nodes[user].attrs["operators"] else {
        panic!()
    };
    assert_eq!(ops.len(), 11);
    assert_eq!(distinct(ops), 9);
    assert_eq!(ops[0], ops[1]);
    assert_eq!(ops[8], ops[9]);
    let (_, Value::Links(children)) = &nodes[user].attrs["children"] else {
        panic!()
    };
    assert_eq!(distinct(children), 3);
    assert_eq!(children[0], children[1]);
    assert_eq!(count(&nodes, SYSTEM), 3);
    assert_eq!(count(&nodes, "DmeSomethingNew"), 2);
    // It encodes and reads back.
    let out = binary::encode(1, &nodes).unwrap();
    assert_eq!(Collection::read(&out).unwrap().order, ["user"]);
}

#[test]
fn apply_compacts_routed_output_and_keeps_selections() {
    let dir = tempfile::tempdir().unwrap();
    let tf = dir.path().join("tf");
    fs::create_dir(&tf).unwrap();
    write_test_gameinfo(&tf);

    let mut sticky = Builder::new();
    let glow = sticky.private_system("sticky_glow");
    sticky.trail("stickybombtrail_red", 1.0, [255, 0, 0, 255], Some(glow));
    sticky.trail("stickybombtrail_blue", 1.0, [0, 0, 255, 255], Some(glow));
    sticky.trail("pipebombtrail_red", 1.0, [255, 0, 0, 255], None);
    let mut crit = Builder::new();
    crit.trail("crit_text", 1.0, [0, 255, 0, 255], None);
    crit.trail("minicrit_text", 1.0, [0, 255, 0, 255], None);
    let mut stock = VpkWriter::new();
    stock.add_bytes(MANIFEST, STOCK_MANIFEST).unwrap();
    stock
        .add_bytes("particles/stickybomb.pcf", sticky.bytes())
        .unwrap();
    stock.add_bytes("particles/crit.pcf", crit.bytes()).unwrap();
    stock
        .write_split(tf.join("tf2_misc_dir.vpk"), 1 << 20)
        .unwrap();

    let mut lib = Library::open(dir.path().join("library")).unwrap();
    let mut add = |name: &str, file: &str, bytes: Vec<u8>| {
        let mod_dir = dir.path().join(name);
        fs::create_dir_all(mod_dir.join("particles")).unwrap();
        fs::write(mod_dir.join("particles").join(file), bytes).unwrap();
        // Each one lands on top of the list.
        lib.add(prepare_import(lib.root(), &mod_dir).unwrap())
            .unwrap();
    };
    // Low: a red trail under its own file name, beaten by High.
    let mut low = Builder::new();
    let low_glow = low.private_system("sticky_glow");
    low.trail("stickybombtrail_red", 7.0, [255, 0, 0, 255], Some(low_glow));
    add("Low", "zz_low.pcf", low.bytes());
    // Remover: edits crit_text in place and leaves out minicrit_text.
    let mut remover = Builder::new();
    remover.trail("crit_text", 9.0, [0, 255, 0, 255], None);
    add("Remover", "crit.pcf", remover.bytes());
    // High: both sticky trails plus two effects TF2 doesn't have.
    let mut high = Builder::new();
    let high_glow = high.private_system("sticky_glow");
    high.trail("stickybombtrail_red", 8.0, [255; 4], Some(high_glow));
    high.trail("stickybombtrail_blue", 8.0, [255; 4], Some(high_glow));
    high.trail("fastload_custom", 2.0, [1, 2, 3, 255], None);
    high.trail("fastload_disabled", 2.0, [1, 2, 3, 255], None);
    add("High", "aa_high.pcf", high.bytes());
    lib.select_particle("remover", "particles/crit.pcf", "minicrit_text", true, true)
        .unwrap();
    lib.select_particle("high", "particles/aa_high.pcf", "fastload_disabled", false, false)
        .unwrap();

    let outputs = |level| {
        at_level(level, || lib.build_plan().run(&tf).unwrap());
        let vpk = VpkReader::open(tf.join("custom").join(OUTPUT_NAME)).unwrap();
        ["stickybomb.pcf", "crit.pcf", "aa_high.pcf", "zz_low.pcf"]
            .map(|file| vpk.read(&format!("particles/{file}")).ok())
    };
    let raw = outputs(compact::Level::Off);
    let full = outputs(compact::Level::Full);
    let [Some(sticky), Some(crit), Some(custom), None] = &full else {
        panic!("unexpected set of output files")
    };

    // Smaller, with the same effects, values and references as without
    // compaction.
    for (raw, full) in raw.iter().zip(&full) {
        assert_eq!(raw.is_some(), full.is_some());
        let (Some(raw), Some(full)) = (raw, full) else {
            continue;
        };
        assert!(full.len() < raw.len(), "{} vs {}", full.len(), raw.len());
        assert_eq!(meanings(full), meanings(raw));
    }

    // Routing and priority: High's trails win and land in stickybomb.pcf,
    // next to the stock effect no mod touched.
    let mut order = Collection::read(sticky).unwrap().order;
    order.sort();
    assert_eq!(
        order,
        ["pipebombtrail_red", "stickybombtrail_blue", "stickybombtrail_red"]
    );
    let (_, nodes) = binary::decode(sticky).unwrap();
    let system = |name: &str| nodes.iter().find(|n| n.name == name).unwrap();
    assert_eq!(system("stickybombtrail_red").attrs["radius"], float_attr(8.0));
    assert_eq!(system("stickybombtrail_blue").attrs["radius"], float_attr(8.0));
    assert_eq!(system("pipebombtrail_red").attrs["radius"], float_attr(1.0));
    // Both winning trails still share one private glow child.
    assert_eq!(nodes.iter().filter(|n| n.name == "sticky_glow").count(), 1);
    // Disabled stays out, and the effect TF2 doesn't have keeps the mod's
    // own file.
    assert_eq!(Collection::read(custom).unwrap().order, ["fastload_custom"]);
    // The explicit removal holds.
    assert_eq!(Collection::read(crit).unwrap().order, ["crit_text"]);
    let (_, nodes) = binary::decode(crit).unwrap();
    let crit_text = nodes.iter().find(|n| n.name == "crit_text").unwrap();
    assert_eq!(crit_text.attrs["radius"], float_attr(9.0));
}

#[test]
fn full_copies_under_other_names_only_override_what_they_change() {
    let dir = tempfile::tempdir().unwrap();
    let tf = dir.path().join("tf");
    fs::create_dir(&tf).unwrap();
    write_test_gameinfo(&tf);
    let crit = |crit_radius: f32, minicrit_radius: f32| {
        let mut b = Builder::new();
        b.trail("crit_text", crit_radius, [0, 255, 0, 255], None);
        b.trail("minicrit_text", minicrit_radius, [0, 255, 0, 255], None);
        b.bytes()
    };
    let mut stock = VpkWriter::new();
    stock.add_bytes(MANIFEST, STOCK_MANIFEST).unwrap();
    stock.add_bytes("particles/crit.pcf", crit(1.0, 1.0)).unwrap();
    stock
        .write_split(tf.join("tf2_misc_dir.vpk"), 1 << 20)
        .unwrap();

    // Both mods ship all of crit.pcf under their own file name, compacted the
    // way Fastload writes it, and each changes a different effect.
    let mut lib = Library::open(dir.path().join("library")).unwrap();
    for (name, file, bytes) in [
        ("Low", "low_crits.pcf", crit(3.0, 1.0)),
        ("High", "high_crits.pcf", crit(1.0, 4.0)),
    ] {
        let doc = Collection::read(&bytes).unwrap();
        let compacted = doc
            .write(&doc.effects.iter().map(|(n, e)| (n.clone(), e)).collect())
            .unwrap();
        let mod_dir = dir.path().join(name);
        fs::create_dir_all(mod_dir.join("particles")).unwrap();
        fs::write(mod_dir.join("particles").join(file), compacted).unwrap();
        lib.add(prepare_import(lib.root(), &mod_dir).unwrap())
            .unwrap();
    }

    // The Particles tab only offers what each mod really changes.
    let view = lib.build_plan().particle_preview(&tf).unwrap();
    let offered = |id: &str, file: &str| -> Vec<String> {
        view.packs[id][&format!("particles/{file}")]
            .iter()
            .map(|o| o.name.clone())
            .collect()
    };
    assert_eq!(offered("low", "low_crits.pcf"), ["crit_text"]);
    assert_eq!(offered("high", "high_crits.pcf"), ["minicrit_text"]);

    lib.build_plan().run(&tf).unwrap();
    let vpk = VpkReader::open(tf.join("custom").join(OUTPUT_NAME)).unwrap();
    let (_, nodes) = binary::decode(&vpk.read("particles/crit.pcf").unwrap()).unwrap();
    let radius = |name: &str| nodes.iter().find(|n| n.name == name).unwrap().attrs["radius"].clone();
    assert_eq!(radius("crit_text"), float_attr(3.0));
    assert_eq!(radius("minicrit_text"), float_attr(4.0));
    assert!(vpk.read("particles/low_crits.pcf").is_err());
    assert!(vpk.read("particles/high_crits.pcf").is_err());
}

#[test]
fn copied_children_match_the_version_that_wins_at_home() {
    let dir = tempfile::tempdir().unwrap();
    let tf = dir.path().join("tf");
    fs::create_dir(&tf).unwrap();
    write_test_gameinfo(&tf);
    let mut crit = Builder::new();
    crit.trail("crit_text", 1.0, [0, 255, 0, 255], None);
    let mut sticky = Builder::new();
    sticky.trail("stickybombtrail_red", 1.0, [255, 0, 0, 255], None);
    let mut stock = VpkWriter::new();
    stock.add_bytes(MANIFEST, STOCK_MANIFEST).unwrap();
    stock.add_bytes("particles/crit.pcf", crit.bytes()).unwrap();
    stock
        .add_bytes("particles/stickybomb.pcf", sticky.bytes())
        .unwrap();
    stock
        .write_split(tf.join("tf2_misc_dir.vpk"), 1 << 20)
        .unwrap();

    let mut lib = Library::open(dir.path().join("library")).unwrap();
    let mut add = |name: &str, bytes: Vec<u8>| {
        let mod_dir = dir.path().join(name);
        fs::create_dir_all(mod_dir.join("particles")).unwrap();
        fs::write(mod_dir.join("particles").join(format!("{name}.pcf")), bytes).unwrap();
        lib.add(prepare_import(lib.root(), &mod_dir).unwrap())
            .unwrap();
    };
    // Low changes crit_text.
    let mut low = Builder::new();
    low.trail("crit_text", 3.0, [0, 255, 0, 255], None);
    add("low", low.bytes());
    // High changes the sticky trail and gives it crit_text as a child, but
    // ships crit_text exactly as TF2 has it.
    let mut high = Builder::new();
    let child = high.trail("crit_text", 1.0, [0, 255, 0, 255], None);
    high.trail("stickybombtrail_red", 8.0, [255; 4], Some(child));
    add("high", high.bytes());

    lib.build_plan().run(&tf).unwrap();
    let vpk = VpkReader::open(tf.join("custom").join(OUTPUT_NAME)).unwrap();
    let radius = |file: &str, name: &str| {
        let (_, nodes) = binary::decode(&vpk.read(file).unwrap()).unwrap();
        nodes.iter().find(|n| n.name == name).unwrap().attrs["radius"].clone()
    };
    assert_eq!(radius("particles/crit.pcf", "crit_text"), float_attr(3.0));
    assert_eq!(radius("particles/stickybomb.pcf", "stickybombtrail_red"), float_attr(8.0));
    // The copy the sticky trail carries is Low's, the one crit.pcf uses.
    assert_eq!(radius("particles/stickybomb.pcf", "crit_text"), float_attr(3.0));
}

#[test]
fn combine_errors_name_the_mods_behind_them() {
    let dir = tempfile::tempdir().unwrap();
    let tf = dir.path().join("tf");
    fs::create_dir(&tf).unwrap();
    write_test_gameinfo(&tf);
    let mut crit = Builder::new();
    crit.trail("crit_text", 1.0, [0, 255, 0, 255], None);
    let mut stock = VpkWriter::new();
    stock.add_bytes(MANIFEST, STOCK_MANIFEST).unwrap();
    stock.add_bytes("particles/crit.pcf", crit.bytes()).unwrap();
    stock
        .write_split(tf.join("tf2_misc_dir.vpk"), 1 << 20)
        .unwrap();

    // A format 2 file can't be combined with TF2's format 1 crit.pcf.
    let mut pack = Builder::new();
    pack.trail("crit_text", 9.0, [0, 255, 0, 255], None);
    let mut bytes = pack.bytes();
    let header = b"<!-- dmx encoding binary 2 format pcf 1 -->";
    bytes[header.len() - 5] = b'2';
    let mod_dir = dir.path().join("Shiny Crits");
    fs::create_dir_all(mod_dir.join("particles")).unwrap();
    fs::write(mod_dir.join("particles/shiny.pcf"), bytes).unwrap();
    let mut lib = Library::open(dir.path().join("library")).unwrap();
    lib.add(prepare_import(lib.root(), &mod_dir).unwrap())
        .unwrap();

    let error = format!("{:#}", lib.build_plan().run(&tf).unwrap_err());
    assert!(
        error.contains("from Shiny Crits into particles/crit.pcf"),
        "{error}"
    );
    let view = lib.build_plan().particle_preview(&tf).unwrap();
    assert_eq!(
        view.errors.keys().collect::<Vec<_>>(),
        ["particles/crit.pcf (from Shiny Crits)"]
    );
}
