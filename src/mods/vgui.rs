//! Keep materials loaded on casual by referencing them from the main menu HUD.
//!
//! Off-screen `ImagePanel`s under `MainMenuOverride` force TF2 to hold those
//! materials in memory. Cueki's preloader does the same; we generate the panels
//! from the materials in the user's enabled mods.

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
pub fn wants(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    if k.starts_with("console/") || k.starts_with("debug/") || k.starts_with("dev/") {
        return false;
    }
    if k.starts_with("vgui/") && !k.contains("backpack") {
        return false;
    }
    true
}

/// Build the three resource files and add them to the VPK.
///
/// `keys` are paths relative to `materials/` without extension. Returns how
/// many materials got an ImagePanel.
pub fn add_to_vpk(writer: &mut VpkWriter, keys: &BTreeSet<String>) -> Result<usize> {
    let keys: Vec<&str> = keys
        .iter()
        .map(String::as_str)
        .filter(|k| wants(k))
        .collect();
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
    fn add_to_vpk_writes_resources() {
        let mut keys = BTreeSet::new();
        keys.insert("skybox/sky_tf2_01_up".into());
        keys.insert("props/wood/wood_wall001".into());
        let mut writer = VpkWriter::new();
        assert_eq!(add_to_vpk(&mut writer, &keys).unwrap(), 2);
        assert!(writer.contains(GENERATED));
        assert!(writer.contains(VGUIPRELOAD));
        assert!(writer.contains(MAINMENU));
    }
}
