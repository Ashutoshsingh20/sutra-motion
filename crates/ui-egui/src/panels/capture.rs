//! Screen Recording panel (Window ▸ Screen Recording): choose a display, window or region, check
//! the picture and the sound levels, record, and turn the clicks into zooms. Every action is a
//! `capture.*` or `zoom.*` command, so scripts and agents share one path with the panel.
//!
//! While a recording runs, [`indicator`] shows a red dot, the recorded time and Pause and Stop at
//! the top of the window, whatever page or panel is open. It cannot be closed.
//!
//! Automation ids: `capture.allowScreen`, `capture.source` (`display`, `window`, `region`, `camera`), `capture.cameraOnly`,
//! `capture.camera`, `capture.allowCamera`, `capture.cameraDevice`, `capture.cameraShape`, `capture.cameraCorner`,
//! `capture.display`, `capture.window`, `capture.refresh`, `capture.region` (the drag area),
//! `capture.region.x|y|width|height`, `capture.preview`, `capture.fps`, `capture.resolution`,
//! `capture.quality`, `capture.showPointer`, `capture.excludeApp`, `capture.systemAudio`,
//! `capture.systemGain`, `capture.systemLevel`, `capture.microphone`, `capture.allowMicrophone`,
//! `capture.microphoneDevice`, `capture.microphoneGain`, `capture.microphoneLevel`,
//! `capture.countdown`, `capture.pointerTrack`, `capture.addToTimeline`, `capture.record`,
//! `capture.pause`, `capture.stop`, `capture.discard`, `capture.recover.<n>`,
//! `capture.recover.<n>.dismiss`; the indicator is `capture.hud` with `capture.hud.time`,
//! `capture.hud.pause`, `capture.hud.stop`; zooms are `zoom.sensitivity`, `zoom.depth`,
//! `zoom.hold`, `zoom.ease`, `zoom.easing`, `zoom.cooldown`, `zoom.dwell`, `zoom.suggest`,
//! `zoom.acceptAll`, `zoom.rejectAll`, `zoom.proposal.<id>.show|accept|reject`, `zoom.focus`,
//! `zoom.add`.

use craft::behavior::IconId;
use craft::theme::variant::Tone;
use craft::theme::{ControlSize, Variant};
use craft::ui::buttons::Button;
use craft::ui::choice::{Segmented, Switch};
use craft::ui::contract::{Bind, Entry, FieldLayout, Gap, Props as _, Show as _, ShowContainer as _, Sizing};
use craft::ui::display::{Shade, Text};
use craft::ui::form::{Field, FieldDecimals, SliderField, SliderFieldLayout};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::notices::{Notice, NoticeAction, NoticeLayout};
use craft::ui::pickers::Select;
use craft::ui::runtime::env::Env;
use craft::ui::sections::{FooterEdge, Panel, Section};
use craft::ui::style::{StyleCx, TypeRole};
use craft::ui::text::NumberField;
use egui::{Align2, Pos2, Rect, Sense, StrokeKind, vec2};
use filmcraft_engine::auto_zoom::plan::Easing;
use filmcraft_engine::capture::geometry::{Area, Quality, Resolution, clamp_region, resolution_choices};
use filmcraft_engine::capture::{
    self, CameraCorner, CameraInfo, CameraShape, Capabilities, CapturePrefs, MicrophoneInfo, Permission, Permissions, Phase, Sources, Status, Target,
};
use serde_json::{Value, json};

use crate::FilmcraftApp;
use crate::automation::access_region;

/// What the panel keeps between frames. Nothing here is saved.
pub struct CapturePanel {
    /// The recorder's state of this frame.
    pub status: Status,
    /// Falling peak levels, for the meters: system sound, microphone.
    levels: (f32, f32),
    /// The capabilities, permissions and device lists shown, and when they were read.
    known: Option<(Known, f64)>,
    texture: Option<(u64, egui::TextureHandle)>,
    camera_texture: Option<(u64, egui::TextureHandle)>,
    /// Where a drag on the region picture began, in display points.
    drag_from: Option<Pos2>,
    /// The source list was asked for once permission was there.
    listed: bool,
    recoverable: Vec<String>,
    /// Where Add Zoom centres: `(0, 0)` top left, `(2, 2)` bottom right; `None` follows the pointer track.
    focus: Option<(u8, u8)>,
}

impl Default for CapturePanel {
    fn default() -> Self {
        Self {
            status: Status::default(),
            levels: (0.0, 0.0),
            known: None,
            texture: None,
            camera_texture: None,
            drag_from: None,
            listed: false,
            recoverable: Vec::new(),
            focus: None,
        }
    }
}

#[derive(Clone)]
struct Known {
    capabilities: Capabilities,
    permissions: Permissions,
    sources: Sources,
    microphones: Vec<MicrophoneInfo>,
    cameras: Vec<CameraInfo>,
}

fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{:02}:{:02}", s / 60, s % 60) }
}

fn size_text(bytes: u64) -> String {
    let mb = bytes as f64 / 1e6;
    if mb >= 1000.0 { format!("{:.1} GB", mb / 1000.0) } else { format!("{mb:.0} MB") }
}

/// Every frame, whatever is on screen: read the recorder's state and import what it finished.
pub(crate) fn step(app: &mut FilmcraftApp, ctx: &egui::Context, dt: f64) {
    if app.session.capture.recorder.is_none() {
        return;
    }
    if std::mem::take(&mut app.session.capture.show_panel) {
        app.show_panel(crate::dock::PanelKind::ScreenRecording);
    }
    app.capture.status = app.session.capture.status();
    if capture::poll(&mut app.session) {
        app.capture.status = app.session.capture.status();
        app.capture.known = None;
    }
    let (s, p) = (app.capture.status.phase, &mut app.capture);
    // a meter falls 24 dB a second
    let fall = 10f32.powf(-24.0 * dt.clamp(0.0, 1.0) as f32 / 20.0);
    p.levels = (p.status.system_level.max(p.levels.0 * fall), p.status.microphone_level.max(p.levels.1 * fall));
    if s.is_live() {
        // the clock and the meters run without input; faster while the source is being looked at
        ctx.request_repaint_after(std::time::Duration::from_millis(if s == Phase::Previewing { 50 } else { 100 }));
    }
}

