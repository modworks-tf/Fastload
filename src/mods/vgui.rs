//! Keep materials loaded on casual by referencing them from the main menu HUD.
//!
//! Off-screen `ImagePanel`s under `MainMenuOverride` force TF2 to hold those
//! materials in memory. Cueki's preloader does the same. Panels come from:
//!
//! - the materials in the user's enabled mods, nearly all of them;
//! - the skybox VMTs Apply writes (see `relocate.rs`), which are among those;
//! - everything else in `tf/custom` (HUDs, other mods), picked by cueki's
//!   preload groups: backpack icons, war paints, skyboxes and map materials;
//! - cueki's stock list: TF2's own objective, flag and class icons, which
//!   are preloaded whether or not anything in `tf/custom` replaces them.
//!
//! The groups only look at custom content on purpose: a material that's
//! only in TF2's own VPKs is the stock one, which needs no holding.
//! Materials cueki found cause trouble when preloaded are always left out.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use anyhow::Result;

use crate::vpk::{VpkReader, VpkWriter};

/// Written into the Apply VPK; `#base`d by [`VGUIPRELOAD`].
pub const GENERATED: &str = "resource/ui/vguipreload_generated.res";
/// Thin wrapper so mainmenuoverride can `#base` a stable name.
pub const VGUIPRELOAD: &str = "resource/ui/vguipreload.res";
/// Minimal main-menu file that pulls in the preload panel (no full HUD).
pub const MAINMENU: &str = "resource/ui/mainmenuoverride.res";

/// Paths relative to `materials/`, no extension (e.g. `skybox/sky_tf2_01_up`).
pub fn material_key(vpk_path: &str) -> Option<String> {
    let path = vpk_path.replace('\\', "/").to_ascii_lowercase();
    let rest = path.strip_prefix("materials/")?;
    let stem = rest
        .strip_suffix(".vmt")
        .or_else(|| rest.strip_suffix(".vtf"))?;
    if stem.is_empty() || stem.contains("..") {
        return None;
    }
    Some(stem.to_owned())
}

/// Cueki's `VGUI_PRELOAD_GROUPS`: (include, exclude) patterns over material
/// keys, where `*` matches anything, `/` included.
const GROUPS: [(&[&str], &[&str]); 4] = [
    // Backpack icons.
    (
        &[
            "backpack/flaregun_*",
            "backpack/*weapons/*",
            "backpack/items/*",
            "backpack/player/items/mvm_loot/*/fob_*",
            "backpack/player/items/sniper/knife_shield*",
            "backpack/workshop/player/items/sniper/croc_shield/*",
            "backpack/workshop/player/items/sniper/xms_sniper_commandobackpack/*",
        ],
        &[],
    ),
    // War paints.
    (
        &[
            "patterns/*",
            "models/*weapons/*/p_*",
            "models/weapons/c_models/weartest/*",
            "models/weapons/stattrack/*",
        ],
        &[],
    ),
    // Skyboxes.
    (&["skybox/*"], &[]),
    // Map materials.
    (
        &[
            "brick/*",
            "concrete/*",
            "console/*",
            "cp_bloodstained/*",
            "cp_manor/*",
            "cp_mountainlab/*",
            "decals/*",
            "detail/*",
            "dev/*",
            "effects/*",
            "egypt/*",
            "harvest/*",
            "koth_viaduct_event/*",
            "medieval/*",
            "nature/*",
            "overlays/*",
            "pl_barnblitz/*",
            "pl_hoodoo/*",
            "props/*",
            "signs/*",
            "swamp/*",
            "tile/*",
            "winter/*",
            "wood/*",
            "models/flag/*",
            "models/items/*",
            "models/props_2fort/*",
            "models/props_badlands/*",
            "models/props_farm/*",
            "models/props_foliage/*",
            "models/props_forest/*",
            "models/props_gameplay/*",
            "models/props_halloween/*",
            "models/props_hydro/*",
            "models/props_manor/*",
            "models/props_medieval/*",
            "models/props_mining/*",
            "models/props_powerhouse/*",
            "models/props_spytech/*",
            "models/props_swamp/*",
            "models/props_trainyard/*",
            "models/props_vehicles/*",
            "models/props_well/*",
        ],
        &[
            "effects/workshop/boil_*",
            "effects/workshop/cor_sparkle2",
            "effects/workshop/crowstar",
            "effects/workshop/fable_feathers3",
            "effects/workshop/magicsparkle",
            "effects/workshop/null",
            "effects/workshop/radioactive/*",
            "effects/workshop/ray_simple",
            "effects/workshop/scaredsouls/*",
            "effects/workshop/smokelit2_depthblend",
            "effects/workshop/spirits/*",
            "effects/workshop/twirl",
            "effects/workshop/waste_unusual_floor_*",
            "models/items/australium_bar_*",
            "models/items/bullion*",
            "models/items/cash_pile",
            "models/items/crystal_ball_*",
            "models/items/festivizer_wire",
            "models/items/item_selfillum",
            "models/items/paintkit_tool/*",
            "models/items/staple_gun*",
            "models/items/target_duck*",
        ],
    ),
];

