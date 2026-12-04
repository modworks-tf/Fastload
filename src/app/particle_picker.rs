//! The Particles tab. Fastload merges the particle effects from every mod
//! that's on into TF2's particle files when you apply. This tab shows what
//! the mods change, grouped by what the effects are (explosions, fire, …),
//! and lets you pick whose version of an effect is used.
//!
//! From the top: effects more than one mod changes (the one real decision),
//! then a card per type with one choice for all of it that opens into a
//! choice per effect, then the advanced extras.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// How long Reset waits for its second click.
const CONFIRM_FOR: Duration = Duration::from_secs(3);

/// Clash lists longer than this start closed.
const OPEN_CLASHES_UP_TO: usize = 25;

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

impl Effect<'_> {
    fn winner_id(&self) -> Option<&str> {
        self.winner.map(|m| m.id.as_str())
    }

    /// Whether it's as it would be with no choices made: the highest mod wins.
    fn is_default(&self) -> bool {
        self.winner_id() == self.providers.first().map(|m| m.id.as_str())
    }

    fn has(&self, id: &str) -> bool {
        self.providers.iter().any(|m| m.id == id)
    }
}

/// A type's overall choice.
#[derive(Clone, PartialEq, Eq)]
enum GroupChoice {
    /// Every mod's effects, the higher mod winning clashes (the default).
    Combined,
    Only(String),
    Stock,
    /// Picked effect by effect; shown, but not offered.
    Mixed,
}

/// A change to make: (mod id, path, effect, removal, selected).
type Pick = (String, String, String, bool, bool);

/// Makes `source` the only version of the effect used (`None` = TF2's own).
fn choose(e: &Effect, source: Option<&str>, picks: &mut Vec<Pick>) {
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
}

/// Clears every choice for the effect, so the highest mod's version is used.
fn use_default(e: &Effect, picks: &mut Vec<Pick>) {
    for m in &e.providers {
        picks.push((
            m.id.clone(),
            e.path.to_owned(),
            e.name.to_owned(),
            false,
            true,
        ));
    }
}

