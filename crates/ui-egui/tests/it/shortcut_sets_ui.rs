//! The two main shortcut sets, "Premiere Pro Compatible" and "Sutra Motion", pressed in the headless app: what each key
//! does to the timeline, which panel's meaning a shared key has, and that no key acts behind a dialog or while typing.
//! `prd_rows` is the product specification's shortcut list (sections 36 to 40), row by row.

use crate::support::{Drive, build, builder, demo_session, driver, start};
use filmcraft_engine::Session;
use filmcraft_engine::shortcuts::{CLASSIC_PRESET, PREMIERE_PRESET, SUTRA_PRESET};
use filmcraft_project::ClipId;
use filmcraft_time::Tick;
use filmcraft_ui_egui::FilmcraftApp;
use filmcraft_ui_egui::dock::{LayoutExt as _, PanelKind};
use filmcraft_ui_egui::state::Tool;
use serde_json::{Value, json};
use std::sync::mpsc::channel;

driver!(Driver);

const BOTH: [&str; 2] = [PREMIERE_PRESET, SUTRA_PRESET];

impl Driver {
    fn on(session: Session, preset: &str) -> Self {
        let (tx, rx) = channel();
        let app = FilmcraftApp::new(session, &egui::Context::default()).with_control(rx);
        let harness = build(builder(), app);
        let mut d = start(Driver { harness, tx });
        d.exec("shortcuts.loadPreset", json!({"name": preset}));
        d
    }

    /// A 25 fps sequence with `n` one-second mattes in a row on V1 (V2, A1 and A2 empty, every track targeted), the
    /// Timeline focused and nothing selected; and the clips' ids.
    fn mattes(preset: &str, n: usize) -> (Self, Vec<ClipId>) {
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"fps": 25, "width": 640, "height": 360, "video": 2, "audio": 2})).unwrap();
        let item = s.execute("file.newColorMatte", json!({"seconds": 1, "color": "#408080"})).unwrap()["item"].clone();
        for second in 0..n {
            s.execute("timeline.place", json!({"item": item, "track": "V1", "seconds": second})).unwrap();
        }
        s.execute("edit.deselectAll", json!({})).unwrap();
        let ids = s.active_sequence().unwrap().video_tracks[0].items.iter().map(|i| i.id).collect();
        let mut d = Self::on(s, preset);
        d.focus("Timeline");
        (d, ids)
    }

    fn key(&mut self, key: &str) {
        self.ok("ui.key", json!({"key": key}));
        self.frames(3);
    }

    fn keys(&mut self, keys: &[&str]) {
        for key in keys {
            self.key(key);
        }
    }

    fn focus(&mut self, panel: &str) {
        self.ok("ui.set", json!({"focused": panel}));
        self.frames(2);
    }

    fn app(&self) -> &FilmcraftApp {
        self.harness.state()
    }

    fn app_mut(&mut self) -> &mut FilmcraftApp {
        self.harness.state_mut()
    }

    /// (start frame, frames) of the clips on V1.
    fn v1(&self) -> Vec<(i64, i64)> {
        self.track(0)
    }

    fn track(&self, video: usize) -> Vec<(i64, i64)> {
        let s = &self.app().session;
        let rate = s.sequence_rate();
        s.active_sequence().unwrap().video_tracks[video].items.iter().map(|i| (rate.frame_at(i.start), rate.frame_at(i.duration))).collect()
    }

    fn frame(&self) -> i64 {
        self.app().session.sequence_rate().frame_at(self.app().session.playhead())
    }

    fn go(&mut self, frame: i64) {
        self.exec("playhead.set", json!({"frame": frame}));
        self.frames(1);
    }

    fn select(&mut self, clips: &[ClipId]) {
        self.exec("timeline.select", json!({"clips": clips.iter().map(|c| c.0).collect::<Vec<_>>()}));
        self.frames(1);
    }

    /// The In and Out marks as frames.
    fn marks(&self) -> (Option<i64>, Option<i64>) {
        let s = &self.app().session;
        let (seq, rate) = (s.active_sequence().unwrap(), s.sequence_rate());
        (seq.mark_in.map(|t| rate.frame_at(t)), seq.mark_out.map(|t| rate.frame_at(t)))
    }

    fn markers(&self) -> Vec<i64> {
        let s = &self.app().session;
        let rate = s.sequence_rate();
        s.active_sequence().unwrap().markers.iter().map(|m| rate.frame_at(m.start)).collect()
    }

    fn sequence(&self) -> filmcraft_project::Sequence {
        self.app().session.active_sequence().unwrap().clone()
    }

    fn undo_and_check(&mut self, before: &filmcraft_project::Sequence, what: &str) {
        self.key("Cmd+Z");
        assert_eq!(self.sequence(), *before, "one undo takes {what} back");
    }

    fn resolve(&mut self, keys: &str, panel: &str) -> Option<String> {
        let panel = if panel.is_empty() { Value::Null } else { json!(panel) };
        self.exec("shortcuts.resolve", json!({"keys": keys, "panel": panel, "platform": "mac"}))["command"].as_str().map(str::to_string)
    }

    fn position(&self, clip: ClipId) -> filmcraft_geom::Vec2 {
        let s = &self.app().session;
        let (_, it) = s.active_sequence().unwrap().find_item(clip).unwrap();
        match &it.effect("motion").unwrap().param("position").unwrap().value {
            filmcraft_project::ParamValue::Vec2(p) => *p,
            other => panic!("position is {other:?}"),
        }
    }
}

/// How a PRD row is met.
enum Row {
    /// Each key, with the panel in focus ("" is any), runs the command.
    Keys(&'static [(&'static str, &'static str, &'static str)]),
    /// The interface does it without a command of the shortcut list; the test named here presses it.
    BuiltIn(&'static str),
    /// Waits for a command that does not exist yet (`shortcut_presets::SUTRA_WAITING`).
    Waiting,
}
use Row::{BuiltIn, Keys, Waiting};

