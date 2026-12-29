//! Subject masks in the UI: Select Object and Select People under an effect's mask tools, the
//! analysis row of such a mask (Analyze or Stop, how far it is, the places to check), pointing at
//! the object in the Program monitor, and the outline drawn around what was found there.
//!
//! Automation ids: `effectControls.<effect>.subject.{object,people}`,
//! `effectControls.<effect>.mask<k>.subject.{analyze,stop,again,check}` and
//! `effectControls.<effect>.mask<k>.subject.check.<n>` for the places to check; in the Program
//! monitor `program.subject.outline`.

use craft::behavior::{CancelReason, Cursor, CursorIcon, IconId, kurbo::Point};
use craft::ui::canvas::{CanvasTool, ToolAction, ToolContext, ToolPath, ToolPointer};
use craft::ui::primitives::{Draw, IconSpec, PaintShape, StrokeWidth};
use filmcraft_engine::masks::MaskSel;
use filmcraft_engine::smart_mask::{self, Status, follow::Doubt};
use filmcraft_project::{ClipId, SubjectKind};
use serde_json::{Value, json};

use crate::FilmcraftApp;

/// Pointing at the object in the Program monitor (`app.subject_pick`).
pub(crate) struct Picker {
    clip: ClipId,
    effect: usize,
    /// The mask to correct; `None` makes one.
    mask: Option<usize>,
    /// The place that was clicked, in document points.
    clicked: Option<Point>,
    pressed: bool,
    /// The picture is being looked at.
    asked: bool,
    escaped: bool,
}

impl CanvasTool for Picker {
    fn press(&mut self, _: &ToolPointer, _: &mut ToolContext<'_>) -> ToolAction {
        self.pressed = true;
        ToolAction::Claimed
    }
    fn drag(&mut self, _: &ToolPointer, _: &mut ToolContext<'_>) {}
    fn release(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        if std::mem::take(&mut self.pressed)
            && let Some(space) = cx.space()
        {
            self.clicked = Some(space.view.to_doc(pointer.pos));
        }
    }
    fn cancel(&mut self, reason: CancelReason, _: &mut ToolContext<'_>) {
        self.pressed = false;
        self.escaped |= reason == CancelReason::Escape;
    }
    fn paint(&self, _: &Draw<'_>, _: &ToolContext<'_>) {}
    fn cursor(&self, _: &ToolContext<'_>) -> Cursor {
        Cursor::System(CursorIcon::Crosshair)
    }
    fn command_form(&self) -> ToolPath {
        ToolPath::Command("masks.pickSubject")
    }
}

/// Start pointing: the next click in the Program monitor picks the object.
pub(crate) fn start(app: &mut FilmcraftApp, clip: ClipId, effect: usize, mask: Option<usize>) {
    crate::panels::masks::end_pen(app);
    smart_mask::start_check(&mut app.session);
    app.subject_pick = Some(Picker { clip, effect, mask, clicked: None, pressed: false, asked: false, escaped: false });
    app.ui.status = tl!("Click the object in the Program monitor (Escape to stop)").into();
}

/// The tool the Program canvas runs while an object is being pointed at.
pub(crate) fn tool(app: &mut FilmcraftApp) -> Option<&mut Picker> {
    app.subject_pick.as_mut()
}

fn run(app: &mut FilmcraftApp, id: &str, params: Value) -> Option<Value> {
    match app.session.execute(id, params) {
        Ok(v) => Some(v),
        Err(e) => {
            app.ui.status = e.to_string();
            None
        }
    }
}

/// After the canvas pass: take the click to the engine, and put the tool away once the object is
/// found, when it is not wanted any more, or when its clip is gone.
pub(crate) fn settle(app: &mut FilmcraftApp, ui: &egui::Ui) {
    if app.session.subjects.looking() {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));
    }
    let looking = app.session.subjects.looking();
    let Some(pick) = app.subject_pick.as_mut() else { return };
    let (clip, effect, mask) = (pick.clip, pick.effect, pick.mask);
    let clicked = pick.clicked.take();
    if pick.asked && !looking && clicked.is_none() {
        pick.asked = false;
        // found: the engine made the mask and selected it; not found: it said why, so try again
        let found = app.session.subjects.outline.as_ref().is_some_and(|o| o.clip == clip);
        if found {
            app.subject_pick = None;
            app.ui.status = tl!("Object selected. Analyze cuts it out of the whole clip.").into();
        }
        return;
    }
    let item = app.session.active_sequence().and_then(|q| q.find_item(clip)).map(|(_, it)| it.clone());
    let escape = pick.escaped || ui.input(|i| i.key_pressed(egui::Key::Escape));
    let Some(item) = item.filter(|it| !escape && it.effects.get(effect).is_some()) else {
        app.subject_pick = None;
        app.ui.status.clear();
        return;
    };
    let Some(at) = clicked else { return };
    let now = app.session.playhead();
    if now < item.start || now >= item.end() {
        app.ui.status = tl!("Move the playhead to the clip first").into();
        return;
    }
    let Some(to_doc) = crate::panels::masks::clip_to_doc(app, &item, item.effect_time_at(now)) else { return };
    let at = to_doc.inverse() * at;
    let mut params = json!({"clip": clip.0, "effect": effect, "at": [at.x, at.y]});
    if let Some(m) = mask {
        params["mask"] = json!(m);
    }
    app.session.subjects.outline = None;
    if run(app, "masks.pickSubject", params).is_some() {
        app.ui.status = tl!("Looking at the picture…").into();
        if let Some(p) = app.subject_pick.as_mut() {
            p.asked = true;
        }
    }
}

