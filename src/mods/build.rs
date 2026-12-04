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
    pub(super) fn compute(layers: &[(String, std::sync::Arc<Vec<String>>)]) -> Self {
        let mut owner: HashMap<&str, &str> = HashMap::new();
        let mut counts: BTreeMap<(&str, &str), usize> = BTreeMap::new(); // (winner, loser)
        for (id, files) in layers {
            for file in files.iter() {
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
    /// The top skybox mod's sky goes on every map.
    skybox_everywhere: bool,
    /// Competitive mode: a plain VPK and TF2's own files, nothing for casual.
    competitive: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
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
    /// The sky that now replaces every map's sky, if any.
    pub sky_everywhere: Option<String>,
    /// The TF2 version this was built for ([`super::tf2_version`]).
    pub tf2_version: Option<String>,
    /// Other mods' `valve.rc` files, and whether Fastload wrote its own to
    /// run them along with the launch options.
    pub valve_rc: super::valve_rc::Outcome,
    /// Set for a competitive Apply: what of TF2's own files it put back.
    pub competitive: Option<super::PutBack>,
}

impl BuildPlan {
    pub(super) fn new(
        layers: Vec<Layer>,
        fingerprint: String,
        skybox_everywhere: bool,
        competitive: bool,
    ) -> Self {
        Self {
            layers,
            fingerprint,
            skybox_everywhere,
            competitive,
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
        if self.competitive {
            return self.run_competitive(tf_dir);
        }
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
        // Shared with the writer, so each file is in memory once.
        let mut staged: super::Staged = std::collections::BTreeMap::new();
        // (layer, sky) for every skybox face file, lowest priority first.
        let mut skies = Vec::new();
        // Which mod each staged file came from (lowercase path → layer).
        let mut origins = std::collections::BTreeMap::new();
        // The mods' own valve.rc files, lowest priority first.
        let mut valve_rcs = Vec::new();
        for (order, layer) in self.layers.iter().rev().enumerate() {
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
                let data = std::sync::Arc::new(
                    fs::read(&path).with_context(|| format!("can't read {}", path.display()))?,
                );
                if rel == super::valve_rc::PATH {
                    valve_rcs.push(super::valve_rc::Copy {
                        from: layer.name.clone(),
                        text: String::from_utf8_lossy(&data).into_owned(),
                    });
                }
                staged.insert(rel.clone(), data.clone());
                if writer.add_shared(&rel, data)? {
                    overridden += 1;
                }
                if super::quickprecache::wants(&rel) {
                    model_paths.push(rel.clone());
                }
                if let Some(key) = super::vgui::material_key(&rel) {
                    material_keys.insert(key);
                }
                if let Some((sky, _)) = super::relocate::sky_face(&rel) {
                    skies.push((order, sky));
                }
                origins.insert(rel.replace('\\', "/").to_ascii_lowercase(), order);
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

        // Casual: skybox VMTs pointing at the console/ texture copies that
        // relocate makes below. In the custom VPK too, so offline matches.
        let mut skybox_vmts = super::relocate::skybox_vmts(tf_dir, &staged)?;
        // The same faces under every other name TF2 might load for them: the
        // `_hdr` faces it uses when HDR is on, and with the setting on, every
        // other sky's faces too.
        let sky_everywhere = if self.skybox_everywhere {
            super::relocate::top_sky(&skies)
        } else {
            None
        };
        let spread =
            super::relocate::spread_skyboxes(tf_dir, &skybox_vmts, sky_everywhere.as_deref())?;
        if let Some(sky) = &sky_everywhere {
            log::info!("{sky} replaces the sky on every map ({} faces)", spread.len());
        }
        skybox_vmts.extend(spread);
        for (path, vmt) in &skybox_vmts {
            writer.add_bytes(path, vmt.clone())?;
            if let Some(key) = super::vgui::material_key(path) {
                material_keys.insert(key);
            }
        }

        // What relocation below needs to know about the skybox VMTs: they're
        // written already, and the textures they point at move to console/.
        let sky_written: std::collections::BTreeSet<String> =
            skybox_vmts.keys().cloned().collect();
        let sky_textures: std::collections::BTreeSet<String> = skybox_vmts
            .values()
            .filter_map(|vmt| crate::check::vmt::parse(vmt).ok())
            .flat_map(|refs| refs.textures)
            .filter_map(|(_, texture)| texture.strip_prefix("console/").map(str::to_owned))
            .collect();

        // Casual: patch merged particles and skybox VMTs over TF2's own
        // files in tf2_misc where they fit; anything larger stays only in
        // the custom VPK. Also puts back TF2's files no mod changes any more.
        let mut in_place = merged_particles;
        in_place.extend(skybox_vmts);
        let patch = super::patcher::apply(tf_dir, &in_place)?;
        let restored = &patch.restored;
        if patch.patched + restored.restored + restored.already_stock > 0 {
            log::info!(
                "in-place patches: {} ok, {} too large, {} not in TF2, {} put back",
                patch.patched,
                patch.too_large,
                patch.missing_stock,
                restored.restored + restored.already_stock
            );
        }
        if !restored.stuck.is_empty() {
            log::warn!(
                "couldn't put back TF2's own {}: verify TF2's files in Steam",
                restored.stuck.join(", ")
            );
        }

        // Casual: what the models use moves under materials/console/, the
        // models look there first, and VMTs point at the moved textures.
        let relocated =
            super::relocate::apply(&mut writer, &staged, &origins, &sky_textures, &sky_written)?;
        log::debug!(
            "relocated {} materials under console/ ({} copied), {} models, {} VMTs rewritten",
            relocated.relocated.len(),
            relocated.copied,
            relocated.models,
            relocated.rewritten
        );
        // The menu preload holds them where they are now.
        for (old, new) in &relocated.relocated {
            if let Some(key) = super::vgui::material_key(old) {
                material_keys.remove(&key);
            }
            if let Some(key) = super::vgui::material_key(new) {
                material_keys.insert(key);
            }
        }

        // Casual: sounds under sound/misc/… + script path rewrite. Passes
        // tf_dir so TF2's own scripts can be rewritten too, and settles
        // sound entries more than one mod changes by load order.
        let names: Vec<&str> = self.layers.iter().rev().map(|l| l.name.as_str()).collect();
        let _sounds =
            super::sound_remap::apply(&mut writer, &staged, &origins, &names, Some(tf_dir))?;

        // Casual: chain map-prop models (VPK + loose tf/models/precache*.mdl).
        let models = super::quickprecache::collect(model_paths.iter().map(String::as_str));
        let precache = super::quickprecache::install(tf_dir, &mut writer, &models)?;

        // Casual: off-screen HUD ImagePanels keep materials in memory. Skipped
        // when nothing is on: panels for the rest of tf/custom would
        // otherwise keep the VPK (and the gameinfo patch) around with no
        // mods enabled.
        let vgui_materials = if self.layers.is_empty() {
            0
        } else {
            let custom_keys = super::vgui::custom_folder_materials(tf_dir);
            super::vgui::add_to_vpk(&mut writer, &material_keys, &custom_keys)?
        };

        // Casual: one-line cfg inside the Apply VPK only.
        // User still needs Steam launch option +exec fastload_preload.cfg once.
        // A mod's valve.rc replaces TF2's, and without TF2's `stuffcmds` the
        // launch option never runs. Fastload's own runs them all, then that.
        let mut valve_rc = super::valve_rc::Outcome::default();
        if !self.layers.is_empty() {
            super::autoload::add_to_vpk(&mut writer, precache.models > 0)?;
            valve_rcs.reverse();
            valve_rc = super::valve_rc::add_to_vpk(&mut writer, tf_dir, valve_rcs)?;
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

        // Only runs when we actually installed content (or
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
            sky_everywhere,
            tf2_version: super::tf2_version(tf_dir),
            valve_rc,
            competitive: None,
        })
    }
}

impl BuildPlan {
    /// Competitive mode's Apply: the kept mods go into the VPK as they are,
    /// the higher mod's copy winning, with nothing merged, moved or
    /// patched, and no preload cfg. Then everything Apply changed for
    /// casual goes back to TF2's own files.
    fn run_competitive(&self, tf_dir: &Path) -> Result<BuildReport> {
        let custom = tf_dir.join("custom");
        fs::create_dir_all(&custom)
            .with_context(|| format!("can't create {}", custom.display()))?;
        let output = custom.join(OUTPUT_NAME);

        let mut writer = VpkWriter::new();
        let mut overridden = 0;
        let mut bytes = 0;
        for layer in self.layers.iter().rev() {
            for (rel, path) in
                walk_files(&layer.dir).with_context(|| format!("can't read {}", layer.name))?
            {
                let data = fs::read(&path)
                    .with_context(|| format!("can't read {}", path.display()))?;
                bytes += data.len() as u64;
                if writer.add_bytes(&rel, data)? {
                    overridden += 1;
                }
            }
        }
        let removed = if writer.is_empty() {
            vpk::remove_split(&output)?;
            true
        } else {
            writer.write_split(&output, DEFAULT_ARCHIVE_SIZE)?;
            false
        };
        for cache in sound_caches(&output) {
            if cache.exists() {
                fs::remove_file(&cache)
                    .with_context(|| format!("can't remove {}", cache.display()))?;
            }
        }

        let put_back = super::put_back_tf2_files(tf_dir)?;
        let models = super::competitive::remove_loose_models(tf_dir)?;
        log::info!(
            "competitive: {} kept mods, {} files; put back gameinfo.txt: {}, {} TF2 files, \
             removed {models} loose models",
            self.layers.len(),
            writer.len(),
            put_back.gameinfo,
            put_back.files
        );
        Ok(BuildReport {
            mods: self.layers.len(),
            files: writer.len(),
            overridden,
            bytes,
            removed,
            tf2_version: super::tf2_version(tf_dir),
            competitive: Some(put_back),
            ..BuildReport::default()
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

/// Whether Fastload's VPK is in `tf/custom`: the `_dir` file and its first
/// archive, which a build with any files in it always writes.
pub(super) fn output_in_place(tf_dir: &Path) -> bool {
    let custom = tf_dir.join("custom");
    let archive = OUTPUT_NAME.replace("_dir.vpk", "_000.vpk");
    custom.join(OUTPUT_NAME).is_file() && custom.join(archive).is_file()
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
