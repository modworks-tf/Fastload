use std::fs;
use std::path::{Path, PathBuf};

use super::mdl::tests::{fake_mdl, fake_mdl_including};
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
    check_with(mods, &game())
}

/// The same, against the given stand-in for TF2.
fn check_with(mods: &[TestMod], game: &GameIndex) -> HashMap<String, Report> {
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
    check_library(&list, game).unwrap()
}

fn set(items: &[&str]) -> HashSet<String> {
    items.iter().map(|s| s.to_string()).collect()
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
                b"UnlitGeneric { $basetexture x } }",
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

/// A mod that copies TF2's own material to change one thing (like adding
/// `$nofog`) keeps any texture Valve's copy names but TF2 doesn't ship. It
/// looks the same as without the mod there, so that's not the mod's problem.
#[test]
fn textures_tf2s_own_copy_is_missing_too_arent_reported() {
    let mut missing = HashSet::new();
    missing.insert((
        "materials/brick/wall.vmt".to_owned(),
        "$parallaxmap".to_owned(),
        "brick/wall_height".to_owned(),
    ));
    let game = game().with_stock(StockRefs {
        missing_textures: missing,
        ..StockRefs::default()
    });
    let reports = check_with(
        &[(
            "nofog",
            &[
                (
                    "materials/brick/wall.vmt",
                    br#"LightmappedGeneric { $nofog 1 $basetexture models/shared/normal $parallaxmap brick/wall_height $bumpmap brick/new_missing }"#,
                ),
                // The same texture from another material is the mod's own doing.
                (
                    "materials/brick/other.vmt",
                    br#"LightmappedGeneric { $basetexture models/shared/normal $parallaxmap brick/wall_height }"#,
                ),
            ],
        )],
        &game,
    );
    let report = &reports["nofog"];
    assert_eq!(titles(report), [(Severity::Problem, "2 textures are missing")]);
    assert_eq!(
        report.issues[0].files,
        [
            "materials/brick/other.vmt: $parallaxmap brick/wall_height",
            "materials/brick/wall.vmt: $bumpmap brick/new_missing",
        ]
    );
}

#[test]
fn missing_textures_come_out_where_that_looks_better() {
    let with_black = GameIndex::from_paths(["materials/cable/black.vtf"]);
    let mods: &[TestMod] = &[(
        "trail",
        &[
            // A glowing sprite: its base texture becomes TF2's black one.
            (
                "materials/hexagon_1.vmt",
                b"\"UnlitGeneric\" { \"$basetexture\" \"Effects/hexagon_1\" \"$additive\" 1 }",
            ),
            // A model: the missing bump map and base texture come out.
            (
                "materials/models/a.vmt",
                b"\"VertexLitGeneric\" { \"$basetexture\" \"models/nope\" \"$bumpmap\" \"models/nope_n\" }",
            ),
            // Unknown how this shader draws without one: left alone.
            ("materials/b.vmt", b"\"Refract\" { \"$basetexture\" \"x/nope\" }"),
        ],
    )];
    let report = &check_with(mods, &with_black)["trail"];
    assert_eq!(report.issues[0].title, "4 textures are missing");
    let fix = report.issues[0].fix.as_ref().expect("a fix");
    assert_eq!(fix.label, "Take out 3 missing textures");
    assert_eq!(fix.action, FixAction::MissingTextures);
    assert_eq!(fix.files, ["materials/hexagon_1.vmt", "materials/models/a.vmt"]);
    let to: Vec<(&str, &str, Option<&str>)> = fix
        .edits
        .iter()
        .map(|(file, e)| (file.as_str(), e.param.as_str(), e.to.as_deref()))
        .collect();
    assert_eq!(
        to,
        [
            ("materials/hexagon_1.vmt", "$basetexture", Some("cable/black")),
            ("materials/models/a.vmt", "$basetexture", None),
            ("materials/models/a.vmt", "$bumpmap", None),
        ]
    );

    // Without TF2's black texture, the sprite is left alone.
    let report = &check(mods)["trail"];
    let fix = report.issues[0].fix.as_ref().expect("a fix");
    assert_eq!(fix.files, ["materials/models/a.vmt"]);
}

#[test]
fn a_texture_path_with_the_wrong_extension_still_finds_its_texture() {
    // TF2 drops the ".vmt" and loads blue.vtf, so nothing is missing or
    // unused, and removing blue.vtf would break the mod.
    let reports = check(&[(
        "highvis",
        &[
            (
                "materials/models/items/blue.vmt",
                br#""VertexlitGeneric" { "$basetexture" "models/items/blue.vmt" }"#,
            ),
            ("materials/models/items/blue.vtf", b"vtf"),
        ],
    )]);
    let report = &reports["highvis"];
    // (No model uses the material in this small mod; that's a different
    // finding.)
    assert!(
        titles(report).iter().all(|(_, t)| !t.contains("texture")),
        "{:?}",
        titles(report)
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
            (Severity::Warning, "3 models aren't used by anything"),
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
    let fixes: Vec<(&str, FixAction)> = report
        .fixes()
        .map(|f| (f.label.as_str(), f.action))
        .collect();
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
    let unnest = report
        .fixes()
        .find(|f| f.action == FixAction::Unnest)
        .unwrap();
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
        // Not `read`: Fastload's own skybox patches don't match TF2's CRCs.
        let entry = misc.get(path).unwrap();
        match vmt::parse(&misc.read_unchecked(path, entry).unwrap()) {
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

#[test]
fn included_models_are_used_and_the_rest_can_go() {
    // Like Arrow Throw Huntsman: TF2's sniper animations model, replaced by
    // one that includes the mod's new animation files.
    let game = GameIndex::from_paths(["models/weapons/c_models/c_sniper_animations.mdl"]);
    let main = fake_mdl_including(
        &[],
        &[],
        0,
        &[
            "models/weapons/c_models/Animations/sniper/huntsman.mdl",
            "models/weapons/c_models/animations/sniper/kukri.mdl",
        ],
    );
    let anims = fake_mdl(&[], &[], 0);
    let reports = check_with(
        &[(
            "huntsman",
            &[
                ("models/weapons/c_models/c_sniper_animations.mdl", &main),
                (
                    "models/weapons/c_models/animations/sniper/huntsman.mdl",
                    &anims,
                ),
                (
                    "models/weapons/c_models/animations/sniper/kukri.mdl",
                    &anims,
                ),
                ("models/weapons/c_models/animations/sniper/smg2.mdl", &anims),
                ("models/weapons/c_models/animations/sniper/smg2.ani", b"ani"),
            ],
        )],
        &game,
    );
    let report = &reports["huntsman"];
    assert_eq!(
        titles(report),
        [(Severity::Warning, "1 model isn't used by anything")]
    );
    assert_eq!(
        report.issues[0].files,
        ["models/weapons/c_models/animations/sniper/smg2.mdl"]
    );
    let fix = report.fixes().next().unwrap();
    assert_eq!(fix.label, "Remove 1 unused model");
    assert_eq!(
        fix.files,
        [
            "models/weapons/c_models/animations/sniper/smg2.ani",
            "models/weapons/c_models/animations/sniper/smg2.mdl"
        ]
    );
}

#[test]
fn files_tf2s_own_files_refer_to_are_used() {
    // TF2 names plenty of files it doesn't ship. A mod that adds them is
    // doing something, even though nothing in the mod names them.
    let game = game().with_stock(StockRefs {
        material_mentions: set(&["models/props/pipe_white", "effects/glow_tint"]),
        materials: set(&["materials/models/props/pipe_white.vmt"]),
        models: set(&["models/player/items/new_hat.mdl"]),
        sounds: set(&["sound/vo/mvm/mght/heavy_mvm_m_laugh01.mp3"]),
        ..StockRefs::default()
    });
    let hat = fake_mdl(&["hat"], &["models/player/items/scout/"], 0);
    let reports = check_with(
        &[(
            "restores",
            &[
                ("sound/vo/mvm/mght/heavy_mvm_m_laugh01.mp3", b"mp3"),
                (
                    "materials/models/props/pipe_white.vmt",
                    br#"VertexLitGeneric { $basetexture models/props/pipe_white }"#,
                ),
                ("materials/models/props/pipe_white.vtf", b"vtf"),
                ("materials/effects/glow_tint.vtf", b"vtf"),
                ("models/player/items/new_hat.mdl", &hat),
            ],
        )],
        &game,
    );
    assert!(reports["restores"].is_clean(), "{:#?}", reports["restores"]);
}

#[test]
fn textures_named_any_way_count() {
    let pcf = b"\0\0material\0models/effects/glow.vmt\0\0";
    let reports = check(&[(
        "proxied",
        &[
            // Only a proxy variable names this texture.
            (
                "materials/models/effects/glow.vmt",
                br#"UnlitGeneric {
                    $basetexture models/effects/base
                    $glowtexture2 "models/effects/glow_frames"
                    $mytex "models/effects/glow_alt"
                    Proxies { Equals { srcVar1 $mytex resultVar $basetexture } }
                }"#,
            ),
            ("materials/models/effects/base.vtf", b"vtf"),
            ("materials/models/effects/glow_frames.vtf", b"vtf"),
            ("materials/models/effects/glow_alt.vtf", b"vtf"),
            // Loaded for glow_alt in HDR.
            ("materials/models/effects/glow_alt.hdr.vtf", b"vtf"),
            // A map's cubemap: the map uses it.
            ("materials/maps/ctf_2fort/c0_0_0.vtf", b"vtf"),
            // A particle uses the material.
            ("particles/glow.pcf", pcf),
        ],
    )]);
    assert!(reports["proxied"].is_clean(), "{:#?}", reports["proxied"]);
}

#[test]
fn nothing_is_offered_for_removal_without_tf2s_references() {
    let game = game().with_stock(StockRefs {
        complete: false,
        ..StockRefs::default()
    });
    let reports = check_with(
        &[("leftovers", &[("materials/models/x/orphan.vtf", b"vtf")])],
        &game,
    );
    let report = &reports["leftovers"];
    assert_eq!(
        titles(report),
        [(Severity::Warning, "1 texture isn't used by anything")]
    );
    assert_eq!(report.fixes().count(), 0);
}

#[test]
fn finds_sound_and_model_names_in_scripts_and_particles() {
    let script = br##""Robot.Laugh" { "rndwave" { "wave" ")vo\mvm\mght\Laugh01.MP3" "wave" "#music/a.wav" } }"##;
    assert_eq!(
        sound_files(script).collect::<Vec<_>>(),
        ["sound/music/a.wav", "sound/vo/mvm/mght/laugh01.mp3"]
    );
    let pcf = b"\x01models/props/rock.mdl\0\x02effects\\softglow.vmt\0";
    assert_eq!(names_ending(pcf, ".mdl"), ["models/props/rock.mdl"]);
    assert_eq!(
        particle_materials(pcf).collect::<Vec<_>>(),
        ["materials/effects/softglow.vmt"]
    );
}

/// What TF2's own files refer to, read from this machine's install. The
/// MvM giant robot voice lines are named in TF2's scripts but not shipped.
#[test]
#[ignore]
fn reads_what_tf2s_own_files_refer_to() {
    let game = GameIndex::load(&real_tf_dir()).unwrap();
    let started = Instant::now();
    let stock = game.stock();
    println!(
        "{:.2?}: {} material values, {} model materials, {} models, {} sounds",
        started.elapsed(),
        stock.material_mentions.len(),
        stock.materials.len(),
        stock.models.len(),
        stock.sounds.len()
    );
    assert!(stock.complete);
    assert!(
        stock
            .sounds
            .iter()
            .any(|s| s.starts_with("sound/vo/mvm/mght/"))
    );
    assert!(
        stock
            .models
            .contains("models/weapons/c_models/c_sniper_animations.mdl")
    );
    assert!(
        stock
            .material_mentions
            .contains("effects/workshop/crescentmoon")
    );
}