/// The outline of the selected subject mask, over the Program picture.
pub(crate) fn canvas(app: &mut FilmcraftApp, ui: &mut egui::Ui) {
    let Some(sel) = app.session.state.selected_mask else { return };
    // while it plays, the picture itself shows what is cut out
    if app.playback.playing || !app.session.state.selection.contains(&sel.clip) {
        return;
    }
    let now = app.session.playhead();
    let Some(outline) = smart_mask::outline_at(&mut app.session, sel, now) else { return };
    let Some(item) = app.session.active_sequence().and_then(|q| q.find_item(sel.clip)).map(|(_, it)| it.clone()) else { return };
    let Some(to_doc) = crate::panels::masks::clip_to_doc(app, &item, item.effect_time_at(now)) else { return };
    let Some(space) = craft::ui::canvas::canvas_space(&craft::ui::runtime::env::Env::of(ui).view()) else { return };
    let mut bounds = egui::Rect::NOTHING;
    let lines: Vec<Vec<egui::Pos2>> = outline
        .lines
        .iter()
        .map(|l| l.iter().map(|p| space.view.to_screen(to_doc * Point::new(f64::from(p[0]), f64::from(p[1])))).filter(|p| p.is_finite()).collect())
        .filter(|l: &Vec<egui::Pos2>| l.len() > 2)
        .collect();
    lines.iter().flatten().for_each(|p| bounds.extend_with(*p));
    space.paint_overlay(ui, |draw, style| {
        // a dark and a light line, so that it shows on any picture
        let overlay = &style.tokens.color.overlay;
        for l in lines {
            let shape = PaintShape::Polygon(l);
            draw.stroke(&shape, StrokeWidth::Thick, style.color(overlay.handle_fill));
            draw.stroke(&shape, StrokeWidth::Medium, style.color(overlay.line));
        }
    });
    if bounds.is_positive() {
        crate::automation::access_region(ui, "program.subject.outline", bounds, tl!("Outline of the selected subject"));
    }
}

/// Select Object and Select People, beside the shapes in the row of an effect's mask tools.
pub(crate) fn tools(app: &mut FilmcraftApp, ui: &mut egui::Ui, clip: ClipId, effect: usize) {
    use craft::theme::ControlSize;
    use craft::ui::buttons::{Button, ToggleButton};
    use craft::ui::contract::{Bind, Props as _, Show as _};

    let Some(id) = app.session.active_sequence().and_then(|q| q.find_item(clip)).and_then(|(_, it)| it.effects.get(effect)).map(|e| e.effect.clone()) else {
        return;
    };
    let support = app.session.subjects.support();
    let refused = |r: fn(&smart_mask::segment::Support) -> &Result<(), String>| support.as_ref().and_then(|s| r(s).as_ref().err()).cloned();
    let (no_objects, no_people) = (refused(|s| &s.objects), refused(|s| &s.people));
    let armed = app.subject_pick.as_ref().is_some_and(|p| p.clip == clip && p.effect == effect && p.mask.is_none());
    let tip = no_objects.clone().unwrap_or_else(|| tl!("Select Object: click an object in the Program monitor to cut it out of the clip").into());
    let object = ToggleButton::new(tl!("Select Object"), Bind::given(armed))
        .icon(IconSpec::svg(IconId::new("object_select")))
        .icon_only()
        .tooltip(tip)
        .enabled(no_objects.is_none())
        .automation_key(format!("effectControls.{id}.subject.object"))
        .show(ui)
        .value()
        .is_some();
    let tip = no_people.clone().unwrap_or_else(|| tl!("Select People: cut every person out of the clip").into());
    let people = Button::new(tl!("People"))
        .size(ControlSize::Sm)
        .tooltip(tip)
        .enabled(no_people.is_none())
        .automation_key(format!("effectControls.{id}.subject.people"))
        .show(ui)
        .clicked();
    if object && armed {
        app.subject_pick = None;
        app.ui.status.clear();
    } else if object {
        start(app, clip, effect, None);
    }
    if people {
        smart_mask::start_check(&mut app.session);
        run(app, "masks.selectPeople", json!({"clip": clip.0, "effect": effect}));
    }
}

