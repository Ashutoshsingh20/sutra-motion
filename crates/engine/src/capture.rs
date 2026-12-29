//! Screen recording (Window ▸ Screen Recording): record a display, a window or part of a display
//! with optional system sound and microphone, and import the recording into the project.
//!
//! The recorder itself is the host's ([`ScreenRecorder`]; the desktop app on macOS installs one
//! from `filmcraft-platform`). A session without one answers [`Capabilities::unavailable`]: the
//! CLI and headless agents deliberately have none, so nothing records without the app's window
//! and its recording indicator.
//!
//! | command | does |
//! |---|---|
//! | `capture.settings` | get / set the recording settings (kept in the preferences) |
//! | `capture.status` | what the recorder can do, permissions, sources, and the recording in progress |
//! | `capture.requestPermission` | ask the system for screen recording, microphone or camera access (may show its prompt) |
//! | `capture.refreshSources` | list the displays and windows again |
//! | `capture.preview` | show the chosen source and the sound levels without recording |
//! | `capture.start` / `pause` / `resume` / `stop` | record; `stop` finishes the file, which is then imported |
//! | `capture.toggle` / `togglePause` | start or stop, pause or resume: one shortcut each |
//! | `capture.recoverable` / `recover` / `dismissRecovery` | recordings the app did not get to finish |
//!
//! A recording is one QuickTime movie: the picture, then system sound and microphone each on their
//! own audio track. The movie is written in fragments, so a recording cut short by a crash opens up
//! to its last seconds. While it is being written a marker file (`<movie>.recording`) stands beside
//! it; a marker left behind is how [`recoverable`] finds such a recording.
//!
//! With the camera on, its picture is recorded at the same time into a movie of its own beside the first
//! ([`camera_path`]), so it can be moved, shaped or left out later. Both movies start and pause at the same moments.
//! On the timeline the camera goes on a track above the screen, small, in the chosen corner and shape. The camera can
//! also be recorded alone ([`Target::Camera`]).
//!
//! The optional pointer track ([`click_track`]) is off until the user switches it on. It never
//! holds keystrokes. `zoom.*` ([`crate::auto_zoom`]) turns it into editable zooms.

pub mod click_track;
pub mod geometry;

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, bool_p, f64_p, str_p, u64_p};
use crate::{EngineError, Event, Result, Session};
use geometry::{Area, Quality, Resolution, VideoCodec};

// ------------------------------------------------------------------------------------- recorder

/// The state of one system permission.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Permission {
    /// Not asked yet: asking shows the system's prompt.
    #[default]
    NotAsked,
    Granted,
    /// Refused or restricted: only System Settings can change it.
    Denied,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionKind {
    Screen,
    Microphone,
    Camera,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Permissions {
    pub screen: Permission,
    pub microphone: Permission,
    pub camera: Permission,
}

/// What this system and version can record. Each `Err` is the reason shown beside a disabled
/// control.
#[derive(Clone, Debug, PartialEq)]
pub struct Capabilities {
    pub screen: std::result::Result<(), String>,
    pub system_audio: std::result::Result<(), String>,
    pub microphone: std::result::Result<(), String>,
    pub pointer_track: std::result::Result<(), String>,
    pub camera: std::result::Result<(), String>,
}

impl Capabilities {
    /// Nothing can be recorded, for this reason.
    pub fn unavailable(why: &str) -> Self {
        let no = || Err(why.to_string());
        Self { screen: no(), system_audio: no(), microphone: no(), pointer_track: no(), camera: no() }
    }
    fn json(&self) -> Value {
        let one = |c: &std::result::Result<(), String>| match c {
            Ok(()) => json!({"available": true}),
            Err(why) => json!({"available": false, "reason": why}),
        };
        json!({
            "screen": one(&self.screen),
            "systemAudio": one(&self.system_audio),
            "microphone": one(&self.microphone),
            "pointerTrack": one(&self.pointer_track),
            "camera": one(&self.camera),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayInfo {
    pub id: u32,
    pub name: String,
    /// Global position and size in points.
    pub frame: Area,
    /// Pixels per point.
    pub scale: f64,
    /// Refreshes per second (0 = not known).
    pub refresh: f64,
    pub main: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    pub id: u32,
    pub title: String,
    pub app: String,
    pub frame: Area,
    pub scale: f64,
}

/// The displays and windows that can be recorded.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sources {
    pub loading: bool,
    /// Why there is no list (no permission, the system refused).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub displays: Vec<DisplayInfo>,
    pub windows: Vec<WindowInfo>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MicrophoneInfo {
    /// The system's stable id of the device.
    pub id: String,
    pub name: String,
}

/// A camera and the size its picture is recorded at.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraInfo {
    /// The system's stable id of the device.
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
}

/// The camera `device` names ("" = the first one, which is the system's default).
pub fn camera<'a>(cameras: &'a [CameraInfo], device: &str) -> std::result::Result<&'a CameraInfo, String> {
    if device.is_empty() {
        return cameras.first().ok_or_else(|| "there is no camera".to_string());
    }
    cameras.iter().find(|c| c.id == device).ok_or_else(|| "the chosen camera is not connected".to_string())
}

/// The outline a camera picture gets on the timeline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CameraShape {
    #[default]
    Circle,
    Rounded,
    Rectangle,
}

impl CameraShape {
    pub const ALL: [CameraShape; 3] = [CameraShape::Circle, CameraShape::Rounded, CameraShape::Rectangle];
    pub fn id(self) -> &'static str {
        match self {
            CameraShape::Circle => "circle",
            CameraShape::Rounded => "rounded",
            CameraShape::Rectangle => "rectangle",
        }
    }
}

/// The corner of the picture a camera picture stands in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CameraCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    #[default]
    BottomRight,
}

impl CameraCorner {
    pub const ALL: [CameraCorner; 4] = [CameraCorner::TopLeft, CameraCorner::TopRight, CameraCorner::BottomLeft, CameraCorner::BottomRight];
    pub fn id(self) -> &'static str {
        match self {
            CameraCorner::TopLeft => "topLeft",
            CameraCorner::TopRight => "topRight",
            CameraCorner::BottomLeft => "bottomLeft",
            CameraCorner::BottomRight => "bottomRight",
        }
    }
}

