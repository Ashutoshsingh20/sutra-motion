//! Custom bins at the top of the Effects panel: a person's own folders of effects and presets.
//! Drag a row onto a bin to put it there; the effect stays in its own folder too. The engine's
//! `effects.bins.*` commands keep them, with the settings.
//!
//! Automation ids: `effects.newBin` (the button beside the search), `effects.bin.<id>`,
//! `effects.bin.<id>.<item>`, `effects.binMenu.<new|rename|delete|remove>`.

use craft::ui::contract::{DropAt, request_rename};
use filmcraft_engine::effect_bins::{GRADING, PRESET};
use serde_json::{Value, json};

use super::{Row, RowKind};
use crate::FilmcraftApp;
use crate::drag::DragPayload;

/// What the panel remembers of its bins between passes.
#[derive(Clone, Debug, Default)]
pub struct State {
    /// The row picked in the list: what Delete takes away.
    pub(super) picked: Option<RowKind>,
    /// The bin whose name is edited in the next pass: a new one, or the one asked for.
    rename: Option<u64>,
}

/// The id of the list, which a rename is asked of.
pub(super) fn list_id() -> egui::Id {
    egui::Id::unique("effects.list.rows")
}

/// The key a bin's open state is kept under.
fn open_key(bin: u64) -> String {
    format!("bin:{bin}")
}

/// The bin a row is, or is in.
fn bin_of(kind: &RowKind) -> Option<u64> {
    match kind {
        RowKind::Bin(id) | RowKind::Binned(id, _) => Some(*id),
        _ => None,
    }
}

/// How the engine writes a row's effect or preset.
pub(super) fn item_of(kind: &RowKind) -> Option<String> {
    match kind {
        RowKind::Effect(id) => Some(id.clone()),
        RowKind::Preset(name) => Some(format!("{PRESET}{name}")),
        RowKind::Lumetri(name) => Some(format!("{GRADING}{name}")),
        RowKind::Binned(_, inner) => item_of(inner),
        _ => None,
    }
}

/// The bins and what is in the open ones. While searching, only what matches, in open bins.
pub(super) fn rows(app: &mut FilmcraftApp, ctx: &egui::Context, filter: &str) -> Vec<Row> {
    let bins = app.session.prefs.effect_bins.bins.clone();
    if bins.is_empty() {
        return Vec::new();
    }
    let grading = filmcraft_render::lumetri_presets::presets();
    let mut out = Vec::new();
    for bin in bins {
        let whole = crate::i18n::matches_query(&bin.name, filter);
        let mut items = Vec::new();
        for item in &bin.items {
            // an item whose preset was deleted since is not shown
            let row = if let Some(name) = item.strip_prefix(PRESET) {
                app.session.presets.find(name).filter(|p| p.name == name).map(|p| {
                    // the last part of its `Folder ▸ Name` path, as in the Presets folder; the tooltip keeps it whole
                    let label = p.name.rsplit(" ▸ ").next().unwrap_or(&p.name).trim().to_owned();
                    let mut row = Row::leaf(RowKind::Preset(p.name.clone()), label, 1);
                    row.tip = Some(if p.description.is_empty() { p.name.clone() } else { p.description.clone() });
                    (row.accent, row.translate) = (!p.builtin, p.builtin);
                    row
                })
            } else if let Some(name) = item.strip_prefix(GRADING) {
                grading.iter().find(|p| p.name == name).map(|p| super::grading_row(app, ctx, p, 1))
            } else {
                filmcraft_project::find_effect(item).map(|d| super::effect_row(d, 1))
            };
            let Some(mut row) = row else { continue };
            let shown = whole
                || match &row.kind {
                    RowKind::Effect(id) => filmcraft_project::find_effect(id).is_some_and(|d| super::matches_effect(d, filter)),
                    _ => crate::i18n::matches_query(&row.label, filter),
                };
            if shown {
                row.kind = RowKind::Binned(bin.id, Box::new(row.kind));
                items.push(row);
            }
        }
        if !whole && items.is_empty() {
            continue;
        }
        let open = super::is_open(app, &open_key(bin.id), filter);
        let mut row = Row::leaf(RowKind::Bin(bin.id), bin.name, 0);
        row.open = Some(open);
        row.translate = false;
        out.push(row);
        if open {
            out.extend(items);
        }
    }
    out
}

pub(super) fn set_open(app: &mut FilmcraftApp, bin: u64, open: bool) {
    let key = open_key(bin);
    app.ui.expanded_fx.retain(|k| *k != key);
    if open {
        app.ui.expanded_fx.push(key);
    }
}