fn why(d: Doubt) -> &'static str {
    match d {
        Doubt::NotFound => tl!("not found"),
        Doubt::Covered => tl!("partly covered"),
        Doubt::Joined => tl!("touches something else"),
    }
}

/// How far a subject mask is, and what can be done about it.
pub(crate) fn state_row(app: &mut FilmcraftApp, ui: &mut egui::Ui, clip: ClipId, effect: usize, mask: usize) {
    use craft::theme::{ControlSize, TypeRole};
    use craft::ui::buttons::{Button, IconButton};
    use craft::ui::contract::{Props as _, Show as _, ShowContainer as _, Trigger};
    use craft::ui::display::{Elide, Shade, Text};
    use craft::ui::layout_components::Row;
    use craft::ui::menu::{Menu, MenuItem};

    let sel = MaskSel { clip, effect, mask };
    let Some(state) = smart_mask::status(&app.session, sel) else { return };
    let Some((id, kind)) = app
        .session
        .active_sequence()
        .and_then(|q| q.find_item(clip))
        .and_then(|(_, it)| it.effects.get(effect))
        .and_then(|e| Some((e.effect.clone(), e.masks.get(mask)?.subject.as_ref()?.kind)))
    else {
        return;
    };
    let key = |what: &str| format!("effectControls.{id}.mask{mask}.subject.{what}");
    let target = json!({"clip": clip.0, "effect": effect, "mask": mask});
    let running = matches!(state, Status::Analyzing { .. });
    let text = match &state {
        Status::Ready => tl!("Analyzed").to_owned(),
        Status::Absent => tl!("Not in this part: nothing shows").to_owned(),
        Status::NeedsAnalysis => tl!("Off until analyzed").to_owned(),
        Status::Partly { missing_seconds } => tlf!("Off for {seconds} s not analyzed", seconds = format!("{missing_seconds:.1}")),
        Status::Analyzing { progress, .. } => tlf!("{percent} % done", percent = (progress.clamp(0.0, 1.0) * 100.0) as u32),
        Status::Unusable { reason } => reason.clone(),
    };
    let ranges = if running { Vec::new() } else { smart_mask::doubts(&app.session, sel) };
    let failed = smart_mask::failure(&app.session, sel).filter(|_| !running);
    let shown = failed.unwrap_or(text);
    let mut go = None;
    Row::new().show(ui, |ui, _| {
        if running {
            if Button::new(tl!("Stop")).size(ControlSize::Sm).automation_key(key("stop")).show(ui).clicked() {
                run(app, "masks.cancelAnalysis", target.clone());
            }
            // its counters change off the UI thread; nothing else wakes the frame to show them
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        } else if matches!(state, Status::NeedsAnalysis | Status::Partly { .. })
            && Button::new(tl!("Analyze"))
                .size(ControlSize::Sm)
                .tooltip(tl!("Cut the subject out of the whole clip, on this Mac"))
                .automation_key(key("analyze"))
                .show(ui)
                .clicked()
        {
            run(app, "masks.analyze", target.clone());
        }
        if kind == SubjectKind::Object && !running && !matches!(state, Status::Unusable { .. }) {
            let tip = tl!("Point at the object in this picture as well, to correct the mask");
            let again = IconButton::new(IconId::new("target")).label(tip).tooltip(tip).size(ControlSize::Sm).automation_key(key("again")).show(ui);
            if again.clicks > 0 {
                run(app, "masks.select", target.clone());
                start(app, clip, effect, Some(mask));
            }
        }
        if !ranges.is_empty() {
            let label = tlf!("Check {count}", count = ranges.len());
            let button =
                Button::new(label).size(ControlSize::Sm).tooltip(tl!("Places where the subject was not surely found")).automation_key(key("check")).show(ui);
            let rate = app.session.sequence_rate();
            let stamp = |t| {
                app.session
                    .active_sequence()
                    .map(|q| filmcraft_time::format_time(t, rate, q.settings.drop_frame, q.settings.display, i64::from(q.settings.sample_rate)))
                    .unwrap_or_default()
            };
            Menu::new(tl!("Places to check")).opened_by(&button.response, Trigger::Click).show(ui, |ui, _| {
                for (n, r) in ranges.iter().enumerate().take(40) {
                    let label = format!("{} – {}: {}", stamp(r.start), stamp(r.end), why(r.why));
                    if MenuItem::new(craft::keymap::mnemonic::literal(&label)).automation_key(key(&format!("check.{n}"))).show(ui).ran {
                        go = Some(r.start);
                    }
                }
            });
        }
        let shade = if matches!(state, Status::Ready) { Shade::Muted } else { Shade::Normal };
        // one line beside the buttons; what does not fit shows whole in its tooltip
        Text::new(shown.clone()).role(TypeRole::Caption).shade(shade).elide(Elide::End).show(ui);
    });
    if let Some(t) = go {
        run(app, "masks.select", target);
        run(app, "playhead.set", json!({"time": t.0}));
    }
}
