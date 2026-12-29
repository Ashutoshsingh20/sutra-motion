//! A made-up display, system sound and microphone, for tests and for trying the recorder without
//! recording anything: no permission is asked for and nothing real is captured.
//!
//! The picture carries its own number in 16 light and dark blocks along the top, and flashes for a
//! tenth of a second at the start of every second, together with a beep on each sound track. A
//! recording can therefore be checked from the file alone: which pictures it holds, and whether
//! sound and picture are still together at the end.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

use filmcraft_engine::capture::geometry::Area;
use filmcraft_engine::capture::{
    AudioKind, CameraInfo, Capabilities, CapturePlan, DisplayInfo, MicrophoneInfo, Permission, PermissionKind, Permissions, Sources, Target, WindowInfo,
};

use super::backend::System;
use super::pixel::PixelBuffer;
use super::recorder::{Control, Event, Inbox, PointerReading, SECOND, Source};

/// Something that happens at a set time.
#[derive(Clone, Debug)]
pub enum Cue {
    Control(Control),
    /// The source goes away.
    Ended(&'static str),
    /// The microphone delivers nothing from here on.
    MicrophoneStops,
    /// A click at this place, in screen points.
    Click(f64, f64),
}

#[derive(Clone, Debug)]
pub struct Options {
    /// Pictures a second (0: one picture at the start, like a still screen).
    pub pictures: f64,
    /// Run by the clock, or as fast as the recorder takes it.
    pub real_time: bool,
    /// How much faster the microphone's clock runs, in parts per million.
    pub microphone_ppm: f64,
    /// Seconds the made-up camera takes to open.
    pub camera_delay: f64,
    /// (seconds after opening, what happens), in time order.
    pub cues: Vec<(f64, Cue)>,
}

impl Default for Options {
    fn default() -> Self {
        Self { pictures: 60.0, real_time: true, microphone_ppm: 0.0, camera_delay: 0.0, cues: Vec::new() }
    }
}

/// Seconds a flash and beep lasts.
const MARK: f64 = 0.1;
/// The blocks of the picture number.
pub const BLOCK: usize = 16;

fn nanos(seconds: f64) -> i64 {
    (seconds * SECOND as f64).round() as i64
}

/// Picture number `index`, taken `t` seconds after opening.
pub fn picture(width: usize, height: usize, index: u32, t: f64) -> Result<PixelBuffer, String> {
    let flash = t.fract() < MARK;
    PixelBuffer::nv12(width, height, |luma, ls, chroma, cs| {
        let bar = (t.fract() * width as f64) as usize;
        for (y, row) in luma.chunks_mut(ls).enumerate() {
            row.fill(if flash { 200 } else { 60 });
            if y < BLOCK * 2 {
                for (bit, block) in row.chunks_mut(BLOCK).take(16).enumerate() {
                    block.fill(if index >> (15 - bit) & 1 == 1 { 235 } else { 16 });
                }
            } else if let Some(px) = row.get_mut(bar..(bar + 8).min(width)) {
                px.fill(120);
            }
        }
        for row in chroma.chunks_mut(cs) {
            row.fill(128);
        }
    })
}

/// Beep `hz` during the marks, at source time `t`.
fn beep(t: f64, hz: f64) -> f32 {
    if t >= 0.0 && t.fract() < MARK { (0.5 * (2.0 * std::f64::consts::PI * hz * t.fract()).sin()) as f32 } else { 0.0 }
}

struct Running {
    stop: Arc<AtomicBool>,
    pointer: Arc<AtomicBool>,
    /// The clock of a source that runs as fast as it can.
    clock: Arc<AtomicI64>,
    real_time: bool,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Source for Running {
    fn now(&self) -> i64 {
        if self.real_time { super::host_time() } else { self.clock.load(Ordering::Relaxed) }
    }
    fn set_pointer(&mut self, on: bool) {
        self.pointer.store(on, Ordering::Relaxed);
    }
    fn real_time(&self) -> bool {
        self.real_time
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Open the made-up source for `plan`.
pub fn open(plan: &CapturePlan, options: Options, inbox: Inbox<PixelBuffer>) -> Result<Box<dyn Source>, String> {
    let base = if options.real_time { super::host_time() } else { 0 };
    let (stop, pointer, clock) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)), Arc::new(AtomicI64::new(0)));
    // the first picture before anything else: a problem shows at once
    let first = picture(plan.width as usize, plan.height as usize, 0, 0.0)?;
    let real_time = options.real_time;
    let run = Generator { plan: plan.clone(), options, inbox, base, stop: stop.clone(), pointer: pointer.clone(), clock: clock.clone(), first };
    let thread = std::thread::Builder::new().name("synthetic screen".into()).spawn(move || run.run()).map_err(|e| e.to_string())?;
    Ok(Box::new(Running { stop, pointer, clock, real_time, thread: Some(thread) }))
}

struct Generator {
    plan: CapturePlan,
    options: Options,
    inbox: Inbox<PixelBuffer>,
    base: i64,
    stop: Arc<AtomicBool>,
    pointer: Arc<AtomicBool>,
    clock: Arc<AtomicI64>,
    first: PixelBuffer,
}

impl Generator {
    /// Deliver `event` captured `t` seconds after opening.
    fn deliver(&self, t: f64, event: Event<PixelBuffer>) {
        let at = self.base + nanos(t);
        let now = if self.options.real_time { super::host_time() } else { at + SECOND / 100 };
        self.inbox.deliver(at, now, event);
    }

