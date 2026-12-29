//! 3D Device Studio: put the selected clip on a 3D device, pick an animation preset, and set the
//! camera, lights, material, shadows and background of the scene.
//!
//! The panel edits the clip's 3D Device Scene effect through `device.*` and `effects.setParam`, so
//! it is the same scene Effect Controls shows, with the same keyframes: a parameter that has
//! keyframes gets one at the playhead. The stage at the top is a small live view of the scene with
//! a sample picture on the screen; the Program monitor shows the clip itself.
//!
//! On the stage: drag to orbit, Shift-drag to pan, scroll or pinch to zoom, double-click to reset
//! the camera.
//!
//! Automation ids: `deviceStudio.stage`, `deviceStudio.device.<name>`, `deviceStudio.preset.<name>`,
//! `deviceStudio.lighting.<name>`, `deviceStudio.finish.<name>`, `deviceStudio.resetCamera`,
//! `deviceStudio.keyCamera`, `deviceStudio.resetScene`, `deviceStudio.enabled`,
//! `deviceStudio.section.<group>` and `deviceStudio.param.<id>`. Names are lower case, with spaces
//! as hyphens.

use std::hash::{Hash as _, Hasher as _};
use std::sync::OnceLock;

use craft::behavior::{ColumnWidth, EditEvent, IconId};
use craft::color_ui::ui::{ColorPopover, PickedColor};
use craft::host::{PickRequest, Picked};
use craft::theme::Srgba;
use craft::theme::variant::Tone;
use craft::ui::buttons::{Button, ToggleButton};
use craft::ui::choice::Switch;
use craft::ui::contract::{Bind, Entry, Gap, LabelScheme, Pad, Props as _, RowAlign, Scroll, Show as _, ShowContainer as _, Sizing};
use craft::ui::display::{Elide, Picture, PictureSize, Shade, Text};
use craft::ui::form::{Field, FieldDecimals, FieldGroup, SliderField, SliderFieldLayout};
use craft::ui::layout_components::{Grid, Row, Stack};
use craft::ui::list::{ThumbAspect, ThumbPoints, ThumbSize};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::pickers::Select;
use craft::ui::primitives::IconSpec;
use craft::ui::sections::{HeaderStrength, Section};
use craft::ui::text::FieldLook;
use egui::{Color32, ColorImage, Rect, Sense};
use filmcraft_engine::device_scene::{self, FINISHES, LIGHTING, PRESETS};
use filmcraft_project::effect::device::{DEVICE_SCENE, DEVICES, MODEL_FILE, MODEL_SCREEN, OWN_MODEL};
use filmcraft_project::{ClipId, EffectInstance, ParamDef, ParamKind, ParamValue, TrackItem, find_effect};
use filmcraft_render::Image;
use filmcraft_render::device3d::{self, Frame};
use filmcraft_time::Tick;
use serde_json::{Value, json};

use crate::FilmcraftApp;

/// Longest side of the stage's own render: enough to judge a composition, cheap enough to redraw
/// on every step of a drag.
const STAGE_SIDE: usize = 480;

/// What the panel shows: a clip's scene at the playhead.
struct Shown {
    clip: ClipId,
    index: usize,
    effect: EffectInstance,
    /// The clip's effect time under the playhead.
    at: Tick,
}

static HALVES: &[ColumnWidth] = &[ColumnWidth::fill(1.0), ColumnWidth::fill(1.0)];
static THIRDS: &[ColumnWidth] = &[ColumnWidth::fill(1.0), ColumnWidth::fill(1.0), ColumnWidth::fill(1.0)];

pub fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect) {
    Stack::new().fill().pad(Pad::Regular).show_at(ui, rect, |ui, _| body(app, ui));
}

/// The first selected clip on a video track.
fn selected(app: &FilmcraftApp) -> Option<(ClipId, TrackItem)> {
    let seq = app.session.active_sequence()?;
    app.session.state.selection.iter().find_map(|c| {
        let (track, item) = seq.find_item(*c)?;
        (seq.track(track)?.kind == filmcraft_project::TrackKind::Video).then(|| (*c, item.clone()))
    })
}

fn run(app: &mut FilmcraftApp, command: &str, params: Value) {
    if let Err(e) = app.session.execute(command, params) {
        app.ui.status = e.to_string();
    }
}

