//! The command palette (Command Palette…, Cmd+Shift+P) and the recent projects in the same box (Open Recent…,
//! Cmd+Shift+O): the framework's `CommandPalette` over the app's commands. A pick closes the box and fires the command as
//! a menu click would, through `keys::handle_shortcuts`. It is a modal layer, so no shortcut runs behind it.

use craft::ui::contract::Bind;
use craft::ui::menu::{HelpEntry, SearchIndex, SearchWords, Synonyms};
use craft::ui::patterns::panels::CommandPalette;
use craft::ui::runtime::env::Env;
use serde_json::{Value, json};

use crate::FilmcraftApp;

/// What the open box lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Listing {
    Commands,
    RecentProjects,
}

/// The open palette with the entries it lists, built again when the command catalog changes.
pub(crate) struct Palette {
    listing: Listing,
    /// The frame it was asked for in. It shows from the next one: a frame's first focus is settled when the frame begins,
    /// and only a frame that begins with a palette puts it in the search field (`appearance::app_root_env`).
    asked: u64,
    built: Option<(u64, Vec<HelpEntry>, SearchIndex)>,
}

/// Commands that act on something a click or a script names, so picked from a list they could only fail.
const NEED_A_TARGET: [&str; 15] = [
    "app.commandPalette",
    "file.removeRecent",
    "projectPanel.forItems",
    "projectPanel.openBin",
    "projectPanel.queueBin",
    "script.findInScript",
    "script.openPanel",
    "timeline.linkClip",
    "view.compare.setReference",
    "view.guideTemplates.apply",
    "view.guideTemplates.delete",
    "window.dockAction",
    "window.dockPanel",
    "window.floatPanel",
    "export.preview.seek",
];

/// Runs the two commands that open the box; `None` for every other `id`.
pub(crate) fn route(app: &mut FilmcraftApp, ctx: &egui::Context, id: &str) -> Option<Result<Value, String>> {
    let (listing, dialog) = match id {
        "app.commandPalette" => (Listing::Commands, "commandPalette"),
        "app.openRecent" => (Listing::RecentProjects, "openRecent"),
        _ => return None,
    };
    if listing == Listing::RecentProjects && app.session.prefs.general.recent_projects.is_empty() {
        return Some(Err(tl!("There are no recent projects yet.").into()));
    }
    app.command_palette = Some(Palette { listing, asked: ctx.cumulative_frame_nr(), built: None });
    ctx.request_repaint();
    Some(Ok(json!({"dialog": dialog})))
}

fn translated(text: &str) -> String {
    crate::i18n::I18N.t(crate::i18n::lang(), text).to_string()
}

/// Every command that can have a shortcut, with its menu path or else its category, and its id to search by.
fn commands(app: &FilmcraftApp) -> Vec<HelpEntry> {
    let listed = app.session.shortcuts.commands();
    listed
        .into_iter()
        .filter(|c| !NEED_A_TARGET.contains(&c.id.as_str()))
        .map(|c| {
            let entry = HelpEntry::new(craft::keymap::CommandRef::new(c.id.as_str()), translated(&c.label)).with_english(c.label.clone());
            if c.menu.is_empty() { entry.with_home(translated(&c.category)) } else { entry.with_path(c.menu.iter().map(|m| translated(m))) }
        })
        .collect()
}

/// The recent projects, newest first, each beside the folder it is in; both are searched.
fn recent_projects(app: &FilmcraftApp) -> Vec<HelpEntry> {
    let recent = &app.session.prefs.general.recent_projects;
    recent
        .iter()
        .enumerate()
        .map(|(i, path)| {
            let folder = std::path::Path::new(path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            let command = craft::keymap::CommandRef::new(format!("file.openRecent.{i}"));
            HelpEntry::new(command, crate::menus::recent_name(path)).with_words(folder.clone()).with_home(folder)
        })
        .collect()
}

/// Shows the palette while it is open. Called once a pass from the window's body.
pub(crate) fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui) {
    let Some(mut palette) = app.command_palette.take() else { return };
    if palette.asked == ui.ctx().cumulative_frame_nr() {
        app.command_palette = Some(palette);
        return;
    }
    let generation = crate::menus::catalog_generation(app);
    if palette.built.as_ref().is_none_or(|(at, ..)| *at != generation) {
        let entries = match palette.listing {
            Listing::Commands => commands(app),
            Listing::RecentProjects => recent_projects(app),
        };
        let env = Env::of(ui);
        let view = env.view();
        let index = SearchIndex::new(&view, &entries, &Synonyms::of(&view.words::<SearchWords>()));
        palette.built = Some((generation, entries, index));
    }
    let mut open = true;
    if let Some((_, entries, index)) = &palette.built {
        let label = match palette.listing {
            Listing::Commands => tl!("Command Palette"),
            Listing::RecentProjects => tl!("Open Recent"),
        };
        ui.push_id(label, |ui| CommandPalette::new(label, entries, index, Bind::bound(&mut open)).show(ui));
    }
    if open {
        app.command_palette = Some(palette);
    }
}
