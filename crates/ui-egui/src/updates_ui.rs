//! The messages of two Help items for things this build does not have: Check for Updates… (no update channel) and
//! Sutra Motion Help… (no help pages yet).
//!
//! Sutra Motion has no update server. The app it is based on checks its own releases, which would offer that app here
//! as an "update", so its update client is not part of this build: nothing here starts a check, at launch or on
//! request, and nothing here uses the network. An update channel needs signed releases of our own (SEC-02) and the
//! user's consent (PRV-02) before it comes back.

use craft::ui::contract::Bind;
use craft::ui::dialog::Prompt;
use craft::ui::sections::{DialogRole, FooterButton};
use serde_json::{Value, json};

use crate::FilmcraftApp;

/// What the message says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Message {
    /// Help ▸ Check for Updates….
    Updates,
    /// Help ▸ Sutra Motion Help….
    Help,
}

#[derive(Default)]
pub(crate) struct Runtime {
    /// The message that is open.
    shown: Option<Message>,
}

/// Opens `message`; the answer is the command's.
pub(crate) fn open(app: &mut FilmcraftApp, message: Message) -> Value {
    app.updates_rt.shown = Some(message);
    match message {
        Message::Updates => json!({"dialog": "updates", "updateChannel": null}),
        Message::Help => json!({"dialog": "help"}),
    }
}

/// Draws the open message. Automation keys: `updates.none` and `help.none`, each with `.ok`.
pub(crate) fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui) {
    let (key, title, message, next) = match app.updates_rt.shown {
        None => return,
        Some(Message::Updates) => (
            "updates.none",
            tl!("No update channel"),
            tl!("This build of Sutra Motion cannot update itself and never looks for updates online."),
            tl!("To update, replace the app with a newer copy."),
        ),
        Some(Message::Help) => (
            "help.none",
            tl!("Sutra Motion Help"),
            tl!("This early build has no help pages yet."),
            tl!("Edit ▸ Keyboard Shortcuts… lists every command with its keys."),
        ),
    };
    let mut still_open = true;
    let shown = Prompt::new(title, message)
        .paragraph(next)
        .automation_key(key)
        .opened(Bind::bound(&mut still_open))
        .answers([FooterButton::new(tl!("OK"), DialogRole::Accept).key("ok")])
        .show(ui);
    if shown.picked.is_some() || shown.closed.is_some() || !still_open {
        app.updates_rt.shown = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn app() -> (FilmcraftApp, egui::Context) {
        let ctx = egui::Context::default();
        let app = FilmcraftApp::new(filmcraft_engine::Session::default(), &ctx);
        crate::framework::install_headless(&ctx);
        ctx.global_style_mut(|style| style.animation_time = 0.0);
        (app, ctx)
    }

    /// One frame of the message, and the text it drew.
    fn frame(app: &mut FilmcraftApp, ctx: &egui::Context) -> String {
        fn texts(shape: &egui::Shape, out: &mut String) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| texts(shape, out)),
                egui::Shape::Text(t) => {
                    out.push_str(t.galley.text());
                    out.push(' ');
                }
                _ => {}
            }
        }
        crate::framework::before_input(ctx, app);
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0))), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| show(app, ui));
        output.textures_delta.clear();
        let mut out = String::new();
        output.shapes.iter().for_each(|clipped| texts(&clipped.shape, &mut out));
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Nothing about updates happens at launch, and the menu item only opens the message: no link is
    /// opened, no job starts, and the text says that there is no update channel.
    #[test]
    fn launch_and_the_menu_item_start_no_check() {
        let _english = crate::i18n::English::hold();
        let (mut app, ctx) = app();
        let jobs = app.session.jobs.len();
        for _ in 0..3 {
            assert_eq!(frame(&mut app, &ctx), "", "nothing about updates shows at launch");
        }
        let answer = crate::menus::invoke(&mut app, &ctx, "app.checkForUpdates", serde_json::json!({})).unwrap();
        assert_eq!(answer["updateChannel"], Value::Null);
        frame(&mut app, &ctx);
        let text = frame(&mut app, &ctx);
        assert!(text.contains("No update channel") && text.contains("never looks for updates"), "{text}");
        crate::menus::invoke(&mut app, &ctx, "help.filmcraftHelp", serde_json::json!({})).unwrap();
        frame(&mut app, &ctx);
        let text = frame(&mut app, &ctx);
        assert!(text.contains("no help pages yet") && !text.contains("No update channel"), "{text}");
        assert!(craft::ui::runtime::frame::take_output(&ctx).opened.is_empty(), "no link is opened");
        assert_eq!(app.session.jobs.len(), jobs, "no job starts");
    }

    fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    /// The update client is not in this build, so no code path can reach it: neither the interface nor the desktop app
    /// turns on craft's `update` feature or names the module. The one exception is Linux, where the development menu
    /// entry (`dev_icon.rs`) borrows a pure quoting function from it.
    #[test]
    fn the_update_client_is_not_part_of_this_build() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for manifest in ["crates/ui-egui/Cargo.toml", "apps/filmcraft/Cargo.toml"] {
            let text = std::fs::read_to_string(root.join(manifest)).unwrap();
            let mut section = String::new();
            for line in text.lines() {
                if line.starts_with('[') {
                    section = line.to_owned();
                }
                let linux = manifest.starts_with("apps/") && section == "[target.'cfg(target_os = \"linux\")'.dependencies]";
                assert!(linux || !line.split('#').next().unwrap_or("").contains("\"update"), "{manifest} {section}: {line}");
            }
        }
        let mut files = Vec::new();
        for dir in ["crates/ui-egui/src", "apps/filmcraft/src"] {
            rust_files(&root.join(dir), &mut files);
        }
        assert!(files.len() > 100, "the sources were read: {}", files.len());
        let needles = [["craft::", "update::"].concat(), ["craft_", "update::"].concat()];
        for file in files.iter().filter(|file| !file.ends_with("dev_icon.rs")) {
            let text = std::fs::read_to_string(file).unwrap();
            assert!(!needles.iter().any(|needle| text.contains(needle)), "{} uses the update client", file.display());
        }
    }
}