pub(super) fn toggle(app: &mut FilmcraftApp, bin: u64) {
    let open = super::is_open(app, &open_key(bin), "");
    set_open(app, bin, !open);
}

fn run(app: &mut FilmcraftApp, command: &str, params: Value) -> Option<Value> {
    match app.session.execute(command, params) {
        Ok(v) => Some(v),
        Err(e) => {
            app.ui.status = e.to_string();
            None
        }
    }
}

/// Whether a drop of `payload` at `at` goes into a bin.
pub(super) fn takes(payload: &DragPayload, at: &DropAt<RowKind>) -> bool {
    matches!(payload, DragPayload::Effect(_)) && matches!(at, DropAt::Onto(key) if bin_of(key).is_some())
}

pub(super) fn dropped(app: &mut FilmcraftApp, payload: &DragPayload, at: &DropAt<RowKind>) {
    let (DragPayload::Effect(item), DropAt::Onto(key)) = (payload, at) else { return };
    let Some(bin) = bin_of(key) else { return };
    let mut params = json!({"bin": bin, "items": [item]});
    // onto an item of the bin: it lands before that one
    if let Some(before) = item_of(key)
        && let Some(n) = app.session.prefs.effect_bins.bins.iter().find(|b| b.id == bin).and_then(|b| b.items.iter().position(|i| *i == before))
    {
        params["at"] = json!(n);
    }
    if run(app, "effects.bins.add", params).is_some() {
        set_open(app, bin, true);
    }
}

pub(super) fn renamed(app: &mut FilmcraftApp, key: &RowKind, name: &str) {
    if let RowKind::Bin(id) = key {
        run(app, "effects.bins.rename", json!({"bin": id, "name": name}));
    }
}

/// Take away the picked bin, or the picked item of a bin. What it held stays in its own folder.
pub(super) fn delete(app: &mut FilmcraftApp, kind: &RowKind) {
    match kind {
        RowKind::Bin(id) => {
            if let Some(gone) = run(app, "effects.bins.delete", json!({"bin": id})) {
                set_open(app, *id, false);
                app.ui.status = tlf!("Deleted the bin {name}. Its effects are still in their own folders.", name = gone["name"].as_str().unwrap_or_default());
            }
        }
        RowKind::Binned(id, inner) => {
            if let Some(item) = item_of(inner) {
                run(app, "effects.bins.remove", json!({"bin": id, "items": [item]}));
            }
        }
        _ => return,
    }
    app.ui.effect_bins.picked = None;
}

/// A new bin at the end of the bins, its name ready to type over.
pub(super) fn create(app: &mut FilmcraftApp) -> Result<Value, String> {
    let made = app.session.execute("effects.bins.create", json!({})).map_err(|e| e.to_string())?;
    app.ui.effects_search.clear();
    app.ui.effect_bins.rename = made["bin"].as_u64();
    Ok(made)
}

pub(super) fn start_rename(app: &mut FilmcraftApp, bin: u64) {
    app.ui.effect_bins.rename = Some(bin);
}

/// Ask the list for the rename that is waiting, once the bin is in it.
pub(super) fn before_list(app: &mut FilmcraftApp, ctx: &egui::Context, entries: &[Row]) {
    let Some(id) = app.ui.effect_bins.rename else { return };
    let key = RowKind::Bin(id);
    if entries.iter().any(|r| r.kind == key) {
        app.ui.effect_bins.rename = None;
        request_rename(ctx, list_id(), &key);
        ctx.request_repaint();
    }
}

/// Whether Delete has something of the person's own to take away.
pub(crate) fn can_delete(app: &FilmcraftApp) -> bool {
    app.ui.effect_bins.picked.as_ref().and_then(bin_of).is_some_and(|id| app.session.prefs.effect_bins.bins.iter().any(|b| b.id == id))
}

/// The panel's commands for its keys.
pub(crate) fn route(app: &mut FilmcraftApp, id: &str) -> Option<Result<Value, String>> {
    match id {
        "effectsPanel.newBin" => {
            app.show_panel(crate::dock::PanelKind::Effects);
            Some(create(app))
        }
        "effectsPanel.deleteItem" => Some(match app.ui.effect_bins.picked.clone().filter(|_| can_delete(app)) {
            Some(kind) => {
                delete(app, &kind);
                Ok(Value::Null)
            }
            None => Err(tl!("Select a custom bin, or an effect in one").to_string()),
        }),
        _ => None,
    }
}
