//! The Competitive tab: the master switch, which mods it keeps, and what
//! the leagues allow.

use eframe::egui::{self, RichText};
use fastload::mods::{self, Kind};

use super::{ERR_COLOR, FastloadApp, OK_COLOR, Page, WARN_COLOR, style};

/// What ETF2L and RGL list, in plain words. Kept short: the links have the rest.
const ALLOWED: &[&str] = &[
    "Custom HUDs, crosshairs and hitsounds",
    "Flat textures and no-hats mods",
    "Removing ambient sounds",
    "Hidden or transparent viewmodels",
    "Recoloured overheal particles, if their size and position stay the same",
];
const RGL_ALSO: &[&str] = &[
    "No explosions, and removing damage particles",
    "No souls or Christmas lights",
];
const BANNED: &[&str] = &[
    "Anything that gets around sv_pure, like preloaders and Fastload's casual setup",
    "Making props, players or projectiles easier to see: invisible props, bright or \
     outlined enemies, box shadows, a see-through sniper scope",
    "Sound mods that make cues easier to hear, like louder footsteps, cloaking or \
     Ubercharges",
    "Oversized particles, and changed weapon tracers (RGL)",
];
const RULES: &[(&str, &str)] = &[
    (
        "ETF2L rules: 6.4 Game Modifications",
        "https://rules.etf2l.org/docs/general-6",
    ),
    (
        "RGL rules: 1003 Game Integrity",
        "https://docs.rgl.gg/rules/global/1003",
    ),
];

impl FastloadApp {
    /// Lists what's in tf/custom that Fastload doesn't manage, for the
    /// Competitive tab's warning. Called when the tab opens and after Apply.
    pub(super) fn scan_unmanaged(&mut self) {
        // The last list shows until the new one is in.
        if !self.start_scan(super::ScanFor::Competitive) {
            self.unmanaged = None;
        }
    }