/// A name as an automation id part.
fn slug(name: &str) -> String {
    name.to_ascii_lowercase().replace(' ', "-")
}

fn body(app: &mut FilmcraftApp, ui: &mut egui::Ui) {
    let Some((clip, item)) = selected(app) else {
        craft::ui::notices::Notice::new(craft::theme::variant::Tone::Neutral, tl!("Select a clip to put it on a 3D device"))
            .layout(craft::ui::notices::NoticeLayout::Centred)
            .sizing(Sizing::Fill)
            .show(ui);
        return;
    };
    let shown = item.effects.iter().position(|e| e.effect == DEVICE_SCENE).map(|index| Shown {
        clip,
        index,
        effect: item.effects[index].clone(),
        at: super::effect_controls::effect_time_now(&item, app.session.playhead()),
    });
    header(app, ui, &item.name, shown.as_ref());
    Stack::new().fill().scroll(Scroll::vertical()).show(ui, |ui, _| {
        if let Some(s) = &shown {
            stage(app, ui, s);
        } else {
            Text::new(tl!("Choose a device, or start with a preset.")).shade(Shade::Muted).show(ui);
        }
        let device = shown.as_ref().and_then(|s| choice_of(&s.effect, "device"));
        section(app, ui, "Device", true, |app, ui| {
            devices(app, ui, clip, device);
            match &shown {
                // a model has its own materials: the finish and the measures are a device's
                Some(s) if device == Some(OWN_MODEL) => own_model(app, ui, s),
                Some(s) => {
                    names(app, ui, FINISHES.iter().map(|f| f.0), "finish", "device.setFinish", clip);
                    group(app, ui, s, "Device");
                }
                None => {}
            }
        });
        section(app, ui, "Presets", true, |app, ui| presets(app, ui, clip, device));
        let Some(s) = &shown else { return };
        for (name, open) in [("Camera", true), ("Lighting", true), ("Placement", false), ("Screen", false), ("Shadows", false), ("Background", false)] {
            section(app, ui, name, open, |app, ui| {
                match name {
                    "Camera" => camera_buttons(app, ui, clip),
                    "Lighting" => names(app, ui, LIGHTING.iter().map(|l| l.name), "lighting", "device.setLighting", clip),
                    _ => {}
                }
                group(app, ui, s, name);
            });
        }
    });
}

fn header(app: &mut FilmcraftApp, ui: &mut egui::Ui, name: &str, shown: Option<&Shown>) {
    Row::new().fill_width().align(RowAlign::SpaceBetween).show(ui, |ui, _| {
        Text::new(name.to_string()).shade(Shade::Muted).elide(Elide::End).show(ui);
        let Some(s) = shown else { return };
        Row::new().show(ui, |ui, _| {
            let reset = Button::new(tl!("Reset Scene"))
                .icon(IconSpec::svg(IconId::new("reset")))
                .tooltip(tl!("Put everything but the device back to its defaults"))
                .automation_key("deviceStudio.resetScene")
                .show(ui);
            if reset.clicked() {
                run(app, "device.resetScene", json!({"clips": [s.clip.0]}));
            }
            let fx = ToggleButton::new(tl!("3D Device Scene"), Bind::given(s.effect.enabled))
                .icon(IconSpec::svg(IconId::new("fx_off")))
                .on_icon(IconSpec::svg(IconId::new("fx_large")))
                .icon_only()
                .automation_key("deviceStudio.enabled")
                .show(ui);
            if fx.value().is_some() {
                run(app, "effects.toggleEnabled", json!({"clip": s.clip.0, "index": s.index}));
            }
        });
    });
}

/// A section that remembers whether it is open, in the same place as Effect Controls' own.
fn section(app: &mut FilmcraftApp, ui: &mut egui::Ui, name: &str, open_first: bool, mut add: impl FnMut(&mut FilmcraftApp, &mut egui::Ui)) {
    let key = format!("deviceStudio:{name}");
    let was = if open_first { !app.ui.collapsed_fx.contains(&key) } else { app.ui.expanded_fx.contains(&key) };
    let mut open = was;
    Section::new(crate::i18n::t(name).to_string())
        .strength(HeaderStrength::Strong)
        .open(Bind::bound(&mut open))
        .automation_key(format!("deviceStudio.section.{}", slug(name)))
        .show(ui, |ui, _| add(app, ui));
    if open != was {
        // each list holds only the sections that differ from how they start
        let list = if open_first { &mut app.ui.collapsed_fx } else { &mut app.ui.expanded_fx };
        if open == open_first { list.retain(|k| *k != key) } else { list.push(key) }
    }
}