/// The movie of the camera recorded together with `movie`.
pub fn camera_path(movie: &str) -> String {
    format!("{} camera.mov", movie.strip_suffix(".mov").unwrap_or(movie))
}

/// What to record.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Target {
    Display {
        id: u32,
    },
    Window {
        id: u32,
    },
    /// Part of a display, in that display's points (origin top left).
    Region {
        display: u32,
        area: Area,
    },
    /// The chosen camera alone.
    Camera,
}

/// One audio track of a recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AudioKind {
    System,
    Microphone,
}

/// Everything the recorder needs to know, resolved by [`plan`].
#[derive(Clone, Debug, PartialEq)]
pub struct CapturePlan {
    /// False: preview only, nothing is written.
    pub record: bool,
    pub target: Target,
    /// The recorded rectangle in global screen points when recording starts.
    pub screen: Area,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub codec: VideoCodec,
    pub bitrate: u64,
    pub show_pointer: bool,
    pub exclude_app: bool,
    pub system_audio: bool,
    pub system_gain_db: f64,
    /// The microphone's device id; `Some("")` is the system default.
    pub microphone: Option<String>,
    pub microphone_gain_db: f64,
    pub countdown_seconds: f64,
    pub pointer_track: bool,
    /// The movie file ("" for a preview).
    pub path: String,
    /// The camera recorded beside the target, or the camera itself for [`Target::Camera`].
    pub camera: Option<CameraInfo>,
}

impl CapturePlan {
    /// The plan of the camera's own movie, recorded beside this one.
    pub fn camera_movie(&self) -> Option<CapturePlan> {
        let camera = self.camera.clone().filter(|_| self.target != Target::Camera)?;
        let (width, height) = (camera.width, camera.height);
        Some(CapturePlan {
            target: Target::Camera,
            screen: Area::new(0.0, 0.0, f64::from(width), f64::from(height)),
            width,
            height,
            fps: 30,
            codec: geometry::codec_for(width, height),
            bitrate: geometry::video_bitrate(width, height, 30, Quality::High),
            system_audio: false,
            microphone: None,
            pointer_track: false,
            path: if self.record { camera_path(&self.path) } else { String::new() },
            ..self.clone()
        })
    }

    /// The recording's audio tracks, in file order.
    pub fn audio(&self) -> Vec<AudioKind> {
        let mut v = Vec::new();
        if self.system_audio {
            v.push(AudioKind::System);
        }
        if self.microphone.is_some() {
            v.push(AudioKind::Microphone);
        }
        v
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    #[default]
    Idle,
    /// The source is opening.
    Starting,
    /// Showing the source without recording it.
    Previewing,
    Countdown,
    Recording,
    Paused,
    /// The movie file is being completed.
    Finishing,
    /// Done: [`Status::finished`] holds the recording until [`ScreenRecorder::acknowledge`].
    Finished,
    /// Nothing usable was recorded: [`Status::error`] says why.
    Failed,
}

impl Phase {
    /// The screen or microphone is in use.
    pub fn is_live(self) -> bool {
        matches!(self, Phase::Starting | Phase::Previewing | Phase::Countdown | Phase::Recording | Phase::Paused | Phase::Finishing)
    }
    /// A movie is being made (from the countdown until the file is complete).
    pub fn is_recording(self) -> bool {
        matches!(self, Phase::Countdown | Phase::Recording | Phase::Paused | Phase::Finishing)
    }
}

/// A completed recording.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FinishedCapture {
    pub path: String,
    pub seconds: f64,
    pub frames: u64,
    pub dropped: u64,
    pub bytes: u64,
    /// The pointer track written beside it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pointer_track: Option<String>,
    /// The camera's movie recorded with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera: Option<String>,
}

/// The recorder's state, sampled by the UI every frame.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub phase: Phase,
    /// Seconds until recording starts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub countdown: Option<f64>,
    /// Recorded time (without pauses).
    pub seconds: f64,
    pub bytes: u64,
    /// Estimated growth of the file.
    pub bytes_per_second: u64,
    /// Free space on the disk recorded to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub free_bytes: Option<u64>,
    pub frames: u64,
    /// Pictures the source delivered that could not be recorded.
    pub dropped: u64,
    /// Peak levels (linear) since the last status.
    pub system_level: f32,
    pub microphone_level: f32,
    /// Things worth telling the user while recording goes on.
    pub warnings: Vec<String>,
    /// Why recording ended by itself (source lost, disk full), with a finished file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished: Option<FinishedCapture>,
}

/// A small picture of the source (straight RGBA).
#[derive(Clone, PartialEq)]
pub struct Preview {
    /// Rises with every new picture.
    pub serial: u64,
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

/// A screen recorder. Every call returns at once; work happens on the recorder's own threads and
/// shows in [`ScreenRecorder::status`]. Only [`ScreenRecorder::request_permission`] may show a
/// system prompt.
pub trait ScreenRecorder: Send {
    fn capabilities(&self) -> Capabilities;
    fn permissions(&self) -> Permissions;
    fn request_permission(&mut self, kind: PermissionKind) -> std::result::Result<(), String>;
    /// List the displays and windows in the background. Refused without screen permission.
    fn refresh_sources(&mut self) -> std::result::Result<(), String>;
    fn sources(&self) -> Sources;
    fn microphones(&self) -> Vec<MicrophoneInfo>;
    /// The cameras, the system's default first. Listing them opens none and needs no permission.
    fn cameras(&self) -> Vec<CameraInfo> {
        Vec::new()
    }
    /// What the camera recorded beside the screen shows.
    fn camera_preview(&self) -> Option<Arc<Preview>> {
        None
    }
    fn start(&mut self, plan: CapturePlan) -> std::result::Result<(), String>;
    fn pause(&mut self) -> std::result::Result<(), String>;
    fn resume(&mut self) -> std::result::Result<(), String>;
    /// End the recording (or preview). `keep` false removes what was recorded.
    fn stop(&mut self, keep: bool) -> std::result::Result<(), String>;
    fn status(&mut self) -> Status;
    fn preview(&self) -> Option<Arc<Preview>>;
    /// The result in [`Status`] was taken: back to idle.
    fn acknowledge(&mut self);
    /// The app is closing: complete the file, waiting at most `limit`. True when nothing is left open.
    fn shut_down(&mut self, limit: std::time::Duration) -> bool;
}

// ------------------------------------------------------------------------------------- settings

/// Recording settings (preferences section `capture`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CapturePrefs {
    pub fps: u32,
    pub resolution: Resolution,
    pub quality: Quality,
    pub show_pointer: bool,
    /// Leave this app's own windows out of a recorded display.
    pub exclude_app: bool,
    pub system_audio: bool,
    pub system_gain_db: f64,
    pub microphone: bool,
    /// Device id ("" = the system's default input).
    pub microphone_device: String,
    pub microphone_gain_db: f64,
    /// Record the camera beside the screen.
    pub camera: bool,
    /// Device id ("" = the system's default camera).
    pub camera_device: String,
    pub camera_shape: CameraShape,
    pub camera_corner: CameraCorner,
    pub countdown_seconds: u32,
    /// Save where the pointer was and when it clicked, for automatic zooms. Off until the user
    /// switches it on.
    pub pointer_track: bool,
    /// Put a finished recording on the timeline at the playhead as well as in the project.
    pub add_to_timeline: bool,
    /// Files are named `<name> <n>.mov`.
    pub name: String,
    /// How zooms are suggested (`zoom.settings`).
    pub zoom: crate::auto_zoom::plan::Options,
}