fn run(app: &mut FilmcraftApp, command: &str, params: Value) -> Option<Value> {
    app.capture.known = None;
    match app.session.execute(command, params) {
        Ok(v) => Some(v),
        Err(e) => {
            app.status(e.to_string());
            None
        }
    }
}

/// The recording indicator: over everything, for as long as something is being recorded.
pub(crate) fn indicator(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let status = app.capture.status.clone();
    if !status.phase.is_recording() {
        return;
    }
    let (text, tone) = match status.phase {
        Phase::Countdown => (tlf!("Recording in {seconds}", seconds = status.countdown.unwrap_or(0.0).ceil().max(1.0) as u64), Tone::Warn),
        Phase::Paused => (tlf!("Paused {time}", time = clock(status.seconds)), Tone::Warn),
        Phase::Finishing => (tl!("Saving the recording…").to_owned(), Tone::Neutral),
        _ => (tlf!("Recording {time}", time = clock(status.seconds)), Tone::Bad),
    };
    let mut command = None;
    egui::Area::new(egui::Id::unique("capture.hud")).order(egui::Order::Foreground).anchor(Align2::CENTER_TOP, vec2(0.0, 6.0)).show(ctx, |ui| {
        let shown = egui::Frame::popup(ui.style()).show(ui, |ui| {
            Row::new().show(ui, |ui, _| {
                Text::new("●").tone(tone).show(ui);
                Text::new(text.clone()).role(TypeRole::Title).automation_key("capture.hud.time").show(ui);
                if matches!(status.phase, Phase::Recording | Phase::Paused) {
                    let paused = status.phase == Phase::Paused;
                    if Button::new(if paused { tl!("Resume") } else { tl!("Pause") })
                        .size(ControlSize::Sm)
                        .automation_key("capture.hud.pause")
                        .show(ui)
                        .clicked()
                    {
                        command = Some(if paused { "capture.resume" } else { "capture.pause" });
                    }
                }
                if status.phase != Phase::Finishing {
                    let label = if status.phase == Phase::Countdown { tl!("Cancel") } else { tl!("Stop") };
                    if Button::new(label).size(ControlSize::Sm).variant(Variant::PRIMARY).automation_key("capture.hud.stop").show(ui).clicked() {
                        command = Some("capture.stop");
                    }
                }
            });
        });
        access_region(ui, "capture.hud", shown.response.rect, &text);
    });
    if let Some(c) = command {
        run(app, c, json!({}));
    }
}

/// What the panel's widgets asked for, done after it is drawn.
enum Action {
    Run(&'static str, Value),
    /// Change settings (`capture.settings`).
    Set(Value),
    Zoom(Value),
    Focus(Option<(u8, u8)>),
    Show(i64),
}

pub(crate) fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let now = app.now();
    let known = match app.capture.known.take() {
        // devices and permissions change behind the app's back: look again every second
        Some((k, at)) if (0.0..1.0).contains(&(now - at)) => (k, at),
        _ => {
            let c = &app.session.capture;
            // the devices are only looked up for somebody who records them
            let microphones = app.session.prefs.capture.microphone;
            let cameras = app.session.prefs.capture.camera || c.target == Some(Target::Camera);
            let look = |r: &dyn capture::ScreenRecorder| {
                let microphones = if microphones { r.microphones() } else { Vec::new() };
                (r.permissions(), r.sources(), microphones, if cameras { r.cameras() } else { Vec::new() })
            };
            let (permissions, sources, microphones, cameras) = c.recorder.as_deref().map(look).unwrap_or_default();
            app.capture.recoverable = capture::recoverable(&app.session);
            (Known { capabilities: app.session.capture.capabilities(), permissions, sources, microphones, cameras }, now)
        }
    };
    let k = known.0.clone();
    app.capture.known = Some(known);
    if k.permissions.screen == Permission::Granted && !app.capture.listed && k.capabilities.screen.is_ok() {
        app.capture.listed = true;
        run(app, "capture.refreshSources", json!({}));
    }
    if k.sources.loading {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        app.capture.known = None;
    }
    // the first display is what most recordings are of
    if app.session.capture.target.is_none()
        && let Some(d) = k.sources.displays.iter().find(|d| d.main).or(k.sources.displays.first())
    {
        app.session.capture.target = Some(Target::Display { id: d.id });
    }

    let status = app.capture.status.clone();
    let prefs = app.session.prefs.capture.clone();
    let target = app.session.capture.target;
    let recording = status.phase.is_recording();
    let problem = blocked(&k, &prefs, target.as_ref());
    let mut actions = Vec::new();
    let footer_actions = std::cell::RefCell::new(Vec::new());

    Panel::new(tl!("Screen Recording")).footer_edge(FooterEdge::Spaced).footer(|ui, _| footer(ui, &status, &problem, &footer_actions)).show(ui, |ui, _| {
        Stack::new().gap(Gap::Section).show(ui, |ui, _| {
            if let Err(why) = &k.capabilities.screen {
                Notice::new(Tone::Neutral, tl!("Screen recording is not available here.").to_owned())
                    .layout(NoticeLayout::Inline)
                    .content(Text::new(why.clone()), |_| {})
                    .show(ui);
            } else {
                recovery(app, ui, &mut actions);
                if recording {
                    progress(app, ui, &status);
                } else {
                    source(app, ui, &k, target, &mut actions);
                }
                ui.add_enabled_ui(!recording, |ui| {
                    if target != Some(Target::Camera) {
                        picture(ui, &k, &prefs, target.as_ref(), &mut actions);
                    }
                    sound(app, ui, &k, &prefs, &mut actions);
                    camera(app, ui, &k, &prefs, target == Some(Target::Camera), &mut actions);
                    options(ui, &k, &prefs, &mut actions);
                });
            }
            zooms(app, ui, &mut actions);
        });
    });

    actions.extend(footer_actions.into_inner());
    for a in actions {
        match a {
            Action::Run(c, p) => {
                run(app, c, p);
            }
            Action::Set(p) => {
                run(app, "capture.settings", p);
            }
            Action::Zoom(p) => {
                run(app, "zoom.settings", p);
            }
            Action::Focus(f) => app.capture.focus = f,
            Action::Show(t) => {
                app.session.set_playhead(filmcraft_time::Tick(t));
            }
        }
    }
}