    pub(super) fn competitive_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Competitive");
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.master_switch(ui);
                self.loads_anyway(ui);
                self.kept_mods(ui);
                league_rules(ui);
                ui.add_space(12.0);
            });
    }

    fn master_switch(&mut self, ui: &mut egui::Ui) {
        let Ok(library) = &self.library else { return };
        let mut on = library.competitive();
        let applied = library.applied_competitive();
        let needs_build = library.needs_build();
        let kept = library
            .mods()
            .iter()
            .filter(|m| m.enabled && m.kept_in_competitive())
            .count();
        let mut apply = false;
        let mut changed = false;
        ui.add_space(8.0);
        style::card(false, true).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                changed = style::toggle(ui, &mut on)
                    .on_hover_text("Takes effect when you apply")
                    .changed();
                ui.label(RichText::new("Competitive mode").strong().size(15.0));
            });
            ui.label(
                RichText::new(
                    "For ETF2L, RGL and other league matches. Apply turns off every mod except \
                     the ones you keep below, and undoes everything Fastload does for casual: \
                     gameinfo.txt and TF2's patched files go back to TF2's own, and the preload \
                     no longer runs. Your mods stay on or off in the Mods tab as they are, so \
                     turning this off and applying brings them all back.",
                )
                .color(style::TEXT_WEAK),
            );
            ui.add_space(6.0);
            let (text, color) = match (on, applied, needs_build) {
                (true, true, false) => (
                    match kept {
                        0 => "On and applied. TF2 has its own files back, and no mods load."
                            .to_owned(),
                        1 => "On and applied. TF2 has its own files back, and 1 kept mod loads."
                            .to_owned(),
                        n => format!(
                            "On and applied. TF2 has its own files back, and {n} kept mods load."
                        ),
                    },
                    OK_COLOR,
                ),
                (true, _, _) => (
                    "On, but not applied yet. Apply to switch TF2 over.".to_owned(),
                    WARN_COLOR,
                ),
                (false, true, _) => (
                    "Off, but TF2 is still set up for competitive. Apply to bring your mods back."
                        .to_owned(),
                    WARN_COLOR,
                ),
                (false, false, _) => ("Off".to_owned(), style::TEXT_WEAK),
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(text).color(color));
                if needs_build && (on || applied) {
                    let blocked = self.apply_blocked();
                    apply = ui
                        .add_enabled(blocked.is_none(), style::primary_button("Apply now"))
                        .on_disabled_hover_text(blocked.unwrap_or_default())
                        .clicked();
                }
            });
        });
        if changed {
            self.change_library(|l| l.set_competitive(on));
        }
        if apply {
            self.build(ui.ctx());
        }
    }

    /// What competitive mode can't turn off: things in tf/custom outside
    /// Fastload, and Casual Preloader.
    fn loads_anyway(&mut self, ui: &mut egui::Ui) {
        let unmanaged: Vec<String> = self
            .unmanaged
            .iter()
            .flatten()
            .map(|u| u.name.clone())
            .collect();
        if unmanaged.is_empty() && !self.casual_preloader {
            return;
        }
        let mut scan = false;
        ui.add_space(8.0);
        style::card(false, true).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if !unmanaged.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "{} in tf/custom {} in Fastload, so competitive mode can't turn {} off",
                        match unmanaged.len() {
                            1 => "1 mod".to_owned(),
                            n => format!("{n} mods"),
                        },
                        if unmanaged.len() == 1 {
                            "isn't"
                        } else {
                            "aren't"
                        },
                        if unmanaged.len() == 1 { "it" } else { "them" },
                    ))
                    .color(WARN_COLOR)
                    .strong(),
                );
                ui.label(RichText::new(unmanaged.join(", ")).color(style::TEXT_WEAK));
                let one = unmanaged.len() == 1;
                ui.horizontal(|ui| {
                    scan = ui
                        .add_enabled(
                            self.job.is_none(),
                            style::secondary_button(if one {
                                "Add it to Fastload"
                            } else {
                                "Add them to Fastload"
                            }),
                        )
                        .on_hover_text(
                            "Adds them to your mod list, so the switch covers them too. Apply \
                             then moves the originals out of tf/custom.",
                        )
                        .on_disabled_hover_text("Wait until Fastload is done")
                        .clicked();
                    ui.label(
                        RichText::new(if one {
                            "or move it out of tf/custom yourself."
                        } else {
                            "or move them out of tf/custom yourself."
                        })
                        .color(style::TEXT_WEAK),
                    );
                });
            }
            if self.casual_preloader {
                ui.label(
                    RichText::new(
                        "Casual Preloader's VPK is in tf/custom. It gets around sv_pure, which \
                         leagues ban, so remove it with Casual Preloader before a match.",
                    )
                    .color(ERR_COLOR),
                );
            }
        });
        if scan {
            self.page = Page::Mods;
            self.scan_custom();
        }
    }

    fn kept_mods(&mut self, ui: &mut egui::Ui) {
        let Ok(library) = &self.library else { return };
        let rows: Vec<(String, String, bool, bool, Option<bool>)> = library
            .mods()
            .iter()
            .map(|m| {
                (
                    m.id.clone(),
                    m.name.clone(),
                    m.enabled,
                    mods::allowed_by_leagues(&m.kinds),
                    m.competitive,
                )
            })
            .collect();
        let kinds: Vec<Vec<Kind>> = library.mods().iter().map(|m| m.kinds.clone()).collect();

        style::section(ui, "Mods to keep");
        ui.label(
            RichText::new(
                "Fastload keeps HUD, crosshair and hitsound mods, since ETF2L and RGL allow \
                 them. Anything else is up to you, so check your league's rules first. Only \
                 mods that are on in the Mods tab load.",
            )
            .color(style::TEXT_WEAK),
        );
        ui.add_space(4.0);
        if rows.is_empty() {
            ui.label(RichText::new("No mods yet").color(style::TEXT_WEAK));
            return;
        }
        let mut change = None;
        for ((id, name, enabled, allowed, choice), kinds) in rows.into_iter().zip(kinds) {
            let mut keep = choice.unwrap_or(allowed);
            style::card(false, enabled).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    if style::toggle(ui, &mut keep)
                        .on_hover_text(if keep {
                            "Kept in competitive mode"
                        } else {
                            "Turned off in competitive mode"
                        })
                        .changed()
                    {
                        // Back to the guess when it matches, so it follows the mod.
                        change = Some((id.clone(), (keep != allowed).then_some(keep)));
                    }
                    let text = RichText::new(&name).strong();
                    ui.label(if enabled {
                        text
                    } else {
                        text.color(style::TEXT_WEAK)
                    });
                    for kind in kinds {
                        super::kind_tag(ui, kind);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (note, color, hover) = if !enabled {
                            (
                                "Off in Mods",
                                style::TEXT_WEAK,
                                "This mod is off in the Mods tab, so it doesn't load either way",
                            )
                        } else if allowed && keep {
                            (
                                "Allowed by ETF2L and RGL",
                                OK_COLOR,
                                "Only changes things both leagues allow",
                            )
                        } else if keep {
                            (
                                "Kept by you",
                                WARN_COLOR,
                                "Make sure your league allows it before a match",
                            )
                        } else {
                            ("", style::TEXT_WEAK, "")
                        };
                        if !note.is_empty() {
                            ui.label(RichText::new(note).color(color).small())
                                .on_hover_text(hover);
                        }
                    });
                });
            });
        }
        if let Some((id, keep)) = change {
            self.change_library(|l| l.keep_in_competitive(&id, keep));
        }
    }

    pub(super) fn open_competitive(&mut self) {
        if self.page != Page::Competitive {
            log::debug!("opened Competitive");
        }
        self.page = Page::Competitive;
        self.scan_unmanaged();
    }
}

/// A summary of what ETF2L and RGL allow and ban, with links to the rules.
fn league_rules(ui: &mut egui::Ui) {
    style::section(ui, "What the leagues allow");
    style::card(false, true).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new(
                "League servers run sv_pure 2, which loads only TF2's own files apart from \
                 things like HUDs and hitsounds. Fastload's casual setup gets around sv_pure, \
                 which ETF2L and RGL ban in matches, and that's why competitive mode turns it \
                 off. This is a summary, so read your league's rules and ask its admins when \
                 you're unsure.",
            )
            .color(style::TEXT_WEAK),
        );
        list(ui, "Allowed by ETF2L and RGL", OK_COLOR, ALLOWED);
        list(ui, "RGL also allows", OK_COLOR, RGL_ALSO);
        list(ui, "Banned", ERR_COLOR, BANNED);
        ui.add_space(6.0);
        for (label, url) in RULES {
            ui.hyperlink_to(*label, *url);
        }
        ui.label(
            RichText::new("ozfortress, UGC and other leagues have rules of their own.")
                .color(style::TEXT_WEAK)
                .small(),
        );
    });
}

fn list(ui: &mut egui::Ui, title: &str, color: egui::Color32, items: &[&str]) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).color(color).strong());
    for item in items {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("•").color(color));
            ui.label(*item);
        });
    }
}
