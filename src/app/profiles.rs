//! Profiles in the window: the picker above Apply, the empty-profile view,
//! and the dialog that brings mods in from other profiles.

use std::collections::BTreeSet;

use eframe::egui::{self, RichText};
use fastload::mods;

use super::{ERR_COLOR, FastloadApp, Page, Status, kind_tag, style};

/// A profile name being typed in the sidebar.
pub enum ProfileEdit {
    New(String),
    /// The profile's current name, and the new one so far.
    Rename(String, String),
}

/// Mods in other profiles that the active one doesn't have, by profile:
/// (profile, [(id, name, kinds)]). Profiles with none are left out.
type Offer = Vec<(String, Vec<(String, String, Vec<mods::Kind>)>)>;

impl FastloadApp {
    /// What other profiles have that this one doesn't. A mod several of
    /// them share is listed once, under the first.
    fn offer(&self) -> Offer {
        let Ok(library) = &self.library else {
            return Vec::new();
        };
        let mut seen: BTreeSet<&str> = library.mods().iter().map(|m| m.id.as_str()).collect();
        library
            .profiles()
            .iter()
            .filter(|p| p.name != library.active_profile())
            .map(|p| {
                let mods = library
                    .profile_mods(&p.name)
                    .into_iter()
                    .filter(|m| seen.insert(m.id.as_str()))
                    .map(|m| (m.id.clone(), m.name.clone(), m.kinds.clone()))
                    .collect::<Vec<_>>();
                (p.name.clone(), mods)
            })
            .filter(|(_, mods)| !mods.is_empty())
            .collect()
    }

    /// Whether another profile has mods this one could take.
    pub(super) fn can_add_from_profiles(&self) -> bool {
        !self.offer().is_empty()
    }

    pub(super) fn open_profile_import(&mut self) {
        self.profile_import = Some(BTreeSet::new());
    }