/// Why Record cannot be pressed now.
fn blocked(k: &Known, prefs: &CapturePrefs, target: Option<&Target>) -> Option<String> {
    if let Err(e) = &k.capabilities.screen {
        return Some(e.clone());
    }
    let alone = target == Some(&Target::Camera);
    if !alone && k.permissions.screen != Permission::Granted {
        return Some(tl!("Allow screen recording first").into());
    }
    if (alone || prefs.camera) && k.permissions.camera != Permission::Granted {
        return Some(tl!("Allow the camera, or switch it off").into());
    }
    if prefs.microphone && k.permissions.microphone != Permission::Granted {
        return Some(tl!("Allow the microphone, or switch it off").into());
    }
    let Some(t) = target else { return Some(tl!("Choose what to record").into()) };
    capture::plan(prefs, &k.capabilities, &k.sources, &k.cameras, *t, "", true).err()
}

fn footer(ui: &mut egui::Ui, status: &Status, problem: &Option<String>, actions: &std::cell::RefCell<Vec<Action>>) {
    let run = |c: &'static str, p: Value| actions.borrow_mut().push(Action::Run(c, p));
    Row::new().fill_width().show(ui, |ui, _| match status.phase {
        Phase::Countdown | Phase::Recording | Phase::Paused => {
            let paused = status.phase == Phase::Paused;
            let label = if paused { tl!("Resume") } else { tl!("Pause") };
            if Button::new(label).enabled(status.phase != Phase::Countdown).sizing(Sizing::FillWidth).automation_key("capture.pause").show(ui).clicked() {
                run(if paused { "capture.resume" } else { "capture.pause" }, json!({}));
            }
            if Button::new(tl!("Discard")).sizing(Sizing::FillWidth).automation_key("capture.discard").show(ui).clicked() {
                run("capture.stop", json!({"discard": true}));
            }
            if Button::new(tl!("Stop")).variant(Variant::PRIMARY).sizing(Sizing::FillWidth).automation_key("capture.stop").show(ui).clicked() {
                run("capture.stop", json!({}));
            }
        }
        Phase::Finishing => {
            Text::new(tl!("Saving the recording…")).show(ui);
        }
        phase => {
            let live = phase.is_live();
            let label = if live { tl!("Stop Preview") } else { tl!("Preview") };
            if Button::new(label).enabled(live || problem.is_none()).sizing(Sizing::FillWidth).automation_key("capture.preview").show(ui).clicked() {
                run("capture.preview", json!({"on": !live}));
            }
            let mut record =
                Button::new(tl!("Record")).variant(Variant::PRIMARY).enabled(problem.is_none()).sizing(Sizing::FillWidth).automation_key("capture.record");
            if let Some(why) = problem {
                record = record.tooltip(why.clone());
            }
            if record.show(ui).clicked() {
                run("capture.start", json!({}));
            }
        }
    });
}