/// "1 effect", "2 effects".
fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// "A", "A and B", "A, B and C".
fn join_names<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    let names: Vec<&str> = names.into_iter().collect();
    match names.as_slice() {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The types particle files fall into, matched against the file name.
/// The first type with a matching keyword wins.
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

/// The type's position in `GROUPS` (`GROUPS.len()` for Other), so types
/// are listed in that order with Other last.
fn group_index(path: &str) -> usize {
    let file = path.rsplit('/').next().unwrap_or(path);
    GROUPS
        .iter()
        .position(|(_, keys)| keys.iter().any(|k| file.contains(k)))
        .unwrap_or(GROUPS.len())
}

fn group_name(index: usize) -> &'static str {
    GROUPS.get(index).map_or(OTHER_GROUP, |(name, _)| name)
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
            started: Instant::now(),
        });
    }

    /// Collects the particle effects once they've been read.
    pub(super) fn poll_particles(&mut self) {
        let Some(job) = &self.particle_job else {
            return;
        };
        let Some(result) = super::answer(&job.result) else {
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
            Err(e) => {
                self.status = Status::error(format!("Couldn't read particle effects: {e:#}"));
                // Shown on the tab, and stops it reading again every frame.
                let mut view = mods::ParticlePreview::default();
                view.errors
                    .insert("Reading particle effects".to_owned(), format!("{e:#}"));
                self.particle_view = Some(view);
            }
        }
    }

    /// The Particles tab.
    pub(super) fn particles_page(&mut self, ui: &mut egui::Ui) {
        let has_particles = self.library.as_ref().is_ok_and(|l| {
            l.mods()
                .iter()
                .any(|m| m.enabled && m.kinds.contains(&Kind::Particles))
        });
        // Read the effects whenever there's nothing to show yet (after an
        // import, say), but not while an import or Apply is running.
        if self.particle_view.is_none()
            && self.particle_job.is_none()
            && self.job.is_none()
            && has_particles
            && self.install.is_some()
        {
            self.inspect_particles(ui.ctx());
        }
        if let Some(since) = self.confirm_particle_reset {
            match CONFIRM_FOR.checked_sub(since.elapsed()) {
                Some(left) => ui.ctx().request_repaint_after(left),
                None => self.confirm_particle_reset = None,
            }
        }

        ui.heading("Particles");
        ui.label(
            RichText::new(
                "When you apply, Fastload puts the effects from all your particle mods \
                 together. If two mods change the same effect, the one higher in your mod \
                 list is used. You only need this page to change that, or to turn some \
                 effects back to TF2's own. Changes here are used the next time you apply.",
            )
            .color(style::TEXT_WEAK),
        );
        ui.add_space(4.0);

        if !self.material_warnings.is_empty() {
            let n = self.material_warnings.len();
            ui.collapsing(
                RichText::new(format!(
                    "{} the last apply",
                    if n == 1 {
                        "1 particle material wasn't found in".to_owned()
                    } else {
                        format!("{n} particle materials weren't found in")
                    }
                ))
                .color(WARN_COLOR),
                |ui| {
                    ui.label(
                        RichText::new(
                            "Effects that use these may look wrong or not show in game. The \
                             mod they come from is probably missing some of its files.",
                        )
                        .color(style::TEXT_WEAK)
                        .small(),
                    );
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
            let text = if self.particle_job.is_some() || (has_particles && self.job.is_some()) {
                "Reading your particle mods…"
            } else if self.install.is_none() {
                "Find TF2 in Settings first. Fastload compares your mods with TF2's own effects."
            } else {
                "None of the mods that are on change particle effects. Turn one on in Mods \
                 to choose its effects here."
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
        // Stock effects a mod leaves out that the user chose to remove.
        let removed: Vec<(&mods::Mod, &str, &str)> = library
            .mods()
            .iter()
            .filter(|m| m.enabled)
            .filter_map(|m| view.packs.get(&m.id).map(|pack| (m, pack)))
            .flat_map(|(m, pack)| {
                pack.iter().flat_map(move |(path, options)| {
                    options
                        .iter()
                        .filter(|o| o.removal && o.selected(m.particles.get(path)))
                        .map(move |o| (m, path.as_str(), o.name.as_str()))
                })
            })
            .collect();
        let changed = effects.values().filter(|e| !e.is_default()).count() + removed.len();

        let mut picks: Vec<Pick> = Vec::new();

        // ---- Search, what the mods change, and Reset ----
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.particle_search)
                    .hint_text("Search effects")
                    .desired_width(200.0),
            );
            if !effects.is_empty() {
                let mods_count = library
                    .mods()
                    .iter()
                    .filter(|m| effects.values().any(|e| e.has(&m.id)))
                    .count();
                let mut summary = format!(
                    "{} {} {}",
                    count(mods_count, "mod", "mods"),
                    if mods_count == 1 { "changes" } else { "change" },
                    count(effects.len(), "effect", "effects"),
                );
                if changed > 0 {
                    summary.push_str(&format!(" · {changed} picked by you"));
                }
                ui.label(RichText::new(summary).color(style::TEXT_WEAK));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let confirming = self.confirm_particle_reset.is_some();
                let button = if confirming {
                    egui::Button::new(RichText::new("Are you sure?").color(ERR_COLOR))
                } else {
                    egui::Button::new("Reset choices")
                };
                let response = ui
                    .add_enabled(changed > 0, button)
                    .on_hover_text(if confirming {
                        "Click again to forget every choice made on this page"
                    } else {
                        "Go back to using the highest mod's version of every effect"
                    })
                    .on_disabled_hover_text("Nothing to reset. Every effect uses the default.");
                if response.clicked() {
                    if confirming {
                        self.confirm_particle_reset = None;
                        log::info!("reset particle choices");
                        for e in effects.values() {
                            use_default(e, &mut picks);
                        }
                        for (m, path, name) in &removed {
                            picks.push((
                                m.id.clone(),
                                (*path).to_owned(),
                                (*name).to_owned(),
                                true,
                                false,
                            ));
                        }
                    } else {
                        self.confirm_particle_reset = Some(Instant::now());
                    }
                }
            });
        });

        let query = self.particle_search.trim().to_lowercase();
        let searching = !query.is_empty();
        let matches = |e: &Effect| {
            !searching
                || e.name.to_lowercase().contains(&query)
                || e.path.to_lowercase().contains(&query)
                || group_name(group_index(e.path))
                    .to_lowercase()
                    .contains(&query)
        };

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if !view.errors.is_empty() {
                    ui.add_space(4.0);
                    errors_card(ui, &view.errors);
                }
                if effects.is_empty() {
                    if view.errors.is_empty() {
                        ui.add_space(20.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new(
                                    "The mods that are on don't change any of TF2's particle \
                                     effects.",
                                )
                                .color(style::TEXT_WEAK),
                            );
                        });
                    }
                    advanced(ui, view, library, &query, &mut picks);
                    return;
                }

                // ---- Clashes: effects more than one mod changes ----
                let clashes: Vec<&Effect> = effects
                    .values()
                    .filter(|e| e.providers.len() > 1 && matches(e))
                    .collect();
                if !clashes.is_empty() {
                    clashes_section(ui, &clashes, library, searching, &mut picks);
                }

                // ---- Every effect, by type ----
                let mut groups: BTreeMap<usize, Vec<&Effect>> = BTreeMap::new();
                for e in effects.values() {
                    groups.entry(group_index(e.path)).or_default().push(e);
                }
                style::section(ui, "Effects by type");
                ui.label(
                    RichText::new(
                        "Choose whose effects to use for a whole type, or open it to choose \
                         effect by effect.",
                    )
                    .color(style::TEXT_WEAK)
                    .small(),
                );
                let mut any = false;
                for (&index, list) in &groups {
                    let shown: Vec<&Effect> = list.iter().copied().filter(|e| matches(e)).collect();
                    if searching && shown.is_empty() {
                        continue;
                    }
                    any = true;
                    group_card(
                        ui,
                        group_name(index),
                        list,
                        &shown,
                        searching,
                        library,
                        &mut picks,
                    );
                    ui.add_space(2.0);
                }
                if !any {
                    ui.add_space(12.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "No effects match \u{201C}{}\u{201D}.",
                                self.particle_search.trim()
                            ))
                            .color(style::TEXT_WEAK),
                        );
                    });
                }

                advanced(ui, view, library, &query, &mut picks);
            });

        if !picks.is_empty()
            && let Ok(library) = &mut self.library
            && let Err(e) = library.select_particles(&picks)
        {
            self.status = Status::error(format!("Couldn't save particle choice: {e:#}"));
        }
    }
}