/// Cueki's `VGUI_PRELOAD_EXCLUDE`: never preloaded.
const NEVER: [&str; 4] = [
    "models/props_halloween/misfortune_sign_flicker",
    "models/props_mining/track_lighting_blue",
    "models/props_mining/track_lighting_red",
    "swamp/water/water_murky",
];

/// Cueki's stock preload list (`backup/resource/ui/vguipreload.res`, which
/// `#base`s the generated groups): TF2's own objective, payload, flag and
/// class icons and portraits. They're in every TF2 install, so scanning
/// `tf/custom` would miss them unless a HUD replaces them; they're always
/// preloaded, so whichever copy TF2 loads at the menu, a HUD's or its own,
/// stays. Paths as cueki writes them, some with `.vmt`.
const STOCK: [&str; 149] = [
    "sprites/obj_icons/icon_obj_white",
    "sprites/obj_icons/icon_obj_blu",
    "sprites/obj_icons/icon_obj_blu_locked",
    "sprites/obj_icons/icon_obj_red",
    "sprites/obj_icons/icon_obj_red_locked",
    "sprites/obj_icons/icon_obj_neutral",
    "sprites/obj_icons/icon_obj_neutral_locked",
    "sprites/obj_icons/icon_obj_1_blu",
    "sprites/obj_icons/icon_obj_1_blu_locked",
    "sprites/obj_icons/icon_obj_1_red",
    "sprites/obj_icons/icon_obj_1_red_locked",
    "sprites/obj_icons/icon_obj_1_neutral",
    "sprites/obj_icons/icon_obj_1_neutral_locked",
    "sprites/obj_icons/icon_obj_2_blu",
    "sprites/obj_icons/icon_obj_2_blu_locked",
    "sprites/obj_icons/icon_obj_2_red",
    "sprites/obj_icons/icon_obj_2_red_locked",
    "sprites/obj_icons/icon_obj_2_neutral",
    "sprites/obj_icons/icon_obj_2_neutral_locked",
    "sprites/obj_icons/icon_obj_3_blu",
    "sprites/obj_icons/icon_obj_3_blu_locked",
    "sprites/obj_icons/icon_obj_3_red",
    "sprites/obj_icons/icon_obj_3_red_locked",
    "sprites/obj_icons/icon_obj_3_neutral",
    "sprites/obj_icons/icon_obj_3_neutral_locked",
    "sprites/obj_icons/icon_obj_4_blu",
    "sprites/obj_icons/icon_obj_4_blu_locked",
    "sprites/obj_icons/icon_obj_4_red",
    "sprites/obj_icons/icon_obj_4_red_locked",
    "sprites/obj_icons/icon_obj_4_neutral",
    "sprites/obj_icons/icon_obj_4_neutral_locked",
    "sprites/obj_icons/icon_obj_5_blu",
    "sprites/obj_icons/icon_obj_5_blu_locked",
    "sprites/obj_icons/icon_obj_5_red",
    "sprites/obj_icons/icon_obj_5_red_locked",
    "sprites/obj_icons/icon_obj_5_neutral",
    "sprites/obj_icons/icon_obj_5_neutral_locked",
    "sprites/obj_icons/icon_obj_a",
    "sprites/obj_icons/icon_obj_b",
    "sprites/obj_icons/icon_obj_c",
    "sprites/obj_icons/icon_obj_d",
    "sprites/obj_icons/icon_obj_e",
    "sprites/obj_icons/icon_obj_blu_mannhattan_locked",
    "hud/cart_alert",
    "hud/cart_arrow_left",
    "hud/cart_arrow_right",
    "hud/cart_blocked",
    "hud/cart_point_blue",
    "hud/cart_point_blue_opaque",
    "hud/cart_point_neutral",
    "hud/cart_point_neutral_opaque",
    "hud/cart_point_red",
    "hud/cart_point_red_opaque",
    "hud/objectives_flagpanel_carried_blue",
    "hud/objectives_flagpanel_carried_red",
    "hud/objectives_flagpanel_ico_flag_home",
    "hud/objectives_flagpanel_ico_flag_dropped",
    "hud/objectives_flagpanel_ico_flag_moving",
    "vgui/maps/menu_thumb_missing",
    "hud/class_demoblue.vmt",
    "hud/class_demored.vmt",
    "hud/class_engiblue.vmt",
    "hud/class_engired.vmt",
    "hud/class_heavyblue.vmt",
    "hud/class_heavyred.vmt",
    "hud/class_medicblue.vmt",
    "hud/class_medicred.vmt",
    "hud/class_pyroblue.vmt",
    "hud/class_pyrored.vmt",
    "hud/class_scoutblue.vmt",
    "hud/class_scoutred.vmt",
    "hud/class_sniperblue.vmt",
    "hud/class_sniperred.vmt",
    "hud/class_soldierblue.vmt",
    "hud/class_soldierred.vmt",
    "hud/class_spyblue.vmt",
    "hud/class_spyred.vmt",
    "hud/class_demoblue_halfcloak.vmt",
    "hud/class_demored_halfcloak.vmt",
    "hud/class_engiblue_halfcloak.vmt",
    "hud/class_engired_halfcloak.vmt",
    "hud/class_heavyblue_halfcloak.vmt",
    "hud/class_heavyred_halfcloak.vmt",
    "hud/class_medicblue_halfcloak.vmt",
    "hud/class_medicred_halfcloak.vmt",
    "hud/class_pyroblue_halfcloak.vmt",
    "hud/class_pyrored_halfcloak.vmt",
    "hud/class_scoutblue_halfcloak.vmt",
    "hud/class_scoutred_halfcloak.vmt",
    "hud/class_sniperblue_halfcloak.vmt",
    "hud/class_sniperred_halfcloak.vmt",
    "hud/class_soldierblue_halfcloak.vmt",
    "hud/class_soldierred_halfcloak.vmt",
    "hud/class_spyblue_halfcloak.vmt",
    "hud/class_spyred_halfcloak.vmt",
    "hud/class_demoblue_cloak.vmt",
    "hud/class_demored_cloak.vmt",
    "hud/class_engiblue_cloak.vmt",
    "hud/class_engired_cloak.vmt",
    "hud/class_heavyblue_cloak.vmt",
    "hud/class_heavyred_cloak.vmt",
    "hud/class_medicblue_cloak.vmt",
    "hud/class_medicred_cloak.vmt",
    "hud/class_pyroblue_cloak.vmt",
    "hud/class_pyrored_cloak.vmt",
    "hud/class_scoutblue_cloak.vmt",
    "hud/class_scoutred_cloak.vmt",
    "hud/class_sniperblue_cloak.vmt",
    "hud/class_sniperred_cloak.vmt",
    "hud/class_soldierblue_cloak.vmt",
    "hud/class_soldierred_cloak.vmt",
    "hud/class_spyblue_cloak.vmt",
    "hud/class_spyred_cloak.vmt",
    "vgui/class_portraits/demoman_alpha.vmt",
    "vgui/class_portraits/demoman_blue_alpha.vmt",
    "vgui/class_portraits/demoman_grey_alpha.vmt",
    "vgui/class_portraits/demoman_blue_grey_alpha.vmt",
    "vgui/class_portraits/engineer_alpha.vmt",
    "vgui/class_portraits/engineer_blue_alpha.vmt",
    "vgui/class_portraits/engineer_grey_alpha.vmt",
    "vgui/class_portraits/engineer_blue_grey_alpha.vmt",
    "vgui/class_portraits/heavy_alpha.vmt",
    "vgui/class_portraits/heavy_blue_alpha.vmt",
    "vgui/class_portraits/heavy_grey_alpha.vmt",
    "vgui/class_portraits/heavy_blue_grey_alpha.vmt",
    "vgui/class_portraits/medic_alpha.vmt",
    "vgui/class_portraits/medic_blue_alpha.vmt",
    "vgui/class_portraits/medic_grey_alpha.vmt",
    "vgui/class_portraits/medic_blue_grey_alpha.vmt",
    "vgui/class_portraits/pyro_alpha.vmt",
    "vgui/class_portraits/pyro_blue_alpha.vmt",
    "vgui/class_portraits/pyro_grey_alpha.vmt",
    "vgui/class_portraits/pyro_blue_grey_alpha.vmt",
    "vgui/class_portraits/scout_alpha.vmt",
    "vgui/class_portraits/scout_blue_alpha.vmt",
    "vgui/class_portraits/scout_grey_alpha.vmt",
    "vgui/class_portraits/scout_blue_grey_alpha.vmt",
    "vgui/class_portraits/sniper_alpha.vmt",
    "vgui/class_portraits/sniper_blue_alpha.vmt",
    "vgui/class_portraits/sniper_grey_alpha.vmt",
    "vgui/class_portraits/sniper_blue_grey_alpha.vmt",
    "vgui/class_portraits/soldier_alpha.vmt",
    "vgui/class_portraits/soldier_blue_alpha.vmt",
    "vgui/class_portraits/soldier_grey_alpha.vmt",
    "vgui/class_portraits/soldier_blue_grey_alpha.vmt",
    "vgui/class_portraits/spy_alpha.vmt",
    "vgui/class_portraits/spy_blue_alpha.vmt",
    "vgui/class_portraits/spy_grey_alpha.vmt",
    "vgui/class_portraits/spy_blue_grey_alpha.vmt",
];