fn caption(ui: &mut egui::Ui, text: impl Into<String>) {
    Text::new(text.into()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
}

/// Recordings the app did not get to finish.
fn recovery(app: &FilmcraftApp, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    for (n, path) in app.capture.recoverable.iter().enumerate() {
        let name = std::path::Path::new(path).file_name().map_or_else(|| path.clone(), |f| f.to_string_lossy().into_owned());
        let shown = Notice::new(Tone::Warn, tlf!("{name} was not finished", name = name))
            .layout(NoticeLayout::Inline)
            .content(Text::new(tl!("The app closed while it was recording. What was saved until then can be imported.").to_owned()), |_| {})
            .action(NoticeAction::new(tl!("Import")).part("import"))
            .action(NoticeAction::new(tl!("Ignore")).part("dismiss"))
            .automation_key(format!("capture.recover.{n}"))
            .show(ui);
        match shown.action {
            Some(0) => actions.push(Action::Run("capture.recover", json!({"path": path}))),
            Some(1) => actions.push(Action::Run("capture.dismissRecovery", json!({"path": path}))),
            _ => {}
        }
    }
}

/// What is being recorded now.
fn progress(app: &mut FilmcraftApp, ui: &mut egui::Ui, status: &Status) {
    screen_picture(app, ui, None, &mut Vec::new());
    Stack::new().fill_width().show(ui, |ui, _| {
        let line = |ui: &mut egui::Ui, label: &str, value: String, key: &str| {
            Row::new().fill_width().show(ui, |ui, _| {
                Text::new(label.to_owned()).shade(Shade::Muted).sizing(Sizing::FillWidth).show(ui);
                Text::new(value.clone()).automation_key(format!("capture.status.{key}")).show(ui);
            });
        };
        line(ui, tl!("Recorded"), clock(status.seconds), "time");
        line(
            ui,
            tl!("File size"),
            tlf!("{size}, at most {rate} a minute", size = size_text(status.bytes), rate = size_text(status.bytes_per_second * 60)),
            "size",
        );
        if let Some(free) = status.free_bytes {
            let left = free.saturating_sub(capture::RESERVE_BYTES) / status.bytes_per_second.max(1);
            line(ui, tl!("Free disk space"), tlf!("{size}, enough for {time}", size = size_text(free), time = clock(left as f64)), "free");
        }
        line(ui, tl!("Dropped frames"), format!("{} / {}", status.dropped, status.frames), "dropped");
    });
    if status.dropped > status.frames / 100 + 5 {
        let advice = tl!("Frames are being dropped. A smaller resolution or 30 fps is easier on this Mac.");
        Notice::new(Tone::Warn, advice.to_owned()).layout(NoticeLayout::Inline).show(ui);
    }
    for w in &status.warnings {
        Notice::new(Tone::Warn, w.clone()).layout(NoticeLayout::Inline).show(ui);
    }
    meters(app, ui);
}

fn source(app: &mut FilmcraftApp, ui: &mut egui::Ui, k: &Known, target: Option<Target>, actions: &mut Vec<Action>) {
    match k.permissions.screen {
        Permission::Granted => {}
        Permission::NotAsked => {
            let shown = Notice::new(Tone::Neutral, tl!("macOS asks once whether this app may record the screen.").to_owned())
                .layout(NoticeLayout::Inline)
                .action(NoticeAction::new(tl!("Allow Screen Recording…")).part("ask"))
                .automation_key("capture.allowScreen")
                .show(ui);
            if shown.action == Some(0) {
                actions.push(Action::Run("capture.requestPermission", json!({"kind": "screen"})));
            }
            if target != Some(Target::Camera) {
                camera_only(ui, actions);
                return;
            }
        }
        Permission::Denied => {
            let how = tl!("Allow this app in System Settings > Privacy & Security > Screen & System Audio Recording, then reopen it.");
            Notice::new(Tone::Warn, tl!("Screen recording is not allowed.").to_owned())
                .layout(NoticeLayout::Inline)
                .content(Text::new(how.to_owned()), |_| {})
                .automation_key("capture.allowScreen")
                .show(ui);
            if target != Some(Target::Camera) {
                camera_only(ui, actions);
                return;
            }
        }
    }
    let kind = match target {
        Some(Target::Window { .. }) => 1u8,
        Some(Target::Region { .. }) => 2,
        Some(Target::Camera) => 3,
        _ => 0,
    };
    let main = k.sources.displays.iter().find(|d| d.main).or(k.sources.displays.first());
    let display_of = match target {
        Some(Target::Display { id } | Target::Region { display: id, .. }) => k.sources.displays.iter().find(|d| d.id == id).or(main),
        _ => main,
    };
    Row::new().fill_width().show(ui, |ui, _| {
        let mut windows = Entry::new(1u8, tl!("Window")).key("window");
        if k.sources.windows.is_empty() {
            windows = windows.enabled(false).disabled_reason(tl!("No other app has a window open"));
        }
        let entries =
            [Entry::new(0u8, tl!("Display")).key("display"), windows, Entry::new(2, tl!("Region")).key("region"), Entry::new(3, tl!("Camera")).key("camera")];
        let out = Segmented::new(tl!("Source"), Bind::given(kind), &entries).automation_key("capture.source").show(ui);
        if let Some(v) = out.value().copied().filter(|v| *v != kind) {
            let t = match v {
                1 => k.sources.windows.first().map(|w| Target::Window { id: w.id }),
                2 => display_of.map(|d| {
                    let f = d.frame;
                    Target::Region {
                        display: d.id,
                        area: Area::new((f.width * 0.25).round(), (f.height * 0.25).round(), (f.width / 2.0).round(), (f.height / 2.0).round()),
                    }
                }),
                3 => Some(Target::Camera),
                _ => display_of.map(|d| Target::Display { id: d.id }),
            };
            actions.push(Action::Set(json!({"target": t})));
        }
        let refresh = Button::new(tl!("Refresh")).size(ControlSize::Sm).enabled(!k.sources.loading).automation_key("capture.refresh");
        if refresh.show(ui).clicked() {
            actions.push(Action::Run("capture.refreshSources", json!({})));
        }
    });
    if let Some(e) = &k.sources.error {
        Notice::new(Tone::Warn, e.clone()).layout(NoticeLayout::Inline).show(ui);
    }
    if kind == 3 {
        // the camera is chosen in its own section
    } else if kind == 1 {
        let entries: Vec<_> = k
            .sources
            .windows
            .iter()
            .map(|w| Entry::new(w.id, if w.title.is_empty() { w.app.clone() } else { format!("{} — {}", w.app, w.title) }).key(w.id.to_string()))
            .collect();
        let id = if let Some(Target::Window { id }) = target { id } else { 0 };
        let out = Select::new(tl!("Window"), Bind::given(id), &entries)
            .placeholder(tl!("Choose a window"))
            .sizing(Sizing::FillWidth)
            .automation_key("capture.window")
            .show(ui);
        if let Some(id) = out.value().copied() {
            actions.push(Action::Set(json!({"target": Target::Window { id }})));
        }
    } else {
        let entries: Vec<_> = k
            .sources
            .displays
            .iter()
            .map(|d| {
                Entry::new(d.id, format!("{} — {} × {}", d.name, (d.frame.width * d.scale).round(), (d.frame.height * d.scale).round())).key(d.id.to_string())
            })
            .collect();
        let id = display_of.map_or(0, |d| d.id);
        let out = Select::new(tl!("Display"), Bind::given(id), &entries)
            .placeholder(tl!("Choose a display"))
            .sizing(Sizing::FillWidth)
            .automation_key("capture.display")
            .show(ui);
        if let Some(id) = out.value().copied() {
            let t = match target {
                Some(Target::Region { area, .. }) => Target::Region { display: id, area },
                _ => Target::Display { id },
            };
            actions.push(Action::Set(json!({"target": t})));
        }
    }
    let region = match (target, display_of) {
        (Some(Target::Region { display, area }), Some(d)) => Some((display, area, (d.frame.width, d.frame.height))),
        _ => None,
    };
    screen_picture(app, ui, region, actions);
    if let Some((display, area, (w, h))) = region {
        Row::new().fill_width().show(ui, |ui, _| {
            for (key, value, most) in [("x", area.x, w), ("y", area.y, h), ("width", area.width, w), ("height", area.height, h)] {
                let mut v = Some(value);
                let out =
                    NumberField::new(key.to_owned(), Bind::bound(&mut v)).range(0.0..=most).step(1.0).automation_key(format!("capture.region.{key}")).show(ui);
                if !out.edit.events.is_empty()
                    && let Some(v) = v
                {
                    let mut a = area;
                    match key {
                        "x" => a.x = v,
                        "y" => a.y = v,
                        "width" => a.width = v,
                        _ => a.height = v,
                    }
                    if let Some(area) = clamp_region(a, w, h) {
                        actions.push(Action::Set(json!({"target": Target::Region { display, area }})));
                    }
                }
            }
        });
    }
}

/// The source's picture (from a preview or the recording), and on it the region to record, which a
/// drag draws anew. `region`: the display, the region in points and the display's size.
fn screen_picture(app: &mut FilmcraftApp, ui: &mut egui::Ui, region: Option<(u32, Area, (f64, f64))>, actions: &mut Vec<Action>) {
    let image = app.session.capture.recorder.as_ref().and_then(|r| r.preview());
    if let Some(p) = &image
        && app.capture.texture.as_ref().is_none_or(|(serial, _)| *serial != p.serial)
        && p.rgba.len() == p.width * p.height * 4
    {
        let picture = egui::ColorImage::from_rgba_unmultiplied([p.width, p.height], &p.rgba);
        let texture = ui.ctx().load_texture("capture.preview", picture, egui::TextureOptions::LINEAR);
        app.capture.texture = Some((p.serial, texture));
    }
    if image.is_none() && region.is_none() {
        app.capture.texture = None;
        return;
    }
    // while a region is chosen the picture shows the whole display: a preview of the region is
    // only that part of it, and drawn there
    let (aspect_w, aspect_h) = match (&region, &image) {
        (Some((_, _, (w, h))), _) => (*w as f32, *h as f32),
        (None, Some(p)) => (p.width.max(1) as f32, p.height.max(1) as f32),
        (None, None) => return,
    };
    let width = ui.available_width().min(480.0);
    let size = vec2(width, (width * aspect_h / aspect_w.max(1.0)).min(360.0));
    let (rect, response) = ui.allocate_exact_size(size, if region.is_some() { Sense::click_and_drag() } else { Sense::hover() });
    let env = Env::of(ui);
    let style = StyleCx::of_env(ui.ctx(), &env);
    let (line, fill) = (style.color(style.tokens.color.overlay.line).egui(), style.color(style.tokens.color.overlay.handle_fill).egui());
    let painter = ui.painter_at(rect);
    painter.rect_stroke(rect, 0.0, egui::Stroke::new(1.0, line), StrokeKind::Inside);
    let whole = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    let Some((display, area, (w, h))) = region else {
        if let Some((_, t)) = &app.capture.texture {
            painter.image(t.id(), rect, whole, egui::Color32::WHITE);
        }
        access_region(ui, "capture.picture", rect, tl!("Source picture"));
        return;
    };
    let to_screen = |x: f64, y: f64| egui::pos2(rect.left() + (x / w) as f32 * rect.width(), rect.top() + (y / h) as f32 * rect.height());
    let to_points = |p: Pos2| egui::pos2((p.x - rect.left()) / rect.width() * w as f32, (p.y - rect.top()) / rect.height() * h as f32);
    let chosen = Rect::from_two_pos(to_screen(area.x, area.y), to_screen(area.x + area.width, area.y + area.height));
    if let Some((_, t)) = app.capture.texture.as_ref().filter(|_| image.is_some()) {
        painter.image(t.id(), chosen, whole, egui::Color32::WHITE);
    }
    painter.rect_stroke(chosen, 0.0, egui::Stroke::new(2.0, fill), StrokeKind::Inside);
    if response.drag_started() {
        // where the button went down, not where the pointer was once it counted as a drag
        app.capture.drag_from = ui.input(|i| i.pointer.press_origin()).or(response.interact_pointer_pos()).map(to_points);
    }
    if let (Some(from), Some(to)) = (app.capture.drag_from, response.interact_pointer_pos().map(to_points)) {
        let drawn = Area::new(f64::from(from.x), f64::from(from.y), f64::from(to.x - from.x), f64::from(to.y - from.y));
        if response.drag_stopped() {
            app.capture.drag_from = None;
        }
        // a click without a drag leaves the region as it is
        if (drawn.width.abs() > 8.0 || drawn.height.abs() > 8.0)
            && let Some(area) = clamp_region(drawn, w, h)
        {
            actions.push(Action::Set(json!({"target": Target::Region { display, area }})));
        }
    }
    access_region(ui, "capture.region", rect, tl!("Region to record: drag to draw it"));
}

fn switch(ui: &mut egui::Ui, label: &str, key: &str, value: bool, unavailable: Option<&String>, actions: &mut Vec<Action>) {
    let mut s = Switch::new(Bind::given(value && unavailable.is_none()))
        .label(label.to_owned())
        .enabled(unavailable.is_none())
        .automation_key(format!("capture.{key}"));
    if let Some(why) = unavailable {
        s = s.tooltip(why.clone());
    }
    if let Some(v) = s.show(ui).value() {
        actions.push(Action::Set(json!({ (key): v })));
    }
    if let Some(why) = unavailable {
        caption(ui, why.clone());
    }
}

fn picture(ui: &mut egui::Ui, k: &Known, prefs: &CapturePrefs, target: Option<&Target>, actions: &mut Vec<Action>) {
    Section::new(tl!("Picture")).automation_key("capture.pictureSection").show(ui, |ui, _| {
        Stack::new().fill_width().show(ui, |ui, _| {
            Field::new(tl!("Frame rate")).show(ui, |ui, _| {
                let entries = [30u32, 60].map(|f| {
                    let e = Entry::new(f, format!("{f} fps")).key(f.to_string());
                    match capture::fps_disabled(&k.sources, target, f) {
                        Some(why) => e.enabled(false).disabled_reason(why),
                        None => e,
                    }
                });
                if let Some(f) = Segmented::new(tl!("Frame rate"), Bind::given(prefs.fps), &entries).automation_key("capture.fps").show(ui).value() {
                    actions.push(Action::Set(json!({"fps": f})));
                }
            });
            let size = target.and_then(|t| capture::target_geometry(&k.sources, t).ok());
            Field::new(tl!("Resolution")).show(ui, |ui, _| {
                let entries: Vec<_> = match size {
                    Some((a, scale)) => resolution_choices(a.width, a.height, scale)
                        .into_iter()
                        .filter_map(|c| {
                            let e = Entry::new(Resolution::from_id(c.id)?, format!("{} — {} × {}", crate::i18n::t(c.label), c.width, c.height)).key(c.id);
                            Some(match c.disabled {
                                Some(why) => e.enabled(false).disabled_reason(crate::i18n::t(why).to_owned()),
                                None => e,
                            })
                        })
                        .collect(),
                    None => Resolution::ALL.into_iter().map(|r| Entry::new(r, crate::i18n::t(r.label()).to_owned()).key(r.id())).collect(),
                };
                let out = Select::new(tl!("Resolution"), Bind::given(prefs.resolution), &entries).automation_key("capture.resolution").show(ui);
                if let Some(r) = out.value() {
                    actions.push(Action::Set(json!({"resolution": r.id()})));
                }
            });
            Field::new(tl!("Quality")).show(ui, |ui, _| {
                let entries = Quality::ALL.map(|q| Entry::new(q, crate::i18n::t(q.label()).to_owned()).key(q.id()));
                let out = Select::new(tl!("Quality"), Bind::given(prefs.quality), &entries).automation_key("capture.quality").show(ui);
                if let Some(q) = out.value() {
                    actions.push(Action::Set(json!({"quality": q.id()})));
                }
            });
            if let Some(p) = target.and_then(|t| capture::plan(prefs, &k.capabilities, &k.sources, &k.cameras, *t, "", true).ok()) {
                let size = size_text(capture::plan_bytes_per_second(&p) * 60);
                caption(ui, tlf!("{width} × {height}, at most {size} a minute", width = p.width, height = p.height, size = size));
            }
            switch(ui, tl!("Show the pointer"), "showPointer", prefs.show_pointer, None, actions);
            let whole = !matches!(target, Some(Target::Window { .. }));
            if whole {
                switch(ui, tl!("Leave out this app's windows"), "excludeApp", prefs.exclude_app, None, actions);
            }
        });
    });
}

/// A level bar from −60 dB to full scale.
fn meter(ui: &mut egui::Ui, level: f32, key: &str, label: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width().min(480.0), 6.0), Sense::hover());
    let env = Env::of(ui);
    let style = StyleCx::of_env(ui.ctx(), &env);
    let (line, fill) = (style.color(style.tokens.color.overlay.line).egui(), style.color(style.tokens.color.overlay.handle_fill).egui());
    let share = if level > 0.001 { (1.0 + 20.0 * level.log10() / 60.0).clamp(0.0, 1.0) } else { 0.0 };
    ui.painter().rect_stroke(rect, 2.0, egui::Stroke::new(1.0, line), StrokeKind::Inside);
    ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(rect.width() * share, rect.height())), 2.0, fill);
    access_region(ui, key, rect, label);
}