fn devices(app: &mut FilmcraftApp, ui: &mut egui::Ui, clip: ClipId, current: Option<u32>) {
    let mut picked = None;
    Grid::new(HALVES).gap(Gap::Item).show(ui, |ui, _| {
        for (n, name) in DEVICES.iter().enumerate().take(OWN_MODEL as usize) {
            let label = crate::i18n::t(name).to_string();
            let face = Picture::new(label.clone(), key_of(("device", n)), move || device_picture(n as u32)).aspect(ThumbAspect::new(16, 9)).extent(thumb(84));
            card(ui, &label, |ui| {
                let button = Button::new(label.clone())
                    .picture_face(face)
                    .selected(current == Some(n as u32))
                    .sizing(Sizing::FillWidth)
                    .automation_key(format!("deviceStudio.device.{}", slug(name)))
                    .show(ui);
                if button.clicked() {
                    picked = Some(*name);
                }
            });
        }
    });
    if let Some(name) = picked {
        let command = if current.is_some() { "device.setDevice" } else { "device.apply" };
        run(app, command, json!({"clips": [clip.0], "device": name}));
    }
    let own = Button::new(tl!("Your Own Model…"))
        .selected(current == Some(OWN_MODEL))
        .sizing(Sizing::FillWidth)
        .tooltip(tl!("Choose a 3D model (glTF, .glb or .gltf) to stand in the scene"))
        .automation_key("deviceStudio.chooseModel")
        .show(ui);
    if own.clicked() {
        let request = PickRequest::open("model3d").filter(tl!("3D models"), &["glb", "gltf"]);
        app.pick_ui(request, move |app, picked| {
            let Picked::Paths(paths) = picked else { return };
            if let Some(path) = paths.first() {
                run(app, "device.setModel", json!({"clips": [clip.0], "file": path.to_string_lossy()}));
            }
        });
    }
}

/// The user's own model: its file, the material that shows the clip, and what of it is not shown.
fn own_model(app: &mut FilmcraftApp, ui: &mut egui::Ui, s: &Shown) {
    let file = match s.effect.param(MODEL_FILE).map(|p| &p.value) {
        Some(ParamValue::Text(f)) => f.clone(),
        _ => String::new(),
    };
    let about = match device3d::about_model(&file) {
        Ok(about) => about,
        Err(why) => {
            let text = format!("{why}. {}", tl!("Choose another file, or put a good one in its place. Until then the clip is shown as it is."));
            Notice::new(Tone::Warn, text).layout(NoticeLayout::Inline).show(ui);
            return;
        }
    };
    let name = std::path::Path::new(&file).file_name().map_or(file.clone(), |n| n.to_string_lossy().into_owned());
    Text::new(name).shade(Shade::Muted).elide(Elide::End).tooltip(file.clone()).automation_key("deviceStudio.modelFile").show(ui);
    let mut entries = vec![Entry::new(0u32, tl!("Nowhere").to_owned()).key("option.0")];
    let used = about.materials.iter().enumerate().filter(|(_, m)| m.1 > 0);
    entries.extend(used.map(|(i, m)| Entry::new(i as u32 + 1, m.0.clone()).key(format!("option.{}", i + 1))));
    let now = s.effect.param(MODEL_SCREEN).and_then(|p| p.value.as_f64()).unwrap_or(0.0).max(0.0) as u32;
    let label = tl!("Clip Shown On").to_owned();
    let shown = Field::new(label.clone())
        .show(ui, |ui, _| Select::new(label.clone(), Bind::given(now), &entries).automation_key("deviceStudio.param.model_screen").show(ui));
    if let Some(picked) = shown.inner.and_then(|o| o.value().copied()) {
        set(app, s, MODEL_SCREEN, json!(picked));
    }
    for note in &about.notes {
        Text::new(crate::i18n::t(note).to_string()).shade(Shade::Muted).show(ui);
    }
}