/// Particle files that can't be read or combined. Apply stops on them.
fn errors_card(ui: &mut egui::Ui, errors: &BTreeMap<String, String>) {
    style::card(false, true).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new(if errors.len() == 1 {
                "A particle file can't be used"
            } else {
                "Some particle files can't be used"
            })
            .strong()
            .color(ERR_COLOR),
        );
        ui.label(
            RichText::new(
                "Apply will stop on these until they're fixed. Turning off the mod named \
                 here, or getting a newer version of it, usually helps.",
            )
            .color(style::TEXT_WEAK)
            .small(),
        );
        for (path, error) in errors {
            ui.label(RichText::new(format!("{path}: {error}")).small());
        }
    });
}

/// The mods that supply any of `effects`, in load order.
fn mods_of<'a>(effects: &[&Effect<'a>], library: &Library) -> Vec<&'a mods::Mod> {
    let mut found: Vec<&mods::Mod> = Vec::new();
    for e in effects {
        for m in &e.providers {
            if !found.iter().any(|x| x.id == m.id) {
                found.push(m);
            }
        }
    }
    found.sort_by_key(|m| library.mods().iter().position(|x| x.id == m.id));
    found
}

/// Effects more than one mod changes: a quick choice for all of them, then
/// one per effect.
fn clashes_section(
    ui: &mut egui::Ui,
    clashes: &[&Effect],
    library: &Library,
    searching: bool,
    picks: &mut Vec<Pick>,
) {
    style::section(
        ui,
        &format!(
            "{} in more than one mod",
            count(clashes.len(), "effect", "effects")
        ),
    );
    ui.label(
        RichText::new(
            "Only one version of an effect can be used. By default it's the mod higher in \
             your mod list.",
        )
        .color(style::TEXT_WEAK)
        .small(),
    );

    if clashes.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Use for all of them:").color(style::TEXT_WEAK));
            let all_default = clashes.iter().all(|e| e.is_default());
            if ui
                .selectable_label(all_default, "Higher in the list")
                .on_hover_text("For each effect, use the mod higher in your mod list (the default)")
                .clicked()
            {
                for e in clashes {
                    use_default(e, picks);
                }
            }
            for m in mods_of(clashes, library) {
                let theirs: Vec<&&Effect> = clashes.iter().filter(|e| e.has(&m.id)).collect();
                let on = theirs.iter().all(|e| e.winner_id() == Some(m.id.as_str()));
                if ui
                    .selectable_label(on, &m.name)
                    .on_hover_text(format!(
                        "Use {}'s version of {}",
                        m.name,
                        if theirs.len() == clashes.len() {
                            "all of them".to_owned()
                        } else {
                            format!("the {} it has", count(theirs.len(), "effect", "effects"))
                        }
                    ))
                    .clicked()
                {
                    for e in theirs {
                        choose(e, Some(&m.id), picks);
                    }
                }
            }
        });
    }

    let header = if clashes.len() == 1 {
        "Choose for this effect".to_owned()
    } else {
        format!("Choose for each of the {} effects", clashes.len())
    };
    egui::CollapsingHeader::new(RichText::new(header).color(style::TEXT_WEAK))
        .id_salt("particle-clashes")
        .default_open(clashes.len() <= OPEN_CLASHES_UP_TO)
        .open(searching.then_some(true))
        .show(ui, |ui| {
            for e in clashes {
                style::card(false, true).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    effect_title(ui, e, true);
                    ui.horizontal_wrapped(|ui| {
                        for (i, m) in e.providers.iter().enumerate() {
                            let on = e.winner_id() == Some(m.id.as_str());
                            let text = if i == 0 {
                                format!("{} (default)", m.name)
                            } else {
                                m.name.clone()
                            };
                            if ui.selectable_label(on, text).clicked() && !on {
                                choose(e, Some(&m.id), picks);
                            }
                        }
                        let stock = e.winner.is_none();
                        if ui
                            .selectable_label(stock, "TF2's own")
                            .on_hover_text("Use neither mod's version")
                            .clicked()
                            && !stock
                        {
                            choose(e, None, picks);
                        }
                    });
                });
                ui.add_space(2.0);
            }
        });
}