/// The PRD's shortcut rows in its order: section, action, how it is met.
fn prd_rows() -> Vec<(u32, &'static str, Row)> {
    vec![
        (36, "New project", Keys(&[("Cmd+N", "", "file.newProject")])),
        (36, "Open project", Keys(&[("Cmd+O", "", "file.open")])),
        (36, "Open recent palette", Keys(&[("Cmd+Shift+O", "", "app.openRecent")])),
        (36, "Save", Keys(&[("Cmd+S", "", "file.save")])),
        (36, "Save as / copy", Keys(&[("Cmd+Shift+S", "", "file.saveAs")])),
        (36, "Close current project/window", Keys(&[("Cmd+W", "", "file.closeProject"), ("Cmd+W", "Timeline", "file.closeProject")])),
        (36, "Quit app", Keys(&[("Cmd+Q", "", "app.quit")])),
        (36, "Preferences", Keys(&[("Cmd+,", "", "app.settings.general")])),
        (36, "Import media", Keys(&[("Cmd+I", "", "file.import")])),
        (36, "Export dialog", Keys(&[("Cmd+E", "", "mode.export")])),
        (36, "Undo", Keys(&[("Cmd+Z", "", "edit.undo")])),
        (36, "Redo", Keys(&[("Cmd+Shift+Z", "", "edit.redo")])),
        (36, "Cut / copy / paste", Keys(&[("Cmd+X", "", "edit.cut"), ("Cmd+C", "", "edit.copy"), ("Cmd+V", "", "edit.paste")])),
        (36, "Duplicate selected item", Keys(&[("Cmd+D", "Timeline", "timeline.duplicate"), ("Cmd+D", "Project", "edit.duplicate")])),
        (36, "Select all", Keys(&[("Cmd+A", "", "edit.selectAll")])),
        (36, "Find within current panel", Keys(&[("Cmd+F", "", "panel.selectFindBox")])),
        (36, "Command palette", Keys(&[("Cmd+Shift+P", "", "app.commandPalette")])),
        (36, "Keyboard shortcuts settings", Keys(&[("Cmd+Alt+K", "", "app.keyboardShortcuts")])),
        (36, "Help / shortcut reference", Keys(&[("F1", "", "help.filmcraftHelp")])),
        (36, "Cancel dialog/deselect", Keys(&[("Escape", "", "edit.deselectAll")])),
        (36, "Rename selected item", Keys(&[("Enter", "Project", "projectPanel.rename")])),
        (37, "Play / pause", Keys(&[("Space", "", "playback.toggle")])),
        (37, "Reverse / stop / forward", Keys(&[("J", "", "playback.reverse"), ("K", "", "playback.stop"), ("L", "", "playback.forward")])),
        (37, "Jump to first / last frame", Keys(&[("Home", "Timeline", "playhead.start"), ("End", "Timeline", "playhead.end")])),
        (37, "Step one frame", Keys(&[("Left", "Timeline", "playhead.stepBack"), ("Right", "Timeline", "playhead.stepForward")])),
        (
            37,
            "Step 10 frames",
            // the Timeline's own binding is the multi-camera one, which is off outside the multi-camera view
            Keys(&[("Shift+Left", "", "playhead.stepBack10"), ("Shift+Right", "", "playhead.stepForward10")]),
        ),
        (37, "Jump edit point", Keys(&[("Up", "Timeline", "playhead.prevEdit"), ("Down", "Timeline", "playhead.nextEdit")])),
        (37, "Set range in / out", Keys(&[("I", "Timeline", "markers.markIn"), ("O", "Timeline", "markers.markOut")])),
        (37, "Clear range", Keys(&[("Alt+X", "Timeline", "markers.clearInOut")])),
        (37, "Selection tool", Keys(&[("V", "Timeline", "tool.selection")])),
        (37, "Blade / razor tool", Keys(&[("B", "Timeline", "tool.razor")])),
        (37, "Split at playhead", Keys(&[("Cmd+Shift+K", "Timeline", "sequence.addEditAllTracks")])),
        (37, "Delete selected clip", Keys(&[("Delete", "Timeline", "edit.clear"), ("Backspace", "Timeline", "edit.clear")])),
        (37, "Ripple delete selection", Keys(&[("Shift+Delete", "Timeline", "edit.rippleDelete")])),
        (37, "Nudge selected clip", Keys(&[("Alt+Left", "Timeline", "timeline.nudgeLeft"), ("Alt+Right", "Timeline", "timeline.nudgeRight")])),
        (37, "Toggle snapping", Keys(&[("S", "Timeline", "sequence.snap")])),
        (37, "Add marker at playhead", Keys(&[("M", "Timeline", "markers.add")])),
        (37, "Previous / next marker", Keys(&[("Shift+M", "Timeline", "markers.goPrev"), ("Alt+M", "Timeline", "markers.goNext")])),
        (37, "Zoom timeline in / out", Keys(&[("=", "Timeline", "view.zoomIn"), ("Shift+=", "Timeline", "view.zoomIn"), ("-", "Timeline", "view.zoomOut")])),
        (37, "Fit timeline to project", Keys(&[("\\", "Timeline", "view.zoomToSequence")])),
        (37, "Toggle linked selection", Keys(&[("Cmd+Shift+L", "Timeline", "sequence.linkedSelection")])),
        (37, "Trim selected start/end to playhead", Keys(&[("Q", "Timeline", "trim.ripplePrevious"), ("W", "Timeline", "trim.rippleNext")])),
        (37, "Loop preview range", Keys(&[("Cmd+L", "Timeline", "playback.loop")])),
        (38, "Canvas selection / hand", Keys(&[("V", "Program", "tool.selection"), ("H", "Program", "tool.hand")])),
        (38, "Temporary pan", BuiltIn("space_and_drag_pans_the_canvas")),
        (38, "Fit viewport", Keys(&[("Shift+F", "Program", "view.programZoomFit"), ("Shift+F", "Source", "view.sourceZoomFit")])),
        (38, "Zoom in/out", BuiltIn("canvas_zoom_keys_zoom_the_monitor_in_focus")),
        (38, "Reset viewport zoom", BuiltIn("canvas_zoom_keys_zoom_the_monitor_in_focus")),
        (
            38,
            "Nudge selected canvas item",
            Keys(&[
                ("Left", "Program", "canvas.nudgeLeft"),
                ("Right", "Program", "canvas.nudgeRight"),
                ("Up", "Program", "canvas.nudgeUp"),
                ("Down", "Program", "canvas.nudgeDown"),
            ]),
        ),
        (
            38,
            "Large nudge",
            Keys(&[
                ("Shift+Left", "Program", "canvas.nudgeLeftMany"),
                ("Shift+Right", "Program", "canvas.nudgeRightMany"),
                ("Shift+Up", "Program", "canvas.nudgeUpMany"),
                ("Shift+Down", "Program", "canvas.nudgeDownMany"),
            ]),
        ),
        (38, "Group / ungroup", Keys(&[("Cmd+G", "", "clip.group"), ("Cmd+Shift+G", "", "clip.ungroup"), ("Cmd+Shift+G", "Program", "clip.ungroup")])),
        (38, "Toggle guides", Keys(&[("Cmd+;", "Program", "view.showGuides")])),
        (38, "3D translate / rotate / scale", Waiting),
        (38, "Reset selected transform", Keys(&[("Alt+R", "3D Device Studio", "device.resetCamera")])),
        (
            38,
            "Keyframe selected property",
            Keys(&[("Alt+K", "Effect Controls", "effects.keyframeSelected"), ("Alt+K", "3D Device Studio", "device.keyCamera")]),
        ),
        (38, "Previous / next keyframe", Keys(&[("[", "Effect Controls", "effects.prevKeyframe"), ("]", "Effect Controls", "effects.nextKeyframe")])),
        (38, "Toggle inspector", Keys(&[("Cmd+Shift+I", "", "window.toggleInspector")])),
        (38, "Toggle panels / focus mode", Keys(&[("Cmd+Shift+F", "", "window.focusMode")])),
        (38, "Capture dialog/start", Keys(&[("Cmd+Shift+R", "", "capture.toggle")])),
        (38, "Pause/resume active capture", Keys(&[("Cmd+Shift+P", "Recording", "capture.togglePause")])),
        (38, "Stop capture", Keys(&[("Cmd+Shift+R", "Recording", "capture.stop")])),
        (38, "Screenshot dialog", Waiting),
        (38, "Export queue", Keys(&[("Cmd+Shift+E", "", "mode.export")])),
        (39, "Insert source range at playhead", Keys(&[(",", "Timeline", "source.insert")])),
        (39, "Overwrite source range at playhead", Keys(&[(".", "Timeline", "source.overwrite")])),
        (39, "Match frame to source", Keys(&[("F", "Timeline", "sequence.matchFrame")])),
        (39, "Ripple edit tool", Keys(&[("R", "Timeline", "tool.ripple")])),
        (39, "Rolling edit tool", Keys(&[("N", "Timeline", "tool.rolling")])),
        (39, "Slip edit tool", Keys(&[("Y", "Timeline", "tool.slip")])),
        (39, "Slide edit tool", Keys(&[("U", "Timeline", "tool.slide")])),
        (39, "Track select forward/back", Keys(&[("A", "Timeline", "tool.trackSelectForward"), ("Shift+A", "Timeline", "tool.trackSelectBackward")])),
        (39, "Lift range", Keys(&[(";", "Timeline", "sequence.lift")])),
        (39, "Extract range", Keys(&[("'", "Timeline", "sequence.extract")])),
        // the PRD's Cmd+Alt+D is the Dock's on macOS
        (39, "Add default video transition", Keys(&[("Cmd+Alt+T", "Timeline", "sequence.applyVideoTransition")])),
        (39, "Link / unlink selected A/V", Keys(&[("Cmd+Shift+G", "Timeline", "clip.link")])),
        (39, "Mark clip range", Keys(&[("X", "Timeline", "markers.markClip")])),
        (39, "Clear source in / out", Keys(&[("Alt+X", "Source", "markers.clearInOut")])),
        (39, "Focus source viewer", Keys(&[("Shift+2", "", "window.panel.Source")])),
        (39, "Focus program viewer", Keys(&[("Shift+3", "", "window.panel.Program")])),
        (39, "Focus timeline", Keys(&[("Shift+4", "", "window.panel.Timeline")])),
        (39, "Focus media bin", Keys(&[("Shift+1", "", "window.panel.Project")])),
        (39, "Open trim monitor", Keys(&[("T", "Timeline", "trim.edit")])),
        (39, "Toggle full-screen preview", Keys(&[("Cmd+Alt+F", "", "view.fullScreenProgram")])),
        (40, "New sequence", Keys(&[("Cmd+Alt+N", "", "file.newSequence")])),
        (40, "Next / previous sequence tab", Keys(&[("Ctrl+Tab", "", "sequence.nextTab"), ("Ctrl+Shift+Tab", "", "sequence.prevTab")])),
        (40, "Close active sequence tab", Keys(&[("Cmd+Alt+W", "", "sequence.close"), ("Cmd+Alt+W", "Timeline", "sequence.close")])),
        (40, "Sequence settings", Keys(&[("Cmd+Alt+,", "", "sequence.settings")])),
        (40, "Toggle proxies", Keys(&[("Shift+P", "", "media.toggleProxies")])),
        (40, "Render preview range", Keys(&[("Enter", "Timeline", "sequence.renderEffectsInToOut")])),
        (40, "Add edit to targeted tracks", Keys(&[("Cmd+K", "Timeline", "sequence.addEdit")])),
        (
            40,
            "Mute selected track",
            Keys(&[("Shift+U", "Timeline", "timeline.toggleMuteTargetedAudio"), ("Shift+U", "Audio Track Mixer", "timeline.toggleMuteTargetedAudio")]),
        ),
        (
            40,
            "Solo selected track",
            Keys(&[("Shift+S", "Timeline", "timeline.toggleSoloTargetedAudio"), ("Shift+S", "Audio Track Mixer", "timeline.toggleSoloTargetedAudio")]),
        ),
        (40, "Toggle track lock", Keys(&[("Shift+L", "Timeline", "timeline.toggleLockTargeted")])),
        (40, "Select next/previous angle", Keys(&[("Shift+Right", "Timeline", "multicam.nextAngle"), ("Shift+Left", "Timeline", "multicam.prevAngle")])),
        (40, "Cut to multicam angle", Keys(&[("1", "", "multicam.selectCamera1"), ("5", "", "multicam.selectCamera5"), ("9", "", "multicam.selectCamera9")])),
        (40, "Focus effect browser", Keys(&[("Shift+5", "", "window.panel.Effects")])),
        (40, "Focus audio mixer", Keys(&[("Shift+6", "", "window.panel.AudioTrackMixer")])),
        (40, "Focus colour controls", Keys(&[("Shift+7", "", "window.panel.LumetriColor")])),
        (40, "Focus caption editor", Keys(&[("Shift+8", "", "window.panel.Text")])),
        (40, "Bypass selected effect", Keys(&[("Shift+B", "Effect Controls", "effects.toggleSelected")])),
        (40, "Add default audio transition", Keys(&[("Cmd+Shift+D", "Timeline", "sequence.applyAudioTransition")])),
        (40, "Copy selected effects", Keys(&[("Cmd+Alt+C", "", "effects.copy")])),
        (40, "Paste effect attributes", Keys(&[("Cmd+Alt+V", "Timeline", "effects.paste"), ("Cmd+Alt+V", "", "edit.pasteAttributes")])),
    ]
}