/// A picture `points` high: a button sizes its face from the picture, not the picture from its cell.
fn thumb(points: u16) -> PictureSize {
    PictureSize::Thumb(ThumbSize::Custom(ThumbPoints::new(points)))
}

/// A picture button with its name under it.
fn card(ui: &mut egui::Ui, name: &str, button: impl FnOnce(&mut egui::Ui)) {
    let mut button = Some(button);
    Stack::new().fill_width().gap(Gap::Tight).show(ui, |ui, _| {
        if let Some(add) = button.take() {
            add(ui);
        }
        Text::new(name.to_string()).elide(Elide::End).show(ui);
    });
}

fn presets(app: &mut FilmcraftApp, ui: &mut egui::Ui, clip: ClipId, device: Option<u32>) {
    let mut picked = None;
    let shown_on = device.unwrap_or(1);
    Grid::new(THIRDS).gap(Gap::Item).show(ui, |ui, _| {
        for (n, preset) in PRESETS.iter().enumerate() {
            let label = crate::i18n::t(preset.name).to_string();
            let face = Picture::new(label.clone(), key_of(("preset", n, shown_on)), move || preset_picture(n, shown_on))
                .aspect(ThumbAspect::new(16, 9))
                .extent(thumb(54));
            card(ui, &label, |ui| {
                let button = Button::new(label.clone())
                    .picture_face(face)
                    .tooltip(crate::i18n::t(preset.about))
                    .sizing(Sizing::FillWidth)
                    .automation_key(format!("deviceStudio.preset.{}", slug(preset.name)))
                    .show(ui);
                if button.clicked() {
                    picked = Some(preset);
                }
            });
        }
    });
    Text::new(tl!("A preset writes keyframes over the length of the clip. Edit them in Effect Controls.")).shade(Shade::Muted).show(ui);
    if let Some(preset) = picked {
        // a preset for two clips takes the whole selection
        let params = if preset.clips > 1 { json!({"preset": preset.name}) } else { json!({"clips": [clip.0], "preset": preset.name}) };
        run(app, "device.applyPreset", params);
    }
}

/// Buttons that run `command` with the name they show.
fn names<'n>(app: &mut FilmcraftApp, ui: &mut egui::Ui, list: impl Iterator<Item = &'n str>, key: &str, command: &str, clip: ClipId) {
    let list: Vec<&str> = list.collect();
    let mut picked = None;
    Grid::new(THIRDS).gap(Gap::Tight).show(ui, |ui, _| {
        for name in &list {
            let button =
                Button::new(crate::i18n::t(name).to_string()).sizing(Sizing::FillWidth).automation_key(format!("deviceStudio.{key}.{}", slug(name))).show(ui);
            if button.clicked() {
                picked = Some((*name).to_string());
            }
        }
    });
    if let Some(name) = picked {
        run(app, command, json!({"clips": [clip.0], (key): name}));
    }
}

fn camera_buttons(app: &mut FilmcraftApp, ui: &mut egui::Ui, clip: ClipId) {
    Row::new().show(ui, |ui, _| {
        let key = Button::new(tl!("Add Keyframe"))
            .icon(IconSpec::svg(IconId::new("stopwatch")))
            .tooltip(tl!("Hold this view at the playhead with a keyframe on every camera setting"))
            .automation_key("deviceStudio.keyCamera")
            .show(ui);
        if key.clicked() {
            run(app, "device.keyCamera", json!({"clips": [clip.0]}));
        }
        let reset = Button::new(tl!("Reset Camera"))
            .icon(IconSpec::svg(IconId::new("reset")))
            .tooltip(tl!("Back to the default view, without its keyframes"))
            .automation_key("deviceStudio.resetCamera")
            .show(ui);
        if reset.clicked() {
            run(app, "device.resetCamera", json!({"clips": [clip.0]}));
        }
    });
}

// ------------------------------------------------------------------ parameters

fn choice_of(e: &EffectInstance, id: &str) -> Option<u32> {
    match e.param(id).map(|p| &p.value) {
        Some(ParamValue::Choice(c)) => Some(*c),
        _ => None,
    }
}

