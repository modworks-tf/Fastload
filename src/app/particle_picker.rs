use super::*;
use std::collections::{BTreeSet, HashMap};

struct Pick {
    id: String,
    path: String,
    name: String,
    removal: bool,
    selected: bool,
}

fn effect_row(
    ui: &mut egui::Ui,
    m: &mods::Mod,
    path: &str,
    option: &mods::EffectOption,
    owner: Option<&mods::Mod>,
    parents: Option<&BTreeSet<String>>,
) -> Option<Pick> {
    let mut selected = option.selected(m.particles.get(path));
    ui.horizontal_wrapped(|ui| {
        let clicked = ui.checkbox(&mut selected, &option.name).changed();
        if let Some(owner) = owner {
            ui.weak(format!("Winner: {}", owner.name));
        }
        if let Some(parents) = parents {
            ui.label("Child effect").on_hover_text(format!(
                "Referenced by {}",
                parents
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        clicked.then(|| Pick {
            id: m.id.clone(),
            path: path.to_owned(),
            name: option.name.clone(),
            removal: option.removal,
            selected,
        })
    })
    .inner
}

impl FastloadApp {
    pub(super) fn inspect_particles(&mut self, ctx: &egui::Context) {
        let (Ok(library), Some(install)) = (&self.library, &self.install) else {
            return;
        };
        let plan = library.build_plan();
        let tf = install.tf_dir.clone();
        self.start_job(ctx, "Reading particle effects…", move || {
            JobResult::Particles(plan.particle_preview(&tf))
        });
    }

    /// The Particles tab: choose which particle effects each mod supplies.
    pub(super) fn particles_page(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Particle effects");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ready = self.job.is_none() && self.install.is_some();
                if ui.add_enabled(ready, egui::Button::new("Refresh")).clicked() {
                    self.inspect_particles(ui.ctx());
                }
            });
        });
        ui.label(
            RichText::new("Selected edits use load order. Unchanged effects come from TF2.")
                .color(super::style::TEXT_WEAK),
        );
        ui.add_space(6.0);
        let (Some(view), Ok(library)) = (&self.particle_view, &self.library) else {
            let has_particles = self.library.as_ref().is_ok_and(|l| {
                l.mods().iter().any(|m| m.enabled && m.kinds.contains(&Kind::Particles))
            });
            let text = if self.job.is_some() {
                "Reading particle effects…"
            } else if !has_particles {
                "Turn on a mod with particle effects to choose its effects here."
            } else {
                "Click Refresh to read the particle effects."
            };
            ui.label(RichText::new(text).color(super::style::TEXT_WEAK));
            return;
        };
        let mut owners = HashMap::new();
        for m in library.mods().iter().filter(|m| m.enabled) {
            if let Some(pack) = view.packs.get(&m.id) {
                for (path, options) in pack {
                    for option in options {
                        if option.selected(m.particles.get(path)) {
                            owners.entry((path, &option.name)).or_insert(m);
                        }
                    }
                }
            }
        }
        let mut change = None;
        {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (path, error) in &view.errors {
                        ui.colored_label(ERR_COLOR, format!("{path}: {error}"));
                    }
                    if view.packs.is_empty() && view.errors.is_empty() {
                        ui.label("The enabled mods contain no particle collections.");
                    }
                    for m in library.mods() {
                        let Some(pack) = view.packs.get(&m.id) else { continue };
                        ui.separator();
                        ui.label(RichText::new(&m.name).strong());
                        ui.push_id(&m.id, |ui| {
                            for (path, options) in pack {
                                ui.collapsing(path, |ui| {
                                    let mut row = |ui: &mut egui::Ui, opt: &mods::EffectOption| {
                                        let owner = owners.get(&(path, &opt.name)).copied();
                                        let parents = view.parents.get(path).and_then(|p| p.get(&opt.name));
                                        if let Some(pick) = effect_row(ui, m, path, opt, owner, parents) {
                                            change = Some(pick);
                                        }
                                    };
                                    if options.iter().all(|o| o.removal) {
                                        ui.weak("No added or edited effects.");
                                    }
                                    for opt in options.iter().filter(|o| !o.removal) {
                                        row(ui, opt);
                                    }
                                    if options.iter().any(|o| o.removal) {
                                        ui.collapsing("Remove omitted stock effects", |ui| {
                                            ui.label("Check an effect to remove it from this collection.");
                                            for opt in options.iter().filter(|o| o.removal) {
                                                row(ui, opt);
                                            }
                                        });
                                    }
                                });
                            }
                            if let Some(files) = view.files.get(&m.id) {
                                ui.collapsing(format!("Other files ({})", files.len()), |ui| {
                                    for (path, id) in files {
                                        let name = library.get(id).map_or(id.as_str(), |m| m.name.as_str());
                                        ui.label(format!("{path}  (winner: {name})"));
                                    }
                                });
                            }
                        });
                    }
                });
        }
        if let Some(pick) = change
            && let Ok(library) = &mut self.library
            && let Err(e) = library.select_particle(
                &pick.id,
                &pick.path,
                &pick.name,
                pick.removal,
                pick.selected,
            )
        {
            self.status = Status::error(format!("Couldn't save particle choice: {e:#}"));
        }
    }
}