    fn run(self) {
        const STEP: f64 = 0.01;
        let t0 = std::time::Instant::now();
        let mut cues = self.options.cues.iter().peekable();
        let (mut index, mut mic_sent, mut mic_on) = (0u32, 0u64, true);
        let mic_rate = 48_000.0 * (1.0 + self.options.microphone_ppm / 1e6);
        let (mut presses, mut held_until) = (0u32, 0.0f64);
        let mut place = (self.plan.screen.x, self.plan.screen.y);
        self.deliver(0.0, Event::Picture { picture: self.first.clone(), screen: None });
        for step in 0u64.. {
            if self.stop.load(Ordering::Relaxed) || self.inbox.is_closed() {
                return;
            }
            let (t, end) = (step as f64 * STEP, (step + 1) as f64 * STEP);
            if self.options.real_time {
                std::thread::sleep(Duration::from_secs_f64(end).saturating_sub(t0.elapsed()));
            } else {
                self.inbox.wait_for_room();
                self.clock.store(nanos(end), Ordering::Relaxed);
            }
            while let Some((at, cue)) = cues.next_if(|(at, _)| *at < end) {
                match cue {
                    Cue::Control(c) => {
                        // a control is given at its moment, not delivered later
                        let now = self.base + nanos(*at);
                        self.inbox.deliver(now, now, Event::Control(*c));
                    }
                    Cue::Ended(why) => self.deliver(*at, Event::Ended((*why).into())),
                    Cue::MicrophoneStops => mic_on = false,
                    Cue::Click(x, y) => {
                        place = (*x, *y);
                        presses += 1;
                        held_until = at + 0.06;
                    }
                }
            }
            if self.pointer.load(Ordering::Relaxed) {
                let left = end < held_until;
                let r = PointerReading { x: place.0, y: place.1, left, right: false, left_presses: presses, right_presses: 0 };
                self.deliver(end, Event::Pointer(r));
            }
            while self.options.pictures > 0.0 && f64::from(index + 1) / self.options.pictures < end {
                index += 1;
                let at = f64::from(index) / self.options.pictures;
                if let Ok(p) = picture(self.plan.width as usize, self.plan.height as usize, index, at) {
                    self.deliver(at, Event::Picture { picture: p, screen: None });
                }
            }
            if self.plan.system_audio {
                let samples = (0..480).flat_map(|i| [beep(t + f64::from(i) / 48_000.0, 1000.0); 2]).collect();
                self.deliver(t, Event::Sound { kind: AudioKind::System, rate: 48_000, channels: 2, samples });
            }
            if self.plan.microphone.is_some() && mic_on {
                // the device takes its samples by its own clock; their times are on the system's
                let from = mic_sent;
                mic_sent = (end * mic_rate) as u64;
                let samples: Vec<f32> = (from..mic_sent).map(|i| beep(i as f64 / mic_rate, 2000.0)).collect();
                self.deliver(from as f64 / mic_rate, Event::Sound { kind: AudioKind::Microphone, rate: 48_000, channels: 1, samples });
            }
            if !self.options.real_time {
                self.inbox.deliver(self.base + nanos(end), self.base + nanos(end), Event::Tick);
            }
        }
    }
}

/// The made-up system: one Retina display, one ordinary one beside it, and a window.
pub struct Synthetic {
    pub options: Options,
    pub permissions: Permissions,
}

/// Everything allowed.
pub const ALLOWED: Permissions = Permissions { screen: Permission::Granted, microphone: Permission::Granted, camera: Permission::Granted };

impl Default for Synthetic {
    fn default() -> Self {
        Self { options: Options::default(), permissions: ALLOWED }
    }
}

impl System for Synthetic {
    fn capabilities(&self) -> Capabilities {
        Capabilities { screen: Ok(()), system_audio: Ok(()), microphone: Ok(()), pointer_track: Ok(()), camera: Ok(()) }
    }
    fn permissions(&self) -> Permissions {
        self.permissions
    }
    fn request_permission(&mut self, kind: PermissionKind) -> Result<(), String> {
        match kind {
            PermissionKind::Screen => self.permissions.screen = Permission::Granted,
            PermissionKind::Microphone => self.permissions.microphone = Permission::Granted,
            PermissionKind::Camera => self.permissions.camera = Permission::Granted,
        }
        Ok(())
    }
    fn refresh_sources(&mut self) -> Result<(), String> {
        if self.permissions.screen == Permission::Granted { Ok(()) } else { Err("screen recording is not allowed yet".into()) }
    }
    fn sources(&self) -> Sources {
        if self.permissions.screen != Permission::Granted {
            return Sources::default();
        }
        Sources {
            loading: false,
            error: None,
            displays: vec![
                DisplayInfo { id: 1, name: "Test Display".into(), frame: Area::new(0.0, 0.0, 960.0, 540.0), scale: 2.0, refresh: 60.0, main: true },
                DisplayInfo { id: 2, name: "Slow Test Display".into(), frame: Area::new(960.0, -60.0, 1280.0, 720.0), scale: 1.0, refresh: 30.0, main: false },
            ],
            windows: vec![WindowInfo { id: 7, title: "Test Window".into(), app: "Test App".into(), frame: Area::new(100.0, 80.0, 640.0, 400.0), scale: 2.0 }],
        }
    }
    fn microphones(&self) -> Vec<MicrophoneInfo> {
        vec![MicrophoneInfo { id: "test-microphone".into(), name: "Test Microphone".into() }]
    }
    fn cameras(&self) -> Vec<CameraInfo> {
        vec![CameraInfo { id: "test-camera".into(), name: "Test Camera".into(), width: 640, height: 360 }]
    }
    fn opener(&self) -> super::recorder::OpenSource<PixelBuffer> {
        let mut options = self.options.clone();
        Box::new(move |plan, inbox| {
            if plan.target == Target::Camera {
                // the cues are the screen's
                options.cues.clear();
                options.pictures = options.pictures.min(30.0);
                if options.real_time {
                    std::thread::sleep(Duration::from_secs_f64(options.camera_delay));
                }
            }
            open(plan, options, inbox)
        })
    }
}

/// A plan for tests: `width` × `height` pixels, 60 or 30 fps, both sound tracks, no countdown.
#[cfg(test)]
pub fn plan(path: &str, width: u32, height: u32, fps: u32) -> CapturePlan {
    use filmcraft_engine::capture::geometry;
    CapturePlan {
        record: true,
        target: Target::Display { id: 1 },
        screen: Area::new(0.0, 0.0, f64::from(width), f64::from(height)),
        width,
        height,
        fps,
        codec: geometry::codec_for(width, height),
        bitrate: 2_000_000,
        show_pointer: true,
        exclude_app: true,
        system_audio: true,
        system_gain_db: 0.0,
        microphone: Some(String::new()),
        microphone_gain_db: 0.0,
        countdown_seconds: 0.0,
        pointer_track: false,
        path: path.into(),
        camera: None,
    }
}