/// The rows of one group of the effect's parameters.
fn group(app: &mut FilmcraftApp, ui: &mut egui::Ui, s: &Shown, name: &str) {
    let Some(def) = find_effect(DEVICE_SCENE) else { return };
    FieldGroup::new(crate::i18n::t(name).to_string()).labels(LabelScheme::Inspector).show(ui, |ui, _| {
        // the device has its own picture buttons
        for pd in def.params.iter().filter(|p| p.group == Some(name) && p.id != "device") {
            param(app, ui, s, pd);
        }
    });
}

fn param(app: &mut FilmcraftApp, ui: &mut egui::Ui, s: &Shown, pd: &ParamDef) {
    let label = crate::i18n::t(pd.label).to_string();
    let key = format!("deviceStudio.param.{}", pd.id);
    let value = s.effect.param(pd.id).map_or_else(|| pd.default.clone(), |p| p.value_at(s.at));
    match (&pd.kind, &value) {
        (ParamKind::Float { min, max, soft_min, soft_max, decimals, .. }, ParamValue::Float(v)) => {
            number(app, ui, s, pd, *v, Span { slider: *soft_min..=*soft_max, typed: *min..=*max, decimals: *decimals });
        }
        (ParamKind::Angle, ParamValue::Float(v)) => {
            number(app, ui, s, pd, *v, Span { slider: -180.0..=180.0, typed: -36_000.0..=36_000.0, decimals: 1 });
        }
        (ParamKind::Bool, ParamValue::Bool(v)) => {
            let shown = Field::new(label).show(ui, |ui, _| Switch::new(Bind::given(*v)).automation_key(key.clone()).show(ui));
            if let Some(on) = shown.inner.and_then(|o| o.value().copied()) {
                set(app, s, pd.id, json!(on));
            }
        }
        (ParamKind::Choice(options), ParamValue::Choice(v)) => {
            let entries: Vec<_> =
                options.iter().enumerate().map(|(i, name)| Entry::new(i as u32, crate::i18n::t(name).to_owned()).key(format!("option.{i}"))).collect();
            let shown = Field::new(label.clone()).show(ui, |ui, _| Select::new(label.clone(), Bind::given(*v), &entries).automation_key(key.clone()).show(ui));
            if let Some(picked) = shown.inner.and_then(|o| o.value().copied()) {
                set(app, s, pd.id, json!(picked));
            }
        }
        (ParamKind::Color, ParamValue::Color(c)) => {
            let events = Field::new(label.clone())
                .show(ui, |ui, _| {
                    let picker = key.clone();
                    ColorPopover::new(label.clone(), Bind::given(PickedColor::rgb(Srgba::rgb(c[0], c[1], c[2]))))
                        .automation_key(key.clone())
                        .picker(move |p| p.automation_key(format!("{picker}.picker")))
                        .show(ui)
                        .events
                })
                .inner;
            for event in events.into_iter().flatten() {
                let v = event.value().map_or_else(|| json!(c), |v| json!([v.color.r, v.color.g, v.color.b, c[3]]));
                edit(app, s, pd.id, &event, v);
            }
        }
        _ => {}
    }
}

fn set(app: &mut FilmcraftApp, s: &Shown, id: &str, value: Value) {
    run(app, "effects.setParam", json!({"clip": s.clip.0, "effect": s.index, "param": id, "value": value}));
}

fn edit<V>(app: &mut FilmcraftApp, s: &Shown, id: &str, event: &EditEvent<V>, value: Value) {
    let key = format!("param:{}:{}:{id}", s.clip.0, s.index);
    if let Err(e) = crate::value_edit::run(app, event, "effects.setParam", json!({"clip": s.clip.0, "effect": s.index, "param": id, "value": value}), &key) {
        app.ui.status = e;
    }
}

struct Span {
    slider: std::ops::RangeInclusive<f64>,
    typed: std::ops::RangeInclusive<f64>,
    decimals: u8,
}

