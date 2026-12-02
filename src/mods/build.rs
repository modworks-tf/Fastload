//! Conflicts between mods, and building the turned-on mods into one VPK in
//! `tf/custom`.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use super::particles::{self, Layer, ParticleInputs, ParticlePreview};
use super::walk_files;
use crate::vpk::{self, DEFAULT_ARCHIVE_SIZE, VpkWriter};

/// Fastload's output in `tf/custom`. The leading underscore sorts it before
/// most other custom content, which gives it priority in TF2.
pub const OUTPUT_NAME: &str = "_fastload_dir.vpk";

/// What one mod wins and loses against the others.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ModConflicts {
    /// Higher mods that replace some of this mod's files: (mod id, file count).
    pub overridden_by: Vec<(String, usize)>,
    /// Lower mods this one replaces files from: (mod id, file count).
    pub overrides: Vec<(String, usize)>,
}

impl ModConflicts {
    pub fn is_empty(&self) -> bool {
        self.overridden_by.is_empty() && self.overrides.is_empty()
    }
}

#[derive(Debug, Default, Clone)]
pub struct Conflicts {
    per_mod: HashMap<String, ModConflicts>,
}

impl Conflicts {
    /// `layers` are (mod id, its files), highest priority first.
    pub(super) fn compute(layers: &[(String, Vec<String>)]) -> Self {
        let mut owner: HashMap<&str, &str> = HashMap::new();
        let mut counts: BTreeMap<(&str, &str), usize> = BTreeMap::new(); // (winner, loser)
        for (id, files) in layers {
            for file in files {
                match owner.get(file.as_str()) {
                    Some(&winner) => *counts.entry((winner, id.as_str())).or_default() += 1,
                    None => {
                        owner.insert(file, id);
                    }
                }
            }
        }

        let mut per_mod: HashMap<String, ModConflicts> = HashMap::new();
        for ((winner, loser), count) in counts {
            per_mod
                .entry(winner.to_owned())
                .or_default()
                .overrides
                .push((loser.to_owned(), count));
            per_mod
                .entry(loser.to_owned())
                .or_default()
                .overridden_by
                .push((winner.to_owned(), count));
        }
        for c in per_mod.values_mut() {
            c.overrides.sort_by_key(|a| std::cmp::Reverse(a.1));
            c.overridden_by.sort_by_key(|a| std::cmp::Reverse(a.1));
        }
        Self { per_mod }
    }

    pub fn get(&self, id: &str) -> Option<&ModConflicts> {
        self.per_mod.get(id).filter(|c| !c.is_empty())
    }
}

/// A snapshot of what to build, safe to run on another thread while the
/// library keeps changing.
#[derive(Debug, Clone)]
pub struct BuildPlan {
    /// (mod name, its folder), highest priority first.
    layers: Vec<Layer>,
    pub(super) fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildReport {
    pub mods: usize,
    /// Files in the VPK.
    pub files: usize,
    /// Files that were in more than one mod; the higher mod's copy was used.
    pub overridden: usize,
    /// Size of all turned-on mods' files, including overridden ones.
    pub bytes: u64,
    /// Nothing was turned on, so the old VPK (if any) was removed.
    pub removed: bool,
    pub missing_materials: Vec<String>,
    /// Whether `gameinfo.txt` was changed from stock to the casual patch.
    pub gameinfo_patched: bool,
    /// Custom models listed in the QuickPrecache include chain.
    pub precached_models: usize,
    /// Materials referenced from the main-menu VGUI preload panel.
    pub vgui_materials: usize,
}

impl BuildPlan {
    pub(super) fn new(layers: Vec<Layer>, fingerprint: String) -> Self {
        Self {
            layers,
            fingerprint,
        }
    }

    /// Use the same stock comparison as Apply, without writing any output.
    pub fn particle_preview(&self, tf: &Path) -> Result<ParticlePreview> {
        let mut inputs = ParticleInputs::new();
        let mut files = Vec::new();
        let mut owners = HashMap::new();
        for layer in self.layers.iter().rev() {
            for (rel, file) in walk_files(&layer.dir)? {
                if particles::is_collection(&rel) {
                    inputs.push(rel, layer, file);
                } else {
                    owners.insert(rel.clone(), layer.id.clone());
                    files.push((&layer.id, rel));
                }
            }
        }
        let mut preview = ParticlePreview::default();
        inputs.process(tf, None, Some(&mut preview), None, None)?;
        for (id, path) in files {
            if preview.packs.contains_key(id) {
                let winner = owners[&path].clone();
                preview
                    .files
                    .entry(id.clone())
                    .or_default()
                    .push((path, winner));
            }
        }
        Ok(preview)
    }

