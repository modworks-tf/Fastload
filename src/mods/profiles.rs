//! Mod profiles: separate mod lists to switch between, like one for Sniper
//! mods, one for Spy mods and one for Versus Saxton Hale.
//!
//! Each profile has its own mods, their order and which are on. A new
//! profile starts empty; mods can be brought in from another profile, and a
//! mod in several profiles is stored once. The active profile's mods are
//! [`Library::mods`]; the rest wait in `others`. There's always at least one
//! profile, and the active one follows every change, so there's nothing to
//! save by hand. A mod's particle choices and competitive choice belong to
//! the mod, so every profile that has it shares them.

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use super::{Library, Mod};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    /// The ids of this profile's mods in load order (highest priority first).
    order: Vec<String>,
    /// The ids of the ones that are on.
    enabled: Vec<String>,
}

impl Profile {
    /// A profile holding `mods`, in their order and on/off state.
    pub(super) fn holding(name: &str, mods: &[Mod]) -> Self {
        Self {
            name: name.to_owned(),
            order: mods.iter().map(|m| m.id.clone()).collect(),
            enabled: mods
                .iter()
                .filter(|m| m.enabled)
                .map(|m| m.id.clone())
                .collect(),
        }
    }

    /// How many mods this profile has.
    pub fn mod_count(&self) -> usize {
        self.order.len()
    }

    pub fn has(&self, id: &str) -> bool {
        self.order.iter().any(|m| m == id)
    }
}

impl Library {
    pub fn profiles(&self) -> &[Profile] {
        &self.profiles
    }

    /// The profile whose mods are showing.
    pub fn active_profile(&self) -> &str {
        self.active_profile.as_deref().unwrap_or_default()
    }

    /// A profile's mods, in its order.
    pub fn profile_mods(&self, name: &str) -> Vec<&Mod> {
        let Some(profile) = self.profiles.iter().find(|p| p.name == name) else {
            return Vec::new();
        };
        profile
            .order
            .iter()
            .filter_map(|id| self.all_mods().find(|m| &m.id == id))
            .collect()
    }

    /// The other profiles that have a mod.
    pub fn other_profiles_with(&self, id: &str) -> Vec<&str> {
        self.profiles
            .iter()
            .filter(|p| Some(&p.name) != self.active_profile.as_ref() && p.has(id))
            .map(|p| p.name.as_str())
            .collect()
    }

    /// Records the mod list's current state in the active profile. Called
    /// on every save.
    pub(super) fn update_active_profile(&mut self) {
        let Some(name) = &self.active_profile else {
            return;
        };
        if let Some(profile) = self.profiles.iter_mut().find(|p| &p.name == name) {
            *profile = Profile::holding(name, &self.mods);
        }
    }

    /// Shows a profile's mods, in its order and on/off state, and puts the
    /// rest aside.
    pub(super) fn load_profile(&mut self, name: &str) {
        let Some(profile) = self.profiles.iter().find(|p| p.name == name).cloned() else {
            return;
        };
        let mut all: Vec<Mod> = std::mem::take(&mut self.mods);
        all.append(&mut self.others);
        for id in &profile.order {
            if let Some(index) = all.iter().position(|m| &m.id == id) {
                let mut m = all.remove(index);
                m.enabled = profile.enabled.contains(id);
                self.mods.push(m);
            }
        }
        self.others = all;
        self.active_profile = Some(profile.name);
    }

    /// Makes a new, empty profile and switches to it.
    pub fn create_profile(&mut self, name: &str) -> Result<()> {
        let name = self.check_profile_name(name, None)?;
        log::info!("new profile {name}");
        self.update_active_profile();
        self.profiles.push(Profile::holding(&name, &[]));
        self.load_profile(&name);
        self.save()
    }

    /// Switches to another profile's mods.
    pub fn switch_profile(&mut self, name: &str) -> Result<()> {
        if !self.profiles.iter().any(|p| p.name == name) {
            bail!("There's no profile called {name}");
        }
        self.update_active_profile();
        self.load_profile(name);
        log::info!(
            "switched to profile {name}: {} of {} mods on",
            self.mods.iter().filter(|m| m.enabled).count(),
            self.mods.len()
        );
        self.save()
    }

    /// Brings mods from other profiles into this one, turned on, below the
    /// mods already in it. Returns how many came in.
    pub fn add_from_profiles(&mut self, ids: &[String]) -> Result<usize> {
        let mut added = 0;
        for id in ids {
            if let Some(index) = self.others.iter().position(|m| &m.id == id) {
                let mut m = self.others.remove(index);
                m.enabled = true;
                self.mods.push(m);
                added += 1;
            }
        }
        log::info!(
            "added {added} mods from other profiles to {}",
            self.active_profile()
        );
        self.save()?;
        Ok(added)
    }

    pub fn rename_profile(&mut self, old: &str, new: &str) -> Result<()> {
        let new = self.check_profile_name(new, Some(old))?;
        let Some(profile) = self.profiles.iter_mut().find(|p| p.name == old) else {
            bail!("There's no profile called {old}");
        };
        log::info!("renamed profile {old} to {new}");
        profile.name = new.clone();
        if self.active_profile.as_deref() == Some(old) {
            self.active_profile = Some(new);
        }
        self.save()
    }

    /// Follows a mod to its new id in every profile.
    pub(super) fn rename_in_profiles(&mut self, old: &str, new: &str) {
        for profile in &mut self.profiles {
            for id in profile.order.iter_mut().chain(profile.enabled.iter_mut()) {
                if id == old {
                    *id = new.to_owned();
                }
            }
        }
    }

    /// The mods only this profile has, which deleting it would delete too.
    pub fn mods_only_in(&self, name: &str) -> Vec<&Mod> {
        self.profile_mods(name)
            .into_iter()
            .filter(|m| !self.profiles.iter().any(|p| p.name != name && p.has(&m.id)))
            .collect()
    }

    /// Deletes a profile and the mods no other profile has. Deleting the
    /// active one switches to the first of the rest. Returns how many mods
    /// were deleted.
    pub fn delete_profile(&mut self, name: &str) -> Result<usize> {
        if !self.profiles.iter().any(|p| p.name == name) {
            bail!("There's no profile called {name}");
        }
        if self.profiles.len() == 1 {
            bail!("You need at least one profile");
        }
        let doomed: Vec<String> = self
            .mods_only_in(name)
            .iter()
            .map(|m| m.id.clone())
            .collect();
        if self.active_profile.as_deref() == Some(name) {
            let next = self
                .profiles
                .iter()
                .find(|p| p.name != name)
                .map(|p| p.name.clone())
                .expect("checked above");
            self.update_active_profile();
            self.load_profile(&next);
        }
        self.profiles.retain(|p| p.name != name);
        for id in &doomed {
            self.delete_files(id)?;
        }
        self.others.retain(|m| !doomed.contains(&m.id));
        log::info!(
            "deleted profile {name} and {} mods only it had",
            doomed.len()
        );
        self.save()?;
        Ok(doomed.len())
    }

    /// A trimmed profile name, or why it can't be used. `renaming` is the
    /// profile's current name, which it may keep.
    fn check_profile_name(&self, name: &str, renaming: Option<&str>) -> Result<String> {
        let name = name.trim();
        if name.is_empty() {
            bail!("A profile needs a name");
        }
        if self
            .profiles
            .iter()
            .any(|p| p.name.eq_ignore_ascii_case(name) && Some(p.name.as_str()) != renaming)
        {
            bail!("There's already a profile called {name}");
        }
        Ok(name.to_owned())
    }
}