fn number(app: &mut FilmcraftApp, ui: &mut egui::Ui, s: &Shown, pd: &ParamDef, value: f64, span: Span) {
    let label = crate::i18n::t(pd.label).to_string();
    let default = pd.default.as_f64().unwrap_or(0.0);
    let shown = Field::new(label.clone()).show(ui, |ui, _| {
        SliderField::new(label.clone(), Bind::given(value).reset(default), span.slider.clone())
            .layout(SliderFieldLayout::Inline)
            .numeric_range(span.typed.clone())
            .typed_decimals(usize::from(span.decimals))
            .field_look(FieldLook::Inline)
            .field_decimals(FieldDecimals::Fixed(1))
            .field_sizing(Sizing::Content)
            .automation_key(format!("deviceStudio.param.{}", pd.id))
            .show(ui)
    });
    let Some(output) = shown.inner else { return };
    let factor = 10f64.powi(i32::from(span.decimals));
    for event in &output.edit.events {
        edit(app, s, pd.id, event, json!((event.value().copied().unwrap_or(value) * factor).round() / factor));
    }
}

// ------------------------------------------------------------------ the stage

/// A camera gesture on the stage and what it has changed so far.
#[derive(Clone, Copy, Debug, Default)]
struct Zooming {
    /// When the last step of a run of scroll steps came (seconds).
    last: f64,
}

/// Degrees of orbit and percent of pan per point dragged across a stage this many points wide.
fn drag_step(e: &EffectInstance, at: Tick, drag: egui::Vec2, size: egui::Vec2, pan: bool) -> [(&'static str, f64); 2] {
    let (dx, dy) = (f64::from(drag.x / size.x.max(1.0)), f64::from(drag.y / size.y.max(1.0)));
    let now = |id: &str| e.f64_at(id, at);
    if pan {
        // the picture follows the pointer: the camera moves the other way, as far as the view is wide
        let height = 100.0 * now("cam_distance") / 100.0 * (now("cam_fov").to_radians() / 2.0).tan() / 15f64.to_radians().tan();
        let aspect = f64::from(size.x / size.y.max(1.0));
        [("cam_pan_x", now("cam_pan_x") - dx * aspect * height), ("cam_pan_y", now("cam_pan_y") + dy * height)]
    } else {
        [("cam_yaw", now("cam_yaw") - dx * 180.0), ("cam_pitch", (now("cam_pitch") + dy * 120.0).clamp(-89.0, 89.0))]
    }
}

/// The camera distance after a scroll of `points` and a pinch by `pinch`.
fn zoomed(distance: f64, points: f32, pinch: f32) -> f64 {
    (distance * (-f64::from(points) * 0.0025).exp() / f64::from(pinch.max(0.01))).clamp(10.0, 1000.0)
}

fn stage(app: &mut FilmcraftApp, ui: &mut egui::Ui, s: &Shown) {
    let Some((w, h, par)) =
        app.session.active_sequence().map(|q| (q.settings.width.max(1), q.settings.height.max(1), filmcraft_project::par_ratio(q.settings.par)))
    else {
        return;
    };
    let aspect = (f64::from(w) * par / f64::from(h)).clamp(0.3, 4.0) as f32;
    let (effect, at) = (&s.effect, s.at);
    let picture = Picture::new(tl!("3D stage: drag to orbit, Shift-drag to pan, scroll to zoom"), key_of("stage"), move || stage_picture(effect, at, aspect))
        .revision(craft::ui::primitives::textures::Revision::new(revision_of(effect, at, aspect)))
        .aspect(ThumbAspect::from_ratio(aspect))
        .extent(PictureSize::Fill)
        .checker(false)
        .automation_key("deviceStudio.stage")
        .show(ui);
    let rect = picture.rect;
    let hand = ui.interact(rect, ui.scope_id().with("deviceStudio.stage.hand"), Sense::click_and_drag());
    if hand.double_clicked() {
        run(app, "device.resetCamera", json!({"clips": [s.clip.0]}));
        return;
    }
    if hand.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        let pan = ui.input(|i| i.modifiers.shift) || hand.dragged_by(egui::PointerButton::Middle);
        let drag = hand.drag_delta();
        if drag != egui::Vec2::ZERO || hand.drag_started() {
            move_camera(app, s, &drag_step(effect, at, drag, rect.size(), pan), hand.drag_started());
        }
    } else if hand.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        // the stage takes the wheel, so the panel under it stays put
        let (points, pinch, now) = ui.input_mut(|i| (std::mem::take(&mut i.smooth_scroll_delta).y, i.zoom_delta(), i.time));
        if points != 0.0 || pinch != 1.0 {
            let id = ui.scope_id().with("deviceStudio.stage.zoom");
            let last = ui.data(|d| d.get_temp::<Zooming>(id)).unwrap_or(Zooming { last: f64::NEG_INFINITY }).last;
            ui.data_mut(|d| d.insert_temp(id, Zooming { last: now }));
            move_camera(app, s, &[("cam_distance", zoomed(effect.f64_at("cam_distance", at), points, pinch))], now - last > 0.5);
        }
    }
}

