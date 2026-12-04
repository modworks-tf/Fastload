//! Competitive mode: the Competitive tab's master switch.
//!
//! Leagues like ETF2L and RGL play on `sv_pure 2` servers and ban anything
//! that gets around it. Fastload's casual tricks (the `gameinfo.txt` patch,
//! files patched inside `tf2_misc`, and the preload cfg, which runs
//! `sv_pure -1` and `map itemtest`) do exactly that. So with competitive mode
//! on, Apply builds a plain VPK of only the mods the user keeps, and puts
//! TF2's own files back. Each mod's own on/off choice is left alone, so
//! turning competitive mode off and applying brings everything back.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use super::{Kind, Library, Mod};

/// What both ETF2L and RGL list as allowed and Fastload can tell from a
/// mod's files: HUDs, crosshairs, and hitsounds or killsounds. Rules also
/// allow things Fastload can't tell apart from banned ones by their files
/// (flat textures, no-hats mods, removed explosions and so on), so those
/// are left to the user.
pub fn allowed_by_leagues(kinds: &[Kind]) -> bool {
    !kinds.is_empty()
        && kinds
            .iter()
            .all(|k| matches!(k, Kind::Hud | Kind::Crosshairs | Kind::Hitsounds))
}

/// Starts every competitive fingerprint, so a build can be told apart.
const FINGERPRINT_TAG: &str = "competitive";

impl Mod {
    /// Whether competitive mode keeps this mod: the user's choice, or
    /// [`allowed_by_leagues`] if they haven't made one.
    pub fn kept_in_competitive(&self) -> bool {
        self.competitive
            .unwrap_or_else(|| allowed_by_leagues(&self.kinds))
    }
}

impl Library {
    /// Whether the master switch is on. It takes effect on the next Apply.
    pub fn competitive(&self) -> bool {
        self.competitive
    }

    pub fn set_competitive(&mut self, on: bool) -> Result<()> {
        self.competitive = on;
        log::info!(
            "competitive mode {}",
            if on {
                "on: Apply turns off every mod but the ones kept"
            } else {
                "off"
            }
        );
        self.save()
    }

    /// Whether competitive mode keeps a mod. `None` goes back to what
    /// Fastload works out from its files.
    pub fn keep_in_competitive(&mut self, id: &str, keep: Option<bool>) -> Result<()> {
        let index = self.index_of(id)?;
        self.mods[index].competitive = keep;
        self.save()
    }

    /// Whether the last Apply was a competitive one, so TF2 has its own
    /// files and no casual changes.
    pub fn applied_competitive(&self) -> bool {
        self.last_build
            .as_deref()
            .is_some_and(|b| b.split('|').next() == Some(FINGERPRINT_TAG))
    }

    /// Identifies a competitive build: the kept mods that are on, in order.
    /// Particle choices and skyboxes don't matter here, since nothing is
    /// merged or patched.
    pub(super) fn competitive_fingerprint(&self) -> String {
        std::iter::once(FINGERPRINT_TAG.to_owned())
            .chain(
                self.mods
                    .iter()
                    .filter(|m| m.enabled && m.kept_in_competitive())
                    .map(|m| format!("{}@{}", m.id, m.updated)),
            )
            .collect::<Vec<_>>()
            .join("|")
    }
}

/// Removes the include models Apply writes loose into `tf/models/fastload`
/// for casual. Returns how many it removed.
pub(super) fn remove_loose_models(tf_dir: &Path) -> Result<usize> {
    let dir = tf_dir.join("models").join("fastload");
    let Ok(entries) = fs::read_dir(&dir) else {
        return Ok(0);
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name.starts_with("precache") && name.ends_with(".mdl") {
            fs::remove_file(entry.path())
                .with_context(|| format!("can't remove {}", entry.path().display()))?;
            removed += 1;
        }
    }
    // Only if nothing else is in there.
    let _ = fs::remove_dir(&dir);
    Ok(removed)
}
