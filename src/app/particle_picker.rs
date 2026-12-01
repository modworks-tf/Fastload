//! The Particles tab. Fastload merges the particle effects from every mod
//! that's on into one set of particle files when you apply. This tab shows
//! what each mod changes and lets you pick a winner where mods clash.
//!
//! Simple view: effects grouped by what they are (explosions, fire, …),
//! with one choice per group. Detailed view: a choice per effect.

use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum ParticleMode {
    #[default]
    Simple,
    Detailed,
}

/// One named effect in one particle file, and who supplies it.
struct Effect<'a> {
    path: &'a str,
    name: &'a str,
    /// Mods (that are on) whose version of this effect is available, in load order.
    providers: Vec<&'a mods::Mod>,
    /// The mod whose version is used, if any (otherwise TF2's own).
    winner: Option<&'a mods::Mod>,
    /// Other effects that use this one, if it's a child effect.
    parents: Option<&'a BTreeSet<String>>,
}

/// A group's overall choice.
#[derive(Clone, PartialEq, Eq)]
enum GroupChoice {
    Combined,
    Only(String),
    Stock,
    Mixed,
}

/// A change to make: (mod id, path, effect, removal, selected).
type Pick = (String, String, String, bool, bool);

/// Makes one source an effect's only version (`None` = TF2's own).
type Choose<'a> = dyn Fn(&Effect, Option<&str>, &mut Vec<Pick>) + 'a;

/// The groups particle files fall into, matched against the file name.
/// The first group with a matching keyword wins.
const GROUPS: &[(&str, &[&str])] = &[
    ("Unusual effects", &["unusual"]),
    (
        "Explosions and rockets",
        &[
            "explosion",
            "bigboom",
            "stickybomb",
            "rocket",
            "cowmangler",
            "explode",
        ],
    ),
    ("Fire", &["flame", "burning", "drg_pyro", "fire"]),
    (
        "Bullets and impacts",
        &["impact", "shell", "bullet", "tracer", "nail", "muzzle"],
    ),
    ("Blood", &["blood"]),
    ("Medi Gun", &["medicgun"]),
    ("Buildings", &["teleport", "building", "sparks"]),
    (
        "Game modes and holidays",
        &[
            "halloween",
            "mvm",
            "passtime",
            "powerup",
            "eyeboss",
            "ghost",
            "flag",
            "bombinomicon",
            "xms",
            "smissmas",
            "summer",
        ],
    ),
    (
        "Maps and weather",
        &[
            "water", "rain", "smoke", "harbor", "urban", "doomsday", "storm", "volcano",
        ],
    ),
    (
        "Player and weapons",
        &[
            "crit",
            "taunt",
            "killstreak",
            "class_fx",
            "item_fx",
            "disguise",
            "nemesis",
            "speech",
            "cig",
            "soldierbuff",
            "conc",
            "rps",
            "weapon",
            "items_",
            "drg_",
            "dxhr",
            "bison",
        ],
    ),
];
const OTHER_GROUP: &str = "Other";

fn group_of(path: &str) -> &'static str {
    let file = path.rsplit('/').next().unwrap_or(path);
    GROUPS
        .iter()
        .find(|(_, keys)| keys.iter().any(|k| file.contains(k)))
        .map_or(OTHER_GROUP, |(name, _)| name)
}

