//! Keep materials loaded on casual by referencing them from the main menu HUD.
//!
//! Off-screen `ImagePanel`s under `MainMenuOverride` force TF2 to hold those
//! materials in memory. Cueki's preloader does the same; we generate the panels
//! from the materials in the user's enabled mods, plus a small stock catalog
//! of skybox and war-paint paths so those categories work even when a pack
//! does not ship every VMT.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use anyhow::Result;

use crate::vpk::VpkWriter;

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

/// Whether this material is worth preloading for casual.
///
/// Skyboxes and war-paint / cosmetic paths are always kept; pure UI and
/// debug materials are dropped.
pub fn wants(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    // Always keep skyboxes — cueki treats them specially; we at least never
    // filter them out of the generic preload list.
    if k.starts_with("skybox/") {
        return true;
    }
    // War-paint / cosmetic material trees (common prefixes used by stock paints).
    if k.starts_with("models/player/items/")
        || k.starts_with("models/weapons/c_models/")
        || k.starts_with("models/workshop/player/items/")
        || k.starts_with("models/workshop/weapons/")
        || k.contains("/paintkit_")
        || k.contains("warpaint")
        || k.contains("paint_kit")
    {
        return true;
    }
    if k.starts_with("console/") || k.starts_with("debug/") || k.starts_with("dev/") {
        return false;
    }
    if k.starts_with("vgui/") && !k.contains("backpack") {
        return false;
    }
    true
}

/// Small stock catalog of skybox faces and common war-paint material stems.
/// Injected so that packs which only replace the VTF (or only a subset of
/// faces) still get the corresponding ImagePanels.
///
/// This is deliberately incomplete compared with cueki's 50 k-line list; it
/// covers the most-used skyboxes and a representative set of paintkit paths.
/// Full coverage still comes from materials present in enabled mods.
fn stock_preload_keys() -> impl Iterator<Item = &'static str> {
    // Common TF2 skyboxes (6 faces each, abbreviated list of popular ones).
    const SKYBOXES: &[&str] = &[
        "skybox/sky_tf2_01_up",
        "skybox/sky_tf2_01_dn",
        "skybox/sky_tf2_01_lf",
        "skybox/sky_tf2_01_rt",
        "skybox/sky_tf2_01_ft",
        "skybox/sky_tf2_01_bk",
        "skybox/sky_upward_01_up",
        "skybox/sky_upward_01_dn",
        "skybox/sky_upward_01_lf",
        "skybox/sky_upward_01_rt",
        "skybox/sky_upward_01_ft",
        "skybox/sky_upward_01_bk",
        "skybox/sky_dustbowl_01_up",
        "skybox/sky_dustbowl_01_dn",
        "skybox/sky_dustbowl_01_lf",
        "skybox/sky_dustbowl_01_rt",
        "skybox/sky_dustbowl_01_ft",
        "skybox/sky_dustbowl_01_bk",
        "skybox/sky_hydro_01_up",
        "skybox/sky_hydro_01_dn",
        "skybox/sky_hydro_01_lf",
        "skybox/sky_hydro_01_rt",
        "skybox/sky_hydro_01_ft",
        "skybox/sky_hydro_01_bk",
        "skybox/sky_night_01_up",
        "skybox/sky_night_01_dn",
        "skybox/sky_night_01_lf",
        "skybox/sky_night_01_rt",
        "skybox/sky_night_01_ft",
        "skybox/sky_night_01_bk",
        "skybox/sky_trainyard_01_up",
        "skybox/sky_trainyard_01_dn",
        "skybox/sky_trainyard_01_lf",
        "skybox/sky_trainyard_01_rt",
        "skybox/sky_trainyard_01_ft",
        "skybox/sky_trainyard_01_bk",
    ];
    // Representative war-paint / cosmetic material stems. Full coverage still
    // depends on the pack shipping the VMTs; these ensure the most common
    // ones are referenced even when the pack is sparse.
    const WARPAINTS: &[&str] = &[
        "models/player/items/all_class/all_class_badge",
        "models/player/items/scout/scout_xms2013_s01",
        "models/player/items/soldier/soldier_xms2013_s01",
        "models/player/items/pyro/pyro_xms2013_s01",
        "models/player/items/demo/demo_xms2013_s01",
        "models/player/items/heavy/heavy_xms2013_s01",
        "models/player/items/engineer/engineer_xms2013_s01",
        "models/player/items/medic/medic_xms2013_s01",
        "models/player/items/sniper/sniper_xms2013_s01",
        "models/player/items/spy/spy_xms2013_s01",
        "models/weapons/c_models/c_pistol/c_pistol",
        "models/weapons/c_models/c_rocketlauncher/c_rocketlauncher",
        "models/weapons/c_models/c_flamethrower/c_flamethrower",
        "models/weapons/c_models/c_stickybomb_launcher/c_stickybomb_launcher",
        "models/weapons/c_models/c_minigun/c_minigun",
        "models/weapons/c_models/c_wrench/c_wrench",
        "models/weapons/c_models/c_medigun/c_medigun",
        "models/weapons/c_models/c_sniperrifle/c_sniperrifle",
        "models/weapons/c_models/c_knife/c_knife",
    ];
    SKYBOXES.iter().chain(WARPAINTS.iter()).copied()
}

/// Build the three resource files and add them to the VPK.
///
/// `keys` are paths relative to `materials/` without extension. Returns how
/// many materials got an ImagePanel.
///
/// Always injects a small stock catalog of skybox + war-paint paths so those
/// categories have dedicated handling even when the enabled mods are sparse.
pub fn add_to_vpk(writer: &mut VpkWriter, keys: &BTreeSet<String>) -> Result<usize> {
    let mut all: BTreeSet<String> = keys
        .iter()
        .filter(|k| wants(k))
        .cloned()
        .collect();
    // Dedicated skybox + war-paint handling: always include the stock set.
    for key in stock_preload_keys() {
        all.insert(key.to_owned());
    }

    let keys: Vec<&str> = all.iter().map(String::as_str).collect();
    if keys.is_empty() {
        return Ok(0);
    }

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
        let name = key.rsplit('/').next().unwrap_or(key);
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
    fn wants_keeps_skybox_and_warpaint() {
        assert!(wants("skybox/sky_tf2_01_up"));
        assert!(wants("models/player/items/scout/scout_xms2013_s01"));
        assert!(!wants("console/background"));
        assert!(!wants("vgui/menus/some_menu"));
    }

    #[test]
    fn add_to_vpk_writes_resources_and_stock() {
        let mut keys = BTreeSet::new();
        keys.insert("props/wood/wood_wall001".into());
        let mut writer = VpkWriter::new();
        let n = add_to_vpk(&mut writer, &keys).unwrap();
        // At least the one mod key + the stock skybox/warpaint set.
        assert!(n > 1);
        assert!(writer.contains(GENERATED));
        assert!(writer.contains(VGUIPRELOAD));
        assert!(writer.contains(MAINMENU));
        // Stock keys are always injected; presence of the generated file is enough.
        assert!(writer.contains(GENERATED));
    }
}