    /// The sidebar's profile picker, just above Apply.
    pub(super) fn profile_picker(&mut self, ui: &mut egui::Ui) {
        let Ok(library) = &self.library else { return };
        let active = library.active_profile().to_owned();
        let profiles: Vec<(String, usize)> = library
            .profiles()
            .iter()
            .map(|p| (p.name.clone(), p.mod_count()))
            .collect();
        let busy = self.job.is_some();
        let width = ui.available_width();

        ui.label(
            RichText::new("PROFILE")
                .color(style::TEXT_WEAK)
                .size(11.0)
                .strong(),
        );

        // Typing a name.
        if let Some(edit) = &mut self.profile_edit {
            let name = match edit {
                ProfileEdit::New(name) | ProfileEdit::Rename(_, name) => name,
            };
            let response = ui.add(
                egui::TextEdit::singleline(name)
                    .hint_text("Like Sniper or Saxton Hale")
                    .desired_width(width),
            );
            if self.focus_profile {
                response.request_focus();
                self.focus_profile = false;
            }
            let entered = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let mut save = entered;
            let mut cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
            ui.horizontal(|ui| {
                let half = (width - ui.spacing().item_spacing.x) / 2.0;
                let label = if matches!(edit, ProfileEdit::New(_)) {
                    "Create"
                } else {
                    "Save"
                };
                save |= ui
                    .add(style::primary_button(label).min_size(egui::vec2(half, 26.0)))
                    .clicked();
                cancel |= ui
                    .add(style::secondary_button("Cancel").min_size(egui::vec2(half, 26.0)))
                    .clicked();
            });
            if cancel {
                self.profile_edit = None;
            } else if save && let Some(edit) = self.profile_edit.take() {
                let Ok(library) = &mut self.library else {
                    return;
                };
                let result = match &edit {
                    ProfileEdit::New(name) => library.create_profile(name),
                    ProfileEdit::Rename(old, name) => library.rename_profile(old, name),
                };
                match result {
                    Ok(()) => {
                        if matches!(edit, ProfileEdit::New(_)) {
                            self.after_profile_switch();
                        }
                    }
                    Err(e) => {
                        // Keep the box open so the name can be fixed.
                        self.status = Status::error(format!("{e:#}"));
                        self.profile_edit = Some(edit);
                        self.focus_profile = true;
                    }
                }
                self.refresh_conflicts();
            }
            return;
        }

        // "Are you sure?", in place.
        if let Some(name) = self.confirm_profile_delete.clone() {
            let doomed = library.mods_only_in(&name).len();
            let question = match doomed {
                0 => format!("Delete {name}? Its mods stay in your other profiles."),
                1 => format!("Delete {name} and the 1 mod only it has?"),
                n => format!("Delete {name} and the {n} mods only it has?"),
            };
            ui.add(egui::Label::new(RichText::new(question).color(ERR_COLOR).small()).wrap());
            let mut delete = false;
            let mut cancel = false;
            ui.horizontal(|ui| {
                let half = (width - ui.spacing().item_spacing.x) / 2.0;
                let button =
                    egui::Button::new(RichText::new("Delete").color(egui::Color32::WHITE).strong())
                        .fill(ERR_COLOR.gamma_multiply(0.8))
                        .corner_radius(6.0)
                        .min_size(egui::vec2(half, 26.0));
                delete = ui.add_enabled(!busy, button).clicked();
                cancel = ui
                    .add(style::secondary_button("Cancel").min_size(egui::vec2(half, 26.0)))
                    .clicked();
            });
            if delete {
                self.confirm_profile_delete = None;
                let Ok(library) = &mut self.library else {
                    return;
                };
                match library.delete_profile(&name) {
                    Ok(deleted) => {
                        self.status = Status::ok(match deleted {
                            0 => format!("Deleted {name}."),
                            1 => format!("Deleted {name} and the 1 mod only it had."),
                            n => format!("Deleted {name} and the {n} mods only it had."),
                        });
                        self.after_profile_switch();
                    }
                    Err(e) => self.status = Status::error(format!("{e:#}")),
                }
                self.refresh_conflicts();
            } else if cancel {
                self.confirm_profile_delete = None;
            }
            return;
        }

        let mut switch = None;
        let mut new = false;
        let mut rename = false;
        let mut delete = false;
        let only_one = profiles.len() == 1;
        ui.add_enabled_ui(!busy, |ui| {
            egui::ComboBox::from_id_salt("profile")
                .selected_text(RichText::new(&active).strong())
                .width(width)
                .height(320.0)
                .show_ui(ui, |ui| {
                    ui.set_min_width(200.0);
                    for (name, count) in &profiles {
                        let selected = *name == active;
                        let text = format!(
                            "{name}  ·  {count} {}",
                            if *count == 1 { "mod" } else { "mods" }
                        );
                        if ui.selectable_label(selected, text).clicked() && !selected {
                            switch = Some(name.clone());
                        }
                    }
                    style::menu_separator(ui);
                    new = style::menu_item(ui, style::Icon::Plus, "New profile", None)
                        .on_hover_text("Start an empty profile for a different set of mods")
                        .clicked();
                    rename = style::menu_item(ui, style::Icon::Pencil, "Rename", None).clicked();
                    delete = ui
                        .add_enabled_ui(!only_one, |ui| {
                            style::menu_item(ui, style::Icon::Trash, "Delete", Some(ERR_COLOR))
                        })
                        .inner
                        .on_disabled_hover_text("You need at least one profile")
                        .clicked();
                })
                .response
                .on_hover_text(
                    "Profiles are separate mod lists to switch between, like one for Sniper \
                     mods and one for Saxton Hale",
                )
                .on_disabled_hover_text("Wait until Fastload is done");
        });

        if let Some(name) = switch {
            self.change_library(|l| l.switch_profile(&name));
            self.after_profile_switch();
            self.status = Status::ok(format!("Switched to {name}. Apply to use it in TF2."));
        }
        if new {
            self.profile_edit = Some(ProfileEdit::New(String::new()));
            self.focus_profile = true;
        }
        if rename {
            self.profile_edit = Some(ProfileEdit::Rename(active.clone(), active.clone()));
            self.focus_profile = true;
        }
        if delete {
            self.confirm_profile_delete = Some(active);
        }
    }

    /// Another profile's mods are showing now.
    fn after_profile_switch(&mut self) {
        self.particle_view = None;
        self.kind_filter.clear();
        self.filter.clear();
        self.renaming = None;
        if self.page == Page::Competitive {
            self.scan_unmanaged();
        }
    }