/// The effect's name, its file, and whether it's part of another effect.
fn effect_title(ui: &mut egui::Ui, e: &Effect, show_group: bool) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(e.name).strong());
        let mut place = e.path.to_owned();
        if show_group {
            place = format!("{} · {place}", group_name(group_index(e.path)));
        }
        ui.label(RichText::new(place).color(style::TEXT_WEAK).small());
        if let Some(parents) = e.parents {
            ui.label(
                RichText::new("part of another effect")
                    .color(style::TEXT_WEAK)
                    .small(),
            )
            .on_hover_text(format!(
                "Plays as part of {}, so changing it changes those too",
                join_names(parents.iter().map(String::as_str))
            ));
        }
    });
}

/// A type: who changes it and one choice for all of it, opening into a
/// choice per effect.
fn group_card(
    ui: &mut egui::Ui,
    group: &str,
    list: &[&Effect],
    shown: &[&Effect],
    searching: bool,
    library: &Library,
    picks: &mut Vec<Pick>,
) {
    let mods_in = mods_of(list, library);
    let combined = list.iter().all(|e| e.is_default());
    // Each effect the mod has comes from it; the rest stay TF2's own.
    let only = |id: &str| {
        list.iter()
            .all(|e| e.winner_id() == e.has(id).then_some(id))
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
    let name_of = |id: &str| {
        mods_in
            .iter()
            .find(|m| m.id == id)
            .map_or("", |m| m.name.as_str())
    };
    let label = |c: &GroupChoice| match c {
        GroupChoice::Combined => "Every mod, higher wins".to_owned(),
        GroupChoice::Only(id) if mods_in.len() > 1 => format!("Only {}", name_of(id)),
        GroupChoice::Only(id) => name_of(id).to_owned(),
        GroupChoice::Stock => "TF2's own".to_owned(),
        GroupChoice::Mixed => "Picked one by one".to_owned(),
    };

    style::card(false, true).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(group).strong().size(15.0));
                let mut detail = format!(
                    "{} from {}",
                    count(list.len(), "effect", "effects"),
                    join_names(mods_in.iter().map(|m| m.name.as_str()))
                );
                if clashes > 0 {
                    detail.push_str(&format!(" · {clashes} in more than one mod"));
                }
                ui.label(RichText::new(detail).color(style::TEXT_WEAK).small());
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut chosen = current.clone();
                let combo = egui::ComboBox::from_id_salt(("particle-group", group))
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
                                "Use every mod's effects. Where they clash, the mod higher in \
                                 your list wins. This is the default.",
                            );
                        }
                        for m in &mods_in {
                            let choice = GroupChoice::Only(m.id.clone());
                            let text = label(&choice);
                            ui.selectable_value(&mut chosen, choice, text)
                                .on_hover_text(format!(
                                    "Use {}'s effects here, and TF2's own for the rest",
                                    m.name
                                ));
                        }
                        ui.selectable_value(
                            &mut chosen,
                            GroupChoice::Stock,
                            label(&GroupChoice::Stock),
                        )
                        .on_hover_text("Leave all of these effects as they are in TF2");
                    });
                if current == GroupChoice::Mixed {
                    combo.response.on_hover_text(
                        "You chose some of these effects one by one. Open the list below to \
                         see them, or pick here to set them all at once.",
                    );
                }
                if chosen != current {
                    for e in list {
                        match &chosen {
                            GroupChoice::Combined => use_default(e, picks),
                            GroupChoice::Only(id) => {
                                choose(e, e.has(id).then_some(id.as_str()), picks)
                            }
                            GroupChoice::Stock | GroupChoice::Mixed => choose(e, None, picks),
                        }
                    }
                }
            });
        });

        let header = if searching {
            format!("{} matching", count(shown.len(), "effect", "effects"))
        } else {
            "Choose effect by effect".to_owned()
        };
        egui::CollapsingHeader::new(RichText::new(header).color(style::TEXT_WEAK).small())
            .id_salt(("particle-group-effects", group))
            .open(searching.then_some(true))
            .show(ui, |ui| {
                for (i, e) in shown.iter().enumerate() {
                    if i > 0 {
                        ui.separator();
                    }
                    effect_row(ui, e, picks);
                }
            });
    });
}

