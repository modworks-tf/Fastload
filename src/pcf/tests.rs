use super::*;
use crate::mods::gameinfo::write_test_gameinfo;
use crate::mods::{Library, OUTPUT_NAME, prepare_import};
use crate::vpk::{VpkReader, VpkWriter};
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
    lib.mark_built(&plan).unwrap();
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
    lib.mark_built(&plan).unwrap();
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
    let mut count = 0;
    for path in archive
        .paths()
        .filter(|p| p.starts_with("particles/") && p.ends_with(".pcf"))
    {
        let bytes = archive.read(path).unwrap();
        let doc = Collection::read(&bytes).unwrap_or_else(|e| panic!("{path}: {e:#}"));
        let winners = doc.effects.iter().map(|(n, e)| (n.clone(), e)).collect();
        let result = Collection::read(&doc.write(&winners).unwrap()).unwrap();
        assert_eq!(doc.order, result.order, "{path}");
        for (name, effect) in &doc.effects {
            assert!(effect.same(&result.effects[name]), "{path}: {name}");
        }
        count += 1;
    }
    assert!(count > 0);
    println!("Verified {count} installed particle collections");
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
    writer.add_bytes(PATH, stock.clone()).unwrap();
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
        .read(PATH)
        .unwrap();
    let input = temp.path().join("merged.pcf");
    fs::write(&input, &output).unwrap();
    let result = Collection::read(&output).unwrap();
    assert_eq!(result.effects.len(), doc.effects.len());
    for (name, effect) in &result.effects {
        if let Some(i) = names.iter().position(|&n| n == name) {
            assert_eq!(
                effect.nodes[0].attrs["radius"].1,
                Value::Bytes((41.5_f32 + i as f32).to_le_bytes().to_vec())
            );
        } else {
            assert!(effect.same(&doc.effects[name]), "{name}");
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
