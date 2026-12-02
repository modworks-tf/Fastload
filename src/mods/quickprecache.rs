//! Model dependency chaining for casual (QuickPrecache-style).
//!
//! Builds empty Source models whose only job is `$includemodel` of the user's
//! custom models, so TF2 keeps those models loaded after joining a Valve
//! server. The chain is:
//!
//! ```text
//! competitive_badge.mdl  (always on the scoreboard)
//!   └── fastload/precache.mdl
//!         └── fastload/precache_0.mdl, precache_1.mdl, …
//!               └── props/…, flag/…, medkit/…, …
//! ```
//!
//! The badge is an include-only shell (no mesh). That is enough for the chain
//! to stay resident; a later change can swap in a full badge if needed.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use crate::mdl;
use crate::vpk::VpkWriter;

/// Keywords in a model path that mean "needs chaining" (map props, packs, …).
const NEEDLES: &[&str] = &[
    "prop",
    "flag",
    "bots",
    "ammo_box",
    "ammopack",
    "medkit",
    "currencypack",
    "cappoint_hologram",
];

/// Paths that must never be chained (cosmetics, the badge itself, …).
const EXCLUSIONS: &[&str] = &[
    "player/items/",
    "workshop/player/items/",
    "workshop_partner/player/items/",
    "decompiled ",
    "competitive_badge",
    "gameplay_cosmetic",
    "fastload/precache",
];

/// How many include paths go in one `precache_N.mdl`. Keeps each file small.
const BATCH_SIZE: usize = 64;

const ROOT_NAME: &str = "fastload/precache.mdl";
const BATCH_PREFIX: &str = "fastload/precache_";
/// Scoreboard model that stays loaded; anchors the whole chain.
const ANCHOR_NAME: &str = "player/items/competitive/competitive_badge.mdl";

/// Result of packing the chain into the Apply VPK.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    /// Custom models listed in the include tables.
    pub models: usize,
    /// `precache_N.mdl` files written (0 when nothing to chain).
    pub batches: usize,
}

/// Whether this relative VPK path is a model we should keep loaded on casual.
pub fn wants(path: &str) -> bool {
    let path = path.replace('\\', "/").to_ascii_lowercase();
    if !path.starts_with("models/") || !path.ends_with(".mdl") {
        return false;
    }
    let rest = &path["models/".len()..];
    if EXCLUSIONS.iter().any(|e| rest.contains(e)) {
        return false;
    }
    NEEDLES.iter().any(|n| rest.contains(n))
}

/// Path relative to `models/` (what [`mdl::include_model`] expects).
fn models_relative(vpk_path: &str) -> Option<String> {
    let path = vpk_path.replace('\\', "/");
    let lower = path.to_ascii_lowercase();
    let rest = lower.strip_prefix("models/")?;
    let rest = if rest.ends_with(".mdl") {
        rest.to_owned()
    } else {
        format!("{rest}.mdl")
    };
    Some(rest)
}

/// Collect unique model paths (relative to `models/`) from VPK-relative paths.
pub fn collect<'a>(paths: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for path in paths {
        if !wants(path) {
            continue;
        }
        if let Some(rel) = models_relative(path) {
            out.insert(rel);
        }
    }
    out
}

