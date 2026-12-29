//! Audio plug-ins in the panels: their folders in the Effects panel, their submenus in a mixer effect
//! slot, and the Plug-in row that Effect Controls shows above a plug-in's parameters (its presets,
//! and what is wrong when it is not heard). The parameters themselves are ordinary rows.
//!
//! Automation ids: `effects.folder.Audio Effects/Audio Units` (and `/<maker>` below it when there is
//! more than one maker), `effects.item.<plug-in id>`, `effects.audioUnits.rescan`,
//! `<slot>.folder.Audio Units`, `<slot>.<plug-in id>`, `<slot>.preset.<n>`, `<slot>.retry`,
//! `effectControls.effect.<plug-in id>.{presets,preset.<n>,problem,retry}`. VST3 plug-ins have the
//! same ids with `VST3` in place of `Audio Units`.

use craft::theme::{ControlSize, TypeRole};
use craft::ui::buttons::Button;
use craft::ui::contract::{PopupKind, Props as _, Show as _, ShowContainer as _, Trigger};
use craft::ui::display::{Elide, Shade, Text};
use craft::ui::layout_components::Row as Line;
use craft::ui::menu::{Menu, MenuItem};
use filmcraft_engine::audio_plugins;
use filmcraft_project::effect::plugin::{self, AUDIO_FOLDERS};
use filmcraft_project::{ClipId, EffectInstance};
use filmcraft_render::audio_fx::plugins::{PluginError, PluginInfo, Problem};
use serde_json::{Value, json};

use super::effects::{Row, RowKind, is_open};
use crate::FilmcraftApp;

/// Stands for the folders of all plug-in systems among the subfolders of Audio Effects.
pub(super) const FOLDER: &str = AUDIO_FOLDERS[0][1];

/// Whether `key` is the folder of a plug-in system in the Effects panel.
pub(super) fn is_folder(key: &str) -> bool {
    AUDIO_FOLDERS.iter().any(|f| f.join("/") == key)
}

/// The installed plug-ins of the system `folder` by maker. One maker needs no folder of its own: it
/// comes back unnamed.
fn by_maker(folder: &[&str], filter: &str) -> Vec<(String, Vec<PluginInfo>)> {
    let mut makers: Vec<(String, Vec<PluginInfo>)> = Vec::new();
    for i in audio_plugins::installed().into_iter().filter(|i| plugin::folder(&i.id) == folder) {
        if !filter.is_empty() && ![&i.name, &i.maker].iter().any(|t| crate::i18n::matches_query(t, filter)) {
            continue;
        }
        // listed by maker, so one maker's plug-ins are next to each other
        match makers.last_mut().filter(|(m, _)| m.eq_ignore_ascii_case(&i.maker)) {
            Some((_, list)) => list.push(i),
            None => makers.push((i.maker.clone(), vec![i])),
        }
    }
    if let [(only, _)] = makers.as_mut_slice() {
        only.clear();
    }
    makers
}

/// The plug-in folders of the Effects panel, one for each system that has a plug-in `filter` matches.
pub(super) fn rows(app: &FilmcraftApp, filter: &str) -> Vec<Row> {
    AUDIO_FOLDERS.iter().flat_map(|f| folder_rows(app, f, filter)).collect()
}