impl Default for CapturePrefs {
    fn default() -> Self {
        Self {
            fps: 30,
            resolution: Resolution::Native,
            quality: Quality::Standard,
            show_pointer: true,
            exclude_app: true,
            system_audio: false,
            system_gain_db: 0.0,
            microphone: false,
            microphone_device: String::new(),
            microphone_gain_db: 0.0,
            camera: false,
            camera_device: String::new(),
            camera_shape: CameraShape::default(),
            camera_corner: CameraCorner::default(),
            countdown_seconds: 3,
            pointer_track: false,
            add_to_timeline: true,
            name: "Screen Recording".into(),
            zoom: Default::default(),
        }
    }
}

/// Free space a recording must leave: it stops by itself before the disk is full.
pub const RESERVE_BYTES: u64 = 512 << 20;
/// Free space needed to start.
pub const START_BYTES: u64 = 1 << 30;
/// Gains offered, in decibels.
pub const GAIN_RANGE: std::ops::RangeInclusive<f64> = -30.0..=30.0;

/// Screen recording state of a session.
#[derive(Default)]
pub struct Capture {
    pub recorder: Option<Box<dyn ScreenRecorder>>,
    /// The chosen source (display ids change between launches, so it is not saved).
    pub target: Option<Target>,
    /// The movie being recorded and the settings to import it with.
    making: Option<Making>,
    /// The frontend is asked to show the Screen Recording panel.
    pub show_panel: bool,
    /// The last recording imported, or why it could not be.
    pub last: Option<Outcome>,
    /// Zooms suggested for a clip ([`crate::auto_zoom`]).
    pub zooms: crate::auto_zoom::Proposals,
}

#[derive(Clone, Debug)]
struct Making {
    path: String,
    add_to_timeline: bool,
    keep: bool,
}

/// What became of the last recording.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clip: Option<u64>,
    pub seconds: f64,
    pub dropped: u64,
    pub pointer_track: bool,
    /// The camera's movie, project item and clip, when one was recorded with the screen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera: Option<CameraOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraOutcome {
    pub path: String,
    pub item: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clip: Option<u64>,
}

const NO_RECORDER: &str = "screen recording needs the desktop app's window, where the recording indicator shows";

impl Capture {
    pub fn capabilities(&self) -> Capabilities {
        self.recorder.as_ref().map_or_else(|| Capabilities::unavailable(NO_RECORDER), |r| r.capabilities())
    }
    pub fn status(&mut self) -> Status {
        self.recorder.as_mut().map(|r| r.status()).unwrap_or_default()
    }
    fn recorder(&mut self, cmd: &str) -> Result<&mut Box<dyn ScreenRecorder>> {
        self.recorder.as_mut().ok_or_else(|| bad(cmd, NO_RECORDER))
    }
}

/// Size in points, scale and global rectangle of a target.
pub fn target_geometry(sources: &Sources, target: &Target) -> std::result::Result<(Area, f64), String> {
    let display = |id: u32| sources.displays.iter().find(|d| d.id == id).ok_or("that display is no longer connected");
    match target {
        Target::Display { id } => display(*id).map(|d| (d.frame, d.scale)).map_err(Into::into),
        Target::Window { id } => {
            sources.windows.iter().find(|w| w.id == *id).map(|w| (w.frame, w.scale)).ok_or_else(|| "that window is no longer open".to_string())
        }
        Target::Region { display: id, area } => {
            let d = display(*id)?;
            let a = geometry::clamp_region(*area, d.frame.width, d.frame.height).ok_or("the selected region is not inside the display")?;
            Ok((Area::new(d.frame.x + a.x, d.frame.y + a.y, a.width, a.height), d.scale))
        }
        Target::Camera => Err("a camera has no place on the screen".into()),
    }
}

/// The refresh rate of the display a target is on (0 = not known).
fn target_refresh(sources: &Sources, target: &Target) -> f64 {
    let id = match target {
        Target::Display { id } | Target::Region { display: id, .. } => *id,
        Target::Window { .. } | Target::Camera => return 0.0,
    };
    sources.displays.iter().find(|d| d.id == id).map_or(0.0, |d| d.refresh)
}

/// Why `fps` cannot be recorded from `target`, if it cannot.
pub fn fps_disabled(sources: &Sources, target: Option<&Target>, fps: u32) -> Option<String> {
    let refresh = target.map_or(0.0, |t| target_refresh(sources, t));
    // 59.94 Hz displays record at 60
    (refresh > 1.0 && f64::from(fps) > refresh + 1.0).then(|| format!("this display refreshes {refresh:.0} times a second"))
}

