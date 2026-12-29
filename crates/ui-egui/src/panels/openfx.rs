//! Video plug-ins in the panels: their folders in the Effects panel, and the Plug-in row that Effect
//! Controls shows above a plug-in's parameters, with what is wrong when it does not change the
//! picture. The parameters themselves are ordinary rows.
//!
//! Automation ids: `effects.folder.Video Effects/<the plug-in's own group>`, `effects.item.<plug-in id>`,
//! `effects.videoPlugins.rescan`, `effectControls.effect.<plug-in id>.{problem,retry}`.

use craft::theme::{ControlSize, TypeRole};
use craft::ui::buttons::Button;
use craft::ui::contract::{Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Elide, Shade, Text};
use craft::ui::layout_components::Row as Line;
use filmcraft_engine::video_plugins;
use filmcraft_project::EffectInstance;
use filmcraft_render::video_plugins::{PluginError, Problem, VideoPluginInfo, category};
use serde_json::json;

use super::effects::{Row, RowKind, is_open};
use crate::FilmcraftApp;

/// The plug-ins that match `filter`, by the folder each is listed in.
fn by_folder(filter: &str) -> Vec<(&'static str, Vec<VideoPluginInfo>)> {
    let mut folders: Vec<(&'static str, Vec<VideoPluginInfo>)> = Vec::new();
    for i in video_plugins::installed() {
        if !filter.is_empty() && ![&i.name, &i.group].iter().any(|t| crate::i18n::matches_query(t, filter)) {
            continue;
        }
        let name = category(&i.group)[1];
        match folders.iter_mut().find(|(f, _)| *f == name) {
            Some((_, list)) => list.push(i),
            None => folders.push((name, vec![i])),
        }
    }
    folders.sort_by_key(|(name, _)| name.to_lowercase());
    folders
}

/// Whether `key` is a folder of video plug-ins in the Effects panel.
pub(super) fn is_folder(key: &str) -> bool {
    video_plugins::installed().iter().any(|i| category(&i.group).join("/") == key)
}

/// The rows of a plug-in with its version as the tip.
fn leaf(i: VideoPluginInfo) -> Row {
    let mut row = Row::leaf(RowKind::Effect(i.id), i.name, 2);
    row.translate = false;
    row.tip = Some(format!("OpenFX, {}", i.version));
    row
}

/// The plug-in folders of Video Effects. A plug-in may ask for a folder the program has itself:
/// `taken` names those, and its rows are left to [`rows_in`].
pub(super) fn rows(app: &FilmcraftApp, filter: &str, taken: &[&str]) -> Vec<Row> {
    let mut rows = Vec::new();
    for (name, list) in by_folder(filter).into_iter().filter(|(n, _)| !taken.contains(n)) {
        let key = category(name).join("/");
        let open = is_open(app, &key, filter);
        let mut folder = Row::folder(key, name.to_owned(), 1, open, false);
        folder.translate = false;
        rows.push(folder);
        if open {
            rows.extend(list.into_iter().map(leaf));
        }
    }
    rows
}

/// The plug-ins that asked for the program's own folder `name`.
pub(super) fn rows_in(name: &str, filter: &str) -> Vec<Row> {
    by_folder(filter).into_iter().filter(|(n, _)| *n == name).flat_map(|(_, list)| list).map(leaf).collect()
}

/// The state of a plug-in in the width of a value; the whole sentence is the tooltip.
fn short(p: &Problem) -> &'static str {
    match p.error {
        PluginError::Missing => tl!("Not installed"),
        _ if p.bypassed() => tl!("Bypassed"),
        _ => tl!("No picture"),
    }
}

/// The Plug-in row of Effect Controls.
pub(super) fn setup_row(app: &mut FilmcraftApp, ui: &mut egui::Ui, e: &EffectInstance) {
    let key = format!("effectControls.effect.{}", e.effect);
    let mut again = false;
    let trouble = video_plugins::trouble(e);
    Line::new().show(ui, |ui, _| {
        let Some(p) = &trouble else {
            let from = e.plugin.as_ref().map(|p| format!("OpenFX {}", p.version)).unwrap_or_default();
            Text::new(from).role(TypeRole::Caption).shade(Shade::Muted).elide(Elide::End).show(ui);
            return;
        };
        if !matches!(p.error, PluginError::Unsupported(_)) {
            again = Button::new(tl!("Try Again")).size(ControlSize::Sm).tooltip(p.message()).automation_key(format!("{key}.retry")).show(ui).clicked();
        }
        Text::new(short(p)).role(TypeRole::Caption).elide(Elide::End).tooltip(p.message()).automation_key(format!("{key}.problem")).show(ui);
    });
    if again {
        // a plug-in that was installed since is only found by looking again
        let missing = trouble.is_some_and(|p| p.error == PluginError::Missing);
        let (cmd, args) = if missing { ("videoPlugins.rescan", json!({})) } else { ("videoPlugins.retry", json!({"effect": e.effect})) };
        if let Err(err) = app.session.execute(cmd, args) {
            app.ui.status = err.to_string();
        }
    }
}