/// Build the include-model chain, add it to `writer`, and also write the
/// `precache*.mdl` files as **loose files under `tf/models/`** (cueki does this
/// so the badge include resolves outside the custom VPK).
///
/// No-op when `models` is empty.
pub fn install(
    tf_dir: &Path,
    writer: &mut VpkWriter,
    models: &BTreeSet<String>,
) -> Result<Report> {
    if models.is_empty() {
        return Ok(Report::default());
    }

    let list: Vec<&str> = models.iter().map(String::as_str).collect();
    let mut batches = 0usize;
    let mut batch_names: Vec<String> = Vec::new();
    let models_dir = tf_dir.join("models");
    fs::create_dir_all(models_dir.join("fastload"))
        .with_context(|| format!("can't create {}", models_dir.display()))?;

    for (i, chunk) in list.chunks(BATCH_SIZE).enumerate() {
        let name = format!("{BATCH_PREFIX}{i}.mdl");
        let bytes = mdl::include_model(&name, chunk)?;
        writer.add_bytes(&format!("models/{name}"), bytes.clone())?;
        fs::write(tf_dir.join("models").join(&name), &bytes)
            .with_context(|| format!("can't write models/{name}"))?;
        batch_names.push(name);
        batches += 1;
    }

    let root = mdl::include_model(ROOT_NAME, &batch_names)?;
    writer.add_bytes(&format!("models/{ROOT_NAME}"), root.clone())?;
    fs::write(tf_dir.join("models").join(ROOT_NAME), &root)
        .with_context(|| "can't write models/fastload/precache.mdl")?;

    // Anchor: scoreboard badge pulls the root in, so the chain stays loaded.
    let anchor = mdl::include_model(ANCHOR_NAME, &[ROOT_NAME])?;
    writer.add_bytes(&format!("models/{ANCHOR_NAME}"), anchor)?;

    Ok(Report {
        models: models.len(),
        batches,
    })
}

/// Legacy name used by older tests.
#[cfg(test)]
pub fn add_to_vpk(writer: &mut VpkWriter, models: &BTreeSet<String>) -> Result<Report> {
    // Tests don't have a real tf dir; only write into the VPK.
    if models.is_empty() {
        return Ok(Report::default());
    }
    let list: Vec<&str> = models.iter().map(String::as_str).collect();
    let mut batches = 0usize;
    let mut batch_names: Vec<String> = Vec::new();
    for (i, chunk) in list.chunks(BATCH_SIZE).enumerate() {
        let name = format!("{BATCH_PREFIX}{i}.mdl");
        let bytes = mdl::include_model(&name, chunk)?;
        writer.add_bytes(&format!("models/{name}"), bytes)?;
        batch_names.push(name);
        batches += 1;
    }
    let root = mdl::include_model(ROOT_NAME, &batch_names)?;
    writer.add_bytes(&format!("models/{ROOT_NAME}"), root)?;
    let anchor = mdl::include_model(ANCHOR_NAME, &[ROOT_NAME])?;
    writer.add_bytes(&format!("models/{ANCHOR_NAME}"), anchor)?;
    Ok(Report {
        models: models.len(),
        batches,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_props_not_cosmetics() {
        assert!(wants("models/props_gameplay/resupply_locker.mdl"));
        assert!(wants("models/flag/flag.mdl"));
        assert!(wants("models/items/medkit_large.mdl"));
        assert!(wants("Models\\Props\\Foo.mdl"));
        assert!(!wants("models/player/items/scout/hat.mdl"));
        assert!(!wants("models/workshop/player/items/scout/hat.mdl"));
        assert!(!wants("models/player/scout.mdl"));
        assert!(!wants("materials/models/props/x.vmt"));
        assert!(!wants("models/fastload/precache_0.mdl"));
    }

    #[test]
    fn collect_dedupes_and_strips_prefix() {
        let set = collect([
            "models/props/a.mdl",
            "models/props/a.mdl",
            "models/player/items/x.mdl",
            "models/flag/flag.mdl",
        ]);
        assert_eq!(
            set.into_iter().collect::<Vec<_>>(),
            vec!["flag/flag.mdl".to_owned(), "props/a.mdl".to_owned()]
        );
    }

    #[test]
    fn add_to_vpk_writes_chain() {
        let models = collect([
            "models/props/a.mdl",
            "models/props/b.mdl",
            "models/flag/c.mdl",
        ]);
        let mut writer = VpkWriter::new();
        let report = add_to_vpk(&mut writer, &models).unwrap();
        assert_eq!(report.models, 3);
        assert_eq!(report.batches, 1);
        assert!(writer.contains("models/fastload/precache_0.mdl"));
        assert!(writer.contains("models/fastload/precache.mdl"));
        assert!(writer.contains("models/player/items/competitive/competitive_badge.mdl"));
    }

    #[test]
    fn empty_list_writes_nothing() {
        let mut writer = VpkWriter::new();
        let report = add_to_vpk(&mut writer, &BTreeSet::new()).unwrap();
        assert_eq!(report, Report::default());
        assert!(writer.is_empty());
    }
}