/// The recording `prefs` describe for `target`, checked against what can be recorded.
pub fn plan(
    prefs: &CapturePrefs,
    caps: &Capabilities,
    sources: &Sources,
    cameras: &[CameraInfo],
    target: Target,
    path: &str,
    record: bool,
) -> std::result::Result<CapturePlan, String> {
    let camera = if target == Target::Camera || prefs.camera {
        caps.camera.clone().map_err(|e| format!("camera: {e}"))?;
        Some(camera(cameras, &prefs.camera_device)?.clone())
    } else {
        None
    };
    // a camera alone: its own size, whatever the screen settings say
    let alone = camera.as_ref().filter(|_| target == Target::Camera);
    if alone.is_none() {
        caps.screen.clone()?;
    }
    let (screen, scale) = match alone {
        Some(c) => (Area::new(0.0, 0.0, f64::from(c.width), f64::from(c.height)), 1.0),
        None => target_geometry(sources, &target)?,
    };
    let target = match target {
        Target::Region { display, area } => {
            let d = sources.displays.iter().find(|d| d.id == display).ok_or("that display is no longer connected")?;
            Target::Region {
                display,
                area: geometry::clamp_region(area, d.frame.width, d.frame.height).ok_or("the selected region is not inside the display")?,
            }
        }
        t => t,
    };
    if let Some(why) = fps_disabled(sources, Some(&target), prefs.fps) {
        return Err(format!("{} fps is not available: {why}", prefs.fps));
    }
    let fps = if prefs.fps >= 60 && alone.is_none() { 60 } else { 30 };
    let (width, height) = match alone {
        Some(c) => (c.width, c.height),
        None => geometry::output_size(screen.width, screen.height, scale, prefs.resolution),
    };
    let gain = |db: f64| if db.is_finite() { db.clamp(*GAIN_RANGE.start(), *GAIN_RANGE.end()) } else { 0.0 };
    let system_audio = prefs.system_audio && alone.is_none();
    if system_audio {
        caps.system_audio.clone().map_err(|e| format!("system sound: {e}"))?;
    }
    if prefs.microphone {
        caps.microphone.clone().map_err(|e| format!("microphone: {e}"))?;
    }
    let pointer_track = prefs.pointer_track && alone.is_none();
    if pointer_track {
        caps.pointer_track.clone().map_err(|e| format!("pointer track: {e}"))?;
    }
    Ok(CapturePlan {
        record,
        target,
        screen,
        width,
        height,
        fps,
        codec: geometry::codec_for(width, height),
        bitrate: geometry::video_bitrate(width, height, fps, prefs.quality),
        show_pointer: prefs.show_pointer,
        exclude_app: prefs.exclude_app,
        system_audio,
        system_gain_db: gain(prefs.system_gain_db),
        microphone: prefs.microphone.then(|| prefs.microphone_device.clone()),
        microphone_gain_db: gain(prefs.microphone_gain_db),
        countdown_seconds: if record { f64::from(prefs.countdown_seconds.min(30)) } else { 0.0 },
        pointer_track: record && pointer_track,
        path: if record { path.to_string() } else { String::new() },
        camera,
    })
}

// ------------------------------------------------------------------------------------- recovery

/// The marker beside a movie being recorded.
fn marker_path(movie: &str) -> String {
    format!("{movie}.recording")
}

/// Movies in the recordings folder whose recording never finished: the app or the computer
/// stopped. Movies still growing (another window of the app is recording) are left out.
#[cfg(not(target_arch = "wasm32"))]
pub fn recoverable(s: &Session) -> Vec<String> {
    let Ok(dir) = recordings_dir(s, &Value::Null) else { return Vec::new() };
    let making = s.capture.making.as_ref().map(|m| m.path.clone());
    let Ok(entries) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut v: Vec<String> = entries
        .take(100_000)
        .filter_map(|e| e.ok())
        .filter_map(|e| e.path().to_str().and_then(|p| p.strip_suffix(".recording")).map(str::to_string))
        .filter(|movie| making.as_ref() != Some(movie))
        .filter(|movie| {
            // a finished write is at least this old: fragments are written every two seconds
            let age = std::fs::metadata(movie).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
            age.is_some_and(|a| a.as_secs() >= 10)
        })
        .collect();
    v.sort();
    v
}

#[cfg(target_arch = "wasm32")]
pub fn recoverable(_: &Session) -> Vec<String> {
    Vec::new()
}

fn recordings_dir(s: &Session, p: &Value) -> Result<String> {
    crate::voiceover::media_dir(s, p, "Screen Recordings")
}

/// `<dir>/<base> <n>.mov` with the first `n` that names no project item, movie or marker.
fn unique_path(s: &Session, dir: &str, base: &str) -> Result<String> {
    let names: std::collections::HashSet<&str> = s.project.items.values().map(|i| i.name.as_str()).collect();
    for k in 1..=99_999u32 {
        let file = format!("{base} {k}.mov");
        let path = std::path::Path::new(dir).join(&file).to_string_lossy().into_owned();
        let free = |path: &str| s.services.file_size(path).is_err();
        if !names.contains(file.as_str()) && free(&path) && free(&marker_path(&path)) && free(&camera_path(&path)) {
            return Ok(path);
        }
    }
    Err(EngineError::Other(format!("{dir}: no free file name for \"{base} <n>.mov\"")))
}

// ------------------------------------------------------------------------------------- import

/// Bring a recorded movie into the project, and onto the timeline when asked, as one undo step.
fn import_recording(s: &mut Session, path: &str, add_to_timeline: bool) -> Result<(u64, Option<u64>)> {
    s.one_undo_step("Import Screen Recording", |s| {
        let r = s.execute("file.import", json!({"paths": [path]}))?;
        let item = r["items"].as_array().and_then(|a| a.first()).and_then(Value::as_u64).ok_or_else(|| {
            let why = r["errors"].as_array().and_then(|e| e.first()).and_then(Value::as_str).unwrap_or("the file could not be read");
            EngineError::Other(why.to_string())
        })?;
        if !add_to_timeline {
            return Ok((item, None));
        }
        // the recording stays in the project whatever the timeline says (a locked track, …)
        let placed = if s.active_sequence().is_some() {
            s.execute("timeline.place", json!({"item": item, "time": s.playhead().0}))
        } else {
            s.execute("file.newSequenceFromClip", json!({"items": [item]}))
        };
        if let Err(e) = placed {
            log::warn!("the recording was not placed on the timeline: {e}");
            return Ok((item, None));
        }
        let id = filmcraft_project::ItemId(item);
        let clip =
            s.active_sequence().and_then(|q| q.video_tracks.iter().flat_map(|t| &t.items).filter(|i| i.item == id).max_by_key(|i| i.id.0)).map(|i| i.id.0);
        Ok((item, clip))
    })
}