fn folder_rows(app: &FilmcraftApp, folder: &[&'static str], filter: &str) -> Vec<Row> {
    let makers = by_maker(folder, filter);
    if makers.is_empty() {
        return Vec::new();
    }
    let key = folder.join("/");
    let open = is_open(app, &key, filter);
    let mut rows = vec![Row::folder(key.clone(), folder[1].to_owned(), 1, open, false)];
    if !open {
        return rows;
    }
    for (maker, list) in makers {
        let mut depth = 2;
        if !maker.is_empty() {
            let key = format!("{key}/{maker}");
            let open = is_open(app, &key, filter);
            let mut folder = Row::folder(key, maker, depth, open, false);
            folder.translate = false;
            rows.push(folder);
            if !open {
                continue;
            }
            depth += 1;
        }
        rows.extend(list.into_iter().map(|i| {
            let mut row = Row::leaf(RowKind::Effect(i.id), i.name, depth);
            row.translate = false;
            row.tip = Some(format!("{}, {}", i.maker, i.version));
            row
        }));
    }
    rows
}

/// The plug-in submenus of an empty effect slot: the id of the plug-in that was picked.
pub(super) fn slot_menu(ui: &mut egui::Ui, slot: &str) -> Option<String> {
    AUDIO_FOLDERS.iter().filter_map(|f| folder_menu(ui, f, slot)).last()
}

fn folder_menu(ui: &mut egui::Ui, folder: &[&'static str], slot: &str) -> Option<String> {
    let makers = by_maker(folder, "");
    if makers.is_empty() {
        return None;
    }
    let name = if folder == plugin::VST3 { tl!("VST3") } else { tl!("Audio Units") };
    let mut picked = None;
    Menu::submenu_row_keyed(ui, name, format!("{slot}.folder.{}", folder[1]), true, None, |ui, _| {
        for (maker, list) in &makers {
            if !maker.is_empty() {
                MenuItem::heading(maker.clone()).show(ui);
            }
            for i in list {
                if MenuItem::new(craft::keymap::mnemonic::literal(&i.name)).automation_key(format!("{slot}.{}", i.id)).show(ui).ran {
                    picked = Some(i.id.clone());
                }
            }
        }
    });
    picked
}

/// What a plug-in's menu can do.
enum Act {
    Preset(usize),
    Retry,
}

fn preset_items(ui: &mut egui::Ui, presets: &[String], key: &str) -> Option<Act> {
    let mut act = None;
    for (n, name) in presets.iter().enumerate() {
        if MenuItem::new(craft::keymap::mnemonic::literal(name)).automation_key(format!("{key}.preset.{n}")).show(ui).ran {
            act = Some(Act::Preset(n));
        }
    }
    act
}

/// In the menu of a slot that holds a plug-in: what is wrong with it, and its presets. Returns the
/// command to run. `place` says where the plug-in is.
pub(super) fn held_slot_menu(ui: &mut egui::Ui, e: &EffectInstance, slot: &str, place: Value) -> Option<(&'static str, Value)> {
    if !plugin::is_plugin(&e.effect) {
        return None;
    }
    let mut act = None;
    if let Some(p) = audio_plugins::trouble(e) {
        MenuItem::heading(p.message()).show(ui);
        if can_retry(&p) && MenuItem::new(tl!("Try Again")).automation_key(format!("{slot}.retry")).show(ui).ran {
            act = Some(Act::Retry);
        }
    }
    let presets = audio_plugins::presets(&e.effect);
    if !presets.is_empty() {
        Menu::submenu_row_keyed(ui, tl!("Presets"), format!("{slot}.presets"), true, None, |ui, _| {
            act = preset_items(ui, &presets, slot).or(act.take());
        });
    }
    act.map(|a| command(a, e, place))
}

fn command(act: Act, e: &EffectInstance, mut place: Value) -> (&'static str, Value) {
    match act {
        Act::Preset(n) => {
            place["preset"] = json!(n);
            ("audioUnits.applyPreset", place)
        }
        // a plug-in that was installed since is only found by looking again
        Act::Retry if audio_plugins::trouble(e).is_some_and(|p| p.error == PluginError::Missing) => ("audioUnits.rescan", json!({})),
        Act::Retry => ("audioUnits.retry", json!({"effect": e.effect})),
    }
}

/// Trying again helps with everything but a plug-in that cannot do what it is used for.
fn can_retry(p: &Problem) -> bool {
    !matches!(p.error, PluginError::Unsupported(_))
}

/// The state of a plug-in in the width of a value; the whole sentence is the tooltip.
fn short(p: &Problem) -> &'static str {
    match p.error {
        PluginError::Missing => tl!("Not installed"),
        PluginError::TooSlow => tl!("Too slow"),
        _ if p.bypassed() => tl!("Bypassed"),
        PluginError::Crashed => tl!("Restarted"),
        _ => tl!("Not heard"),
    }
}

/// The Plug-in row of Effect Controls.
pub(crate) fn setup_row(app: &mut FilmcraftApp, ui: &mut egui::Ui, clip: ClipId, index: usize, e: &EffectInstance) {
    if plugin::is_video(&e.effect) {
        return super::openfx::setup_row(app, ui, e);
    }
    let key = format!("effectControls.effect.{}", e.effect);
    let mut act = None;
    Line::new().show(ui, |ui, _| {
        if let Some(p) = audio_plugins::trouble(e) {
            if can_retry(&p)
                && Button::new(tl!("Try Again")).size(ControlSize::Sm).tooltip(p.message()).automation_key(format!("{key}.retry")).show(ui).clicked()
            {
                act = Some(Act::Retry);
            }
            Text::new(short(&p)).role(TypeRole::Caption).elide(Elide::End).tooltip(p.message()).automation_key(format!("{key}.problem")).show(ui);
            return;
        }
        let presets = audio_plugins::presets(&e.effect);
        if presets.is_empty() {
            let maker = e.plugin.as_ref().map(|p| p.maker.clone()).unwrap_or_default();
            Text::new(maker).role(TypeRole::Caption).shade(Shade::Muted).elide(Elide::End).show(ui);
            return;
        }
        let button = Button::new(tl!("Presets")).size(ControlSize::Sm).popup(PopupKind::Menu).automation_key(format!("{key}.presets")).show(ui);
        Menu::new(tl!("Presets")).opened_by(&button.response, Trigger::Click).show(ui, |ui, _| {
            act = preset_items(ui, &presets, &key).or(act.take());
        });
    });
    if let Some(act) = act {
        let (cmd, args) = command(act, e, json!({"clip": clip.0, "index": index}));
        if let Err(err) = app.session.execute(cmd, args) {
            app.ui.status = err.to_string();
        }
    }
}