impl FastloadApp {
    pub(super) fn inspect_particles(&mut self, ctx: &egui::Context) {
        let (Ok(library), Some(install)) = (&self.library, &self.install) else {
            return;
        };
        let plan = library.build_plan();
        let tf = install.tf_dir.clone();
        log::debug!("reading particle effects");
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(plan.particle_preview(&tf));
            ctx.request_repaint();
        });
        // Replaces any read still running; its result is dropped.
        self.particle_job = Some(ParticleJob {
            result: rx,
            started: std::time::Instant::now(),
        });
    }

    /// Collects the particle effects once they've been read.
    pub(super) fn poll_particles(&mut self) {
        let Some(job) = &self.particle_job else {
            return;
        };
        let Ok(result) = job.result.try_recv() else {
            return;
        };
        let elapsed = job.started.elapsed();
        self.particle_job = None;
        match result {
            Ok(view) => {
                log::debug!(
                    "read particle effects in {elapsed:.2?}: {} mods with particles",
                    view.packs.len()
                );
                self.particle_view = Some(view);
            }
            Err(e) => self.status = Status::error(format!("Couldn't read particle effects: {e:#}")),
        }
    }

    /// The Particles tab.
    pub(super) fn particles_page(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Particles");
            ui.add_space(10.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.particle_search)
                    .hint_text("Search effects")
                    .desired_width(200.0),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ready = self.particle_job.is_none() && self.install.is_some();
                if ui
                    .add_enabled(ready, egui::Button::new("Refresh"))
                    .clicked()
                {
                    self.inspect_particles(ui.ctx());
                }
                for (mode, label) in [
                    (ParticleMode::Detailed, "Detailed"),
                    (ParticleMode::Simple, "Simple"),
                ] {
                    if ui
                        .selectable_label(self.particle_mode == mode, label)
                        .clicked()
                    {
                        self.particle_mode = mode;
                    }
                }
            });
        });
        ui.label(
            RichText::new(
                "Fastload combines the effects from all your particle mods when you apply. \
                 Where two mods change the same effect, the one higher in your mod list is \
                 used unless you pick another here.",
            )
            .color(style::TEXT_WEAK),
        );
        ui.add_space(6.0);

        if !self.material_warnings.is_empty() {
            ui.collapsing(
                RichText::new(format!(
                    "{} particle materials weren't found in the last apply",
                    self.material_warnings.len()
                ))
                .color(WARN_COLOR),
                |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(90.0)
                        .show(ui, |ui| {
                            for warning in &self.material_warnings {
                                ui.label(RichText::new(warning).small());
                            }
                        });
                },
            );
        }

        let (Some(view), Ok(library)) = (&self.particle_view, &self.library) else {
            let has_particles = self.library.as_ref().is_ok_and(|l| {
                l.mods()
                    .iter()
                    .any(|m| m.enabled && m.kinds.contains(&Kind::Particles))
            });
            let text = if self.particle_job.is_some() {
                "Reading particle effects…"
            } else if !has_particles {
                "Turn on a mod with particle effects to choose its effects here."
            } else {
                "Click Refresh to read the particle effects."
            };
            ui.add_space(20.0);
            ui.vertical_centered(|ui| ui.label(RichText::new(text).color(style::TEXT_WEAK)));
            return;
        };

        // Every effect the mods that are on supply, with its providers and winner.
        let mut effects: BTreeMap<(&str, &str), Effect> = BTreeMap::new();
        for m in library.mods().iter().filter(|m| m.enabled) {
            let Some(pack) = view.packs.get(&m.id) else {
                continue;
            };
            for (path, options) in pack {
                for option in options.iter().filter(|o| !o.removal) {
                    let effect = effects
                        .entry((path.as_str(), option.name.as_str()))
                        .or_insert_with(|| Effect {
                            path,
                            name: &option.name,
                            providers: Vec::new(),
                            winner: None,
                            parents: view.parents.get(path).and_then(|p| p.get(&option.name)),
                        });
                    effect.providers.push(m);
                    if effect.winner.is_none() && option.selected(m.particles.get(path)) {
                        effect.winner = Some(m);
                    }
                }
            }
        }

        let query = self.particle_search.trim().to_lowercase();
        let matches = |e: &Effect| {
            query.is_empty()
                || e.name.to_lowercase().contains(&query)
                || e.path.to_lowercase().contains(&query)
        };
        let mut picks: Vec<Pick> = Vec::new();
        let choose = |e: &Effect, source: Option<&str>, picks: &mut Vec<Pick>| {
            for m in &e.providers {
                let on = source == Some(m.id.as_str());
                picks.push((
                    m.id.clone(),
                    e.path.to_owned(),
                    e.name.to_owned(),
                    false,
                    on,
                ));
            }
        };

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (path, error) in &view.errors {
                    ui.colored_label(ERR_COLOR, format!("{path}: {error}"));
                }
                if effects.is_empty() && view.errors.is_empty() {
                    ui.add_space(20.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(
                                "The mods that are on don't change any particle effects.",
                            )
                            .color(style::TEXT_WEAK),
                        );
                    });
                    return;
                }

                // ---- Clashes: effects more than one mod changes ----
                let clashes: Vec<&Effect> = effects
                    .values()
                    .filter(|e| e.providers.len() > 1 && matches(e))
                    .collect();
                if !clashes.is_empty() {
                    style::section(
                        ui,
                        &format!(
                            "{} {} changed by more than one mod",
                            clashes.len(),
                            if clashes.len() == 1 {
                                "effect is"
                            } else {
                                "effects are"
                            }
                        ),
                    );
                    egui::CollapsingHeader::new(
                        RichText::new("Pick which mod's version to use").color(style::TEXT_WEAK),
                    )
                    .id_salt("particle-clashes")
                    .default_open(clashes.len() <= 25)
                    .show(ui, |ui| {
                        for e in &clashes {
                            style::card(false, true).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                effect_title(ui, e);
                                ui.horizontal_wrapped(|ui| {
                                    for m in &e.providers {
                                        let on = e.winner.is_some_and(|w| w.id == m.id);
                                        if ui.selectable_label(on, &m.name).clicked() && !on {
                                            choose(e, Some(&m.id), &mut picks);
                                        }
                                    }
                                    let stock = e.winner.is_none();
                                    if ui.selectable_label(stock, "TF2's own").clicked() && !stock {
                                        choose(e, None, &mut picks);
                                    }
                                });
                            });
                            ui.add_space(2.0);
                        }
                    });
                }

                // ---- Groups (simple) or every effect (detailed) ----
                let mut groups: BTreeMap<&str, Vec<&Effect>> = BTreeMap::new();
                for e in effects.values().filter(|e| matches(e)) {
                    groups.entry(group_of(e.path)).or_default().push(e);
                }
                style::section(ui, "All particle effects");
                for (group, list) in &groups {
                    match self.particle_mode {
                        ParticleMode::Simple => {
                            group_card(ui, group, list, library, &mut picks, &choose)
                        }
                        ParticleMode::Detailed => {
                            detailed_group(ui, group, list, &mut picks, &choose)
                        }
                    }
                    ui.add_space(2.0);
                }

                // ---- Detailed extras: stock effects a mod leaves out ----
                if self.particle_mode == ParticleMode::Detailed {
                    removals(ui, view, library, &mut picks);
                }
                let other_files: usize = view.files.values().map(Vec::len).sum();
                if other_files > 0 {
                    ui.add_space(6.0);
                    ui.collapsing(
                        format!("Other files in particle mods ({other_files})"),
                        |ui| {
                            for (mod_id, files) in &view.files {
                                let from = library.get(mod_id).map_or(mod_id.as_str(), |m| &m.name);
                                for (path, winner) in files {
                                    let winner =
                                        library.get(winner).map_or(winner.as_str(), |m| &m.name);
                                    ui.label(
                                        RichText::new(format!(
                                            "{path}  from {from}, used: {winner}"
                                        ))
                                        .small(),
                                    );
                                }
                            }
                        },
                    );
                }
            });

        if !picks.is_empty()
            && let Ok(library) = &mut self.library
            && let Err(e) = library.select_particles(&picks)
        {
            self.status = Status::error(format!("Couldn't save particle choice: {e:#}"));
        }
    }
}