fn meters(app: &mut FilmcraftApp, ui: &mut egui::Ui) {
    let prefs = app.session.prefs.capture.clone();
    let (system, microphone) = app.capture.levels;
    if prefs.system_audio {
        caption(ui, tl!("System sound"));
        meter(ui, system, "capture.systemLevel", tl!("System sound level"));
    }
    if prefs.microphone {
        caption(ui, tl!("Microphone"));
        meter(ui, microphone, "capture.microphoneLevel", tl!("Microphone level"));
    }
}

fn gain(ui: &mut egui::Ui, label: &str, key: &str, param: &str, value: f64, actions: &mut Vec<Action>) {
    let mut v = value;
    let out = SliderField::new(label.to_owned(), Bind::bound(&mut v).reset(0.0), capture::GAIN_RANGE)
        .step(0.5)
        .unit("dB")
        .layout(SliderFieldLayout::Stacked)
        .field_decimals(FieldDecimals::Step)
        .automation_key(format!("capture.{key}"))
        .show(ui);
    if !out.edit.events.is_empty() {
        actions.push(Action::Set(json!({ (param): v })));
    }
}

fn sound(app: &mut FilmcraftApp, ui: &mut egui::Ui, k: &Known, prefs: &CapturePrefs, actions: &mut Vec<Action>) {
    Section::new(tl!("Sound")).automation_key("capture.soundSection").show(ui, |ui, _| {
        Stack::new().fill_width().show(ui, |ui, _| {
            switch(ui, tl!("Record system sound"), "systemAudio", prefs.system_audio, k.capabilities.system_audio.as_ref().err(), actions);
            if prefs.system_audio && k.capabilities.system_audio.is_ok() {
                gain(ui, tl!("System sound gain"), "systemGain", "systemGainDb", prefs.system_gain_db, actions);
            }
            switch(ui, tl!("Record the microphone"), "microphone", prefs.microphone, k.capabilities.microphone.as_ref().err(), actions);
            if prefs.microphone && k.capabilities.microphone.is_ok() {
                match k.permissions.microphone {
                    Permission::Granted => {}
                    Permission::NotAsked => {
                        if Button::new(tl!("Allow Microphone…")).automation_key("capture.allowMicrophone").show(ui).clicked() {
                            actions.push(Action::Run("capture.requestPermission", json!({"kind": "microphone"})));
                        }
                    }
                    Permission::Denied => {
                        caption(ui, tl!("The microphone is not allowed. Allow this app in System Settings > Privacy & Security > Microphone."))
                    }
                }
                let mut entries = vec![Entry::new(String::new(), tl!("System default")).key("default")];
                entries.extend(k.microphones.iter().map(|m| Entry::new(m.id.clone(), m.name.clone()).key(m.id.clone())));
                if !prefs.microphone_device.is_empty() && !k.microphones.iter().any(|m| m.id == prefs.microphone_device) {
                    let e = Entry::new(prefs.microphone_device.clone(), tl!("The chosen microphone is not connected")).key("missing");
                    entries.push(e.enabled(false));
                }
                Field::new(tl!("Input")).layout(FieldLayout::Above).show(ui, |ui, _| {
                    let out = Select::new(tl!("Input"), Bind::given(prefs.microphone_device.clone()), &entries)
                        .sizing(Sizing::FillWidth)
                        .automation_key("capture.microphoneDevice")
                        .show(ui);
                    if let Some(id) = out.value() {
                        actions.push(Action::Set(json!({"microphoneDevice": id})));
                    }
                });
                gain(ui, tl!("Microphone gain"), "microphoneGain", "microphoneGainDb", prefs.microphone_gain_db, actions);
            }
            if app.capture.status.phase == Phase::Previewing {
                meters(app, ui);
            } else if prefs.microphone || prefs.system_audio {
                caption(ui, tl!("Press Preview to check the levels."));
            }
            if prefs.microphone && prefs.system_audio {
                caption(ui, tl!("Each is recorded on its own track."));
            }
        });
    });
}

