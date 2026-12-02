use std::fs;
use std::path::{Path, PathBuf};

use super::mdl::tests::fake_mdl;
use super::*;

fn write(root: &Path, rel: &str, data: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

/// A stand-in for TF2's files.
fn game() -> GameIndex {
    GameIndex::from_paths([
        "materials/models/player/items/scout/hat.vmt",
        "materials/models/player/items/scout/hat.vtf",
        "materials/models/shared/normal.vtf",
        "models/player/items/scout/hat.mdl",
        "models/player/items/scout/hat.vvd",
        "models/player/items/scout/hat.dx90.vtx",
        "sound/weapons/shot.wav",
    ])
}

/// A test mod: its id and its (path, contents) files.
type TestMod<'a> = (&'a str, &'a [(&'a str, &'a [u8])]);

/// Checks mods given as (id, files) and returns each mod's report.
fn check(mods: &[TestMod]) -> HashMap<String, Report> {
    let root = tempfile::tempdir().unwrap();
    let list: Vec<(String, PathBuf)> = mods
        .iter()
        .map(|(id, files)| {
            let dir = root.path().join(id);
            fs::create_dir_all(&dir).unwrap();
            for (rel, data) in *files {
                write(&dir, rel, data);
            }
            (id.to_string(), dir)
        })
        .collect();
    check_library(&list, &game()).unwrap()
}

fn titles(report: &Report) -> Vec<(Severity, &str)> {
    report
        .issues
        .iter()
        .map(|i| (i.severity, i.title.as_str()))
        .collect()
}

const HAT_VMT: &[u8] = br#""VertexLitGeneric" { "$basetexture" "models/player/items/scout/hat" "$bumpmap" "models/shared/normal" }"#;

#[test]
fn a_well_made_mod_is_clean() {
    let mdl = fake_mdl(&["hat"], &["models\\player\\items\\scout\\"], 1);
    let reports = check(&[(
        "good",
        &[
            ("materials/models/player/items/scout/hat.vmt", HAT_VMT),
            ("materials/models/player/items/scout/hat.vtf", b"vtf"),
            ("models/player/items/scout/hat.mdl", &mdl),
            ("models/player/items/scout/hat.vvd", b"vvd"),
            ("models/player/items/scout/hat.dx90.vtx", b"vtx"),
            ("sound/weapons/shot.wav", b"wav"),
        ],
    )]);
    assert!(reports["good"].is_clean(), "{:#?}", reports["good"]);
}

#[test]
fn finds_missing_textures_and_broken_materials() {
    let reports = check(&[(
        "bad",
        &[
            (
                "materials/models/player/items/scout/hat.vmt",
                br#"VertexLitGeneric { $basetexture models/nope/missing }"#,
            ),
            (
                "materials/effects/broken.vmt",
                b"UnlitGeneric { $basetexture x",
            ),
            (
                "materials/effects/patch.vmt",
                br#"patch { include "materials/effects/gone.vmt" }"#,
            ),
        ],
    )]);
    let report = &reports["bad"];
    assert_eq!(
        titles(report),
        [
            (Severity::Problem, "2 textures are missing"),
            (Severity::Problem, "1 material can't be read")
        ]
    );
    assert_eq!(
        report.issues[0].files,
        [
            "materials/effects/patch.vmt: include effects/gone",
            "materials/models/player/items/scout/hat.vmt: $basetexture models/nope/missing",
        ]
    );
}

#[test]
fn textures_from_other_mods_count() {
    let reports = check(&[
        (
            "uses",
            &[(
                "materials/models/player/items/scout/hat.vmt",
                br#"VertexLitGeneric { $basetexture models/shared/fancy }"#,
            )],
        ),
        ("provides", &[("materials/models/shared/fancy.vtf", b"vtf")]),
    ]);
    assert!(reports["uses"].is_clean(), "{:#?}", reports["uses"]);
    assert!(
        reports["provides"].is_clean(),
        "used by the other mod: {:#?}",
        reports["provides"]
    );
}

#[test]
fn finds_model_problems() {
    let needs_material = fake_mdl(&["custom_mat"], &["models/custom/"], 1);
    let no_meshes_shipped = fake_mdl(&["hat"], &["models/player/items/scout/"], 1);
    let animations = fake_mdl(&[], &[], 0);
    let reports = check(&[(
        "models",
        &[
            // At TF2's path (so TF2's mesh files apply), but its material is missing.
            ("models/player/items/scout/hat.mdl", &needs_material),
            // A new model whose .vvd and .vtx weren't included.
            ("models/custom/thing.mdl", &no_meshes_shipped),
            // Animation-only: needs no mesh files.
            ("models/custom/thing_anims.mdl", &animations),
            ("models/custom/garbage.mdl", b"definitely not a model"),
        ],
    )]);
    let report = &reports["models"];
    assert_eq!(
        titles(report),
        [
            (Severity::Problem, "1 model is missing its mesh files"),
            (Severity::Problem, "1 model material is missing"),
            (Severity::Problem, "1 model can't be read"),
            (Severity::Warning, "3 models don't replace anything in TF2"),
        ]
    );
    assert_eq!(
        report.issues[0].files,
        ["models/custom/thing.mdl: no .vvd or .dx90.vtx"]
    );
    assert_eq!(
        report.issues[1].files,
        [
            "models/player/items/scout/hat.mdl: custom_mat (looked for materials/models/custom/custom_mat.vmt)"
        ]
    );
    assert_eq!(
        report.issues[2].files,
        ["models/custom/garbage.mdl isn't a Source model file"]
    );
}

#[test]
fn finds_files_tf2_wont_use() {
    let reports = check(&[(
        "lost",
        &[
            (
                "materials/models/alaxe/coat.vmt",
                br#"VertexLitGeneric { $basetexture models/alaxe/coat }"#,
            ),
            ("materials/models/alaxe/coat.vtf", b"vtf"),
            ("materials/models/alaxe/orphan.vtf", b"vtf"),
            ("sound/custom/boom.wav", b"wav"),
            ("sound/custom/played.wav", b"wav"),
            (
                "scripts/game_sounds_custom.txt",
                br#""Custom.Played" { "wave" ")custom\played.wav" }"#,
            ),
            ("materials/materials/oops.vtf", b"vtf"),
            ("materials/effects/empty.vtf", b""),
            ("materials/models/alaxe/coat.psd", b"psd"),
            ("models/readme.txt", b"hi"),
        ],
    )]);
    let report = &reports["lost"];
    assert_eq!(
        titles(report),
        [
            (Severity::Warning, "1 model material isn't used by anything"),
            (Severity::Warning, "3 textures aren't used by anything"),
            (Severity::Warning, "1 sound isn't played by anything"),
            (Severity::Warning, "1 file is one folder too deep"),
            (Severity::Warning, "1 file is empty"),
            (Severity::Note, "2 files TF2 doesn't load"),
        ]
    );
    assert_eq!(report.issues[2].files, ["sound/custom/boom.wav"]);

    // Every one of these can be fixed from the mod's right-click menu.
    let fixes: Vec<(&str, FixAction)> =
        report.fixes().map(|f| (f.label.as_str(), f.action)).collect();
    assert_eq!(
        fixes,
        [
            ("Remove 1 unused material", FixAction::Remove),
            ("Remove 3 unused textures", FixAction::Remove),
            ("Remove 1 unused sound", FixAction::Remove),
            ("Move 1 file to the right folder", FixAction::Unnest),
            ("Remove 1 empty file", FixAction::Remove),
            ("Remove 2 files TF2 doesn't load", FixAction::Remove),
        ]
    );
    let unnest = report.fixes().find(|f| f.action == FixAction::Unnest).unwrap();
    assert_eq!(unnest.files, ["materials/materials/oops.vtf"]);
}

// ---- Against the TF2 install on this machine (cargo test -- --ignored) ----

fn real_tf_dir() -> PathBuf {
    crate::tf2::detect().expect("TF2 must be installed").tf_dir
}

/// Every model in TF2's own files should parse, and almost all of their
/// materials should resolve. This checks the header offsets against real data.
#[test]
#[ignore]
fn reads_tf2s_own_models_and_materials() {
    let tf = real_tf_dir();
    let game = GameIndex::load(&tf).unwrap();
    println!("game index: {} files", game.len());
    assert!(game.len() > 100_000);

    let misc = VpkReader::open(tf.join("tf2_misc_dir.vpk")).unwrap();
    let (mut models, mut unreadable, mut materials, mut unresolved) = (0, 0, 0, 0);
    let mut examples = Vec::new();
    for path in misc.paths().filter(|p| p.ends_with(".mdl")).step_by(7) {
        models += 1;
        let refs = match mdl::parse(&misc.read(path).unwrap()) {
            Ok(refs) => refs,
            Err(why) => {
                unreadable += 1;
                examples.push(format!("{path}: {why}"));
                continue;
            }
        };
        for material in &refs.materials {
            materials += 1;
            if !refs.candidates(material).any(|c| game.contains(&c)) {
                unresolved += 1;
                if examples.len() < 10 {
                    examples.push(format!("{path}: {material} in {:?}", refs.search_dirs));
                }
            }
        }
    }
    println!(
        "{models} models, {unreadable} unreadable, {materials} materials, {unresolved} unresolved"
    );
    println!("{}", examples.join("\n"));
    assert_eq!(unreadable, 0);
    assert!(
        unresolved * 100 <= materials,
        "over 1% of Valve's own model materials unresolved"
    );

    let (mut vmts, mut bad_vmts, mut textures, mut missing) = (0, 0, 0, 0);
    for path in misc.paths().filter(|p| p.ends_with(".vmt")).step_by(5) {
        vmts += 1;
        match vmt::parse(&misc.read(path).unwrap()) {
            Ok(refs) => {
                for (_, t) in refs.textures {
                    textures += 1;
                    if !game.contains(&format!("materials/{t}.vtf")) {
                        missing += 1;
                    }
                }
            }
            Err(_) => bad_vmts += 1,
        }
    }
    println!("{vmts} materials, {bad_vmts} unreadable, {textures} textures, {missing} missing");
    assert!(
        bad_vmts * 100 <= vmts,
        "over 1% of Valve's own materials unreadable"
    );
    assert!(
        missing * 50 <= textures,
        "over 2% of Valve's own texture references missing"
    );
}