/// One effect in a type's list, with its own choice: a switch when one mod
/// has it, a menu when more do.
fn effect_row(ui: &mut egui::Ui, e: &Effect, picks: &mut Vec<Pick>) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| effect_title(ui, e, false));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let [m] = e.providers.as_slice() {
                let mut on = e.winner.is_some();
                if style::toggle(ui, &mut on)
                    .on_hover_text(format!("On: {}'s version. Off: TF2's own.", m.name))
                    .changed()
                {
                    choose(e, on.then_some(m.id.as_str()), picks);
                }
                let text = if on { m.name.as_str() } else { "TF2's own" };
                ui.label(RichText::new(text).color(style::TEXT_WEAK).small());
                return;
            }
            let current = e.winner.map(|m| m.id.clone());
            let mut chosen = current.clone();
            let text = e.winner.map_or("TF2's own", |m| m.name.as_str());
            egui::ComboBox::from_id_salt(("particle-effect", e.path, e.name))
                .width(180.0)
                .selected_text(text)
                .show_ui(ui, |ui| {
                    for (i, m) in e.providers.iter().enumerate() {
                        let text = if i == 0 {
                            format!("{} (default)", m.name)
                        } else {
                            m.name.clone()
                        };
                        ui.selectable_value(&mut chosen, Some(m.id.clone()), text);
                    }
                    ui.selectable_value(&mut chosen, None, "TF2's own");
                });
            if chosen != current {
                choose(e, chosen.as_deref(), picks);
            }
        });
    });
}