/// For somebody who only wants the camera, which needs no screen permission.
fn camera_only(ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    if Button::new(tl!("Record Only the Camera")).automation_key("capture.cameraOnly").show(ui).clicked() {
        actions.push(Action::Set(json!({"target": Target::Camera})));
    }
}

/// The camera: beside the screen in a movie of its own, or `alone`.
fn camera(app: &mut FilmcraftApp, ui: &mut egui::Ui, k: &Known, prefs: &CapturePrefs, alone: bool, actions: &mut Vec<Action>) {
    Section::new(tl!("Camera")).automation_key("capture.cameraSection").show(ui, |ui, _| {
        Stack::new().fill_width().show(ui, |ui, _| {
            if !alone {
                switch(ui, tl!("Record the camera"), "camera", prefs.camera, k.capabilities.camera.as_ref().err(), actions);
            }
            if !(alone || prefs.camera) || k.capabilities.camera.is_err() {
                return;
            }
            match k.permissions.camera {
                Permission::Granted => {}
                Permission::NotAsked => {
                    if Button::new(tl!("Allow Camera…")).automation_key("capture.allowCamera").show(ui).clicked() {
                        actions.push(Action::Run("capture.requestPermission", json!({"kind": "camera"})));
                    }
                }
                Permission::Denied => caption(ui, tl!("The camera is not allowed. Allow this app in System Settings > Privacy & Security > Camera.")),
            }
            let mut entries = vec![Entry::new(String::new(), tl!("System default")).key("default")];
            entries.extend(k.cameras.iter().map(|c| Entry::new(c.id.clone(), format!("{} — {} × {}", c.name, c.width, c.height)).key(c.id.clone())));
            if !prefs.camera_device.is_empty() && !k.cameras.iter().any(|c| c.id == prefs.camera_device) {
                entries.push(Entry::new(prefs.camera_device.clone(), tl!("The chosen camera is not connected")).key("missing").enabled(false));
            }
            Field::new(tl!("Camera")).layout(FieldLayout::Above).show(ui, |ui, _| {
                let out = Select::new(tl!("Camera"), Bind::given(prefs.camera_device.clone()), &entries)
                    .sizing(Sizing::FillWidth)
                    .automation_key("capture.cameraDevice")
                    .show(ui);
                if let Some(id) = out.value() {
                    actions.push(Action::Set(json!({"cameraDevice": id})));
                }
            });
            if alone {
                return;
            }
            Field::new(tl!("Shape")).show(ui, |ui, _| {
                let entries = CameraShape::ALL.map(|s| {
                    let name = match s {
                        CameraShape::Circle => tl!("Circle"),
                        CameraShape::Rounded => tl!("Rounded"),
                        CameraShape::Rectangle => tl!("Rectangle"),
                    };
                    Entry::new(s, name).key(s.id())
                });
                let out = Segmented::new(tl!("Shape"), Bind::given(prefs.camera_shape), &entries).automation_key("capture.cameraShape").show(ui);
                if let Some(s) = out.value() {
                    actions.push(Action::Set(json!({"cameraShape": s.id()})));
                }
            });
            Field::new(tl!("Corner")).show(ui, |ui, _| {
                let entries = CameraCorner::ALL.map(|c| {
                    let name = match c {
                        CameraCorner::TopLeft => tl!("Top left"),
                        CameraCorner::TopRight => tl!("Top right"),
                        CameraCorner::BottomLeft => tl!("Bottom left"),
                        CameraCorner::BottomRight => tl!("Bottom right"),
                    };
                    Entry::new(c, name).key(c.id())
                });
                let out = Select::new(tl!("Corner"), Bind::given(prefs.camera_corner), &entries).automation_key("capture.cameraCorner").show(ui);
                if let Some(c) = out.value() {
                    actions.push(Action::Set(json!({"cameraCorner": c.id()})));
                }
            });
            camera_picture(app, ui);
            caption(ui, tl!("The camera is saved in a movie of its own and put above the screen on the timeline, where you can move and resize it."));
        });
    });
}