/// One step of a camera gesture: `begin` starts a new Undo step, the rest join it.
fn move_camera(app: &mut FilmcraftApp, s: &Shown, to: &[(&'static str, f64)], begin: bool) {
    let key = format!("deviceStudio.camera:{}:{}", s.clip.0, s.index);
    for (n, (id, v)) in to.iter().enumerate() {
        let v = (v * 100.0).round() / 100.0;
        run(app, "effects.setParam", json!({"clip": s.clip.0, "effect": s.index, "param": id, "value": v, "merge": key, "begin": begin && n == 0}));
    }
}

fn key_of(v: impl std::hash::Hash) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    ("deviceStudio", v).hash(&mut h);
    h.finish()
}

/// Changes whenever the stage's picture would.
fn revision_of(e: &EffectInstance, at: Tick, aspect: f32) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    aspect.to_bits().hash(&mut h);
    device3d::model_stamp(e).hash(&mut h);
    for (id, p) in &e.params {
        id.hash(&mut h);
        format!("{:?}", p.value_at(at)).hash(&mut h);
    }
    h.finish()
}

/// The picture on the stage's devices: a plain app window, drawn here once.
fn sample_picture() -> &'static Image {
    static PICTURE: OnceLock<Image> = OnceLock::new();
    PICTURE.get_or_init(|| {
        let (w, h) = (480usize, 300usize);
        let mut img = Image::filled(w, h, [0.90, 0.92, 0.95, 1.0]);
        let mut fill = |x: usize, y: usize, rw: usize, rh: usize, c: [f32; 3]| {
            for row in y..(y + rh).min(h) {
                for col in x..(x + rw).min(w) {
                    if let Some(p) = img.px.get_mut((row * w + col) * 4..(row * w + col) * 4 + 3) {
                        p.copy_from_slice(&c);
                    }
                }
            }
        };
        let (ink, soft, accent, white) = ([0.02, 0.025, 0.05], [0.62, 0.66, 0.74], [0.04, 0.16, 0.80], [1.0, 1.0, 1.0]);
        fill(0, 0, 92, h, ink);
        (0..6).for_each(|i| fill(16, 28 + i * 26, 52, 7, if i == 1 { white } else { [0.22, 0.26, 0.36] }));
        fill(112, 22, 120, 14, ink);
        fill(404, 20, 56, 18, accent);
        fill(112, 54, 348, 108, white);
        (0..14).for_each(|i| {
            let bar = 18 + (i * 37) % 70;
            fill(126 + i * 24, 152 - bar, 13, bar, if i % 5 == 2 { accent } else { [0.35, 0.48, 0.92] });
        });
        fill(112, 178, 348, 104, white);
        (0..5).for_each(|i| {
            fill(126, 192 + i * 18, 70, 5, ink);
            fill(236, 192 + i * 18, 90, 5, soft);
            fill(404, 192 + i * 18, 42, 5, soft);
        });
        img
    })
}

fn to_color_image(img: &Image) -> ColorImage {
    let rgba = img.to_rgba8();
    ColorImage::new([img.w, img.h], rgba.as_chunks::<4>().0.iter().map(|p| Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3])).collect())
}

/// A frame `side` pixels along its longer edge.
fn frame_of(aspect: f32, side: usize) -> Frame {
    let s = side as f32;
    if aspect >= 1.0 { Frame::new(side, (s / aspect).round().max(1.0) as usize) } else { Frame::new((s * aspect).round().max(1.0) as usize, side) }
}

fn stage_picture(e: &EffectInstance, at: Tick, aspect: f32) -> ColorImage {
    to_color_image(&device3d::render(sample_picture(), e, at, &frame_of(aspect, STAGE_SIDE)))
}

