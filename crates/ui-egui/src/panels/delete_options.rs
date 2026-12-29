//! Project panel ▸ Delete with Options…: says where the selected items are used and asks whether to
//! delete them from the project only or from the sequences too (the engine's `project.usage` and
//! `project.deleteWithOptions`).
//!
//! Automation ids: `deleteOptions.from.<project|sequences>`, `deleteOptions.ok`, `deleteOptions.cancel`.

use craft::ui::contract::Bind;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog, ParamKind, ParamResult};
use serde_json::{Value, json};

use crate::FilmcraftApp;

const CMD: &str = "project.deleteWithOptions";
/// Lines of uses the dialog lists before it counts the rest.
const LINES: usize = 10;

/// The menu entry or key (no choice made yet) opens the dialog. `None` for other ids.
pub fn route(app: &mut FilmcraftApp, ctx: &egui::Context, id: &str, params: &Value) -> Option<Result<Value, String>> {
    if id != CMD || params.get("fromSequences").is_some() {
        return None;
    }
    // the items the dialog names are the ones it deletes, whatever is selected when it is accepted
    let items: Vec<u64> = match params.get("items").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(Value::as_u64).collect(),
        None => app.session.state.project_selection.iter().map(|i| i.0).collect(),
    };
    if items.is_empty() {
        return Some(Err(tl!("Select an item in the Project panel").to_string()));
    }
    let usage = match app.session.execute("project.usage", json!({"items": items})) {
        Ok(v) => v,
        Err(e) => return Some(Err(e.to_string())),
    };
    let (question, lines, used) = describe(&usage);
    let form = HostedParamDialog::command(ctx, "deleteOptions", DialogFields::new(), move |fields| {
        let mut rows = vec![Param::content_line("question", question.clone()).full_width()];
        for (n, line) in lines.iter().enumerate() {
            rows.push(Param::read_only_text(format!("use{n}"), "", line.clone()).full_width());
        }
        if used {
            rows.push(Param::section(tl!("Delete from")));
            rows.push(Param::new(
                "from",
                "",
                ParamKind::radio(
                    vec![
                        ("project".into(), tl!("The project only: clips of media files stay in the sequences, offline").into()),
                        ("sequences".into(), tl!("The project and the sequences: their clips are removed and leave gaps").into()),
                    ],
                    Some("project".into()),
                ),
            ));
        }
        rows.push(Param::read_only_text("note", "", tl!("Files on disk are not deleted. Undo brings everything back.")).full_width());
        ParamDialog::command("deleteOptions", tl!("Delete with Options"), rows).values(Bind::bound(fields)).accent_ok(true)
    });
    Some(super::command_forms::open(app, ctx, form, Box::new(Form { items })))
}

/// The question, a line for each use, and whether anything is used.
fn describe(usage: &Value) -> (String, Vec<String>, bool) {
    let items = usage["items"].as_array().cloned().unwrap_or_default();
    let clips = usage["clips"].as_u64().unwrap_or(0);
    let question = match (items.as_slice(), clips) {
        ([one], 0) => tlf!("{name} is not used in any sequence.", name = one["name"].as_str().unwrap_or_default()),
        ([one], n) => tlf!("{name} is used by {n} clip(s):", name = one["name"].as_str().unwrap_or_default(), n = n),
        (many, 0) => tlf!("{n} item(s) selected; none is used in a sequence.", n = many.len()),
        (many, n) => tlf!("{count} item(s) selected; they are used by {n} clip(s):", count = many.len(), n = n),
    };
    let mut lines = Vec::new();
    for item in &items {
        let name = item["name"].as_str().unwrap_or_default();
        for u in item["uses"].as_array().into_iter().flatten() {
            let tracks = |key: &str| u[key].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
            let (sequence, n, on, locked) = (u["name"].as_str().unwrap_or_default(), u["clips"].as_u64().unwrap_or(0), tracks("tracks"), tracks("locked"));
            let mut line = if items.len() == 1 {
                tlf!("{sequence}: {n} clip(s) on {tracks}", sequence, n, tracks = on)
            } else {
                tlf!("{name} in {sequence}: {n} clip(s) on {tracks}", name, sequence, n, tracks = on)
            };
            if !locked.is_empty() {
                line = format!("{line} ({})", tlf!("{tracks} locked", tracks = locked));
            }
            lines.push(line);
        }
        if let Some(n) = item["subclips"].as_u64().filter(|n| *n > 0) {
            lines.push(tlf!("{n} subclip(s) are made from {name}", n, name));
        }
        if let Some(n) = item["renderedFrom"].as_u64().filter(|n| *n > 0) {
            lines.push(tlf!("{n} rendered clip(s) could no longer be restored to {name}", n, name));
        }
    }
    if lines.len() > LINES {
        let more = lines.len() - (LINES - 1);
        lines.truncate(LINES - 1);
        lines.push(tlf!("and {n} more", n = more));
    }
    (question, lines, clips > 0)
}

struct Form {
    items: Vec<u64>,
}

impl super::command_forms::FormOwner for Form {
    fn accept(&mut self, app: &mut FilmcraftApp, _: &egui::Context, result: &ParamResult) -> super::command_forms::Accepted {
        let sequences = result.fields.text("from") == Some("sequences");
        match app.session.execute(CMD, json!({"items": self.items, "fromSequences": sequences})) {
            Ok(v) => {
                app.ui.project_panel.selected_bin = None;
                let (items, clips) = (v["items"].as_u64().unwrap_or(0), v["clips"].as_u64().unwrap_or(0));
                app.ui.status = match v["offline"].as_u64().unwrap_or(0) {
                    0 => tlf!("Deleted {items} item(s) and {clips} clip(s)", items, clips),
                    n => tlf!("Deleted {items} item(s); {n} used item(s) are now offline", items, n),
                };
                super::command_forms::Accepted::Close
            }
            // a locked track is named in the dialog, which stays open
            Err(e) => super::command_forms::Accepted::Refused(e.to_string()),
        }
    }
}