    /// The mod list of a profile with no mods yet.
    pub(super) fn empty_profile(&mut self, ui: &mut egui::Ui) {
        let Ok(library) = &self.library else { return };
        let profile = library.active_profile().to_owned();
        let others = self.can_add_from_profiles();
        let mut import = false;
        let mut add = false;
        ui.add_space(64.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(format!("No mods in {profile} yet"))
                    .size(19.0)
                    .strong(),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(if others {
                    "Bring in mods from another profile, or drop a mod folder, .zip, .rar, .7z \
                     or .vpk on this window."
                } else {
                    "Drop a mod folder, .zip, .rar, .7z or .vpk on this window, or use Add mods."
                })
                .color(style::TEXT_WEAK),
            );
            ui.add_space(12.0);
            let buttons = if others { 2 } else { 1 };
            let width = 200.0 * buttons as f32 + ui.spacing().item_spacing.x * (buttons - 1) as f32;
            style::centered_row(ui, width, |ui| {
                if others {
                    import = ui
                        .add(
                            style::primary_button("Add from another profile")
                                .min_size(egui::vec2(200.0, 32.0)),
                        )
                        .clicked();
                }
                let button = if others {
                    style::secondary_button("Add mods")
                } else {
                    style::primary_button("Add mods")
                };
                add = ui.add(button.min_size(egui::vec2(200.0, 32.0))).clicked();
            });
        });
        if import {
            self.open_profile_import();
        }
        if add {
            self.pick_mods(ui.ctx());
        }
    }

    /// Picks mods from other profiles to add to this one.
    pub(super) fn profile_import_dialog(&mut self, ctx: &egui::Context) {
        if self.profile_import.is_none() {
            return;
        }
        let offer = self.offer();
        let active = self
            .library
            .as_ref()
            .map_or(String::new(), |l| l.active_profile().to_owned());
        let Some(picked) = &mut self.profile_import else {
            return;
        };
        let mut add = false;
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::unique("profile-import")).show(ctx, |ui| {
            ui.set_width(480.0);
            ui.heading(format!("Add mods to {active}"));
            ui.label(
                RichText::new(
                    "Pick mods from your other profiles. They're shared, not copied, so they \
                     take no extra space. Particle choices go with them.",
                )
                .color(style::TEXT_WEAK),
            );
            ui.add_space(6.0);
            if offer.is_empty() {
                ui.label(
                    RichText::new("Your other profiles have no mods this one doesn't.")
                        .color(style::TEXT_WEAK),
                );
            }
            egui::ScrollArea::vertical()
                .max_height(360.0)
                .show(ui, |ui| {
                    for (profile, mods) in &offer {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(profile).strong());
                            let all = mods.iter().all(|(id, ..)| picked.contains(id));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .small_button(if all {
                                            "Select none"
                                        } else {
                                            "Select all"
                                        })
                                        .clicked()
                                    {
                                        for (id, ..) in mods {
                                            if all {
                                                picked.remove(id);
                                            } else {
                                                picked.insert(id.clone());
                                            }
                                        }
                                    }
                                },
                            );
                        });
                        for (id, name, kinds) in mods {
                            style::card(false, true).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let mut on = picked.contains(id);
                                    if style::toggle(ui, &mut on).changed() {
                                        if on {
                                            picked.insert(id.clone());
                                        } else {
                                            picked.remove(id);
                                        }
                                    }
                                    ui.label(RichText::new(name).strong());
                                    for kind in kinds {
                                        kind_tag(ui, *kind);
                                    }
                                });
                            });
                        }
                    }
                });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let n = picked.len();
                let label = match n {
                    0 => "Add mods".to_owned(),
                    1 => "Add 1 mod".to_owned(),
                    n => format!("Add {n} mods"),
                };
                add = ui
                    .add_enabled(n > 0, style::primary_button(&label))
                    .on_disabled_hover_text("Pick at least one mod")
                    .clicked();
                close = ui.add(style::secondary_button("Cancel")).clicked();
            });
        });
        if modal.should_close() {
            close = true;
        }
        if add {
            // In the order they're listed, so they keep their profile's order.
            let ids: Vec<String> = offer
                .iter()
                .flat_map(|(_, mods)| mods)
                .map(|(id, ..)| id)
                .filter(|id| picked.contains(*id))
                .cloned()
                .collect();
            self.profile_import = None;
            let Ok(library) = &mut self.library else {
                return;
            };
            match library.add_from_profiles(&ids) {
                Ok(n) => {
                    self.status = Status::ok(format!(
                        "Added {n} {} to {active}.",
                        if n == 1 { "mod" } else { "mods" }
                    ));
                }
                Err(e) => self.status = Status::error(format!("{e:#}")),
            }
            self.refresh_conflicts();
        } else if close {
            self.profile_import = None;
        }
    }
}
