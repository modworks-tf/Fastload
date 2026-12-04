use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use super::*;
use crate::vpk::{VpkReader, VpkWriter};

fn write(root: &Path, rel: &str, data: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn new_library() -> (tempfile::TempDir, Library) {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(dir.path().join("library")).unwrap();
    (dir, library)
}

fn import(library: &mut Library, path: &Path) -> Vec<String> {
    let prepared = prepare_import(library.root(), path).unwrap();
    library.add(prepared).unwrap()
}

fn import_err(library: &Library, path: &Path) -> String {
    format!("{:#}", prepare_import(library.root(), path).unwrap_err())
}

fn names(library: &Library) -> Vec<&str> {
    library.mods().iter().map(|m| m.name.as_str()).collect()
}

fn files_of(library: &Library, id: &str) -> Vec<String> {
    walk_files(&library.mod_dir(id))
        .unwrap()
        .into_iter()
        .map(|(rel, _)| rel)
        .collect()
}

fn make_zip(path: &Path, entries: &[(&str, &str)]) {
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, data) in entries {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(data.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

fn fake_tf_dir(root: &Path) -> PathBuf {
    let tf = root.join("Team Fortress 2").join("tf");
    fs::create_dir_all(tf.join("custom")).unwrap();
    gameinfo::write_test_gameinfo(&tf);
    tf
}

#[test]
fn imports_a_folder() {
    let (dir, mut library) = new_library();
    let src = dir.path().join("Cool Mod");
    write(&src, "materials/models/a.vmt", "vmt");
    write(&src, "Sound/x.wav", "wav");
    write(&src, "readme.txt", "not packed");
    write(&src, ".git/config", "not packed");

    let ids = import(&mut library, &src);
    assert_eq!(ids, ["cool-mod"]);
    let m = library.get("cool-mod").unwrap();
    assert_eq!(m.name, "Cool Mod");
    assert!(m.enabled);
    assert_eq!((m.files, m.bytes), (2, 6));
    assert_eq!(m.kinds, [Kind::Textures, Kind::Sounds]);
    // Top-level folder names are lowercased; nothing outside them is kept.
    assert_eq!(
        files_of(&library, "cool-mod"),
        ["materials/models/a.vmt", "sound/x.wav"]
    );
    // The original folder is untouched.
    assert!(src.join("readme.txt").exists());
}

#[test]
fn finds_content_inside_wrapper_folders() {
    let (dir, mut library) = new_library();
    let download = dir.path().join("download");
    write(&download, "CoolMod/CoolMod/models/x.mdl", "mdl");
    import(&mut library, &download);
    assert_eq!(names(&library), ["CoolMod"]);
}

#[test]
fn one_folder_can_hold_several_mods() {
    let (dir, mut library) = new_library();
    let pack = dir.path().join("pack");
    write(&pack, "Alpha/materials/a.vmt", "a");
    write(&pack, "Beta/sound/b.wav", "b");
    let existing = dir.path().join("Existing");
    write(&existing, "cfg/x.cfg", "x");
    import(&mut library, &existing);

    import(&mut library, &pack);
    // New mods go on top, keeping their order.
    assert_eq!(names(&library), ["Alpha", "Beta", "Existing"]);
}

#[test]
fn imports_zips() {
    let (dir, mut library) = new_library();
    let wrapped = dir.path().join("download.zip");
    make_zip(
        &wrapped,
        &[
            ("My Mod/particles/explosion.pcf", "pcf"),
            ("My Mod/readme.txt", "x"),
        ],
    );
    let bare = dir.path().join("Bare Mod.zip");
    make_zip(
        &bare,
        &[("models/x.mdl", "mdl"), ("materials/x.vmt", "vmt")],
    );

    import(&mut library, &wrapped);
    import(&mut library, &bare);
    assert_eq!(names(&library), ["Bare Mod", "My Mod"]);
    assert_eq!(files_of(&library, "my-mod"), ["particles/explosion.pcf"]);
    assert_eq!(library.get("my-mod").unwrap().kinds, [Kind::Particles]);
}

#[test]
fn refuses_zips_that_escape_their_folder() {
    let (dir, library) = new_library();
    let evil = dir.path().join("evil.zip");
    make_zip(
        &evil,
        &[("materials/ok.vmt", "ok"), ("../../escaped.txt", "bad")],
    );
    let err = import_err(&library, &evil);
    assert!(err.contains("outside"), "{err}");
    assert!(!dir.path().join("escaped.txt").exists());
    assert!(!library.root().join("escaped.txt").exists());
}

#[test]
fn imports_vpks() {
    let (dir, mut library) = new_library();
    let mut writer = VpkWriter::new();
    writer.add_bytes("materials/x.vmt", "vmt").unwrap();
    writer
        .add_bytes("readme.txt", "root files are skipped")
        .unwrap();
    writer.write_single(dir.path().join("hats.vpk")).unwrap();
    writer
        .write_split(dir.path().join("split_dir.vpk"), 1)
        .unwrap();

    import(&mut library, &dir.path().join("hats.vpk"));
    // Picking an archive of a split VPK imports the whole thing.
    import(&mut library, &dir.path().join("split_000.vpk"));
    assert_eq!(names(&library), ["split", "hats"]);
    assert_eq!(files_of(&library, "hats"), ["materials/x.vmt"]);
    assert_eq!(
        fs::read_to_string(library.mod_dir("split").join("materials/x.vmt")).unwrap(),
        "vmt"
    );
}

#[test]
fn imports_vpks_found_in_a_folder() {
    let (dir, mut library) = new_library();
    let folder = dir.path().join("download");
    fs::create_dir_all(&folder).unwrap();
    let mut writer = VpkWriter::new();
    writer.add_bytes("sound/x.wav", "wav").unwrap();
    writer.write_single(folder.join("loud.vpk")).unwrap();
    import(&mut library, &folder);
    assert_eq!(names(&library), ["loud"]);
}

#[test]
fn rejects_things_that_arent_mods() {
    let (dir, library) = new_library();
    let empty = dir.path().join("empty");
    write(&empty, "notes/readme.txt", "hi");
    assert!(import_err(&library, &empty).contains("doesn't contain a TF2 mod"));

    let text = dir.path().join("mod.txt");
    fs::write(&text, "hi").unwrap();
    assert!(import_err(&library, &text).contains("aren't supported"));

    let mut writer = VpkWriter::new();
    writer.add_bytes("readme.txt", "x").unwrap();
    writer.write_single(dir.path().join("junk.vpk")).unwrap();
    assert!(
        import_err(&library, &dir.path().join("junk.vpk")).contains("doesn't contain TF2 content")
    );

    assert!(import_err(&library, &dir.path().join("orphan_000.vpk")).contains("split VPK"));
}

#[test]
fn adding_a_mod_again_updates_it_in_place() {
    let (dir, mut library) = new_library();
    let v1 = dir.path().join("v1").join("Hats");
    write(&v1, "materials/old.vmt", "old");
    let other = dir.path().join("Other");
    write(&other, "cfg/x.cfg", "x");
    import(&mut library, &v1);
    import(&mut library, &other);
    library.set_enabled("hats", false).unwrap();
    library.mark_built(&library.build_plan(), true).unwrap();
    let before = library.get("hats").unwrap().clone();

    let v2 = dir.path().join("v2").join("hats"); // name matches case-insensitively
    write(&v2, "materials/new.vmt", "new");
    import(&mut library, &v2);

    assert_eq!(
        names(&library),
        ["Other", "Hats"],
        "keeps its place and name"
    );
    let after = library.get("hats").unwrap();
    assert!(!after.enabled, "keeps its on/off state");
    assert!(after.updated > before.updated);
    assert_eq!(files_of(&library, "hats"), ["materials/new.vmt"]);
}

#[test]
fn order_switches_and_removal_persist() {
    let (dir, mut library) = new_library();
    for name in ["One", "Two", "Three"] {
        let src = dir.path().join(name);
        write(&src, "cfg/x.cfg", name);
        import(&mut library, &src);
    }
    assert_eq!(names(&library), ["Three", "Two", "One"]);

    library.move_to("one", 0).unwrap();
    library.set_enabled("two", false).unwrap();
    let third = library.rename("three", "  Third  ").unwrap();
    assert_eq!(third, "third");
    library.remove(&third).unwrap();
    assert_eq!(names(&library), ["One", "Two"]);
    assert!(!library.mod_dir("third").exists());
    assert!(library.rename("one", "   ").is_err());

    let reopened = Library::open(library.root()).unwrap();
    assert_eq!(names(&reopened), ["One", "Two"]);
    assert!(!reopened.get("two").unwrap().enabled);
}

#[test]
fn renaming_a_mod_renames_its_folder() {
    let (dir, mut library) = new_library();
    for name in ["Hats", "Old Name"] {
        let src = dir.path().join(name);
        write(&src, "materials/models/a.vmt", name);
        import(&mut library, &src);
    }
    library.create_profile("Spy").unwrap();
    library.add_from_profiles(&["old-name".to_owned()]).unwrap();
    library.switch_profile("Main").unwrap();
    library.set_enabled("old-name", false).unwrap();
    let plan = library.build_plan();
    library.mark_built(&plan, true).unwrap();

    let id = library.rename("old-name", "Spy Knife: v2").unwrap();
    assert_eq!(id, "spy-knife-v2");
    assert!(library.mod_dir(&id).join("materials/models/a.vmt").is_file());
    assert!(!library.mod_dir("old-name").exists());
    assert_eq!(library.get(&id).unwrap().name, "Spy Knife: v2");
    assert!(!library.get(&id).unwrap().enabled, "keeps its on/off state");
    assert!(!library.needs_build(), "the build is the same under the new id");
    // Another profile that has it follows it too.
    assert_eq!(library.other_profiles_with(&id), ["Spy"]);

    // A name that fits the folder already leaves it alone, and a name
    // another mod's folder has gets a number.
    assert_eq!(library.rename(&id, "spy knife v2").unwrap(), "spy-knife-v2");
    assert_eq!(library.rename(&id, "Hats").unwrap(), "hats-2");

    let reopened = Library::open(library.root()).unwrap();
    assert_eq!(reopened.get("hats-2").unwrap().name, "Hats");
    let mut reopened = reopened;
    reopened.switch_profile("Spy").unwrap();
    assert_eq!(
        reopened.mods().iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["hats-2"]
    );
}

#[test]
fn ids_stay_unique() {
    let (dir, mut library) = new_library();
    let a = dir.path().join("a").join("Mod!");
    let b = dir.path().join("b").join("Mod&");
    write(&a, "cfg/a.cfg", "a");
    write(&b, "cfg/b.cfg", "b");
    assert_eq!(import(&mut library, &a), ["mod"]);
    assert_eq!(import(&mut library, &b), ["mod-2"]);
}

#[test]
fn open_cleans_up_after_interruptions() {
    let (dir, mut library) = new_library();
    let src = dir.path().join("Kept");
    write(&src, "cfg/x.cfg", "x");
    import(&mut library, &src);
    let gone = dir.path().join("Gone");
    write(&gone, "cfg/y.cfg", "y");
    import(&mut library, &gone);

    // An import that never finished, and a mod folder deleted by hand.
    write(library.root(), ".staging/mod-123/cfg/z.cfg", "z");
    fs::remove_dir_all(library.mod_dir("gone")).unwrap();

    let reopened = Library::open(library.root()).unwrap();
    assert_eq!(names(&reopened), ["Kept"]);
    assert!(!reopened.root().join(".staging").exists());
}

#[test]
fn reports_conflicts_between_turned_on_mods() {
    let (dir, mut library) = new_library();
    let low = dir.path().join("Low");
    write(&low, "materials/shared.vmt", "low");
    write(&low, "materials/Shared2.vmt", "low");
    write(&low, "materials/only_low.vmt", "low");
    let high = dir.path().join("High");
    write(&high, "materials/shared.vmt", "high");
    write(&high, "materials/shared2.vmt", "high");
    import(&mut library, &low);
    import(&mut library, &high); // goes on top

    let conflicts = library.conflicts().unwrap();
    let high_c = conflicts.get("high").unwrap();
    assert_eq!(high_c.overrides, [("low".to_owned(), 2)]);
    assert!(high_c.overridden_by.is_empty());
    assert_eq!(
        conflicts.get("low").unwrap().overridden_by,
        [("high".to_owned(), 2)]
    );

    library.set_enabled("high", false).unwrap();
    let conflicts = library.conflicts().unwrap();
    assert!(conflicts.get("low").is_none() && conflicts.get("high").is_none());
}

#[test]
fn builds_turned_on_mods_into_one_vpk() {
    let (dir, mut library) = new_library();
    let tf = fake_tf_dir(dir.path());
    let low = dir.path().join("Low");
    write(&low, "materials/shared.vmt", "low");
    write(&low, "sound/low.wav", "low");
    let high = dir.path().join("High");
    write(&high, "materials/shared.vmt", "high");
    write(&high, "models/high.mdl", "high");
    let off = dir.path().join("Off");
    write(&off, "cfg/off.cfg", "off");
    import(&mut library, &off);
    import(&mut library, &low);
    import(&mut library, &high);
    library.set_enabled("off", false).unwrap();
    // A stale sound cache from an earlier build.
    write(&tf, "custom/_fastload_dir.vpk.sound.cache", "stale");

    assert!(library.needs_build());
    let plan = library.build_plan();
    let report = plan.run(&tf).unwrap();
    library.mark_built(&plan, true).unwrap();
    assert_eq!(report.mods, 2);
    assert_eq!(report.overridden, 1);
    assert_eq!(report.bytes, 14);
    assert!(report.missing_materials.is_empty());
    assert!(!report.removed);
    assert!(report.gameinfo_patched);
    assert_eq!(report.precached_models, 0);
    // shared.vmt → VGUI preload resources + auto-preload cfg on top of mod files.
    assert!(report.vgui_materials >= 1);
    assert!(report.files > 3);
    assert!(!library.needs_build());

    let vpk = VpkReader::open(tf.join("custom").join(OUTPUT_NAME)).unwrap();
    vpk.verify_md5().unwrap();
    assert_eq!(
        vpk.read("materials/shared.vmt").unwrap(),
        b"high",
        "higher mod wins"
    );
    assert_eq!(vpk.read("sound/low.wav").unwrap(), b"low");
    assert!(!vpk.contains("cfg/off.cfg"), "turned-off mods aren't built");
    assert!(!tf.join("custom/_fastload_dir.vpk.sound.cache").exists());

    // Any change to what's turned on or its order needs a rebuild.
    library.move_to("low", 0).unwrap();
    assert!(library.needs_build());
}

#[test]
fn building_with_nothing_on_removes_the_vpk() {
    let (dir, mut library) = new_library();
    let tf = fake_tf_dir(dir.path());
    let src = dir.path().join("Mod");
    write(&src, "cfg/x.cfg", "x");
    import(&mut library, &src);
    library.build_plan().run(&tf).unwrap();
    assert!(tf.join("custom").join(OUTPUT_NAME).exists());
    write(&tf, "custom/someone_elses.vpk", "left alone");

    library.set_enabled("mod", false).unwrap();
    let report = library.build_plan().run(&tf).unwrap();
    assert!(report.removed);
    let left: Vec<_> = fs::read_dir(tf.join("custom"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, ["someone_elses.vpk"]);
}

#[test]
fn spots_casual_preloader() {
    let dir = tempfile::tempdir().unwrap();
    let tf = fake_tf_dir(dir.path());
    assert!(!casual_preloader_installed(&tf));
    write(&tf, "custom/_casual_preloader.vpk", "x");
    assert!(casual_preloader_installed(&tf));
}

#[test]
fn recognises_huds() {
    let (dir, library) = new_library();
    let hud = dir.path().join("Some HUD");
    write(&hud, "resource/ui/hudplayerhealth.res", "res");
    write(&hud, "scripts/hudlayout.res", "res");
    write(&hud, "materials/vgui/replay/thumbnails/x.vmt", "vmt");
    write(&hud, "materials/skybox/sky_hud_bg.vtf", "vtf");
    write(&hud, "info.vdf", "not kept");
    let layout_only = dir.path().join("Layout Tweak");
    write(&layout_only, "scripts/hudlayout.res", "res");
    let not_hud = dir.path().join("Scripts Only");
    write(&not_hud, "scripts/items/items_game.txt", "x");

    let kinds = |path: &Path| prepare_import(library.root(), path).unwrap().remove(0).kinds;
    // The HUD's own menu images count as part of the HUD; the sky doesn't.
    assert_eq!(kinds(&hud), [Kind::Hud, Kind::Skybox]);
    assert_eq!(kinds(&layout_only), [Kind::Hud]);
    assert_eq!(kinds(&not_hud), [Kind::Scripts]);
}

#[test]
fn labels_mods_by_what_they_change() {
    let (dir, library) = new_library();
    let label = |name: &str, files: &[&str]| {
        let src = dir.path().join(name);
        for file in files {
            write(&src, file, "x");
        }
        prepare_import(library.root(), &src).unwrap().remove(0).kinds
    };

    assert_eq!(label("Voice", &["sound/vo/scout_yes01.mp3"]), [Kind::VoiceLines]);
    assert_eq!(label("Hits", &["sound/ui/hitsound.wav", "sound/ui/killsound.wav"]), [Kind::Hitsounds]);
    assert_eq!(label("Guns", &["sound/weapons/shotgun_shoot.wav"]), [Kind::Sounds]);
    assert_eq!(label("Sky", &["materials/skybox/sky_day01_01bk.vtf"]), [Kind::Skybox]);
    assert_eq!(label("Cross", &["materials/vgui/crosshairs/dot.vtf"]), [Kind::Crosshairs]);
    assert_eq!(
        label("Hat", &[
            "models/player/items/scout/hat.mdl",
            "materials/models/workshop/player/items/scout/hat/hat.vtf",
        ]),
        [Kind::Cosmetics]
    );
    assert_eq!(
        label("Bat", &["models/weapons/c_models/c_bat.mdl", "materials/models/weapons/c_bat.vtf"]),
        [Kind::Weapons]
    );
    assert_eq!(
        label("Skins", &["materials/models/player/scout/scout_red.vtf"]),
        [Kind::Players]
    );
    assert_eq!(
        label("Anims", &[
            "models/weapons/c_models/c_scout_animations.mdl",
            "models/player/scout.ani",
        ]),
        [Kind::Animations]
    );
    assert_eq!(
        label("Props", &["models/props_farm/barrel.mdl", "materials/effects/glow.vmt"]),
        [Kind::Models, Kind::Textures]
    );
    assert_eq!(label("Maps", &["maps/cp_custom.bsp"]), [Kind::Other]);
}

#[test]
fn scan_finds_mods_in_custom_that_arent_in_the_library() {
    let (dir, mut library) = new_library();
    let tf = fake_tf_dir(dir.path());
    let custom = tf.join("custom");

    // Things the scan should list.
    let mut sounds = VpkWriter::new();
    sounds.add_bytes("sound/weapons/shot.wav", "wav").unwrap();
    sounds.write_single(custom.join("loud-guns.vpk")).unwrap();
    let mut split = VpkWriter::new();
    split.add_bytes("materials/x.vtf", "vtf").unwrap();
    split.write_split(custom.join("big pack_dir.vpk"), 1).unwrap();
    write(&custom, "Wrapped/Inner/models/x.mdl", "mdl");

    // Things it should skip: tool output, files TF2 makes itself, configs
    // other apps manage, HUDs, folders and VPKs without TF2 content, and
    // mods already in the library.
    write(&custom, "_fastload_dir.vpk", "ours");
    write(&custom, "_casual_preloader.vpk", "theirs");
    write(&custom, "loud-guns.vpk.sound.cache", "cache");
    write(&custom, "readme.txt", "hi");
    write(&custom, "workshop/readme.txt", "hi");
    write(&custom, "workshop/sound/sound.cache", "cache");
    write(&custom, "_VenomCrosshairsConfig/cfg/crosshairs.cfg", "cfg");
    write(&custom, "comfig-custom/cfg/overrides.cfg", "cfg");
    let mut comfig = VpkWriter::new();
    comfig.add_bytes("cfg/addons/flat-mouse.cfg", "m_rawinput 1").unwrap();
    comfig.write_single(custom.join("mastercomfig-flat-mouse.vpk")).unwrap();
    write(&custom, "my hud/resource/ui/hudplayerhealth.res", "res");
    write(&custom, "my hud/materials/vgui/x.vtf", "vtf");
    let mut hud_vpk = VpkWriter::new();
    hud_vpk.add_bytes("scripts/hudlayout.res", "res").unwrap();
    hud_vpk.write_single(custom.join("hud-in-a-vpk.vpk")).unwrap();
    write(&custom, "notes/todo.txt", "hi");
    let mut junk = VpkWriter::new();
    junk.add_bytes("readme.txt", "x").unwrap();
    junk.write_single(custom.join("junk.vpk")).unwrap();
    write(&custom, "Already Added/sound/x.wav", "wav");
    import(&mut library, &custom.join("Already Added"));

    let found = scan_custom(&tf, &library).unwrap();
    let names: Vec<_> = found.iter().map(|f| (f.name.as_str(), f.is_vpk)).collect();
    assert_eq!(names, [("Wrapped", false), ("big pack", true), ("loud-guns", true)]);
    assert_eq!(found[1].path, custom.join("big pack_dir.vpk"));

    for item in &found {
        import(&mut library, &item.path);
    }
    assert!(scan_custom(&tf, &library).unwrap().is_empty());
}

#[test]
fn leaves_tool_and_game_files_alone() {
    for name in [
        "workshop",
        "readme.txt",
        "_VenomCrosshairsConfig",
        "comfig-custom",
        "mastercomfig-base.vpk",
        "x.vpk.sound.cache",
        "_fastload_dir.vpk",
        "_casual_preloader.vpk",
    ] {
        assert!(is_left_alone(name), "{name}");
    }
    for name in ["crit", "loud-guns.vpk", "modworks_nohands.vpk"] {
        assert!(!is_left_alone(name), "{name}");
    }
}

#[test]
fn sound_caches_are_never_imported_or_packed() {
    let (dir, mut library) = new_library();
    let src = dir.path().join("Loud");
    write(&src, "sound/weapons/shot.wav", "wav");
    write(&src, "sound/sound.cache", "generated by TF2");
    import(&mut library, &src);
    assert_eq!(files_of(&library, "loud"), ["sound/weapons/shot.wav"]);
    assert_eq!(library.get("loud").unwrap().files, 1);

    // Even if one ends up in a mod folder, it isn't packed.
    write(&library.mod_dir("loud"), "sound/sound.cache", "x");
    assert_eq!(files_of(&library, "loud"), ["sound/weapons/shot.wav"]);
}

#[test]
fn remembers_where_mods_came_from_in_custom() {
    let (dir, mut library) = new_library();
    let src = dir.path().join("Crit");
    write(&src, "sound/crit.wav", "wav");
    let ids = import(&mut library, &src);
    assert!(library.custom_origins().is_empty());
    library.set_custom_origin(&ids, "crit").unwrap();
    assert_eq!(library.custom_origins(), ["crit"]);
    let reopened = Library::open(library.root()).unwrap();
    assert_eq!(reopened.get("crit").unwrap().custom_origin.as_deref(), Some("crit"));
    assert!(reopened.backup_dir().ends_with("tf-custom-backups"));
}

#[test]
fn moves_originals_out_of_custom_and_back() {
    let dir = tempfile::tempdir().unwrap();
    let tf = fake_tf_dir(dir.path());
    let custom = tf.join("custom");
    let backups = dir.path().join("backups");

    write(&custom, "crit/sound/crit.wav", "wav");
    write(&custom, "single.vpk", "vpk");
    write(&custom, "single.vpk.sound.cache", "cache");
    write(&custom, "pack_dir.vpk", "dir");
    write(&custom, "pack_000.vpk", "0");
    write(&custom, "pack_001.vpk", "1");
    write(&custom, "pack.vpk.sound.cache", "cache");
    write(&custom, "untouched.vpk", "stays");

    let names: Vec<String> =
        ["crit", "single.vpk", "pack_dir.vpk", "gone.vpk"].map(String::from).to_vec();
    let moved = move_originals(&tf, &names, &backups).unwrap();
    assert_eq!(moved, ["crit", "single.vpk", "pack_dir.vpk"], "missing items are skipped");
    let left: Vec<_> = fs::read_dir(&custom).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, ["untouched.vpk"], "archives and caches went too");

    let sets = list_backups(&backups);
    assert_eq!(sets.len(), 1);
    assert_eq!(sets[0].items, ["crit", "pack_dir.vpk", "single.vpk"]);

    // Something with the same name came back meanwhile: it stays in the backup.
    write(&custom, "single.vpk", "new");
    let (restored, kept) = restore(&sets[0], &tf).unwrap();
    assert_eq!(restored, ["crit", "pack_dir.vpk"]);
    assert_eq!(kept, ["single.vpk"]);
    assert_eq!(fs::read_to_string(custom.join("crit/sound/crit.wav")).unwrap(), "wav");
    assert!(custom.join("pack_001.vpk").exists());
    assert_eq!(fs::read_to_string(custom.join("single.vpk")).unwrap(), "new");
    assert_eq!(list_backups(&backups)[0].items, ["single.vpk"]);

    fs::remove_file(custom.join("single.vpk")).unwrap();
    let (restored, kept) = restore(&list_backups(&backups)[0], &tf).unwrap();
    assert_eq!((restored.len(), kept.len()), (1, 0));
    assert!(list_backups(&backups).is_empty(), "an emptied backup set is removed");
}

#[test]
fn scan_handles_a_missing_custom_folder() {
    let (dir, library) = new_library();
    let tf = dir.path().join("tf");
    fs::create_dir_all(&tf).unwrap();
    assert!(scan_custom(&tf, &library).unwrap().is_empty());
}

#[test]
fn saves_many_particle_choices_at_once() {
    let (dir, mut library) = new_library();
    let src = dir.path().join("Booms");
    write(&src, "particles/explosion.pcf", "pcf");
    import(&mut library, &src);
    let pick = |name: &str, removal: bool, selected: bool| {
        ("booms".to_owned(), "particles/explosion.pcf".to_owned(), name.to_owned(), removal, selected)
    };

    library
        .select_particles(&[pick("big_boom", false, false), pick("old_smoke", true, true)])
        .unwrap();
    let choices = &library.get("booms").unwrap().particles["particles/explosion.pcf"];
    assert!(choices.disabled.contains("big_boom"));
    assert!(choices.removed.contains("old_smoke"));
    let reopened = Library::open(library.root()).unwrap();
    assert_eq!(reopened.get("booms").unwrap().particles, library.get("booms").unwrap().particles);

    // Undoing both leaves no entry for the file.
    library
        .select_particles(&[pick("big_boom", false, true), pick("old_smoke", true, false)])
        .unwrap();
    assert!(library.get("booms").unwrap().particles.is_empty());
    // An unknown mod part-way through changes nothing.
    let bad = [pick("big_boom", false, false), ("nope".into(), "x".into(), "y".into(), false, true)];
    assert!(library.select_particles(&bad).is_err());
    assert!(library.get("booms").unwrap().particles.is_empty());
}

#[test]
fn imports_rar_and_7z() {
    let (dir, mut library) = new_library();
    let files = [
        ("Cool Sky/materials/skybox/sky_bk.vtf", "sky"),
        ("Cool Sky/sound/ui/hitsound.wav", "ding"),
    ];

    let rar = dir.path().join("Cool Sky.rar");
    let mut builder = rars::Builder::new(rars::ArchiveVersion::Rar50);
    for (name, data) in files {
        builder
            .add_bytes(name.as_bytes().to_vec(), data.as_bytes().to_vec(), None, None)
            .unwrap();
    }
    fs::write(&rar, builder.to_bytes().unwrap()).unwrap();

    let src = dir.path().join("src");
    for (name, data) in files {
        write(&src, name, data);
    }
    let seven = dir.path().join("Other Sky.7z");
    sevenz_rust2::compress_to_path(&src, &seven).unwrap();

    for (archive, name) in [(&rar, "Cool Sky"), (&seven, "Other Sky")] {
        let prepared = prepare_import(library.root(), archive).unwrap();
        assert_eq!(prepared.len(), 1, "{name}");
        let mut kinds = prepared[0].kinds.clone();
        kinds.sort();
        assert_eq!(kinds, [Kind::Skybox, Kind::Hitsounds], "{name}");
        assert_eq!(prepared[0].files, 2, "{name}");
        library.add(prepared).unwrap();
    }
    let sky = library.mod_dir(&library.mods()[0].id);
    assert_eq!(fs::read_to_string(sky.join("sound/ui/hitsound.wav")).unwrap(), "ding");
}

#[test]
fn rejects_damaged_archives() {
    let (dir, library) = new_library();
    for name in ["broken.rar", "broken.7z"] {
        let path = dir.path().join(name);
        fs::write(&path, b"not an archive").unwrap();
        assert!(import_err(&library, &path).contains("can't extract"), "{name}");
    }
    let path = dir.path().join("mod.tar");
    fs::write(&path, b"x").unwrap();
    assert!(import_err(&library, &path).contains(".rar, .7z"));
}

#[test]
fn labels_lightwarps_as_lightmaps() {
    let (dir, library) = new_library();
    let src = dir.path().join("Flat");
    write(&src, "materials/models/lightwarps/weapon_lightwarp.vtf", "x");
    write(&src, "materials/models/player/pyro/pyro_lightwarp.vtf", "x");
    let kinds = prepare_import(library.root(), &src).unwrap().remove(0).kinds;
    assert_eq!(kinds, [Kind::Lightmap]);
}

#[test]
fn fixes_remove_and_unnest_files() {
    use crate::check::{Fix, FixAction};
    let (dir, mut library) = new_library();
    let src = dir.path().join("Messy");
    write(&src, "materials/models/a.vmt", "\"VertexLitGeneric\" {}");
    write(&src, "materials/unused/b.vtf", "texture");
    write(&src, "sound/sound/c.wav", "wav");
    write(&src, "sound/d.wav", "wav");
    let id = import(&mut library, &src).remove(0);
    let before = library.get(&id).unwrap().updated;
    let fix = |action, files: &[&str]| Fix {
        label: "Fix".into(),
        action,
        files: files.iter().map(|f| f.to_string()).collect(),
        edits: Vec::new(),
    };

    let changed = library
        .fix(&id, &fix(FixAction::Remove, &["materials/unused/b.vtf"]))
        .unwrap();
    assert_eq!(changed, 1);
    let mod_dir = library.mod_dir(&id);
    assert!(!mod_dir.join("materials/unused").exists(), "empty folder left behind");

    library
        .fix(&id, &fix(FixAction::Unnest, &["sound/sound/c.wav"]))
        .unwrap();
    assert!(mod_dir.join("sound/c.wav").is_file());
    assert!(!mod_dir.join("sound/sound").exists());

    let m = library.get(&id).unwrap();
    assert_eq!(m.files, 3);
    assert!(m.updated > before, "a fix must flag a rebuild");

    // Removing everything is refused.
    let all = ["materials/models/a.vmt", "sound/c.wav", "sound/d.wav"];
    assert!(library.fix(&id, &fix(FixAction::Remove, &all)).is_err());
    assert_eq!(library.get(&id).unwrap().files, 3);

    // Taking a missing texture out of a material keeps its byte order mark.
    let vmt = mod_dir.join("materials/models/a.vmt");
    fs::write(
        &vmt,
        "\u{feff}\"VertexLitGeneric\"\n{\n\t\"$basetexture\" \"a/b\"\n\t\"$bumpmap\" \"gone\"\n}\n",
    )
    .unwrap();
    let edit = crate::check::vmt::TextureEdit {
        param: "$bumpmap".into(),
        texture: "gone".into(),
        to: None,
    };
    let mut take_out = fix(FixAction::MissingTextures, &["materials/models/a.vmt"]);
    take_out.edits = vec![("materials/models/a.vmt".into(), edit)];
    assert_eq!(library.fix(&id, &take_out).unwrap(), 1);
    assert_eq!(
        fs::read_to_string(&vmt).unwrap(),
        "\u{feff}\"VertexLitGeneric\"\n{\n\t\"$basetexture\" \"a/b\"\n}\n"
    );
    // Done already: nothing changes.
    assert_eq!(library.fix(&id, &take_out).unwrap(), 0);
}

/// TF2's VMT for one face of a sky.
fn stock_sky_vmt(sky: &str, face: &str) -> String {
    format!(
        "\"Sky\"\n{{\n\t\"$hdrbasetexture\" \"skybox/{sky}{face}\"\n\t\"$nofog\" \"1\"\n\t\"$basetexture\" \"skybox/{sky}{face}\"\n\t\"%keywords\" \"tf\"\n}}\n"
    )
}

#[test]
fn skybox_mods_can_replace_every_sky() {
    let (dir, mut library) = new_library();
    let tf = fake_tf_dir(dir.path());
    let mut stock = VpkWriter::new();
    for sky in ["sky_a", "sky_a_hdr", "sky_b", "sky_b_hdr"] {
        for face in ["up", "dn", "lf", "rt", "ft", "bk"] {
            stock
                .add_bytes(
                    &format!("materials/skybox/{sky}{face}.vmt"),
                    stock_sky_vmt(sky, face),
                )
                .unwrap();
        }
    }
    stock
        .add_bytes("materials/skybox/cloud001a.vmt", "\"UnlitGeneric\" {}")
        .unwrap();
    stock.write_split(tf.join("tf2_misc_dir.vpk"), 1 << 20).unwrap();

    // A sky_a mod with every face's texture but dn's.
    let night = dir.path().join("Night Sky");
    for face in ["up", "lf", "rt", "ft", "bk"] {
        write(&night, &format!("materials/skybox/sky_a{face}.vtf"), "vtf");
    }
    import(&mut library, &night);
    assert!(library.skybox_everywhere(), "on by default");

    let output = || VpkReader::open(tf.join("custom").join(OUTPUT_NAME)).unwrap();
    let text = |vpk: &VpkReader, path: &str| String::from_utf8(vpk.read(path).unwrap()).unwrap();

    let report = library.build_plan().run(&tf).unwrap();
    assert_eq!(report.sky_everywhere.as_deref(), Some("sky_a"));
    let vpk = output();
    // Every sky's faces, HDR ones too, show sky_a's.
    for sky in ["sky_a", "sky_a_hdr", "sky_b", "sky_b_hdr"] {
        assert!(
            text(&vpk, &format!("materials/skybox/{sky}up.vmt"))
                .contains("\"console/skybox/sky_aup\""),
            "{sky}"
        );
    }
    // dn isn't in the mod, so every sky gets TF2's own sky_a dn.
    assert!(text(&vpk, "materials/skybox/sky_bdn.vmt").contains("\"skybox/sky_adn\""));
    // Skybox props stay as they are.
    assert!(!vpk.contains("materials/skybox/cloud001a.vmt"));

    // Off: only sky_a changes, plus its HDR faces.
    library.mark_built(&library.build_plan(), true).unwrap();
    library.set_skybox_everywhere(false).unwrap();
    assert!(library.needs_build(), "the setting changes what Apply makes");
    let report = library.build_plan().run(&tf).unwrap();
    assert_eq!(report.sky_everywhere, None);
    let vpk = output();
    assert!(text(&vpk, "materials/skybox/sky_a_hdrup.vmt").contains("console/skybox/sky_aup"));
    assert!(!vpk.contains("materials/skybox/sky_bup.vmt"));
    assert!(!vpk.contains("materials/skybox/sky_b_hdrup.vmt"));

    // The setting is saved with the library.
    let reopened = Library::open(library.root()).unwrap();
    assert!(!reopened.skybox_everywhere());
}

#[test]
fn notices_tf2_updates_since_the_last_apply() {
    let (dir, mut library) = new_library();
    let tf = fake_tf_dir(dir.path());
    let mut stock = VpkWriter::new();
    stock.add_bytes("scripts/game_sounds.txt", "v1").unwrap();
    stock.write_split(tf.join("tf2_misc_dir.vpk"), 1 << 20).unwrap();
    let mods = dir.path().join("Mod");
    write(&mods, "materials/x.vmt", "x");
    import(&mut library, &mods);

    // Nothing applied yet: nothing to compare with.
    let files = check_tf2_files(&tf, library.built_for_tf2(), true).unwrap();
    assert!(!files.updated);
    assert_eq!(files.gameinfo, Some(gameinfo::State::Stock));

    let plan = library.build_plan();
    let report = plan.run(&tf).unwrap();
    library.mark_built(&plan, true).unwrap();
    library.note_tf2_version(report.tf2_version).unwrap();
    let files = check_tf2_files(&tf, library.built_for_tf2(), true).unwrap();
    assert!(!files.updated);
    assert_eq!(files.gameinfo, Some(gameinfo::State::Patched));
    assert!(files.reverted.is_empty());

    // A TF2 update rewrites tf2_misc_dir.vpk.
    let mut update = VpkWriter::new();
    update.add_bytes("scripts/game_sounds.txt", "v2, longer").unwrap();
    update.write_split(tf.join("tf2_misc_dir.vpk"), 1 << 20).unwrap();
    let reopened = Library::open(library.root()).unwrap();
    assert!(check_tf2_files(&tf, reopened.built_for_tf2(), true).unwrap().updated);
}

#[test]
fn competitive_mode_keeps_only_allowed_mods_and_puts_tf2_back() {
    let (dir, mut library) = new_library();
    let tf = fake_tf_dir(dir.path());
    let mut stock = VpkWriter::new();
    stock.add_bytes("scripts/game_sounds.txt", "v1").unwrap();
    stock.write_split(tf.join("tf2_misc_dir.vpk"), 1 << 20).unwrap();

    let hitsound = dir.path().join("Hitsound");
    write(&hitsound, "sound/ui/hitsound.wav", "ding");
    let skin = dir.path().join("Skin");
    write(&skin, "models/player/scout.mdl", "model");
    write(&skin, "materials/models/player/scout/scout_red.vmt", "skin");
    let hitsound = import(&mut library, &hitsound)[0].clone();
    let skin = import(&mut library, &skin)[0].clone();
    assert!(library.get(&hitsound).unwrap().kept_in_competitive());
    assert!(!library.get(&skin).unwrap().kept_in_competitive());

    // A casual Apply first: gameinfo.txt and the loose include models change.
    let plan = library.build_plan();
    plan.run(&tf).unwrap();
    library.mark_built(&plan, true).unwrap();
    assert_eq!(gameinfo::state(&tf).unwrap(), gameinfo::State::Patched);
    assert!(!library.applied_competitive());

    library.set_competitive(true).unwrap();
    assert!(library.needs_build(), "the switch takes effect on Apply");
    let plan = library.build_plan();
    let report = plan.run(&tf).unwrap();
    library.mark_built(&plan, true).unwrap();
    assert!(library.applied_competitive());
    assert_eq!(report.mods, 1);
    assert!(report.competitive.as_ref().unwrap().gameinfo);
    assert_eq!(gameinfo::state(&tf).unwrap(), gameinfo::State::Stock);
    assert!(!tf.join("models/fastload/precache.mdl").exists());

    let vpk = VpkReader::open(tf.join("custom").join(OUTPUT_NAME)).unwrap();
    assert!(vpk.contains("sound/ui/hitsound.wav"));
    assert!(!vpk.contains("models/player/scout.mdl"));
    assert!(!vpk.contains(autoload::CFG), "no preload, which bypasses sv_pure");
    // Nothing Steam could put back, and no update to apply for.
    let files = check_tf2_files(&tf, library.built_for_tf2(), false).unwrap();
    assert!(files.reverted.is_empty() && !files.updated);

    // The mods' own switches were never touched.
    assert!(library.get(&skin).unwrap().enabled);
    // Choosing to keep a mod overrides the guess.
    library.keep_in_competitive(&skin, Some(true)).unwrap();
    library.keep_in_competitive(&hitsound, Some(false)).unwrap();
    assert!(library.needs_build());
    let plan = library.build_plan();
    plan.run(&tf).unwrap();
    let vpk = VpkReader::open(tf.join("custom").join(OUTPUT_NAME)).unwrap();
    assert!(vpk.contains("models/player/scout.mdl"));
    assert!(!vpk.contains("sound/ui/hitsound.wav"));

    // Off again: everything is back for casual, and it's all saved.
    library.set_competitive(false).unwrap();
    let reopened = Library::open(library.root()).unwrap();
    assert!(!reopened.competitive());
    assert_eq!(reopened.get(&skin).unwrap().competitive, Some(true));
    reopened.build_plan().run(&tf).unwrap();
    assert_eq!(gameinfo::state(&tf).unwrap(), gameinfo::State::Patched);
}

#[test]
fn leagues_allow_huds_crosshairs_and_hitsounds() {
    assert!(allowed_by_leagues(&[Kind::Hitsounds]));
    assert!(allowed_by_leagues(&[Kind::Crosshairs, Kind::Hud]));
    assert!(!allowed_by_leagues(&[Kind::Hitsounds, Kind::Sounds]));
    assert!(!allowed_by_leagues(&[Kind::Textures]));
    assert!(!allowed_by_leagues(&[]));
}

#[test]
fn each_profile_has_its_own_mods() {
    let (dir, mut library) = new_library();
    let add = |library: &mut Library, name: &str| {
        let path = dir.path().join(name);
        write(&path, &format!("materials/{name}.vmt"), name);
        import(library, &path)[0].clone()
    };
    let sniper = add(&mut library, "Sniper");
    let shared = add(&mut library, "Shared");
    assert_eq!(library.active_profile(), "Main");
    assert_eq!(names(&library), ["Shared", "Sniper"]);

    // A new profile starts empty, and mods come in from another one.
    library.create_profile(" Spy ").unwrap();
    assert_eq!(library.active_profile(), "Spy");
    assert!(library.mods().is_empty());
    assert!(library.create_profile("spy").is_err(), "names are unique");
    assert!(library.create_profile("  ").is_err());
    assert_eq!(library.add_from_profiles(std::slice::from_ref(&shared)).unwrap(), 1);
    let spy = add(&mut library, "Spy watch");
    assert_eq!(names(&library), ["Spy watch", "Shared"]);
    library.set_enabled(&shared, false).unwrap();

    // Each keeps its own list, order and switches.
    library.switch_profile("Main").unwrap();
    assert_eq!(names(&library), ["Shared", "Sniper"]);
    assert!(library.mods().iter().all(|m| m.enabled));
    assert_eq!(library.other_profiles_with(&shared), ["Spy"]);
    assert_eq!(library.all_mods().count(), 3);
    assert!(library.get(&spy).is_some());
    // Only Main has Sniper, so removing it deletes it.
    library.remove(&sniper).unwrap();
    assert!(!library.mod_dir(&sniper).exists());
    // Spy still has Shared, so removing it here keeps its files.
    library.remove(&shared).unwrap();
    assert!(library.mod_dir(&shared).exists());
    assert!(library.mods().is_empty());

    // Adding a mod another profile has brings it in, not a copy.
    let again = add(&mut library, "Spy watch");
    assert_eq!(again, spy);
    assert_eq!(library.all_mods().count(), 2);

    library.rename_profile("Spy", "Spy mods").unwrap();
    assert!(library.rename_profile("Spy mods", "MAIN").is_err());
    let reopened = Library::open(library.root()).unwrap();
    assert_eq!(reopened.active_profile(), "Main");
    assert_eq!(names(&reopened), ["Spy watch"]);
    assert_eq!(reopened.profile_mods("Spy mods").len(), 2);

    // Deleting a profile deletes the mods only it had.
    library.switch_profile("Spy mods").unwrap();
    assert_eq!(names(&library), ["Spy watch", "Shared"]);
    assert!(!library.get(&shared).unwrap().enabled);
    assert_eq!(library.mods_only_in("Spy mods").len(), 1);
    assert_eq!(library.delete_profile("Spy mods").unwrap(), 1);
    assert_eq!(library.active_profile(), "Main");
    assert!(!library.mod_dir(&shared).exists());
    assert_eq!(names(&library), ["Spy watch"]);
    assert!(library.delete_profile("Main").is_err(), "one profile always stays");
}

#[test]
fn old_libraries_get_a_profile_with_every_mod() {
    let (dir, mut library) = new_library();
    let path = dir.path().join("A");
    write(&path, "materials/a.vmt", "a");
    import(&mut library, &path);
    // As saved before profiles existed.
    let file = library.root().join("library.json");
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    json.as_object_mut().unwrap().remove("profiles");
    json.as_object_mut().unwrap().remove("active_profile");
    fs::write(&file, serde_json::to_vec(&json).unwrap()).unwrap();

    let reopened = Library::open(library.root()).unwrap();
    assert_eq!(reopened.active_profile(), "Main");
    assert_eq!(names(&reopened), ["A"]);
}

#[test]
fn notices_when_the_vpk_is_deleted() {
    let (dir, mut library) = new_library();
    let tf = fake_tf_dir(dir.path());
    let mut stock = VpkWriter::new();
    stock.add_bytes("scripts/game_sounds.txt", "v1").unwrap();
    stock.write_split(tf.join("tf2_misc_dir.vpk"), 1 << 20).unwrap();
    let path = dir.path().join("Mod");
    write(&path, "materials/x.vmt", "x");
    import(&mut library, &path);

    let plan = library.build_plan();
    let report = plan.run(&tf).unwrap();
    library.mark_built(&plan, !report.removed).unwrap();
    assert!(!library.vpk_missing(&tf));

    fs::remove_file(tf.join("custom/_fastload_000.vpk")).unwrap();
    assert!(library.vpk_missing(&tf));
    assert!(Library::open(library.root()).unwrap().vpk_missing(&tf), "saved");
    // Libraries from before Fastload kept track notice too.
    let file = library.root().join("library.json");
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    json.as_object_mut().unwrap().remove("wrote_vpk").unwrap();
    fs::write(&file, serde_json::to_vec(&json).unwrap()).unwrap();
    assert!(Library::open(library.root()).unwrap().vpk_missing(&tf), "inferred");

    // An Apply with nothing on leaves no VPK, and that's expected.
    library.set_enabled(&library.mods()[0].id.clone(), false).unwrap();
    let plan = library.build_plan();
    let report = plan.run(&tf).unwrap();
    library.mark_built(&plan, !report.removed).unwrap();
    assert!(report.removed);
    assert!(!library.vpk_missing(&tf));
}