/// Bring the camera's movie into the project and, when the screen recording went onto the timeline as `clip`, put it on
/// a track above that clip at the same time, small, in the corner and shape of the settings.
fn import_camera(s: &mut Session, path: &str, clip: Option<u64>) -> Result<CameraOutcome> {
    s.one_undo_step("Import Camera Recording", |s| {
        let (item, _) = import_recording(s, path, false)?;
        let mut out = CameraOutcome { path: path.into(), item, clip: None };
        if let Some(clip) = clip {
            match place_camera(s, item, clip) {
                Ok(placed) => out.clip = Some(placed),
                // it stays in the project, to be placed by hand
                Err(e) => log::warn!("the camera recording was not placed on the timeline: {e}"),
            }
        }
        Ok(out)
    })
}

/// The camera picture's height on the timeline, as a share of the sequence's, and its distance from the edges.
const CAMERA_HEIGHT: f64 = 0.3;
const CAMERA_MARGIN: f64 = 0.04;

fn place_camera(s: &mut Session, item: u64, screen_clip: u64) -> Result<u64> {
    let gone = || EngineError::Other("the screen recording is not on the timeline".into());
    let id = filmcraft_project::ClipId(screen_clip);
    let (start, end, above, settings) = {
        let q = s.active_sequence().ok_or_else(gone)?;
        let at = q.video_tracks.iter().position(|t| t.items.iter().any(|i| i.id == id)).ok_or_else(gone)?;
        let (_, clip) = q.find_item(id).ok_or_else(gone)?;
        (clip.start, clip.end(), at + 1, (f64::from(q.settings.width), f64::from(q.settings.height)))
    };
    let track = s.active_sequence().and_then(|q| q.video_tracks.get(above)).map(|t| (t.locked, t.items.iter().any(|i| i.start < end && i.end() > start)));
    let track = if track == Some((false, false)) { format!("V{}", above + 1) } else { "new".into() };
    s.execute("timeline.place", json!({"item": item, "track": track, "time": start.0}))?;
    let placed = s
        .active_sequence()
        .and_then(|q| q.video_tracks.iter().flat_map(|t| &t.items).filter(|i| i.item.0 == item).max_by_key(|i| i.id.0))
        .map(|i| i.id.0)
        .ok_or_else(|| EngineError::Other("the camera clip was not made".into()))?;
    let (width, height) = s
        .project
        .item(filmcraft_project::ItemId(item))
        .and_then(|i| {
            if let filmcraft_project::ItemKind::Media(m) = &i.kind { m.info.video.as_ref().map(|v| (f64::from(v.width), f64::from(v.height))) } else { None }
        })
        .filter(|(w, h)| *w > 0.0 && *h > 0.0)
        .ok_or_else(|| EngineError::Other("the camera movie has no picture".into()))?;
    let (shape, corner) = (s.prefs.capture.camera_shape, s.prefs.capture.camera_corner);
    let scale = settings.1 * CAMERA_HEIGHT / height;
    // a circle keeps the middle of the picture
    let shown = if shape == CameraShape::Circle { height } else { width };
    let (half_w, half_h, margin) = (shown * scale / 2.0, height * scale / 2.0, settings.1 * CAMERA_MARGIN);
    let left = matches!(corner, CameraCorner::TopLeft | CameraCorner::BottomLeft);
    let top = matches!(corner, CameraCorner::TopLeft | CameraCorner::TopRight);
    let x = if left { margin + half_w } else { settings.0 - margin - half_w };
    let y = if top { margin + half_h } else { settings.1 - margin - half_h };
    s.execute("effects.setParam", json!({"clip": placed, "effect": "motion", "param": "scale", "value": scale * 100.0}))?;
    s.execute("effects.setParam", json!({"clip": placed, "effect": "motion", "param": "position", "value": [x, y]}))?;
    let mask = match shape {
        CameraShape::Circle => Some(json!({"shape": "ellipse", "size": [height, height]})),
        CameraShape::Rounded => Some(json!({"shape": "rectangle", "size": [width, height], "cornerRadius": height * 0.1})),
        CameraShape::Rectangle => None,
    };
    if let Some(mut mask) = mask {
        mask["clip"] = json!(placed);
        mask["effect"] = json!("opacity");
        mask["center"] = json!([width / 2.0, height / 2.0]);
        s.execute("masks.add", mask)?;
        s.execute("masks.set", json!({"clip": placed, "effect": "opacity", "mask": 0, "feather": 2.0}))?;
    }
    Ok(placed)
}