/// Things most people never need: stock effects a mod's file leaves out,
/// and the other files particle mods bring.
fn advanced(
    ui: &mut egui::Ui,
    view: &mods::ParticlePreview,
    library: &Library,
    query: &str,
    picks: &mut Vec<Pick>,
) {
    let packs: Vec<(&mods::Mod, &BTreeMap<String, Vec<mods::EffectOption>>)> = library
        .mods()
        .iter()
        .filter(|m| m.enabled)
        .filter_map(|m| view.packs.get(&m.id).map(|pack| (m, pack)))
        .collect();
    let left_out = packs
        .iter()
        .map(|(_, pack)| pack.values().flatten().filter(|o| o.removal).count())
        .sum::<usize>();

    // Every other file, once, with the mods that have it and whose is used.
    let mut files: BTreeMap<&str, (Vec<&str>, &str)> = BTreeMap::new();
    for (mod_id, list) in &view.files {
        let from = library.get(mod_id).map_or(mod_id.as_str(), |m| &m.name);
        for (path, winner) in list {
            let winner = library.get(winner).map_or(winner.as_str(), |m| &m.name);
            let entry = files.entry(path).or_insert_with(|| (Vec::new(), winner));
            if !entry.0.contains(&from) {
                entry.0.push(from);
            }
        }
    }

    if left_out == 0 && files.is_empty() {
        return;
    }
    style::section(ui, "Advanced");

    if left_out > 0 {
        egui::CollapsingHeader::new(format!("TF2 effects a mod's file leaves out ({left_out})"))
            .id_salt("particle-left-out")
            .show(ui, |ui| {
                ui.label(
                    RichText::new(
                        "Some mods' particle files don't have every effect TF2's file has. \
                     Fastload keeps TF2's version of those, so nothing goes missing in game. \
                     Tick one to remove it instead, as the mod's file would.",
                    )
                    .color(style::TEXT_WEAK)
                    .small(),
                );
                for (m, pack) in &packs {
                    for (path, options) in *pack {
                        let removable: Vec<&mods::EffectOption> = options
                            .iter()
                            .filter(|o| {
                                o.removal
                                    && (query.is_empty()
                                        || o.name.to_lowercase().contains(query)
                                        || path.to_lowercase().contains(query))
                            })
                            .collect();
                        if removable.is_empty() {
                            continue;
                        }
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!("Left out of {path} by {}", m.name))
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
                                    picks.push((
                                        m.id.clone(),
                                        path.clone(),
                                        option.name.clone(),
                                        true,
                                        on,
                                    ));
                                }
                            }
                        });
                    }
                }
            });
    }

    if !files.is_empty() {
        egui::CollapsingHeader::new(format!(
            "Other files in your particle mods ({})",
            files.len()
        ))
        .id_salt("particle-other-files")
        .show(ui, |ui| {
            ui.label(
                RichText::new(
                    "These aren't particle effects, so each is used as it is. Where mods \
                     have the same file, the copy from the mod higher in your list is used.",
                )
                .color(style::TEXT_WEAK)
                .small(),
            );
            for (path, (from, winner)) in &files {
                let mut line = format!("{path}: {winner}");
                let others: Vec<&str> = from.iter().copied().filter(|m| m != winner).collect();
                if !others.is_empty() {
                    line.push_str(&format!(" (also in {})", join_names(others)));
                }
                ui.label(RichText::new(line).small());
            }
        });
    }
}
