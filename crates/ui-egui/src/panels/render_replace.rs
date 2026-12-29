//! Clip ▸ Render and Replace…: the format, handles and folder of the rendered clips. The engine's
//! `clip.renderAndReplace` does the work in a job, which the header's progress shows and cancels.
//!
//! Automation ids: `renderReplace.preset.<id>`, `renderReplace.handles`, `renderReplace.folder`,
//! `renderReplace.folder.browse`, `renderReplace.ok`, `renderReplace.cancel`.

use craft::ui::contract::Bind;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog, ParamKind, ParamResult};
use filmcraft_engine::render_replace::{MAX_HANDLES, PRESETS, default_folder};
use filmcraft_project::TrackKind;
use serde_json::{Value, json};

use crate::FilmcraftApp;

const CMD: &str = "clip.renderAndReplace";

/// The menu entry (no parameters) opens the dialog. `None` for other ids.
pub fn route(app: &mut FilmcraftApp, ctx: &egui::Context, id: &str, params: &Value) -> Option<Result<Value, String>> {
    if id != CMD || params.as_object().is_some_and(|m| !m.is_empty()) {
        return None;
    }
    let enabled = filmcraft_engine::find_command(id).map_or(Ok(()), |c| (c.enabled)(&app.session));
    Some(enabled.and_then(|_| {
        // the clips the dialog counts are the ones it renders, whatever is selected when it is accepted
        let clips: Vec<u64> = app
            .session
            .active_sequence()
            .map(|q| {
                let video = |c: &filmcraft_project::ClipId| q.find_item(*c).and_then(|(t, _)| q.track(t)).is_some_and(|t| t.kind == TrackKind::Video);
                app.session.state.selection.iter().copied().filter(video).map(|c| c.0).collect()
            })
            .unwrap_or_default();
        let count = clips.len();
        let folder = default_folder(&app.session).map_err(|e| e.to_string())?;
        let form = HostedParamDialog::command(ctx, "renderReplace", DialogFields::new(), move |fields| {
            let presets = PRESETS.iter().map(|p| (p.id.to_string(), crate::i18n::t(p.label).to_string().into())).collect();
            ParamDialog::command(
                "renderReplace",
                tl!("Render and Replace"),
                vec![
                    Param::content_line(
                        "count",
                        tlf!("{n} clip(s) will be rendered with their effects and replaced by the file. Restore Unrendered brings them back.", n = count),
                    )
                    .full_width(),
                    Param::section(tl!("Format")),
                    Param::new("preset", "", ParamKind::radio(presets, Some("auto".into()))),
                    Param::section(tl!("Options")),
                    Param::new("handles", tl!("Include Handles"), ParamKind::int(Some(0), Some(MAX_HANDLES), 0))
                        .unit(craft::ui::runtime::env::UnitKind::Frames)
                        .unit_label(tl!("frames")),
                    Param::new("folder", tl!("Folder"), ParamKind::text("")).browse(craft::ui::runtime::requests::PathKind::Folder).hint(folder.clone()),
                    Param::read_only_text("note", "", tl!("Sound is not rendered: linked audio clips stay as they are. The original files are not changed."))
                        .full_width(),
                ],
            )
            .values(Bind::bound(fields))
            .accent_ok(true)
        });
        super::command_forms::open(app, ctx, form, Box::new(Form { clips }))
    }))
}

struct Form {
    clips: Vec<u64>,
}

impl super::command_forms::FormOwner for Form {
    fn accept(&mut self, app: &mut FilmcraftApp, _: &egui::Context, result: &ParamResult) -> super::command_forms::Accepted {
        let fields = &result.fields;
        let folder = fields.text("folder").filter(|s| !s.trim().is_empty());
        let params = json!({
            "clips": self.clips,
            "preset": fields.text("preset").unwrap_or("auto"),
            "handles": fields.int("handles").unwrap_or(0),
            "folder": folder,
        });
        match app.session.execute(CMD, params) {
            Ok(v) => {
                app.ui.status = if v["flattened"].as_array().is_some_and(|f| !f.is_empty()) {
                    tl!("Rendering… transparent parts will be black in this format").into()
                } else {
                    tlf!("Rendering {n} clip(s) to {path}…", n = self.clips.len(), path = v["folder"].as_str().unwrap_or_default())
                };
                super::command_forms::Accepted::Close
            }
            // a clip that cannot be rendered is named in the dialog, which stays open
            Err(e) => super::command_forms::Accepted::Refused(e.to_string()),
        }
    }
}