/// What the camera recorded beside the screen shows, while there is anything.
fn camera_picture(app: &mut FilmcraftApp, ui: &mut egui::Ui) {
    let Some(p) = app.session.capture.recorder.as_ref().and_then(|r| r.camera_preview()).filter(|p| p.rgba.len() == p.width * p.height * 4) else {
        app.capture.camera_texture = None;
        return;
    };
    if app.capture.camera_texture.as_ref().is_none_or(|(serial, _)| *serial != p.serial) {
        let picture = egui::ColorImage::from_rgba_unmultiplied([p.width, p.height], &p.rgba);
        app.capture.camera_texture = Some((p.serial, ui.ctx().load_texture("capture.cameraPreview", picture, egui::TextureOptions::LINEAR)));
    }
    let width = ui.available_width().min(240.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, width * p.height as f32 / p.width.max(1) as f32), Sense::hover());
    if let Some((_, texture)) = &app.capture.camera_texture {
        ui.painter_at(rect).image(texture.id(), rect, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
    }
    access_region(ui, "capture.cameraPicture", rect, tl!("Camera picture"));
}

fn options(ui: &mut egui::Ui, k: &Known, prefs: &CapturePrefs, actions: &mut Vec<Action>) {
    Section::new(tl!("Recording")).automation_key("capture.optionsSection").show(ui, |ui, _| {
        Stack::new().fill_width().show(ui, |ui, _| {
            Field::new(tl!("Countdown")).show(ui, |ui, _| {
                let entries = [(0u32, tl!("Off").to_owned()), (3, "3 s".into()), (5, "5 s".into()), (10, "10 s".into())]
                    .map(|(s, l)| Entry::new(s, l).key(s.to_string()));
                if let Some(s) =
                    Segmented::new(tl!("Countdown"), Bind::given(prefs.countdown_seconds), &entries).automation_key("capture.countdown").show(ui).value()
                {
                    actions.push(Action::Set(json!({"countdownSeconds": s})));
                }
            });
            switch(ui, tl!("Save pointer track"), "pointerTrack", prefs.pointer_track, k.capabilities.pointer_track.as_ref().err(), actions);
            caption(
                ui,
                if prefs.pointer_track {
                    tl!("Pointer positions and mouse clicks inside the recording are saved in a file beside it, for automatic zooms. Keystrokes never are.")
                } else {
                    tl!("Without it, zooms can only be added by hand.")
                },
            );
            switch(ui, tl!("Add to the timeline when done"), "addToTimeline", prefs.add_to_timeline, None, actions);
        });
    });
}

fn zoom_slider(ui: &mut egui::Ui, label: &str, key: &str, value: f64, range: std::ops::RangeInclusive<f64>, unit: &'static str, actions: &mut Vec<Action>) {
    let mut v = value;
    let out = SliderField::new(label.to_owned(), Bind::bound(&mut v), range)
        .step(if key == "sensitivity" { 0.05 } else { 0.1 })
        .unit(unit)
        .layout(SliderFieldLayout::Stacked)
        .field_decimals(FieldDecimals::Step)
        .automation_key(format!("zoom.{key}"))
        .show(ui);
    if !out.edit.events.is_empty() {
        actions.push(Action::Zoom(json!({ (key): v })));
    }
}