    /// Writes the VPK into `tf_dir/custom`, or removes it when no mods are on.
    pub fn run(&self, tf_dir: &Path) -> Result<BuildReport> {
        let custom = tf_dir.join("custom");
        fs::create_dir_all(&custom)
            .with_context(|| format!("can't create {}", custom.display()))?;
        let output = custom.join(OUTPUT_NAME);

        // Lowest priority first, so higher mods replace their files.
        let mut writer = VpkWriter::new();
        let mut overridden = 0;
        let mut bytes = 0;
        let mut particles = ParticleInputs::new();
        let mut manifest_source = None;
        let mut model_paths = Vec::new();
        let mut material_keys = std::collections::BTreeSet::new();
        // Keep file bytes so relocate / sound can rewrite without re-reading disk.
        let mut staged: std::collections::BTreeMap<String, Vec<u8>> =
            std::collections::BTreeMap::new();
        for layer in self.layers.iter().rev() {
            for (rel, path) in
                walk_files(&layer.dir).with_context(|| format!("can't read {}", layer.name))?
            {
                bytes += fs::metadata(&path)?.len();
                if rel == super::preload::MANIFEST {
                    manifest_source = Some(path.clone());
                }
                if particles::is_collection(&rel) {
                    particles.push(rel, layer, path);
                    continue;
                }
                let data = fs::read(&path)
                    .with_context(|| format!("can't read {}", path.display()))?;
                staged.insert(rel.clone(), data.clone());
                if writer.add_bytes(&rel, data)? {
                    overridden += 1;
                }
                if super::quickprecache::wants(&rel) {
                    model_paths.push(rel.clone());
                }
                if let Some(key) = super::vgui::material_key(&rel) {
                    material_keys.insert(key);
                }
            }
        }

        let mut preload = super::preload::Preload::default();
        let mut merged_particles = std::collections::BTreeMap::new();
        particles.process(
            tf_dir,
            Some(&mut writer),
            None,
            Some(&mut preload),
            Some(&mut merged_particles),
        )?;
        let missing_materials = preload.finish(tf_dir, manifest_source.as_deref(), &mut writer)?;

        // Casual: size-matched in-place patch into tf2_misc when the merged
        // particle fits. Oversized files stay only in the custom VPK.
        // Also puts back stock particles that no mod changes any more.
        let particle_patch = super::particle_patch::apply(tf_dir, &merged_particles)?;
        if particle_patch.patched + particle_patch.restored > 0 {
            log::info!(
                "in-place particle patch: {} ok, {} too large, {} no stock entry, {} put back",
                particle_patch.patched,
                particle_patch.too_large,
                particle_patch.missing_stock,
                particle_patch.restored
            );
        }

        // Casual: materials under materials/console/… + MDL $cdmaterials rewrite.
        let (_mats_copied, _mdls) = super::relocate::apply(&mut writer, &staged)?;

        // Casual: sounds under sound/misc/… + script path rewrite.
        // Passes tf_dir so sound-only packs can pull and rewrite stock scripts.
        let _sounds = super::sound_bypass::apply(&mut writer, &staged, Some(tf_dir))?;

        // Casual: chain map-prop models (VPK + loose tf/models/precache*.mdl).
        let models = super::quickprecache::collect(model_paths.iter().map(String::as_str));
        let precache = super::quickprecache::install(tf_dir, &mut writer, &models)?;

        // Casual: off-screen HUD ImagePanels keep materials in memory. Skipped
        // when nothing is on: the stock skybox/war-paint panels would otherwise
        // keep the VPK (and the gameinfo patch) around with no mods enabled.
        let vgui_materials = if self.layers.is_empty() {
            0
        } else {
            super::vgui::add_to_vpk(&mut writer, &material_keys)?
        };

        // Casual: one-line cfg inside the Apply VPK only.
        // User still needs Steam launch option +exec fastload_preload.cfg once.
        if !self.layers.is_empty() {
            super::autoload::add_to_vpk(&mut writer)?;
        }

        let removed = if writer.is_empty() {
            vpk::remove_split(&output)?;
            true
        } else {
            writer.write_split(&output, DEFAULT_ARCHIVE_SIZE)?;
            false
        };
        // TF2 caches sound info per VPK; a stale cache can break changed sounds.
        for cache in sound_caches(&output) {
            if cache.exists() {
                fs::remove_file(&cache)
                    .with_context(|| format!("can't remove {}", cache.display()))?;
            }
        }

        // Casual mode: weaken sv_pure so custom assets can stay loaded on
        // Valve servers. Only runs when we actually installed content (or
        // already had the patch from a previous Apply).
        let gameinfo_patched = if removed {
            false
        } else {
            super::gameinfo::ensure_patched(tf_dir)?
        };

        Ok(BuildReport {
            mods: self.layers.len(),
            files: writer.len(),
            overridden,
            bytes,
            removed,
            missing_materials,
            gameinfo_patched,
            precached_models: precache.models,
            vgui_materials,
        })
    }
}

fn sound_caches(output: &Path) -> [PathBuf; 2] {
    let name = output.file_name().unwrap().to_string_lossy();
    let base = name.trim_end_matches("_dir.vpk");
    [
        output.with_file_name(format!("{name}.sound.cache")),
        output.with_file_name(format!("{base}.vpk.sound.cache")),
    ]
}

/// Whether Casual Preloader's output VPK is also in `tf/custom`. Both tools
/// then load mods, which can be confusing.
pub fn casual_preloader_installed(tf_dir: &Path) -> bool {
    fs::read_dir(tf_dir.join("custom")).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            name.starts_with("_casual_preloader") && name.ends_with(".vpk")
        })
    })
}