/// The effect's name, its file, and whether it's part of another effect.
fn effect_title(ui: &mut egui::Ui, e: &Effect) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(e.name).strong());
        ui.label(RichText::new(e.path).color(style::TEXT_WEAK).small());
        if let Some(parents) = e.parents {
            ui.label(
                RichText::new("part of another effect")
                    .color(style::TEXT_WEAK)
                    .small(),
            )
            .on_hover_text(format!(
                "Used by {}",
                parents
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    });
}

/// A group in the simple view: who changes it, and one choice for all of it.
fn group_card(
    ui: &mut egui::Ui,
    group: &str,
    list: &[&Effect],
    library: &Library,
    picks: &mut Vec<Pick>,
    choose: &Choose,
) {
    // Mods involved, in load order.
    let mut mods_in: Vec<&mods::Mod> = Vec::new();
    for e in list {
        for m in &e.providers {
            if !mods_in.iter().any(|x| x.id == m.id) {
                mods_in.push(m);
            }
        }
    }
    mods_in.sort_by_key(|m| library.mods().iter().position(|x| x.id == m.id));

    // Every effect from the highest mod that has it.
    let combined = list
        .iter()
        .all(|e| e.winner.map(|w| w.id.as_str()) == e.providers.first().map(|p| p.id.as_str()));
    // Each effect the mod has comes from it; the rest stay TF2's own.
    let only = |id: &str| {
        list.iter().all(|e| {
            let has = e.providers.iter().any(|m| m.id == id);
            e.winner.map(|w| w.id.as_str()) == has.then_some(id)
        })
    };
    let current = if list.iter().all(|e| e.winner.is_none()) {
        GroupChoice::Stock
    } else if mods_in.len() > 1 && combined {
        GroupChoice::Combined
    } else if let Some(m) = mods_in.iter().find(|m| only(&m.id)) {
        GroupChoice::Only(m.id.clone())
    } else {
        GroupChoice::Mixed
    };
    let clashes = list.iter().filter(|e| e.providers.len() > 1).count();

    style::card(false, true).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(group).strong().size(15.0));
                let names: Vec<&str> = mods_in.iter().map(|m| m.name.as_str()).collect();
                let mut detail = format!(
                    "{} {} · from {}",
                    list.len(),
                    if list.len() == 1 { "effect" } else { "effects" },
                    names.join(", ")
                );
                if clashes > 0 {
                    detail.push_str(&format!(
                        " · {clashes} {}",
                        if clashes == 1 { "clash" } else { "clashes" }
                    ));
                }
                ui.label(RichText::new(detail).color(style::TEXT_WEAK).small());
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = |c: &GroupChoice| match c {
                    GroupChoice::Combined => "All mods combined".to_owned(),
                    GroupChoice::Only(id) => {
                        let name = mods_in
                            .iter()
                            .find(|m| m.id == *id)
                            .map_or("", |m| m.name.as_str());
                        format!("Only {name}")
                    }
                    GroupChoice::Stock => "TF2's own".to_owned(),
                    GroupChoice::Mixed => "Custom mix".to_owned(),
                };
                let mut chosen = current.clone();
                egui::ComboBox::from_id_salt(("particle-group", group))
                    .width(200.0)
                    .selected_text(label(&current))
                    .show_ui(ui, |ui| {
                        if mods_in.len() > 1 {
                            ui.selectable_value(
                                &mut chosen,
                                GroupChoice::Combined,
                                label(&GroupChoice::Combined),
                            )
                            .on_hover_text(
                                "Use every mod's effects. Where they clash, the higher mod wins.",
                            );
                        }
                        for m in &mods_in {
                            let choice = GroupChoice::Only(m.id.clone());
                            let text = label(&choice);
                            ui.selectable_value(&mut chosen, choice, text);
                        }
                        ui.selectable_value(
                            &mut chosen,
                            GroupChoice::Stock,
                            label(&GroupChoice::Stock),
                        );
                    });
                if chosen != current {
                    for e in list {
                        let source = match &chosen {
                            GroupChoice::Combined => e.providers.first().map(|m| m.id.as_str()),
                            GroupChoice::Only(id) => e
                                .providers
                                .iter()
                                .any(|m| m.id == *id)
                                .then_some(id.as_str()),
                            GroupChoice::Stock | GroupChoice::Mixed => None,
                        };
                        choose(e, source, picks);
                    }
                }
            });
        });
    });
}