/// Every row of the PRD's shortcut sections runs its command in the Sutra Motion set, in the panel the PRD names, or is
/// one of the rows that wait for a command.
#[test]
fn every_prd_row_is_bound_or_waiting() {
    let mut d = Driver::on(demo_session(), SUTRA_PRESET);
    let rows = prd_rows();
    let mut wrong = Vec::new();
    let (mut bound, mut built_in, mut waiting) = (0, 0, 0);
    for (section, action, row) in &rows {
        match row {
            Keys(keys) => {
                bound += 1;
                for (key, panel, command) in *keys {
                    let runs = d.resolve(key, panel);
                    if runs.as_deref() != Some(*command) {
                        wrong.push(format!("{section} {action}: {key} in `{panel}` runs {runs:?}, not {command}"));
                    }
                }
            }
            BuiltIn(test) => {
                assert!(include_str!("shortcut_sets_ui.rs").contains(&format!("fn {test}(")), "the test `{test}` is gone");
                built_in += 1;
            }
            Waiting => waiting += 1,
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let of = |section: u32| rows.iter().filter(|r| r.0 == section).count();
    assert_eq!([36, 37, 38, 39, 40].map(of), [21, 22, 20, 20, 20], "the PRD's rows per section");
    assert_eq!((bound, built_in, waiting), (98, 3, 2));
}

/// Every entry of both sets names a command that exists and can have a key, and none of the sets, nor the Classic one, has two commands on
/// one key in one place with the interface's commands registered.
#[test]
fn both_sets_name_real_commands_and_have_no_clashes() {
    use craft::ui::runtime::commands::{CommandRef, CommandSet as _};
    use filmcraft_engine::shortcut_presets as presets;
    let ui: Vec<String> = filmcraft_ui_egui::menus::external_commands().into_iter().map(|c| c.id).collect();
    let mut d = Driver::on(demo_session(), SUTRA_PRESET);
    for (id, keys, panel) in presets::premiere_set().into_iter().chain(presets::sutra()) {
        let known = filmcraft_engine::find_command(id).is_some()
            || ui.iter().any(|u| u == id)
            || craft::browse::ui::bin::MediaBinCommand::from_ref(&CommandRef::new(id)).is_some();
        assert!(known, "`{id}` ({keys} {panel}) is not a command");
        let bound = d.app().session.shortcuts.keymap().bindable(&CommandRef::new(id)).is_some();
        assert!(bound, "`{id}` ({keys} {panel}) can have no key");
    }
    for preset in [PREMIERE_PRESET, SUTRA_PRESET, CLASSIC_PRESET] {
        d.exec("shortcuts.loadPreset", json!({"name": preset}));
        let clashes = d.exec("shortcuts.conflicts", json!({"platform": "mac"}))["conflicts"].clone();
        assert_eq!(clashes, json!([]), "{preset}");
    }
}

/// A new session has the Premiere-compatible keys.
#[test]
fn a_new_app_starts_with_the_premiere_set() {
    let (tx, rx) = channel();
    let harness = build(builder(), FilmcraftApp::new(demo_session(), &egui::Context::default()).with_control(rx));
    let mut d = start(Driver { harness, tx });
    assert_eq!(d.exec("shortcuts.presets", json!({}))["active"], PREMIERE_PRESET);
    assert_eq!(d.resolve("Alt+I", "Timeline").as_deref(), Some("markers.clearIn"));
    assert_eq!(d.resolve("C", "Timeline").as_deref(), Some("tool.razor"));
}

// ------------------------------------------------------------------ editing, in both sets

#[test]
fn space_and_jkl_drive_playback() {
    for preset in BOTH {
        let (mut d, _) = Driver::mattes(preset, 20);
        let playing = |d: &Driver| d.app().playback.playing;
        d.key("Space");
        assert!(playing(&d), "{preset}");
        d.key("Space");
        assert!(!playing(&d), "{preset}");
        d.key("L");
        assert!(playing(&d) && d.app().playback.speed == 1.0, "{preset}");
        d.key("L");
        assert_eq!(d.app().playback.speed, 2.0, "{preset}: L again doubles the speed");
        d.key("K");
        assert!(!playing(&d), "{preset}");
        d.go(100);
        d.key("J");
        assert!(playing(&d) && d.app().playback.speed == -1.0, "{preset}");
        d.key("K");
        assert!(!playing(&d) && d.frame() <= 100, "{preset}");
    }
}

#[test]
fn arrows_home_and_end_move_the_playhead() {
    for (preset, many) in [(PREMIERE_PRESET, 5), (SUTRA_PRESET, 10)] {
        let (mut d, _) = Driver::mattes(preset, 3);
        d.go(30);
        d.key("Right");
        assert_eq!(d.frame(), 31, "{preset}");
        d.key("Left");
        assert_eq!(d.frame(), 30, "{preset}");
        d.key("Shift+Right");
        assert_eq!(d.frame(), 30 + many, "{preset}");
        d.key("Shift+Left");
        assert_eq!(d.frame(), 30, "{preset}");
        d.key("Down");
        assert_eq!(d.frame(), 50, "{preset}: the next edit");
        d.key("Up");
        assert_eq!(d.frame(), 25, "{preset}: the previous edit");
        d.key("Home");
        assert_eq!(d.frame(), 0, "{preset}");
        d.key("End");
        assert!(d.frame() >= 74, "{preset}: {}", d.frame());
    }
}

#[test]
fn in_and_out_mark_the_range_and_clear() {
    for preset in BOTH {
        let (mut d, _) = Driver::mattes(preset, 3);
        d.go(10);
        d.key("I");
        d.go(40);
        d.key("O");
        assert_eq!(d.marks(), (Some(10), Some(40)), "{preset}");
        d.key("Alt+X");
        assert_eq!(d.marks(), (None, None), "{preset}");
        d.go(30);
        d.key("X");
        assert_eq!(d.marks().0, Some(25), "{preset}: X marks the clip under the playhead");
    }
}

/// Lift leaves a gap, Extract closes it: the same marked range over three clips.
#[test]
fn lift_leaves_a_gap_and_extract_closes_it() {
    for preset in BOTH {
        let (mut d, _) = Driver::mattes(preset, 3);
        let mark = |d: &mut Driver| {
            d.go(25);
            d.key("I");
            d.go(49);
            d.key("O");
        };
        mark(&mut d);
        let before = d.sequence();
        d.key(";");
        assert_eq!(d.v1(), [(0, 25), (50, 25)], "{preset}: lift");
        d.undo_and_check(&before, "Lift");
        d.key("'");
        assert_eq!(d.v1(), [(0, 25), (25, 25)], "{preset}: extract");
        d.undo_and_check(&before, "Extract");
        d.key("Cmd+Shift+Z");
        assert_eq!(d.v1(), [(0, 25), (25, 25)], "{preset}: redo extracts again");
    }
}

/// Comma inserts the source clip's marked range and moves the rest; period overwrites and moves nothing.
#[test]
fn insert_moves_later_clips_and_overwrite_does_not() {
    for preset in BOTH {
        let (mut d, _) = Driver::mattes(preset, 2);
        let red = d.exec("file.newColorMatte", json!({"seconds": 4, "color": "#c03030"}))["item"].as_u64().unwrap();
        d.exec("source.open", json!({"item": red}));
        d.exec("source.setPlayhead", json!({"frame": 5}));
        d.focus("Source");
        d.key("I");
        d.exec("source.setPlayhead", json!({"frame": 14}));
        d.key("O");
        d.focus("Timeline");
        d.go(25);
        let before = d.sequence();
        let reds = |d: &Driver| {
            let (s, rate) = (d.sequence(), d.app().session.sequence_rate());
            s.video_tracks[0].items.iter().filter(|i| i.item.0 == red).map(|i| (rate.frame_at(i.start), rate.frame_at(i.duration))).collect::<Vec<_>>()
        };
        d.key(",");
        assert_eq!(reds(&d), [(25, 10)], "{preset}: the ten marked frames");
        assert_eq!(d.v1(), [(0, 25), (25, 10), (35, 25)], "{preset}: insert");
        d.undo_and_check(&before, "Insert");
        d.go(25);
        d.key(".");
        assert_eq!(reds(&d), [(25, 10)], "{preset}");
        assert_eq!(d.v1(), [(0, 25), (25, 10), (35, 15)], "{preset}: overwrite");
        d.undo_and_check(&before, "Overwrite");
    }
}

/// Add Edit cuts the targeted tracks, Add Edit to All Tracks every one.
#[test]
fn add_edit_cuts_targeted_or_all_tracks() {
    for preset in BOTH {
        let (mut d, clips) = Driver::mattes(preset, 1);
        let item = d.sequence().find_item(clips[0]).unwrap().1.item.0;
        d.exec("timeline.place", json!({"item": item, "track": "V2", "seconds": 0}));
        d.exec("edit.deselectAll", json!({}));
        d.exec("timeline.setTargeting", json!({"track": "V2", "targeted": false}));
        d.go(10);
        let before = d.sequence();
        d.key("Cmd+K");
        assert_eq!((d.track(0), d.track(1)), (vec![(0, 10), (10, 15)], vec![(0, 25)]), "{preset}");
        d.undo_and_check(&before, "Add Edit");
        d.key("Cmd+Shift+K");
        assert_eq!((d.track(0), d.track(1)), (vec![(0, 10), (10, 15)], vec![(0, 10), (10, 15)]), "{preset}");
        d.undo_and_check(&before, "Add Edit to All Tracks");
    }
}

/// Q takes the clip's start up to the playhead away and W its end from the playhead on; later clips close up.
#[test]
fn q_and_w_ripple_trim_to_the_playhead() {
    for preset in BOTH {
        let (mut d, _) = Driver::mattes(preset, 3);
        d.go(35);
        let before = d.sequence();
        d.key("Q");
        assert_eq!(d.v1(), [(0, 25), (25, 15), (40, 25)], "{preset}: Q");
        d.undo_and_check(&before, "Q");
        d.go(35);
        d.key("W");
        assert_eq!(d.v1(), [(0, 25), (25, 10), (35, 25)], "{preset}: W");
        d.undo_and_check(&before, "W");
    }
}

/// Delete leaves a gap, Shift+Delete closes it; both of the Mac's delete keys work.
#[test]
fn delete_leaves_a_gap_and_ripple_delete_closes_it() {
    for preset in BOTH {
        let (mut d, clips) = Driver::mattes(preset, 3);
        let before = d.sequence();
        for (key, left) in [
            ("Delete", [(0, 25), (50, 25)]),
            ("Backspace", [(0, 25), (50, 25)]),
            ("Shift+Delete", [(0, 25), (25, 25)]),
            ("Shift+Backspace", [(0, 25), (25, 25)]),
        ] {
            d.select(&clips[1..2]);
            d.key(key);
            assert_eq!(d.v1(), left, "{preset} {key}");
            d.undo_and_check(&before, key);
        }
    }
}

/// A locked track keeps its clips whatever is pressed.
#[test]
fn locked_tracks_refuse_the_editing_keys() {
    for preset in BOTH {
        let (mut d, clips) = Driver::mattes(preset, 3);
        d.go(25);
        d.key("I");
        d.go(40);
        d.key("O");
        d.exec("timeline.setTrack", json!({"track": "V1", "locked": true}));
        let before = d.sequence().video_tracks[0].items.clone();
        for key in ["Delete", "Shift+Delete", "Cmd+K", "Q", "W", ";", "'", "Cmd+Right", "Cmd+X"] {
            d.select(&clips[1..2]);
            d.go(35);
            d.key(key);
            assert_eq!(d.sequence().video_tracks[0].items, before, "{preset} {key}");
        }
    }
}

#[test]
fn nudge_moves_the_selected_clip_by_frames() {
    for (preset, left, right) in [(PREMIERE_PRESET, "Cmd+Left", "Cmd+Right"), (SUTRA_PRESET, "Alt+Left", "Alt+Right")] {
        let (mut d, clips) = Driver::mattes(preset, 2);
        d.select(&clips[1..]);
        let before = d.sequence();
        d.keys(&[right, right]);
        assert_eq!(d.v1(), [(0, 25), (27, 25)], "{preset}");
        d.key(left);
        assert_eq!(d.v1(), [(0, 25), (26, 25)], "{preset}");
        d.keys(&["Cmd+Z", "Cmd+Z", "Cmd+Z"]);
        assert_eq!(d.sequence(), before, "{preset}");
        d.key("Cmd+Shift+Z");
        assert_eq!(d.v1(), [(0, 25), (26, 25)], "{preset}: redo");
    }
}

#[test]
fn tool_keys_choose_tools() {
    let tools = [
        (PREMIERE_PRESET, [("V", Tool::Selection), ("C", Tool::Razor), ("B", Tool::Ripple), ("R", Tool::RateStretch)]),
        (SUTRA_PRESET, [("V", Tool::Selection), ("B", Tool::Razor), ("R", Tool::Ripple), ("C", Tool::Razor)]),
    ];
    let shared = [
        ("N", Tool::Rolling),
        ("Y", Tool::Slip),
        ("U", Tool::Slide),
        ("A", Tool::TrackSelectForward),
        ("Shift+A", Tool::TrackSelectBackward),
        ("H", Tool::Hand),
        ("P", Tool::Pen),
        ("Z", Tool::Zoom),
    ];
    for (preset, own) in tools {
        let (mut d, _) = Driver::mattes(preset, 1);
        for (key, tool) in own.into_iter().chain(shared) {
            d.key(key);
            assert_eq!(d.app().ui.tool, tool, "{preset} {key}");
        }
        d.key("V");
    }
}

#[test]
fn marker_keys_add_and_visit_markers() {
    for (preset, next, prev) in [(PREMIERE_PRESET, "Shift+M", "Cmd+Shift+M"), (SUTRA_PRESET, "Alt+M", "Shift+M")] {
        let (mut d, _) = Driver::mattes(preset, 3);
        for at in [10, 30, 50] {
            d.go(at);
            d.key("M");
        }
        assert_eq!(d.markers(), [10, 30, 50], "{preset}");
        d.go(0);
        d.keys(&[next, next]);
        assert_eq!(d.frame(), 30, "{preset}");
        d.key(prev);
        assert_eq!(d.frame(), 10, "{preset}");
        d.key("Cmd+Z");
        assert_eq!(d.markers(), [10, 30], "{preset}");
    }
}

#[test]
fn zoom_keys_zoom_the_timeline_and_fit_it() {
    for preset in BOTH {
        let (mut d, _) = Driver::mattes(preset, 3);
        let scale = |d: &Driver| d.app().ui.timeline.time.points_per_second;
        d.key("\\");
        let fit = scale(&d);
        d.key("=");
        assert!(scale(&d) > fit, "{preset}");
        d.key("-");
        d.key("-");
        assert!(scale(&d) < fit, "{preset}");
        d.key("\\");
        assert!((scale(&d) - fit).abs() < 1e-6, "{preset}: {} is not {fit}", scale(&d));
    }
    // the key's upper character, which the PRD names
    let (mut d, _) = Driver::mattes(SUTRA_PRESET, 3);
    let before = d.app().ui.timeline.time.points_per_second;
    d.key("Shift+=");
    assert!(d.app().ui.timeline.time.points_per_second > before);
}

/// Cut, Copy, Paste, Select All, Snap and Linked Selection.
#[test]
fn clipboard_and_toggle_keys() {
    for preset in BOTH {
        let (mut d, clips) = Driver::mattes(preset, 2);
        d.select(&clips[..1]);
        d.key("Cmd+C");
        d.go(60);
        d.key("Cmd+V");
        assert_eq!(d.v1(), [(0, 25), (25, 25), (60, 25)], "{preset}");
        d.select(&clips[..1]);
        d.key("Cmd+X");
        assert_eq!(d.v1(), [(25, 25), (60, 25)], "{preset}");
        d.key("Cmd+A");
        assert_eq!(d.app().session.state.selection.len(), 2, "{preset}");
        let snapping = d.app().session.state.snapping;
        d.key("S");
        assert_ne!(d.app().session.state.snapping, snapping, "{preset}");
    }
    let mut d = Driver::mattes(SUTRA_PRESET, 1).0;
    let linked = d.app().session.state.linked_selection;
    d.key("Cmd+Shift+L");
    assert_ne!(d.app().session.state.linked_selection, linked);
}

// ------------------------------------------------------------------ commands added for the sets

#[test]
fn duplicate_keys_copy_clips_in_the_timeline_and_items_in_the_project() {
    for (preset, key) in [(PREMIERE_PRESET, "Cmd+Shift+/"), (PREMIERE_PRESET, "Ctrl+D"), (SUTRA_PRESET, "Cmd+D")] {
        let (mut d, clips) = Driver::mattes(preset, 2);
        d.select(&clips[..1]);
        let before = d.sequence();
        d.key(key);
        assert_eq!(d.v1(), [(0, 25), (25, 25), (50, 25)], "{preset} {key}");
        assert_ne!(d.app().session.state.selection, clips[..1], "{preset} {key}: the copy is selected");
        d.undo_and_check(&before, "Duplicate");
    }
    let mut d = Driver::on(demo_session(), SUTRA_PRESET);
    let item = crate::support::demo_footage(d.app()).1[0];
    d.focus("Project");
    d.exec("project.select", json!({"items": [item]}));
    let count = d.app().session.project.items.len();
    d.key("Cmd+D");
    assert_eq!(d.app().session.project.items.len(), count + 1, "the project item");
}

#[test]
fn track_keys_mute_solo_and_lock_the_targeted_tracks() {
    let (mut d, _) = Driver::mattes(SUTRA_PRESET, 1);
    d.exec("timeline.setTargeting", json!({"track": "A2", "targeted": false}));
    for panel in ["Timeline", "Audio Track Mixer"] {
        d.ok("ui.panel.show", json!({"panel": panel}));
        d.focus(panel);
        let before = d.sequence();
        d.key("Shift+U");
        let muted: Vec<bool> = d.sequence().audio_tracks.iter().map(|t| t.muted).collect();
        assert_eq!(muted, [true, false], "{panel}: only the targeted track");
        d.undo_and_check(&before, "Mute");
        d.key("Shift+S");
        let solo: Vec<bool> = d.sequence().audio_tracks.iter().map(|t| t.solo).collect();
        assert_eq!(solo, [true, false], "{panel}");
        d.undo_and_check(&before, "Solo");
    }
    d.focus("Timeline");
    d.key("Shift+L");
    assert!(d.sequence().video_tracks.iter().all(|t| t.locked) && !d.sequence().audio_tracks[1].locked);
    d.key("Shift+L");
    assert!(d.sequence().video_tracks.iter().all(|t| !t.locked));
}

#[test]
fn sequence_tab_keys_switch_open_and_close() {
    let (mut d, _) = Driver::mattes(SUTRA_PRESET, 1);
    let first = d.app().session.state.active_sequence;
    d.exec("file.newSequence", json!({"name": "Second"}));
    let second = d.app().session.state.active_sequence;
    d.focus("Timeline");
    d.key("Ctrl+Tab");
    assert_eq!(d.app().session.state.active_sequence, first);
    d.key("Ctrl+Shift+Tab");
    assert_eq!(d.app().session.state.active_sequence, second);
    d.key("Cmd+Alt+W");
    assert_eq!(d.app().session.state.open_sequences, [first.unwrap()], "the tab closed");
    assert!(d.app().session.project.sequence(second.unwrap()).is_some(), "the sequence is still in the project");
}

#[test]
fn effect_keys_bypass_copy_paste_and_key_the_selected_effect() {
    let (mut d, clips) = Driver::mattes(SUTRA_PRESET, 2);
    d.select(&clips[..1]);
    d.exec("effects.apply", json!({"clips": [clips[0].0], "effect": "gaussian_blur"}));
    d.exec("effects.select", json!({"clip": clips[0].0, "effect": "gaussian_blur"}));
    d.ok("ui.panel.show", json!({"panel": "Effect Controls"}));
    d.focus("Effect Controls");
    let blur = |d: &Driver, c: ClipId| d.sequence().find_item(c).unwrap().1.effect("gaussian_blur").cloned();
    d.key("Shift+B");
    assert!(!blur(&d, clips[0]).unwrap().enabled, "bypassed");
    d.key("Shift+B");
    assert!(blur(&d, clips[0]).unwrap().enabled);

    // copy the effect, paste it on the other clip; then the key is Paste Attributes again
    d.key("Cmd+Alt+C");
    d.focus("Timeline");
    d.select(&clips[1..]);
    let before = d.sequence();
    d.key("Cmd+Alt+V");
    assert!(blur(&d, clips[1]).is_some(), "pasted: {}", d.app().ui.status);
    d.undo_and_check(&before, "Paste Effects");

    // Option+K keys the animated properties, [ and ] visit the keys
    d.select(&clips[..1]);
    d.exec("effects.select", json!({"clip": clips[0].0, "effect": "gaussian_blur"}));
    d.go(5);
    let param = blur(&d, clips[0]).unwrap().params.keys().next().unwrap().clone();
    d.exec("effects.toggleAnimation", json!({"clip": clips[0].0, "effect": "gaussian_blur", "param": param}));
    d.go(15);
    d.focus("Effect Controls");
    d.key("Alt+K");
    assert_eq!(blur(&d, clips[0]).unwrap().params[&param].keyframes.len(), 2);
    d.key("[");
    assert_eq!(d.frame(), 5);
    d.key("]");
    assert_eq!(d.frame(), 15);
}

// ------------------------------------------------------------------ one key, two panels

/// In the Program monitor the arrows step frames until something on its canvas is selected; then they move it.
#[test]
fn arrows_nudge_a_selected_canvas_item_and_step_frames_otherwise() {
    let (mut d, clips) = Driver::mattes(SUTRA_PRESET, 3);
    d.go(30);
    // selected in the Timeline only: the picture has no handles, so the arrows are the playhead's
    d.select(&clips[1..2]);
    d.focus("Program");
    let at = d.position(clips[1]);
    d.key("Right");
    assert_eq!((d.frame(), d.position(clips[1])), (31, at));
    d.key("Shift+Right");
    assert_eq!((d.frame(), d.position(clips[1])), (41, at));

    d.exec("effects.select", json!({"clip": clips[1].0, "effect": "motion"}));
    d.frames(2);
    let before = d.sequence();
    d.key("Right");
    assert_eq!((d.frame(), d.position(clips[1])), (41, at + filmcraft_geom::Vec2::new(1.0, 0.0)));
    d.key("Shift+Up");
    assert_eq!(d.position(clips[1]), at + filmcraft_geom::Vec2::new(1.0, -5.0));
    d.keys(&["Cmd+Z", "Cmd+Z"]);
    assert_eq!(d.sequence(), before, "each nudge is one undo step");

    // with the Timeline focused the same keys are the playhead's again
    d.focus("Timeline");
    d.key("Right");
    assert_eq!((d.frame(), d.position(clips[1])), (42, at));
}

/// Option+arrows move a selected clip; with an edit point selected instead they trim it.
#[test]
fn option_arrows_nudge_clips_and_trim_edit_points() {
    let (mut d, clips) = Driver::mattes(SUTRA_PRESET, 2);
    d.exec("edit.deselectAll", json!({}));
    d.exec("trim.selectEditPoint", json!({"clip": clips[0].0, "edge": "out", "kind": "ripple"}));
    d.key("Alt+Left");
    assert_eq!(d.v1(), [(0, 24), (24, 25)], "the ripple trim took a frame off the first clip");
}

/// Shift+arrows switch cameras in the multi-camera view and step ten frames outside it, with the Timeline or the Program
/// monitor in focus.
#[test]
fn shift_arrows_switch_cameras_only_in_the_multi_camera_view() {
    let (mut d, clips) = Driver::mattes(SUTRA_PRESET, 1);
    let source = d.app().session.state.active_sequence.unwrap();
    let item = d.sequence().find_item(clips[0]).unwrap().1.item.0;
    d.exec("timeline.place", json!({"item": item, "track": "V2", "seconds": 0}));
    d.exec("file.newSequence", json!({"name": "Cut", "fps": 25}));
    d.exec("timeline.place", json!({"item": source.0, "track": "V1", "seconds": 0}));
    let clip = d.sequence().video_tracks[0].items[0].id;
    d.select(&[clip]);
    d.exec("clip.multicamEnable", json!({"enabled": true}));
    let angle = |d: &Driver| d.sequence().find_item(clip).unwrap().1.multicam.unwrap().angle;
    let start = angle(&d);
    for panel in ["Timeline", "Program"] {
        d.ok("ui.menu.invoke", json!({"id": "multicam.toggleView", "params": {"enabled": false}}));
        d.focus(panel);
        d.go(2);
        d.key("Shift+Right");
        assert_eq!((d.frame(), angle(&d)), (12, start), "{panel}, outside the view");
        d.ok("ui.menu.invoke", json!({"id": "multicam.toggleView", "params": {"enabled": true}}));
        d.focus(panel);
        d.key("Shift+Right");
        assert_eq!(d.frame(), 12, "{panel}: the playhead stays");
        assert_ne!(angle(&d), start, "{panel}: the camera switched");
        d.key("Shift+Left");
        assert_eq!(angle(&d), start, "{panel}");
    }
}

#[test]
fn the_link_key_links_in_the_timeline_and_ungroups_elsewhere() {
    let mut d = Driver::on(demo_session(), SUTRA_PRESET);
    let video = d.sequence().video_tracks[0].items[0].clone();
    assert!(video.link.is_some());
    d.focus("Timeline");
    d.select(&[video.id]);
    d.key("Cmd+Shift+G");
    assert!(d.sequence().find_item(video.id).unwrap().1.link.is_none(), "unlinked");
    d.key("Cmd+Z");
    d.select(&[video.id]);
    d.key("Cmd+G");
    assert!(d.sequence().find_item(video.id).unwrap().1.group.is_some(), "grouped");
    d.focus("Program");
    d.key("Cmd+Shift+G");
    let item = d.sequence().find_item(video.id).unwrap().1.clone();
    assert!(item.group.is_none() && item.link.is_some(), "ungrouped, still linked");
}

#[test]
fn panel_keys_bring_panels_forward() {
    let mut d = Driver::on(demo_session(), SUTRA_PRESET);
    for (key, panel) in [
        ("Shift+1", PanelKind::Project),
        ("Shift+2", PanelKind::Source),
        ("Shift+3", PanelKind::Program),
        ("Shift+4", PanelKind::Timeline),
        ("Shift+5", PanelKind::Effects),
        ("Shift+6", PanelKind::AudioTrackMixer),
        ("Shift+7", PanelKind::LumetriColor),
        ("Shift+8", PanelKind::Text),
        ("Shift+9", PanelKind::EffectControls),
    ] {
        d.key(key);
        assert_eq!(d.app().ui.focused, panel, "{key}");
        assert!(d.app().ui.dock.is_visible(panel), "{key}");
    }
}

/// Return renames in the bin and renders in the Timeline.
#[test]
fn return_renames_the_selected_item_in_the_bin() {
    let (mut d, clips) = Driver::mattes(SUTRA_PRESET, 1);
    let item = d.sequence().find_item(clips[0]).unwrap().1.item.0;
    d.exec("project.view.set", json!({"view": "list"}));
    d.frames(3);
    d.click(&format!("project.item.{item}"));
    d.key("Enter");
    d.key("Cmd+A");
    d.ok("ui.type", json!({"text": "Sky"}));
    d.key("Enter");
    let name = |d: &Driver| d.app().session.project.item(filmcraft_project::ItemId(item)).unwrap().name.clone();
    assert_eq!(name(&d), "Sky", "{}", d.app().ui.status);
}

// ------------------------------------------------------------------ canvas view

#[test]
fn canvas_zoom_keys_zoom_the_monitor_in_focus() {
    let (mut d, _) = Driver::mattes(SUTRA_PRESET, 1);
    d.focus("Program");
    // None is Fit, which follows the panel's size
    let zoom = |d: &Driver| d.app().ui.program.zoom;
    assert_eq!(zoom(&d), None, "the picture fits to begin with");
    d.key("Cmd+=");
    let closer = zoom(&d).expect("a zoom of its own");
    d.key("Cmd+=");
    assert!(zoom(&d).unwrap() > closer);
    d.key("Cmd+-");
    assert!((zoom(&d).unwrap() - closer).abs() < 1e-3);
    d.key("Cmd+0");
    assert_eq!(zoom(&d), None, "Cmd+0 is back to the start");
    d.key("Cmd+=");
    assert!(zoom(&d).is_some());
    d.key("Shift+F");
    assert_eq!(zoom(&d), None, "Shift+F fits the picture");
}

/// Space held over the canvas turns a drag into a pan, and the drag is no press of Play.
#[test]
fn space_and_drag_pans_the_canvas() {
    let (mut d, _) = Driver::mattes(SUTRA_PRESET, 4);
    d.focus("Program");
    d.keys(&["Cmd+=", "Cmd+=", "Cmd+=", "Cmd+="]);
    // how far the picture's middle is from the panel's; its element is only the part in view
    let (before, frame) = (d.app().ui.program.pan, d.frame());
    let space = |pressed| egui::Event::Key { key: egui::Key::Space, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
    let panel = d.element_rect("panel.Program").unwrap();
    // inside the picture and the panel
    let at = egui::pos2((panel[0] + panel[2] / 2.0) as f32, (panel[1] + panel[3] * 0.3) as f32);
    d.harness.input_mut().events.push(egui::Event::PointerMoved(at));
    d.frames(1);
    d.harness.input_mut().events.push(space(true));
    d.frames(1);
    crate::support::pointer_drag_by(&mut d, at, 40.0, 20.0, 4, 2);
    d.harness.input_mut().events.push(space(false));
    d.frames(3);
    let after = d.app().ui.program.pan;
    assert!((after[0] - before[0] - 40.0).abs() < 2.0 && (after[1] - before[1] - 20.0).abs() < 2.0, "the picture moved with the pointer: {before:?} {after:?}");
    assert!(!d.app().playback.playing, "and nothing plays");
    assert_eq!(d.frame(), frame, "nor did the playhead move");
    // Space alone is still Play
    d.key("Space");
    assert!(d.app().playback.playing);
}

/// The framework's own plain keys leave the sets' alone: F is Match Frame, not a screen mode, and Shift with = and - are
/// what the set says, not a zoom or a blend mode.
#[test]
fn the_frameworks_own_keys_do_not_take_the_sets_keys() {
    for preset in BOTH {
        let (mut d, clips) = Driver::mattes(preset, 3);
        let item = d.sequence().find_item(clips[0]).unwrap().1.item;
        d.go(30);
        assert_eq!(d.app().session.state.source_item, None);
        d.key("F");
        assert_eq!(d.app().session.state.source_item, Some(item), "{preset}: the clip under the playhead is in the Source monitor");
        assert!(d.element_rect("panel.Timeline").is_some() && !d.app().ui.fullscreen_program, "{preset}: the window stays as it was");
    }
    let (mut d, _) = Driver::mattes(PREMIERE_PRESET, 3);
    let view = |d: &Driver| (d.app().ui.timeline.video_track_h, d.app().ui.timeline.time.points_per_second);
    let (height, zoom) = view(&d);
    d.key("Shift+=");
    assert!(view(&d).0 > height, "Expand All Tracks");
    d.key("Shift+=");
    d.key("Shift+-");
    assert!(view(&d).0 < height, "Minimize All Tracks");
    assert_eq!(view(&d).1, zoom);
}

// ------------------------------------------------------------------ who gets the key (KEY-04)

/// While a text field has the keyboard, no letter, with or without Shift or Option, is a shortcut, and Cmd+X, C, V, A
/// and Z are the field's.
#[test]
fn keys_type_in_a_text_field_and_edit_nothing() {
    for preset in BOTH {
        let (mut d, clips) = Driver::mattes(preset, 3);
        d.select(&clips[1..2]);
        d.go(35);
        d.click("project.search");
        d.frames(2);
        let (before, tool, frame) = (d.sequence(), d.app().ui.tool, d.frame());
        let selected = d.app().session.state.selection.clone();
        for key in ["V", "C", "B", "Q", "W", "R", "M", "S", "I", "O", "X", "K", "L", "J", "D", ";", "'", ",", ".", "=", "-", "[", "]", "1", "Space"] {
            d.key(key);
        }
        for key in ["Shift+M", "Shift+A", "Shift+1", "Shift+3", "Shift+D", "Shift+B", "Alt+X", "Alt+M", "Alt+K", "Alt+I", "Alt+O", "Alt+Q", "Alt+W", "Alt+Left"]
        {
            d.key(key);
        }
        d.keys(&["Backspace", "Delete", "Left", "Right", "Home", "End"]);
        d.ok("ui.type", json!({"text": "vcq"}));
        d.frames(2);
        for key in ["Cmd+A", "Cmd+C", "Cmd+X", "Cmd+V", "Cmd+Z", "Cmd+Shift+Z"] {
            d.key(key);
        }
        assert_eq!(d.sequence(), before, "{preset}: the timeline");
        assert_eq!((d.app().ui.tool, d.frame()), (tool, frame), "{preset}: tool and playhead");
        assert_eq!(d.app().session.state.selection, selected, "{preset}: the clip selection");
        assert!(!d.app().playback.playing, "{preset}");
        assert_eq!(d.app().ui.focused, PanelKind::Project, "{preset}: Shift+3 typed a character");
    }
}

/// Text an input method is still composing reaches the field, and the keys that steer it are no shortcuts.
#[test]
fn an_input_method_keeps_its_keys() {
    let (mut d, clips) = Driver::mattes(SUTRA_PRESET, 2);
    crate::support::allow_host_error_text(&d.harness.ctx);
    d.select(&clips[..1]);
    d.click("project.search");
    d.frames(2);
    let before = d.sequence();
    d.harness.input_mut().events.push(egui::Event::Ime(egui::ImeEvent::Preedit { text: "か".into(), active_range_chars: None }));
    d.frames(1);
    d.keys(&["Space", "Down", "Enter", "K", "Backspace"]);
    d.harness.input_mut().events.push(egui::Event::Ime(egui::ImeEvent::Commit("課".into())));
    d.frames(2);
    assert_eq!(d.sequence(), before);
    assert!(!d.app().playback.playing);
}

/// A dialog in front takes the keys: nothing happens behind it, and Escape closes it without deselecting.
#[test]
fn a_dialog_in_front_keeps_the_keys() {
    for preset in BOTH {
        for (open, close) in [("file.newColorMatte", "colorMatte.cancel"), ("sequence.settings", "sequenceSettings.cancel"), ("app.commandPalette", "")] {
            let (mut d, clips) = Driver::mattes(preset, 3);
            d.select(&clips[1..2]);
            d.go(35);
            d.ok("ui.menu.invoke", json!({"id": open}));
            d.frames(4);
            let (before, tool, frame) = (d.sequence(), d.app().ui.tool, d.frame());
            for key in ["C", "B", "Q", "W", "Delete", "Backspace", "Shift+Delete", "Cmd+K", ";", "'", "M", "Right", "Alt+Right", "Cmd+Right", "Space"] {
                d.key(key);
            }
            assert_eq!(d.sequence(), before, "{preset}, {open}: the timeline behind the dialog");
            assert_eq!((d.app().ui.tool, d.frame(), d.app().playback.playing), (tool, frame, false), "{preset}, {open}");
            if close.is_empty() {
                // the palette's first Escape clears its search (the keys above came without their text)
                d.ok("ui.type", json!({"text": "cut"}));
                d.frames(2);
                d.key("Escape");
            }
            d.key("Escape");
            if !close.is_empty() {
                assert!(d.find_element(close).is_none(), "{preset}, {open}: Escape closed it");
            }
            assert_eq!(d.app().session.state.selection, clips[1..2], "{preset}, {open}: and deselected nothing");
            d.focus("Timeline");
            d.key("Right");
            assert_eq!(d.frame(), frame + 1, "{preset}, {open}: closed, so the keys are the Timeline's again");
        }
    }
}

/// Who gets a key while a recording runs: a dialog, then a text field, then the recording controls, then the focused
/// panel, then the application. The platform crate's made-up screen is recorded: nothing real is, and no permission asked.
#[cfg(target_os = "macos")]
#[test]
fn recording_controls_come_after_dialogs_and_text_and_before_panels() {
    fn phase(d: &mut Driver) -> String {
        d.exec("capture.status", json!({}))["status"]["phase"].as_str().unwrap_or_default().to_string()
    }
    fn until(d: &mut Driver, wanted: &str) {
        let t0 = std::time::Instant::now();
        while phase(d) != wanted {
            assert!(t0.elapsed().as_secs() < 30, "waiting for {wanted}: {}, {}", phase(d), d.app().ui.status);
            std::thread::sleep(std::time::Duration::from_millis(30));
            d.frames(1);
        }
        d.frames(2);
    }
    for (preset, record, pause) in [(SUTRA_PRESET, "Cmd+Shift+R", "Cmd+Shift+P"), (PREMIERE_PRESET, "Ctrl+Shift+R", "Ctrl+Shift+P")] {
        let dir = tempfile::tempdir().unwrap();
        let (mut d, clips) = Driver::mattes(preset, 3);
        d.app_mut().session.capture.recorder = Some(filmcraft_platform::screen_capture::synthetic_recorder(Default::default()));
        d.exec("file.saveAs", json!({"path": dir.path().join("p.fcproj").to_str()}));
        d.exec("capture.settings", json!({"countdownSeconds": 0, "resolution": "720p", "systemAudio": false, "microphone": false, "addToTimeline": false}));
        // the pause key on one of the Timeline's own keys too, to see which of the two comes first
        d.exec("shortcuts.set", json!({"command": "capture.togglePause", "keys": "Cmd+Right", "panel": "Recording", "add": true}));
        // with no source chosen the key shows the panel that asks for one
        d.focus("Timeline");
        d.key(record);
        assert!(d.app().ui.dock.is_visible(PanelKind::ScreenRecording), "{preset}: {}", d.app().ui.status);
        d.exec("capture.refreshSources", json!({}));
        let t0 = std::time::Instant::now();
        while d.exec("capture.settings", json!({}))["target"].is_null() {
            assert!(t0.elapsed().as_secs() < 30, "{preset}: the panel offers a display");
            std::thread::sleep(std::time::Duration::from_millis(30));
            d.frames(1);
        }

        d.focus("Timeline");
        d.select(&clips[2..]);
        d.key("Cmd+Right");
        assert_eq!(d.v1()[2], (51, 25), "{preset}: no recording, so the Timeline's nudge");
        d.key("Cmd+Z");
        let before = d.v1();

        d.key(record);
        until(&mut d, "recording");
        d.focus("Timeline");
        d.select(&clips[2..]);
        d.key(pause);
        until(&mut d, "paused");
        d.key("Cmd+Right");
        until(&mut d, "recording");
        assert_eq!(d.v1(), before, "{preset}: the controls' key, not the Timeline's nudge");

        // letters are text while typing, and a dialog keeps every key
        d.ok("ui.panel.show", json!({"panel": "Project"}));
        d.frames(2);
        d.click("project.search");
        d.frames(2);
        d.key("M");
        assert_eq!(d.markers(), Vec::<i64>::new(), "{preset}");
        d.ok("ui.menu.invoke", json!({"id": "file.newColorMatte"}));
        d.frames(4);
        d.key(pause);
        d.frames(5);
        assert_eq!(phase(&mut d), "recording", "{preset}: a dialog comes first");
        d.key("Escape");

        d.focus("Timeline");
        d.key(record);
        let t0 = std::time::Instant::now();
        while d.app().session.capture.last.is_none() {
            assert!(t0.elapsed().as_secs() < 30, "{preset}: the key stops the recording: {}", d.app().ui.status);
            std::thread::sleep(std::time::Duration::from_millis(30));
            d.frames(1);
        }
        d.frames(2);
        d.exec("timeline.select", json!({"clips": [clips[2].0]}));
        d.focus("Timeline");
        assert!(d.sequence().find_item(clips[2]).is_some(), "{preset}: the recording left the clip in place: {:?}", d.v1());
        let start = |d: &Driver| d.app().session.sequence_rate().frame_at(d.sequence().find_item(clips[2]).unwrap().1.start);
        let at = start(&d);
        d.key("Cmd+Right");
        assert_eq!(start(&d), at + 1, "{preset}: stopped, the Timeline's key again");
    }
}

/// With nothing to cancel, Escape deselects in the Sutra Motion set.
#[test]
fn escape_deselects_when_nothing_is_open() {
    let (mut d, clips) = Driver::mattes(SUTRA_PRESET, 2);
    d.select(&clips[..1]);
    d.key("Escape");
    assert!(d.app().session.state.selection.is_empty());
}

// ------------------------------------------------------------------ palette and focus mode

/// `=`, `-` and Premiere's thumbnail keys size the bin's thumbnails with the Project panel in focus and leave the
/// Timeline's zoom alone; a key of the Project panel does nothing with another panel in focus.
#[test]
fn bin_keys_size_the_thumbnails_only_in_the_project_panel() {
    for preset in BOTH {
        let (mut d, clips) = Driver::mattes(preset, 1);
        let item = d.sequence().find_item(clips[0]).unwrap().1.item.0;
        d.exec("project.view.set", json!({"view": "icon"}));
        d.frames(3);
        d.click(&format!("project.item.{item}"));
        d.frames(2);
        let view = |d: &Driver| format!("{:?}", d.app().session.prefs.project_panel.view);
        let zoom = d.app().ui.timeline.time.points_per_second;
        for (larger, smaller) in [("=", "-"), ("Shift+]", "Shift+[")] {
            let before = view(&d);
            d.key(larger);
            let closer = view(&d);
            assert_ne!(closer, before, "{preset} {larger}: {}", d.app().ui.status);
            d.key(smaller);
            assert_ne!(view(&d), closer, "{preset} {smaller}");
        }
        assert_eq!(d.app().ui.timeline.time.points_per_second, zoom, "{preset}");

        // Shift+B is New Bin From Selection there, and nothing of the Project panel's in the Timeline
        d.focus("Timeline");
        let bins = d.app().session.project.root.children.len();
        d.key("Shift+B");
        assert_eq!(d.app().session.project.root.children.len(), bins, "{preset}");
    }
}

/// The palette finds a command by name, Return runs it, and it is gone.
#[test]
fn the_command_palette_runs_what_is_picked() {
    for preset in BOTH {
        let (mut d, _) = Driver::mattes(preset, 2);
        d.go(10);
        d.key("Cmd+Shift+P");
        d.ok("ui.type", json!({"text": "add edit to all"}));
        d.frames(3);
        assert_eq!(d.v1().len(), 2, "{preset}: typing edits nothing");
        d.key("Enter");
        d.frames(3);
        assert_eq!(d.v1(), [(0, 10), (10, 15), (25, 25)], "{preset}: {}", d.app().ui.status);
        d.key("C");
        assert_eq!(d.app().ui.tool, Tool::Razor, "{preset}: the keys are the Timeline's again");
    }
}

/// Open Recent lists the recent projects, and says so when there are none.
#[test]
fn open_recent_lists_projects_and_opens_the_one_picked() {
    let dir = std::env::temp_dir().join(format!("sutra-open-recent-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Harbour Film.fcproj");
    let mut s = demo_session();
    s.execute("file.saveAs", json!({"path": path.to_string_lossy()})).unwrap();
    s.execute("file.newProject", json!({"name": "Empty", "force": true})).unwrap();
    s.prefs.general.recent_projects = vec![path.to_string_lossy().into_owned()];
    let mut d = Driver::on(s, SUTRA_PRESET);
    d.exec("file.newSequence", json!({"name": "s"}));
    d.exec("file.save", json!({"path": dir.join("Other.fcproj").to_string_lossy()}));
    d.app_mut().session.prefs.general.recent_projects = vec![path.to_string_lossy().into_owned()];
    d.frames(2);
    d.key("Cmd+Shift+O");
    d.ok("ui.type", json!({"text": "harbour"}));
    d.frames(3);
    d.key("Enter");
    d.frames(4);
    assert_eq!(d.app().session.path.as_deref(), Some(&*path.to_string_lossy()), "{}", d.app().ui.status);
    let _ = std::fs::remove_dir_all(&dir);

    let (mut d, _) = Driver::mattes(SUTRA_PRESET, 1);
    let r = filmcraft_ui_egui::control::ControlRequest::new("ui.menu.invoke", json!({"id": "app.openRecent"}));
    d.tx.send(r.0).unwrap();
    d.frames(3);
    assert_eq!(r.1.try_recv().unwrap()["ok"], false, "no recent projects");
}

/// Focus Mode shows the focused panel alone; the key again or Escape brings the same workspace back.
#[test]
fn focus_mode_shows_one_panel_and_escape_leaves_it() {
    for (preset, key) in [(PREMIERE_PRESET, "Ctrl+Shift+F"), (SUTRA_PRESET, "Cmd+Shift+F")] {
        for leave in [key, "Escape"] {
            let (mut d, clips) = Driver::mattes(preset, 2);
            d.select(&clips[..1]);
            let layout = d.app().ui.dock.clone();
            d.key(key);
            assert_eq!(d.app().ui.keys.maximized, Some(PanelKind::Timeline), "{preset}");
            d.key(leave);
            assert_eq!(d.app().ui.keys.maximized, None, "{preset} {leave}");
            assert_eq!(d.app().ui.dock, layout, "{preset} {leave}");
            assert_eq!(d.app().session.state.selection, clips[..1], "{preset} {leave}: leaving is all it did");
        }
    }
    // the inspector key shows and closes the Properties panel
    let (mut d, _) = Driver::mattes(SUTRA_PRESET, 1);
    let shown = d.app().ui.dock.is_visible(PanelKind::Properties);
    d.key("Cmd+Shift+I");
    assert_eq!(d.app().ui.dock.is_visible(PanelKind::Properties), !shown);
    d.key("Cmd+Shift+I");
    assert_eq!(d.app().ui.dock.is_visible(PanelKind::Properties), shown);
}

/// The Source monitor's marks and steps are its own: the sequence and its playhead stay.
#[test]
fn source_keys_leave_the_sequence_alone() {
    let (mut d, _) = Driver::mattes(SUTRA_PRESET, 2);
    let item = d.exec("file.newColorMatte", json!({"seconds": 4, "color": "#c03030"}))["item"].as_u64().unwrap();
    d.exec("source.open", json!({"item": item}));
    d.exec("source.setPlayhead", json!({"frame": 20}));
    d.go(7);
    let before = d.sequence();
    d.focus("Source");
    let at = d.app().session.state.source_playhead;
    d.key("Shift+Right");
    let moved = d.app().session.state.source_playhead - at;
    d.key("Shift+Left");
    assert!(moved > Tick::ZERO && d.app().session.state.source_playhead == at, "ten frames there and back");
    let one = {
        d.key("Right");
        d.app().session.state.source_playhead - at
    };
    assert_eq!(moved, Tick(one.0 * 10));
    d.key("I");
    d.key("Alt+X");
    assert_eq!((d.sequence(), d.frame()), (before, 7));
}