/// `fnmatchcase` with only `*`, which matches any run of characters.
fn glob(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else {
        return rest.is_empty();
    };
    for part in middle {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.len() >= last.len() && rest.ends_with(last)
}

/// Materials cueki found cause trouble when preloaded.
fn excluded(key: &str) -> bool {
    NEVER.contains(&key)
        || GROUPS
            .iter()
            .any(|(_, exclude)| exclude.iter().any(|p| glob(p, key)))
}

/// Whether a material from `tf/custom` (not one of the user's mods) is
/// preloaded: only what cueki's groups pick.
pub fn in_groups(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    !excluded(&key)
        && GROUPS
            .iter()
            .any(|(include, _)| include.iter().any(|p| glob(p, &key)))
}

/// Whether a material from one of the user's enabled mods is preloaded:
/// all of them, except debug and menu UI materials (backpack icons are
/// kept) and the ones cueki found cause trouble.
pub fn wants(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    if excluded(&k) || k.starts_with("debug/") {
        return false;
    }
    !k.starts_with("vgui/") || k.contains("backpack")
}

/// Materials in everything in `tf/custom` except Fastload's own VPK and
/// cueki's: loose folders and VPKs alike.
pub fn custom_folder_materials(tf_dir: &Path) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    let Ok(listing) = fs::read_dir(tf_dir.join("custom")) else {
        return keys;
    };
    for entry in listing.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("_fastload") || lower.starts_with("_casual_preloader") {
            continue;
        }
        if path.is_dir() {
            // Any case of "materials".
            for sub in fs::read_dir(&path).into_iter().flatten().flatten() {
                if sub
                    .file_name()
                    .to_string_lossy()
                    .eq_ignore_ascii_case("materials")
                {
                    walk_materials(&sub.path(), &sub.path(), &mut keys);
                }
            }
        } else if lower.ends_with(".vpk") && !is_numbered_archive(&lower) {
            match VpkReader::open(&path) {
                Ok(vpk) => keys.extend(vpk.paths().filter_map(material_key)),
                Err(e) => log::warn!("couldn't read {name} for the menu preload: {e:#}"),
            }
        }
    }
    keys
}