fn zooms(app: &mut FilmcraftApp, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let o = app.session.prefs.capture.zoom;
    let has_sequence = app.session.active_sequence().is_some();
    let list: Vec<Value> = app.session.execute("zoom.proposals", json!({})).ok().and_then(|v| v["proposals"].as_array().cloned()).unwrap_or_default();
    let focus = app.capture.focus;
    Section::new(tl!("Zooms")).automation_key("zoom.section").show(ui, |ui, _| {
        Stack::new().fill_width().show(ui, |ui, _| {
            caption(ui, tl!("Zooms are Position and Scale keyframes of the clip: change them in Effect Controls like any other."));
            zoom_slider(ui, tl!("Zoom depth"), "depth", o.depth, 1.1..=6.0, "×", actions);
            zoom_slider(ui, tl!("Stay"), "hold", o.hold, 0.2..=10.0, "s", actions);
            zoom_slider(ui, tl!("Move"), "ease", o.ease, 0.1..=3.0, "s", actions);
            Field::new(tl!("Easing")).show(ui, |ui, _| {
                let entries = Easing::ALL.map(|e| Entry::new(e, crate::i18n::t(e.label()).to_owned()).key(e.id()));
                if let Some(e) = Segmented::new(tl!("Easing"), Bind::given(o.easing), &entries).automation_key("zoom.easing").show(ui).value() {
                    actions.push(Action::Zoom(json!({"easing": e.id()})));
                }
            });
            zoom_slider(ui, tl!("Sensitivity"), "sensitivity", o.sensitivity, 0.0..=1.0, "", actions);
            zoom_slider(ui, tl!("Pause between zooms"), "cooldown", o.cooldown, 0.0..=10.0, "s", actions);
            let dwell = Switch::new(Bind::given(o.dwell)).label(tl!("Also where the pointer rests").to_owned()).automation_key("zoom.dwell").show(ui);
            if let Some(v) = dwell.value() {
                actions.push(Action::Zoom(json!({"dwell": v})));
            }
            if Button::new(tl!("Suggest Zooms from Clicks")).enabled(has_sequence).sizing(Sizing::FillWidth).automation_key("zoom.suggest").show(ui).clicked() {
                actions.push(Action::Run("zoom.suggest", json!({})));
            }
            for p in &list {
                let id = p["proposal"].as_u64().unwrap_or(0);
                Row::new().fill_width().show(ui, |ui, _| {
                    let at = clock(p["startSeconds"].as_f64().unwrap_or(0.0));
                    let label = tlf!("{time} — {reason}", time = at, reason = p["label"].as_str().unwrap_or(""));
                    Text::new(label).sizing(Sizing::FillWidth).automation_key(format!("zoom.proposal.{id}")).show(ui);
                    let button = |ui: &mut egui::Ui, label: &str, part: &str| {
                        Button::new(label.to_owned()).size(ControlSize::Sm).automation_key(format!("zoom.proposal.{id}.{part}")).show(ui).clicked()
                    };
                    if let Some(t) = p["time"].as_i64()
                        && button(ui, tl!("Show"), "show")
                    {
                        actions.push(Action::Show(t));
                    }
                    if button(ui, tl!("Accept"), "accept") {
                        actions.push(Action::Run("zoom.accept", json!({"proposal": id})));
                    }
                    if button(ui, tl!("Reject"), "reject") {
                        actions.push(Action::Run("zoom.reject", json!({"proposal": id})));
                    }
                });
            }
            if list.len() > 1 {
                Row::new().fill_width().show(ui, |ui, _| {
                    if Button::new(tl!("Accept All")).sizing(Sizing::FillWidth).automation_key("zoom.acceptAll").show(ui).clicked() {
                        actions.push(Action::Run("zoom.accept", json!({"all": true})));
                    }
                    if Button::new(tl!("Reject All")).sizing(Sizing::FillWidth).automation_key("zoom.rejectAll").show(ui).clicked() {
                        actions.push(Action::Run("zoom.reject", json!({"all": true})));
                    }
                });
            }
            let mut entries = vec![Entry::new(None, tl!("Pointer, or centre")).key("pointer")];
            let names = [
                (0u8, 0u8, tl!("Top left")),
                (1, 0, tl!("Top")),
                (2, 0, tl!("Top right")),
                (0, 1, tl!("Left")),
                (1, 1, tl!("Centre")),
                (2, 1, tl!("Right")),
                (0, 2, tl!("Bottom left")),
                (1, 2, tl!("Bottom")),
                (2, 2, tl!("Bottom right")),
            ];
            entries.extend(names.map(|(x, y, l)| Entry::new(Some((x, y)), l).key(format!("{x}{y}"))));
            Field::new(tl!("Zoom on")).show(ui, |ui, _| {
                if let Some(f) = Select::new(tl!("Zoom on"), Bind::given(focus), &entries).automation_key("zoom.focus").show(ui).value() {
                    actions.push(Action::Focus(*f));
                }
            });
            let add = Button::new(tl!("Add Zoom at Playhead")).icon(IconId::new("plus")).enabled(has_sequence).sizing(Sizing::FillWidth);
            if add.automation_key("zoom.add").show(ui).clicked() {
                actions.push(Action::Run("zoom.add", focus_params(app, focus)));
            }
        });
    });
}

/// `zoom.add`'s point for a place chosen in the menu: thirds of the picture of the clip it zooms.
fn focus_params(app: &FilmcraftApp, focus: Option<(u8, u8)>) -> Value {
    let size = filmcraft_engine::auto_zoom::target_size(&app.session);
    match (focus, size) {
        (Some((x, y)), Some((w, h))) => json!({"x": w * (0.5 * f64::from(x)), "y": h * (0.5 * f64::from(y))}),
        _ => json!({}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_sizes_read_naturally() {
        assert_eq!((clock(0.0), clock(65.9), clock(3725.0), clock(-1.0)), ("00:00".into(), "01:05".into(), "1:02:05".into(), "00:00".into()));
        assert_eq!((size_text(90_400_000), size_text(12_340_000_000)), ("90 MB".into(), "12.3 GB".into()));
    }
}