fn device_picture(device: u32) -> ColorImage {
    let Some(mut e) = find_effect(DEVICE_SCENE).map(|d| d.instance()) else { return ColorImage::default() };
    set_on(&mut e, device);
    stage_picture_at(&[e], Tick::ZERO, 320)
}

fn preset_picture(preset: usize, device: u32) -> ColorImage {
    let Some(p) = PRESETS.get(preset) else { return ColorImage::default() };
    let (scenes, at) = device_scene::preset_sample(p, device);
    stage_picture_at(&scenes, at, 256)
}

/// The fill the pictures of devices and presets stand on, and the screen shaped to the sample.
fn set_on(e: &mut EffectInstance, device: u32) {
    for (id, v) in [("device", device), ("fit", 1), ("background", 2)] {
        if let Some(p) = e.param_mut(id) {
            p.value = ParamValue::Choice(v);
        }
    }
}

/// Scenes one over the other, the first with a background.
fn stage_picture_at(scenes: &[EffectInstance], at: Tick, side: usize) -> ColorImage {
    let frame = frame_of(16.0 / 9.0, side);
    let mut out = Image::new(frame.w, frame.h);
    for (n, e) in scenes.iter().enumerate() {
        let mut e = e.clone();
        let device = choice_of(&e, "device").unwrap_or(0);
        set_on(&mut e, device);
        if n > 0
            && let Some(p) = e.param_mut("background")
        {
            p.value = ParamValue::Choice(0);
        }
        let layer = device3d::render(sample_picture(), &e, at, &frame);
        for (o, l) in out.px.as_chunks_mut::<4>().0.iter_mut().zip(layer.px.as_chunks::<4>().0) {
            let k = 1.0 - l[3];
            *o = std::array::from_fn(|i| l[i] + o[i] * k);
        }
    }
    to_color_image(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene() -> EffectInstance {
        find_effect(DEVICE_SCENE).unwrap().instance()
    }

    #[test]
    fn dragging_orbits_and_shift_dragging_pans() {
        let e = scene();
        let size = egui::vec2(400.0, 225.0);
        let [yaw, pitch] = drag_step(&e, Tick::ZERO, egui::vec2(-100.0, 22.5), size, false);
        assert_eq!(yaw, ("cam_yaw", 24.0 + 45.0), "dragging left brings the right side round");
        assert!((pitch.1 - 22.0).abs() < 1e-3, "{pitch:?}");
        let [_, high] = drag_step(&e, Tick::ZERO, egui::vec2(0.0, 1e6), size, false);
        assert_eq!(high.1, 89.0);
        // at the default distance the view is one frame high: a drag across it pans by a frame
        let [x, y] = drag_step(&e, Tick::ZERO, egui::vec2(0.0, 225.0), size, true);
        assert!(x.1.abs() < 1e-9 && (y.1 - 100.0).abs() < 1e-3, "{x:?} {y:?}");
    }

    #[test]
    fn scrolling_zooms_within_limits() {
        assert!(zoomed(100.0, 50.0, 1.0) < 100.0);
        assert!(zoomed(100.0, -50.0, 1.0) > 100.0);
        assert_eq!(zoomed(100.0, 1e9, 1.0), 10.0);
        assert_eq!(zoomed(100.0, 0.0, 0.0), 1000.0);
        assert_eq!(zoomed(100.0, 0.0, 2.0), 50.0);
    }

    #[test]
    fn every_picture_draws_and_the_stage_redraws_only_on_change() {
        for d in 0..DEVICES.len() {
            assert_eq!(device_picture(d as u32).size, [320, 180]);
        }
        for p in 0..PRESETS.len() {
            let img = preset_picture(p, 1);
            assert_eq!(img.size, [256, 144]);
            assert!(img.pixels.iter().any(|c| *c != img.pixels[0]), "{} shows something", PRESETS[p].name);
        }
        let (a, mut b) = (scene(), scene());
        assert_eq!(revision_of(&a, Tick::ZERO, 1.5), revision_of(&b, Tick(99), 1.5));
        b.param_mut("cam_yaw").unwrap().value = ParamValue::Float(1.0);
        assert_ne!(revision_of(&a, Tick::ZERO, 1.5), revision_of(&b, Tick::ZERO, 1.5));
    }
}