/// A group in the detailed view: every effect with its own source menu.
fn detailed_group(
    ui: &mut egui::Ui,
    group: &str,
    list: &[&Effect],
    picks: &mut Vec<Pick>,
    choose: &Choose,
) {
    egui::CollapsingHeader::new(RichText::new(format!("{group} ({})", list.len())).strong())
        .id_salt(("particle-detail", group))
        .show(ui, |ui| {
            for e in list {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| effect_title(ui, e));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let current = e.winner.map(|m| m.id.clone());
                        let mut chosen = current.clone();
                        let text = e.winner.map_or("TF2's own", |m| m.name.as_str());
                        egui::ComboBox::from_id_salt(("particle-effect", e.path, e.name))
                            .width(180.0)
                            .selected_text(text)
                            .show_ui(ui, |ui| {
                                for m in &e.providers {
                                    ui.selectable_value(&mut chosen, Some(m.id.clone()), &m.name);
                                }
                                ui.selectable_value(&mut chosen, None, "TF2's own");
                            });
                        if chosen != current {
                            choose(e, chosen.as_deref(), picks);
                        }
                    });
                });
                ui.separator();
            }
        });
}

/// Stock effects that a mod's particle file leaves out. By default TF2's
/// own version stays; ticking one removes it from the merged file.
fn removals(
    ui: &mut egui::Ui,
    view: &mods::ParticlePreview,
    library: &Library,
    picks: &mut Vec<Pick>,
) {
    let packs: Vec<(&mods::Mod, &BTreeMap<String, Vec<mods::EffectOption>>)> = library
        .mods()
        .iter()
        .filter(|m| m.enabled)
        .filter_map(|m| view.packs.get(&m.id).map(|pack| (m, pack)))
        .collect();
    let any = packs
        .iter()
        .any(|(_, pack)| pack.values().flatten().any(|o| o.removal));
    if !any {
        return;
    }
    ui.add_space(6.0);
    ui.collapsing("Stock effects your mods leave out", |ui| {
        ui.label(
            RichText::new(
                "These are in TF2's version of a particle file but not in a mod's. TF2's \
                 version stays unless you tick it here to remove it.",
            )
            .color(style::TEXT_WEAK)
            .small(),
        );
        for (m, pack) in &packs {
            for (path, options) in *pack {
                let removable: Vec<&mods::EffectOption> =
                    options.iter().filter(|o| o.removal).collect();
                if removable.is_empty() {
                    continue;
                }
                ui.label(
                    RichText::new(format!("{}: {path}", m.name))
                        .strong()
                        .small(),
                );
                ui.push_id((&m.id, path), |ui| {
                    for option in removable {
                        let mut on = option.selected(m.particles.get(path));
                        if ui
                            .checkbox(&mut on, format!("Remove {}", option.name))
                            .changed()
                        {
                            picks.push((m.id.clone(), path.clone(), option.name.clone(), true, on));
                        }
                    }
                });
            }
        }
    });
}