/// `foo_000.vpk`: data for `foo_dir.vpk`, not a VPK of its own.
fn is_numbered_archive(name: &str) -> bool {
    name.strip_suffix(".vpk")
        .and_then(|stem| stem.rsplit_once('_'))
        .is_some_and(|(_, n)| n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit()))
}

fn walk_materials(dir: &Path, root: &Path, keys: &mut BTreeSet<String>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_materials(&path, root, keys);
        } else if let Ok(rel) = path.strip_prefix(root)
            && let Some(key) = material_key(&format!("materials/{}", rel.to_string_lossy()))
        {
            keys.insert(key);
        }
    }
}

/// Build the three resource files and add them to the VPK.
///
/// `mod_keys` are the enabled mods' materials (and the skybox VMTs Apply
/// writes), `custom_keys` those from the rest of `tf/custom`, both relative
/// to `materials/` without extension. Cueki's stock list ([`STOCK`]) is
/// always added. Returns how many materials got an ImagePanel.
pub fn add_to_vpk(
    writer: &mut VpkWriter,
    mod_keys: &BTreeSet<String>,
    custom_keys: &BTreeSet<String>,
) -> Result<usize> {
    let all: BTreeSet<String> = mod_keys
        .iter()
        .filter(|k| wants(k))
        .chain(custom_keys.iter().filter(|k| in_groups(k)))
        .cloned()
        .collect();

    // The stock list first, minus what the mods or tf/custom list already.
    let stock = STOCK.iter().copied().filter(|path| {
        let key = path.strip_suffix(".vmt").unwrap_or(path);
        !all.contains(key)
    });
    let keys: Vec<&str> = stock.chain(all.iter().map(String::as_str)).collect();

    let mut body = String::new();
    body.push_str(
        "\"Resource/UI/MainMenuOverride.res\"\n\
         {\n\
         \t\"PreloadPanel\"\n\
         \t{\n\
         \t\t\"ControlName\"\t\"EditablePanel\"\n\
         \t\t\"fieldName\"\t\"PreloadPanel\"\n\
         \t\t\"xpos\"\t\"6969\"\n\
         \t\t\"visible\"\t\"1\"\n",
    );

    for (i, key) in keys.iter().enumerate() {
        let name = key.rsplit('/').next().unwrap_or(key).trim_end_matches(".vmt");
        // Keep field names short and valid; skybox/warpaint paths can be long.
        let field = format!("fl_{i}_{name}");
        let _ = write!(
            body,
            "\t\t\"{field}\"\n\
             \t\t{{\n\
             \t\t\t\"ControlName\"\t\"ImagePanel\"\n\
             \t\t\t\"visible\"\t\"1\"\n\
             \t\t\t\"image\"\t\"../{key}\"\n\
             \t\t}}\n"
        );
    }

    body.push_str("\t}\n}\n");
    writer.add_bytes(GENERATED, body.into_bytes())?;

    let wrapper = "\
#base \"vguipreload_generated.res\"\n\
\"Resource/UI/MainMenuOverride.res\"\n\
{\n\
}\n";
    writer.add_bytes(VGUIPRELOAD, wrapper.as_bytes().to_vec())?;

    // Users with a custom HUD that already ships mainmenuoverride.res need to
    // add `#base "vguipreload.res"` there themselves (or load our file last).
    let mainmenu = "\
#base \"vguipreload.res\"\n\
\"Resource/UI/MainMenuOverride.res\"\n\
{\n\
\t\"MainMenuOverride\"\n\
\t{\n\
\t\t\"fieldName\"\t\"MainMenuOverride\"\n\
\t\t\"visible\"\t\"1\"\n\
\t\t\"enabled\"\t\"1\"\n\
\t\t\"xpos\"\t\"0\"\n\
\t\t\"ypos\"\t\"0\"\n\
\t\t\"zpos\"\t\"0\"\n\
\t\t\"wide\"\t\"f0\"\n\
\t\t\"tall\"\t\"480\"\n\
\t}\n\
}\n";
    writer.add_bytes(MAINMENU, mainmenu.as_bytes().to_vec())?;

    Ok(keys.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn material_key_from_vmt_and_vtf() {
        assert_eq!(
            material_key("materials/skybox/sky_up.vmt").as_deref(),
            Some("skybox/sky_up")
        );
        assert_eq!(
            material_key("Materials\\Props\\Foo.vtf").as_deref(),
            Some("props/foo")
        );
        assert!(material_key("models/x.mdl").is_none());
    }

    #[test]
    fn globs_match_like_fnmatch() {
        assert!(glob("skybox/*", "skybox/sky_well_01up"));
        assert!(glob(
            "models/*weapons/*/p_*",
            "models/workshop/weapons/c_models/c_x/p_x"
        ));
        assert!(glob("backpack/flaregun_*", "backpack/flaregun_large"));
        assert!(glob("models/items/cash_pile", "models/items/cash_pile"));
        assert!(!glob("models/items/cash_pile", "models/items/cash_pile2"));
        assert!(!glob("patterns/*", "models/patterns/x"));
        assert!(glob("*", ""));
    }

    #[test]
    fn mods_keep_nearly_everything_and_custom_follows_cuekis_groups() {
        // From the user's mods: nearly everything.
        assert!(wants("particle/white_sticky_trail"));
        assert!(wants("models/player/scout/scout_red"));
        assert!(wants("console/background01"));
        assert!(wants("vgui/backpack/items/hat"));
        assert!(!wants("vgui/menus/some_menu"));
        assert!(!wants("debug/debugempty"));
        assert!(!wants("swamp/water/water_murky"));
        assert!(!wants("models/items/australium_bar_red"));
        // From the rest of tf/custom: only cueki's groups.
        assert!(in_groups("skybox/sky_custom_up"));
        assert!(in_groups("patterns/paint_1"));
        assert!(in_groups("console/background01"));
        assert!(in_groups("backpack/items/hat"));
        assert!(!in_groups("particle/white_sticky_trail"));
        assert!(!in_groups("hud/score_panel"));
        assert!(!in_groups("effects/workshop/twirl"));
        assert!(!in_groups("models/props_mining/track_lighting_red"));
    }

    #[test]
    fn reads_materials_from_the_rest_of_tf_custom() {
        let dir = tempfile::tempdir().unwrap();
        let custom = dir.path().join("custom");
        fs::create_dir_all(custom.join("myhud/Materials/console")).unwrap();
        fs::write(custom.join("myhud/Materials/console/background01.vmt"), "x").unwrap();
        let mut vpk = VpkWriter::new();
        vpk.add_bytes("materials/skybox/sky_x_up.vtf", "x").unwrap();
        vpk.write_split(custom.join("skies_dir.vpk"), 1 << 20)
            .unwrap();
        // Fastload's own VPK is about to be replaced, so it doesn't count.
        let mut own = VpkWriter::new();
        own.add_bytes("materials/skybox/old.vtf", "x").unwrap();
        own.write_single(custom.join("_fastload.vpk")).unwrap();

        let keys = custom_folder_materials(dir.path());
        assert_eq!(
            keys.into_iter().collect::<Vec<_>>(),
            ["console/background01", "skybox/sky_x_up"]
        );
        assert!(is_numbered_archive("skies_000.vpk"));
        assert!(!is_numbered_archive("skies_dir.vpk"));
        assert!(!is_numbered_archive("my_mod.vpk"));
    }

    #[test]
    fn add_to_vpk_writes_resources() {
        let mods = BTreeSet::from(["props/wood/wood_wall001".to_owned()]);
        let custom = BTreeSet::from(["skybox/sky_x_up".to_owned(), "hud/panel".to_owned()]);
        let mut writer = VpkWriter::new();
        assert_eq!(
            add_to_vpk(&mut writer, &mods, &custom).unwrap(),
            STOCK.len() + 2
        );
        assert!(writer.contains(GENERATED));
        assert!(writer.contains(VGUIPRELOAD));
        assert!(writer.contains(MAINMENU));
    }

    #[test]
    fn stock_list_is_always_there_once() {
        // A HUD in tf/custom replaces one of the stock icons, which the
        // groups don't pick; it's still listed, once.
        let custom = BTreeSet::from(["hud/class_scoutred".to_owned()]);
        let mut writer = VpkWriter::new();
        assert_eq!(
            add_to_vpk(&mut writer, &BTreeSet::new(), &custom).unwrap(),
            STOCK.len()
        );
        // A mod with the same material doesn't list it twice.
        let mods = BTreeSet::from(["hud/class_scoutred".to_owned()]);
        let mut writer = VpkWriter::new();
        assert_eq!(
            add_to_vpk(&mut writer, &mods, &BTreeSet::new()).unwrap(),
            STOCK.len()
        );

        let dir = tempfile::tempdir().unwrap();
        writer.write_single(dir.path().join("out.vpk")).unwrap();
        let vpk = crate::vpk::VpkReader::open(dir.path().join("out.vpk")).unwrap();
        let text = String::from_utf8(vpk.read(GENERATED).unwrap()).unwrap();
        assert_eq!(text.matches("class_scoutred\"").count(), 2); // name + image
        assert!(text.contains("\"image\"\t\"../sprites/obj_icons/icon_obj_white\""));
        assert!(text.contains("\"image\"\t\"../hud/class_spyred.vmt\""));
        assert!(STOCK.iter().all(|path| !excluded(path)));
    }
}