/// Take a finished or failed recording from the recorder and import it. The desktop app calls this
/// every frame; commands that report on recordings call it first. Returns whether anything ended.
pub fn poll(s: &mut Session) -> bool {
    let Some(recorder) = s.capture.recorder.as_mut() else { return false };
    let status = recorder.status();
    if !matches!(status.phase, Phase::Finished | Phase::Failed) {
        return false;
    }
    recorder.acknowledge();
    let making = s.capture.making.take();
    if let Some(m) = &making {
        let _ = s.services.remove_file(&marker_path(&m.path));
    }
    let mut out = Outcome { note: status.ended.clone(), ..Default::default() };
    match (status.finished, making) {
        (Some(f), Some(m)) if m.keep => {
            out.path = f.path.clone();
            out.seconds = f.seconds;
            out.dropped = f.dropped;
            out.pointer_track = f.pointer_track.is_some();
            match import_recording(s, &f.path, m.add_to_timeline) {
                Ok((item, clip)) => {
                    out.item = Some(item);
                    out.clip = clip;
                    if let Some(path) = &f.camera {
                        match import_camera(s, path, clip) {
                            Ok(camera) => out.camera = Some(camera),
                            Err(e) => {
                                let message = format!("The camera recording was saved to {path} but could not be imported: {e}");
                                s.events.push(Event::Toast { message, error: true });
                            }
                        }
                    }
                    let name = std::path::Path::new(&f.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let message = match &out.note {
                        Some(why) => format!("Recording stopped: {why}. What was recorded is in the project as {name}."),
                        None => format!("Recorded {name}"),
                    };
                    s.events.push(Event::Toast { message, error: out.note.is_some() });
                }
                Err(e) => {
                    let message = format!("The recording was saved to {} but could not be imported: {e}", f.path);
                    out.error = Some(message.clone());
                    s.events.push(Event::Toast { message, error: true });
                }
            }
        }
        (_, making) => {
            // a preview that ended, a discarded recording, or a failure
            out.path = making.as_ref().map(|m| m.path.clone()).unwrap_or_default();
            if let Some(why) = status.error.or(status.ended) {
                out.note = None;
                let message = if making.is_some() { format!("Screen recording failed: {why}") } else { format!("Screen preview ended: {why}") };
                out.error = Some(message.clone());
                s.events.push(Event::Toast { message, error: true });
            }
        }
    }
    s.capture.last = Some(out);
    true
}

/// The app is closing with a recording in progress: complete the file. The marker stays unless the
/// recording was imported, so the next launch offers it.
pub fn shut_down(s: &mut Session, limit: std::time::Duration) -> bool {
    let Some(r) = s.capture.recorder.as_mut() else { return true };
    r.shut_down(limit)
}

// ------------------------------------------------------------------------------------- commands

fn settings(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "capture.settings";
    let mut c = s.prefs.capture.clone();
    if let Some(v) = u64_p(p, "fps") {
        if v != 30 && v != 60 {
            return Err(bad(CMD, "`fps` must be 30 or 60"));
        }
        c.fps = v as u32;
    }
    if let Some(v) = str_p(p, "resolution") {
        c.resolution = Resolution::from_id(v).ok_or_else(|| bad(CMD, format!("unknown resolution `{v}`")))?;
    }
    if let Some(v) = str_p(p, "quality") {
        c.quality = Quality::from_id(v).ok_or_else(|| bad(CMD, format!("unknown quality `{v}`")))?;
    }
    for (key, slot) in [
        ("showPointer", &mut c.show_pointer),
        ("excludeApp", &mut c.exclude_app),
        ("systemAudio", &mut c.system_audio),
        ("microphone", &mut c.microphone),
        ("camera", &mut c.camera),
        ("pointerTrack", &mut c.pointer_track),
        ("addToTimeline", &mut c.add_to_timeline),
    ] {
        if let Some(v) = bool_p(p, key) {
            *slot = v;
        }
    }
    if let Some(v) = str_p(p, "microphoneDevice") {
        c.microphone_device = v.to_string();
    }
    if let Some(v) = str_p(p, "cameraDevice") {
        c.camera_device = v.to_string();
    }
    if let Some(v) = str_p(p, "cameraShape") {
        c.camera_shape = CameraShape::ALL.into_iter().find(|s| s.id() == v).ok_or_else(|| bad(CMD, format!("unknown camera shape `{v}`")))?;
    }
    if let Some(v) = str_p(p, "cameraCorner") {
        c.camera_corner = CameraCorner::ALL.into_iter().find(|s| s.id() == v).ok_or_else(|| bad(CMD, format!("unknown corner `{v}`")))?;
    }
    for (key, slot) in [("systemGainDb", &mut c.system_gain_db), ("microphoneGainDb", &mut c.microphone_gain_db)] {
        if let Some(v) = f64_p(p, key) {
            *slot = v.clamp(*GAIN_RANGE.start(), *GAIN_RANGE.end());
        }
    }
    if let Some(v) = u64_p(p, "countdownSeconds") {
        c.countdown_seconds = v.min(30) as u32;
    }
    if let Some(v) = str_p(p, "name") {
        let v = v.trim();
        if v.is_empty() || v.contains(['/', ':', '\\']) || v.starts_with('.') || v.chars().count() > 100 {
            return Err(bad(CMD, "the name must be 1 to 100 characters without / \\ : and not start with a dot"));
        }
        c.name = v.to_string();
    }
    if c != s.prefs.capture {
        let mut prefs = s.prefs.clone();
        prefs.capture = c;
        s.set_prefs(prefs).map_err(|e| EngineError::Other(format!("saving preferences: {e}")))?;
    }
    if let Some(v) = p.get("target") {
        s.capture.target = if v.is_null() { None } else { Some(serde_json::from_value(v.clone()).map_err(|e| bad(CMD, format!("`target`: {e}")))?) };
    }
    Ok(json!({"settings": s.prefs.capture, "target": s.capture.target}))
}

fn status(s: &mut Session, _: &Value) -> Result<Value> {
    poll(s);
    let caps = s.capture.capabilities();
    let st = s.capture.status();
    // the devices are only looked up for somebody who records them
    let target = s.capture.target;
    let (microphone, camera) = (s.prefs.capture.microphone, s.prefs.capture.camera || target == Some(Target::Camera));
    let (permissions, sources, microphones, cameras) = match &s.capture.recorder {
        Some(r) => (r.permissions(), r.sources(), if microphone { r.microphones() } else { Vec::new() }, if camera { r.cameras() } else { Vec::new() }),
        None => Default::default(),
    };
    let (resolutions, estimate) = match target.as_ref().and_then(|t| target_geometry(&sources, t).ok()) {
        Some((a, scale)) => {
            let plan = target.and_then(|t| plan(&s.prefs.capture, &caps, &sources, &cameras, t, "", true).ok());
            (
                geometry::resolution_choices(a.width, a.height, scale),
                plan.map(|p| json!({"width": p.width, "height": p.height, "bytesPerMinute": plan_bytes_per_second(&p) * 60})),
            )
        }
        None => (Vec::new(), None),
    };
    let fps: Vec<Value> = [30u32, 60]
        .into_iter()
        .map(|f| match fps_disabled(&sources, target.as_ref(), f) {
            Some(why) => json!({"fps": f, "disabled": why}),
            None => json!({"fps": f}),
        })
        .collect();
    Ok(json!({
        "capabilities": caps.json(),
        "permissions": permissions,
        "sources": sources,
        "microphones": microphones,
        "cameras": cameras,
        "target": target,
        "resolutions": resolutions,
        "frameRates": fps,
        "estimate": estimate,
        "status": st,
        "last": s.capture.last,
        "recoverable": recoverable(s),
    }))
}

/// The estimated growth of a recording's file.
pub fn plan_bytes_per_second(p: &CapturePlan) -> u64 {
    let channels = p.audio().iter().map(|a| if *a == AudioKind::System { 2 } else { 1 }).sum();
    let camera = p.camera_movie().map_or(0, |c| geometry::bytes_per_second(c.bitrate, 0));
    geometry::bytes_per_second(p.bitrate, channels) + camera
}

fn request_permission(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "capture.requestPermission";
    let kind = match str_p(p, "kind").unwrap_or("screen") {
        "screen" => PermissionKind::Screen,
        "microphone" => PermissionKind::Microphone,
        "camera" => PermissionKind::Camera,
        k => return Err(bad(CMD, format!("unknown permission `{k}`"))),
    };
    let r = s.capture.recorder(CMD)?;
    r.request_permission(kind).map_err(|e| bad(CMD, e))?;
    Ok(json!({"permissions": r.permissions()}))
}

fn refresh_sources(s: &mut Session, _: &Value) -> Result<Value> {
    const CMD: &str = "capture.refreshSources";
    let r = s.capture.recorder(CMD)?;
    // never leave it to the system to find out: it would show its prompt
    if r.permissions().screen != Permission::Granted {
        return Err(bad(CMD, "screen recording is not allowed yet"));
    }
    r.refresh_sources().map_err(|e| bad(CMD, e))?;
    Ok(json!({"sources": r.sources()}))
}

/// The plan for the chosen target, or why it cannot be recorded.
fn chosen_plan(s: &mut Session, cmd: &str, p: &Value, path: &str, record: bool) -> Result<CapturePlan> {
    if let Some(v) = p.get("target").filter(|v| !v.is_null()) {
        s.capture.target = Some(serde_json::from_value(v.clone()).map_err(|e| bad(cmd, format!("`target`: {e}")))?);
    }
    let target = s.capture.target.ok_or_else(|| bad(cmd, "choose a display, window, region or camera first"))?;
    let caps = s.capture.capabilities();
    let r = s.capture.recorder(cmd)?;
    let allowed = r.permissions();
    if target != Target::Camera && allowed.screen != Permission::Granted {
        return Err(bad(cmd, "screen recording is not allowed yet: allow it in System Settings > Privacy & Security > Screen & System Audio Recording"));
    }
    if record && s.prefs.capture.microphone && allowed.microphone != Permission::Granted {
        return Err(bad(cmd, "microphone access is not allowed yet: allow it, or switch the microphone off"));
    }
    let camera = target == Target::Camera || s.prefs.capture.camera;
    if camera && allowed.camera != Permission::Granted && (record || target == Target::Camera) {
        return Err(bad(cmd, "camera access is not allowed yet: allow it, or switch the camera off"));
    }
    let r = s.capture.recorder(cmd)?;
    let (sources, cameras) = (r.sources(), if camera { r.cameras() } else { Vec::new() });
    let mut plan = plan(&s.prefs.capture, &caps, &sources, &cameras, target, path, record).map_err(|e| bad(cmd, e))?;
    if allowed.camera != Permission::Granted {
        plan.camera = None;
    }
    if !record && allowed.microphone != Permission::Granted {
        plan.microphone = None;
    }
    Ok(plan)
}

fn preview(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "capture.preview";
    poll(s);
    let phase = s.capture.status().phase;
    if phase.is_recording() {
        return Err(bad(CMD, "a recording is in progress"));
    }
    if !bool_p(p, "on").unwrap_or(true) {
        if phase.is_live() {
            s.capture.recorder(CMD)?.stop(false).map_err(|e| bad(CMD, e))?;
        }
        return Ok(json!({"status": s.capture.status()}));
    }
    let plan = chosen_plan(s, CMD, p, "", false)?;
    s.capture.recorder(CMD)?.start(plan).map_err(|e| bad(CMD, e))?;
    Ok(json!({"status": s.capture.status()}))
}

fn can_start(s: &Session) -> std::result::Result<(), String> {
    s.capture.capabilities().screen?;
    if s.capture.making.is_some() { Err("a recording is in progress".into()) } else { Ok(()) }
}

fn start(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "capture.start";
    poll(s);
    if s.capture.status().phase.is_recording() {
        return Err(bad(CMD, "a recording is in progress"));
    }
    let dir = recordings_dir(s, p)?;
    let base = s.prefs.capture.name.clone();
    let path = unique_path(s, &dir, &base)?;
    let mut plan = chosen_plan(s, CMD, p, &path, true)?;
    if let Some(v) = f64_p(p, "countdown") {
        plan.countdown_seconds = v.clamp(0.0, 30.0);
    }
    if !cfg!(target_arch = "wasm32") {
        std::fs::create_dir_all(&dir).map_err(|e| EngineError::Other(format!("{dir}: {e}")))?;
    }
    let marker = marker_path(&path);
    s.services.write_file(&marker, b"This movie is being recorded.\n").map_err(|e| EngineError::Other(format!("{marker}: {e}")))?;
    let info = json!({"path": path, "width": plan.width, "height": plan.height, "fps": plan.fps, "bytesPerSecond": plan_bytes_per_second(&plan)});
    if let Err(e) = s.capture.recorder(CMD).and_then(|r| r.start(plan).map_err(|e| bad(CMD, e))) {
        let _ = s.services.remove_file(&marker);
        return Err(e);
    }
    s.capture.last = None;
    s.capture.making = Some(Making { path, add_to_timeline: s.prefs.capture.add_to_timeline, keep: true });
    Ok(info)
}

fn is_making(s: &Session) -> std::result::Result<(), String> {
    if s.capture.making.is_some() { Ok(()) } else { Err("nothing is being recorded".into()) }
}

fn pause(s: &mut Session, _: &Value) -> Result<Value> {
    const CMD: &str = "capture.pause";
    let r = s.capture.recorder(CMD)?;
    r.pause().map_err(|e| bad(CMD, e))?;
    Ok(json!({"status": r.status()}))
}

fn resume(s: &mut Session, _: &Value) -> Result<Value> {
    const CMD: &str = "capture.resume";
    let r = s.capture.recorder(CMD)?;
    r.resume().map_err(|e| bad(CMD, e))?;
    Ok(json!({"status": r.status()}))
}

fn stop(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "capture.stop";
    let keep = !bool_p(p, "discard").unwrap_or(false);
    if let Some(m) = s.capture.making.as_mut() {
        m.keep = keep;
    }
    s.capture.recorder(CMD)?.stop(keep).map_err(|e| bad(CMD, e))?;
    // `wait`: answer once the movie is complete and imported (scripts; the app polls instead)
    let wait = f64_p(p, "wait").unwrap_or(0.0).clamp(0.0, 120.0);
    let t0 = web_time::Instant::now();
    while s.capture.making.is_some() && t0.elapsed().as_secs_f64() < wait {
        if !poll(s) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    Ok(json!({"status": s.capture.status(), "last": s.capture.last}))
}

/// One key for both: start recording, or stop the recording in progress. When it cannot start yet
/// (nothing chosen, no permission) the panel opens and the status line says what is missing.
fn toggle(s: &mut Session, p: &Value) -> Result<Value> {
    if s.capture.making.is_some() {
        return stop(s, &Value::Null);
    }
    start(s, p).or_else(|e| {
        let reason = match e {
            EngineError::BadParams { msg, .. } => msg,
            e => e.to_string(),
        };
        s.capture.show_panel = true;
        s.events.push(Event::Toast { message: format!("Screen recording: {reason}"), error: false });
        Ok(json!({"started": false, "reason": reason}))
    })
}

/// One key for both: pause the recording, or go on with it.
fn toggle_pause(s: &mut Session, p: &Value) -> Result<Value> {
    if s.capture.status().phase == Phase::Paused { resume(s, p) } else { pause(s, p) }
}

fn recover(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "capture.recover";
    let path = str_p(p, "path").ok_or_else(|| bad(CMD, "need `path`"))?.to_string();
    // only a movie this app was recording: the command must not become a way to import by marker
    if !recoverable(s).contains(&path) {
        return Err(bad(CMD, "that is not an unfinished recording"));
    }
    let (item, clip) = import_recording(s, &path, bool_p(p, "addToTimeline").unwrap_or(false))?;
    let _ = s.services.remove_file(&marker_path(&path));
    let camera = camera_path(&path);
    let camera = if s.services.file_size(&camera).is_ok_and(|n| n > 0) { import_camera(s, &camera, clip).ok() } else { None };
    Ok(json!({"item": item, "clip": clip, "path": path, "camera": camera}))
}

/// Forget an unfinished recording: only the marker goes, the movie stays on disk.
fn dismiss_recovery(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "capture.dismissRecovery";
    let path = str_p(p, "path").ok_or_else(|| bad(CMD, "need `path`"))?.to_string();
    if !recoverable(s).contains(&path) {
        return Err(bad(CMD, "that is not an unfinished recording"));
    }
    s.services.remove_file(&marker_path(&path)).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
    Ok(json!({"path": path}))
}

type Enabled = fn(&Session) -> std::result::Result<(), String>;
type Run = fn(&mut Session, &Value) -> Result<Value>;

fn spec(id: &'static str, label: &'static str, params: &'static str, enabled: Enabled, run: Run, journal: bool) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled, run, journal, named: crate::commands::NamedKeys::NONE }
}

pub fn commands() -> Vec<CommandSpec> {
    const TARGET: &str = r#"{"target":{"kind":"display|window","id":n}|{"kind":"region","display":n,"area":{"x":pt,"y":pt,"width":pt,"height":pt}}|{"kind":"camera"}?,"countdown":seconds?,"dir":str?}"#;
    vec![
        spec(
            "capture.settings",
            "Screen Recording Settings",
            r#"{"target":target?,"fps":30|60?,"resolution":"native|points|2160p|1440p|1080p|720p"?,"quality":"small|standard|high"?,"showPointer":bool?,"excludeApp":bool?,"systemAudio":bool?,"systemGainDb":f64?,"microphone":bool?,"microphoneDevice":str?,"microphoneGainDb":f64?,"camera":bool?,"cameraDevice":str?,"cameraShape":"circle|rounded|rectangle"?,"cameraCorner":"topLeft|topRight|bottomLeft|bottomRight"?,"countdownSeconds":n?,"pointerTrack":bool?,"addToTimeline":bool?,"name":str?}"#,
            always,
            settings,
            true,
        ),
        spec("capture.status", "Screen Recording Status", "{}", always, status, false),
        spec(
            "capture.requestPermission",
            "Allow Screen Recording…",
            r#"{"kind":"screen|microphone|camera"=screen}"#,
            |s| s.capture.capabilities().screen,
            request_permission,
            false,
        ),
        spec("capture.refreshSources", "Refresh Recording Sources", "{}", |s| s.capture.capabilities().screen, refresh_sources, false),
        spec("capture.preview", "Preview Recording Source", r#"{"on":bool=true,"target":target?}"#, can_start, preview, false),
        spec("capture.start", "Start Screen Recording", TARGET, can_start, start, true),
        spec("capture.pause", "Pause Screen Recording", "{}", is_making, pause, true),
        spec("capture.resume", "Resume Screen Recording", "{}", is_making, resume, true),
        spec("capture.stop", "Stop Screen Recording", r#"{"discard":bool?,"wait":seconds?}"#, is_making, stop, true),
        spec("capture.toggle", "Start or Stop Screen Recording", "{}", |s| is_making(s).or_else(|_| can_start(s)), toggle, true),
        spec("capture.togglePause", "Pause or Resume Screen Recording", "{}", is_making, toggle_pause, true),
        spec("capture.recoverable", "List Unfinished Recordings", "{}", always, |s, _| Ok(json!({"recordings": recoverable(s)})), false),
        spec("capture.recover", "Import Unfinished Recording", r#"{"path":str,"addToTimeline":bool?}"#, always, recover, true),
        spec("capture.dismissRecovery", "Forget Unfinished Recording", r#"{"path":str}"#, always, dismiss_recovery, true),
    ]
}
