//! Track names in the headers: a double click on the name edits it in place (a double click elsewhere
//! on the header still changes the height), as do Sequence ▸ Rename Track… and the header's menu. Enter
//! or a click elsewhere keeps the name, Escape gives it up. Automation id `timeline.trackName`.

use craft::timeline::ui::{DragEvent, TimelineEdit, TimelineRow};
use craft::ui::contract::{Bind, Props as _, Show as _};
use craft::ui::runtime::focus::FocusRequest;
use egui::{PointerButton, Rect};
use filmcraft_project::{ItemId, Sequence, TrackId};
use serde_json::{Value, json};

use crate::FilmcraftApp;

/// Where the name starts in a header, past the source patch, the lock and the track's badge.
const NAME_LEFT: f32 = 88.0;
/// Height of the field, and of the line it covers.
const FIELD: f32 = 24.0;
/// A header lower than this has one line, which the name does not get.
const TWO_LINES: f32 = 44.0;

/// The name being edited.
pub struct Rename {
    seq: ItemId,
    track: TrackId,
    draft: String,
    /// The field has not been shown yet: it takes the focus when it is.
    fresh: bool,
}

fn name_of(seq: &Sequence, track: TrackId) -> Option<String> {
    seq.caption_track(track).map(|t| t.name.clone()).or_else(|| seq.track(track).map(|t| t.name.clone()))
}

/// The track Sequence ▸ Rename Track… means: the selected clip's, else the first targeted one.
fn current_track(app: &FilmcraftApp) -> Option<TrackId> {
    let seq = app.session.active_sequence()?;
    let selected = app.session.state.selection.first().and_then(|c| seq.find_item(*c)).map(|(t, _)| t);
    selected.or_else(|| app.session.targeting().targeted.first().copied()).or_else(|| seq.video_tracks.first().map(|t| t.id))
}

/// `sequence.renameTrack` from a menu, without a name: edit the name in the track's header.
pub fn route(app: &mut FilmcraftApp, id: &str, params: &Value) -> Option<Result<Value, String>> {
    if id != "sequence.renameTrack" || params.get("name").is_some() {
        return None;
    }
    let named = |app: &FilmcraftApp| {
        let (v, seq) = (params.get("track")?, app.session.active_sequence()?);
        match v.as_str() {
            Some(place) => {
                seq.video_tracks.iter().chain(&seq.audio_tracks).map(|t| t.id).find(|t| super::model::track_label(seq, *t).as_deref() == Some(place))
            }
            None => v.as_u64().map(TrackId),
        }
    };
    let track = if params.get("track").is_some() { named(app) } else { current_track(app) };
    let started = track.filter(|t| start(app, *t));
    Some(started.map(|t| json!({"track": t.0, "editing": true})).ok_or_else(|| tl!("There is no such track to rename").to_string()))
}

fn start(app: &mut FilmcraftApp, track: TrackId) -> bool {
    let Some(seq) = app.session.state.active_sequence else { return false };
    let Some(draft) = app.session.active_sequence().and_then(|q| name_of(q, track)) else { return false };
    app.tl.rename = Some(Rename { seq, track, draft, fresh: true });
    true
}

/// The line of a row's header that shows the name.
fn name_line(row: &TimelineRow) -> Rect {
    let mid = row.rect.center().y;
    let top = if row.rect.height() >= TWO_LINES { mid } else { mid - FIELD / 2.0 };
    Rect::from_x_y_ranges((row.rect.left() + NAME_LEFT)..=(row.lane_left - 4.0), top..=(top + FIELD))
}

/// A double click on a name edits it instead of changing the track's height.
pub(super) fn take_double_click(app: &mut FilmcraftApp, ctx: &egui::Context, rows: &[TimelineRow], edits: &mut Vec<TimelineEdit>) {
    let at = ctx.input(|i| i.pointer.interact_pos().filter(|_| i.pointer.button_double_clicked(PointerButton::Primary)));
    let Some(at) = at else { return };
    let hit = edits.iter().position(|e| {
        let TimelineEdit::TrackHeight { track, height: DragEvent::Set(_), .. } = e else { return false };
        rows.iter().any(|r| r.track == *track && r.rect.height() >= TWO_LINES && r.visible.contains(at) && name_line(r).contains(at))
    });
    if let Some(i) = hit
        && let TimelineEdit::TrackHeight { track, .. } = edits[i]
        && start(app, TrackId(track.0))
    {
        edits.remove(i);
    }
}

/// The field over the name, while one is edited.
pub(super) fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui, seq: ItemId) {
    let Some(mut rename) = app.tl.rename.take() else { return };
    // another sequence, a deleted track or a header scrolled out of the panel ends the edit
    let Some(row) = app.tl.rows.iter().find(|r| r.track.0 == rename.track.0 && r.visible.height() > FIELD / 2.0).filter(|_| rename.seq == seq) else { return };
    let rect = name_line(row);
    let mut field = craft::ui::text::rename_field(Bind::bound(&mut rename.draft), tl!("Track name")).automation_key("timeline.trackName");
    if std::mem::take(&mut rename.fresh) {
        field = field.request_focus(FocusRequest::Take);
        ui.ctx().request_repaint();
    }
    let edit = field.show_at(ui, rect);
    if edit.escaped {
        return;
    }
    // most controls leave the keyboard focus where it is, so a press on one does not end the edit by itself
    let pressed_elsewhere = ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|at| !rect.contains(at)));
    if edit.submitted || edit.text_lost_focus || pressed_elsewhere {
        // the same name again is no undo step
        if let Err(e) = app.session.execute("sequence.renameTrack", json!({"track": rename.track.0, "name": rename.draft})) {
            app.ui.status = e.to_string();
        }
        return;
    }
    app.tl.rename = Some(rename);
}
