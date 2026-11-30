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

    pub(super) fn particle_picker(&mut self, ctx: &egui::Context) {
        let (Some(view), Ok(library)) = (&self.particle_view, &self.library) else {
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
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::unique("particle-effects")).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 60.0).clamp(200.0, 640.0));
            ui.heading("Particle effects");
            ui.label("Selected edits use load order. Unchanged effects come from TF2.");
            egui::ScrollArea::vertical()
                .max_height(ctx.content_rect().height() * 0.65)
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
            close = ui.button("Done").clicked();
        });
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
        if close || modal.should_close() {
            self.particle_view = None;
        }
    }
}
