//! macOS: displays and windows through ScreenCaptureKit, the microphone through AVFoundation, and
//! the pointer from the window server.
//!
//! Nothing here asks for permission by itself. ScreenCaptureKit shows the system's prompt when its
//! content is listed without permission, so every way in checks
//! `CGPreflightScreenCaptureAccess` (which never prompts) first; only
//! [`MacOs::request_permission`], called for a button the user pressed, asks.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, MainThreadMarker, define_class, msg_send, sel};
use objc2_app_kit::NSScreen;
use objc2_core_foundation::{CFDictionary, CFNumber, CFString, CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGDisplayCopyDisplayMode, CGDisplayMode, CGPreflightScreenCaptureAccess, CGRectMakeWithDictionaryRepresentation, kCGColorSpaceSRGB};
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_core_video::kCVImageBufferYCbCrMatrix_ITU_R_709_2;
use objc2_foundation::{NSArray, NSError, NSInteger, NSNumber, NSString};

use filmcraft_engine::capture::geometry::{Area, MIN_REGION};
use filmcraft_engine::capture::{
    AudioKind, CameraInfo, Capabilities, CapturePlan, DisplayInfo, MicrophoneInfo, Permission, PermissionKind, Permissions, Sources, Target, WindowInfo,
};

use super::backend::System;
use super::camera;
use super::microphone::{self, Microphone};
use super::pixel::PixelBuffer;
use super::pointer::Sampler;
use super::recorder::{Event, Inbox, OpenSource, Source, lock};
use super::sck_ffi::{
    self, FRAME_COMPLETE, OUTPUT_AUDIO, OUTPUT_SCREEN, SCContentFilter, SCRunningApplication, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamDelegate, SCStreamOutput, SCWindow,
};

/// How long the system may take to answer.
const ANSWER: Duration = Duration::from_secs(10);
const TOO_OLD: &str = "screen recording needs macOS 12.3 or later";
const NO_SOUND: &str = "recording system sound needs macOS 13 or later";
const NOT_ALLOWED: &str =
    "screen recording is not allowed: allow it in System Settings > Privacy & Security > Screen & System Audio Recording, then reopen the app";

fn area(r: CGRect) -> Area {
    Area::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
}

/// What an error of ScreenCaptureKit means, in words that say what to do.
fn explain(e: &NSError) -> String {
    match e.code() {
        -3801 => NOT_ALLOWED.into(),
        -3808 | -3815 => "the recorded window or display is gone".into(),
        -3817 => "recording was stopped from the menu bar".into(),
        -3821 => "the system stopped the recording".into(),
        code => format!("{} (ScreenCaptureKit {code})", e.localizedDescription()),
    }
}

// ------------------------------------------------------------------------------------- sources

/// Test builds do not contain the calls that list the screen or show a prompt: whatever a test does
/// and whatever this Mac allows its terminal, nothing real is looked at.
#[cfg(test)]
const NOT_IN_TESTS: &str = "tests never look at the real screen";

#[cfg(test)]
fn content() -> Result<Retained<SCShareableContent>, String> {
    Err(NOT_IN_TESTS.into())
}

/// The shareable content, asked for now. The only place that asks ScreenCaptureKit for it.
#[cfg(not(test))]
fn content() -> Result<Retained<SCShareableContent>, String> {
    if !sck_ffi::load() {
        return Err(TOO_OLD.into());
    }
    if !CGPreflightScreenCaptureAccess() {
        return Err(NOT_ALLOWED.into());
    }
    /// An object on its way from the callback's thread.
    struct Sent(Result<Retained<SCShareableContent>, String>);
    // SAFETY: SCShareableContent is an immutable snapshot (displays, windows, applications), used
    // by one thread at a time: the callback hands it over and keeps nothing.
    unsafe impl Send for Sent {}
    let (tx, rx) = mpsc::channel::<Sent>();
    let handler = RcBlock::new(move |content: *mut SCShareableContent, error: *mut NSError| {
        // SAFETY: the system passes a valid content object or null, and a valid error or null.
        let answer = match (unsafe { Retained::retain(content) }, unsafe { error.as_ref() }) {
            (Some(c), _) => Ok(c),
            (None, Some(e)) => Err(explain(e)),
            (None, None) => Err("the system gave no list of displays".into()),
        };
        let _ = tx.send(Sent(answer));
    });
    // SAFETY: the block has the documented signature and may run on any thread: it only retains
    // what it is given and sends it on.
    unsafe { SCShareableContent::get(true, true, &handler) };
    rx.recv_timeout(ANSWER).map_err(|_| "the system did not answer".to_string())?.0
}

/// Pixels per point and refresh rate of a display.
fn display_mode(id: u32) -> (f64, f64) {
    let Some(mode) = CGDisplayCopyDisplayMode(id) else { return (1.0, 0.0) };
    let (points, pixels) = (CGDisplayMode::width(Some(&mode)), CGDisplayMode::pixel_width(Some(&mode)));
    let scale = if points > 0 && pixels > 0 { pixels as f64 / points as f64 } else { 1.0 };
    (scale, CGDisplayMode::refresh_rate(Some(&mode)))
}

/// The names the system shows for the displays, by display id (main thread only).
fn display_names() -> Vec<(u32, String)> {
    let Some(mtm) = MainThreadMarker::new() else { return Vec::new() };
    let key = NSString::from_str("NSScreenNumber");
    NSScreen::screens(mtm)
        .iter()
        .filter_map(|s| {
            let id = s.deviceDescription().objectForKey(&key)?.downcast::<NSNumber>().ok()?.as_u32();
            Some((id, s.localizedName().to_string()))
        })
        .collect()
}

/// List `content` for the source menu. This app's own windows are left out.
fn list(content: &SCShareableContent, names: &[(u32, String)]) -> Sources {
    let displays: Vec<DisplayInfo> = content
        .displays()
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let id = d.display_id();
            let (scale, refresh) = display_mode(id);
            let frame = area(d.frame());
            let name = names.iter().find(|n| n.0 == id).map_or_else(|| format!("Display {}", i + 1), |n| n.1.clone());
            DisplayInfo { id, name, frame, scale, refresh, main: frame.x == 0.0 && frame.y == 0.0 }
        })
        .collect();
    let own = std::process::id() as libc::pid_t;
    let windows = content
        .windows()
        .iter()
        .filter_map(|w| {
            let app = w.owning_application()?;
            let frame = area(w.frame());
            // layer 0 is where ordinary windows are: no menus, no Dock, no desktop
            if w.window_layer() != 0 || app.process_id() == own || frame.width < MIN_REGION || frame.height < MIN_REGION {
                return None;
            }
            let (cx, cy) = (frame.x + frame.width / 2.0, frame.y + frame.height / 2.0);
            let on = displays.iter().find(|d| cx >= d.frame.x && cx < d.frame.x + d.frame.width && cy >= d.frame.y && cy < d.frame.y + d.frame.height);
            let title = w.title().map(|t| t.to_string()).unwrap_or_default();
            Some(WindowInfo { id: w.window_id(), title, app: app.application_name().to_string(), frame, scale: on.map_or(1.0, |d| d.scale) })
        })
        .collect();
    Sources { loading: false, error: None, displays, windows }
}

// ------------------------------------------------------------------------------------- the stream

struct Ivars {
    inbox: Inbox<PixelBuffer>,
    status_key: Option<&'static CFString>,
    /// Where a window is on screen comes with each of its pictures (macOS 13.1).
    screen_key: Option<&'static CFString>,
    /// The user has been told that the system's sound cannot be read.
    unread: AtomicBool,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class implements no Drop.
    #[unsafe(super(NSObject))]
    #[name = "SutraScreenOutput"]
    #[ivars = Ivars]
    struct Output;

    unsafe impl NSObjectProtocol for Output {}

    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        unsafe fn received(&self, _: &SCStream, sample: &CMSampleBuffer, kind: NSInteger) {
            // no panic may reach ScreenCaptureKit
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match kind {
                OUTPUT_SCREEN => self.picture(sample),
                OUTPUT_AUDIO => self.sound(sample),
                _ => {}
            }));
        }
    }

    unsafe impl SCStreamDelegate for Output {
        #[unsafe(method(stream:didStopWithError:))]
        unsafe fn stopped(&self, _: &SCStream, error: &NSError) {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let now = super::host_time();
                self.ivars().inbox.deliver(now, now, Event::Ended(explain(error)));
            }));
        }
    }
);

// SAFETY: the instance variables are only read after creation; the inbox is made to be shared
// between threads and the keys are immortal constant strings.
unsafe impl Send for Output {}
// SAFETY: as above.
unsafe impl Sync for Output {}

impl Output {
    fn new(ivars: Ivars) -> Retained<Self> {
        let this: Allocated<Self> = Self::alloc();
        let this = this.set_ivars(ivars);
        // SAFETY: NSObject's designated initialiser.
        unsafe { msg_send![super(this), init] }
    }

    fn picture(&self, sample: &CMSampleBuffer) {
        let v = self.ivars();
        // SAFETY: a valid sample buffer; nothing is created. The array holds one dictionary per
        // sample, from strings to property lists.
        let attachments = unsafe { sample.sample_attachments_array(false) };
        // SAFETY: as documented for this function: the elements are CFDictionaries.
        let info = attachments
            .as_ref()
            .and_then(|a| (a.count() > 0).then(|| unsafe { a.value_at_index(0).cast::<CFDictionary<CFString, CFType>>().as_ref() }))
            .flatten();
        let status = info.zip(v.status_key).and_then(|(d, k)| d.get(k)).and_then(|n| n.downcast_ref::<CFNumber>().and_then(CFNumber::as_i64));
        if status.is_some_and(|s| s != FRAME_COMPLETE) {
            return;
        }
        // SAFETY: a valid sample buffer; the image is retained.
        let Some(image) = (unsafe { sample.image_buffer() }) else { return };
        let screen = info.zip(v.screen_key).and_then(|(d, k)| d.get(k)).and_then(|r| {
            let mut rect = CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: 0.0, height: 0.0 } };
            let r = r.downcast_ref::<CFDictionary>()?;
            // SAFETY: `r` is a dictionary and `rect` a valid out-pointer; anything that is not a
            // rectangle gives false.
            let ok = unsafe { CGRectMakeWithDictionaryRepresentation(Some(r), &mut rect) };
            (ok && rect.size.width > 0.0 && rect.size.height > 0.0).then(|| area(rect))
        });
        // SAFETY: a valid sample buffer.
        let Some(at) = super::nanoseconds(unsafe { sample.presentation_time_stamp() }) else { return };
        v.inbox.deliver(at, super::host_time(), Event::Picture { picture: PixelBuffer::new(image), screen });
    }

    fn sound(&self, sample: &CMSampleBuffer) {
        // SAFETY: a valid sample buffer.
        let Some(at) = super::nanoseconds(unsafe { sample.presentation_time_stamp() }) else { return };
        let Some(s) = super::sound::samples(sample) else {
            // the track would be silent without a word
            if !self.ivars().unread.swap(true, Ordering::Relaxed) {
                let what = "the system's sound comes in a form that cannot be read: silence is being recorded on its track";
                self.ivars().inbox.deliver(at, super::host_time(), Event::Warning(what.into()));
            }
            return;
        };
        let event = Event::Sound { kind: AudioKind::System, rate: s.rate, channels: s.channels, samples: s.data };
        self.ivars().inbox.deliver(at, super::host_time(), event);
    }
}

/// An open screen, with its microphone and pointer readings.
struct Stream {
    stream: Retained<SCStream>,
    /// The stream does not retain its delegate.
    _output: Retained<Output>,
    _microphone: Option<Microphone>,
    pointer: Option<Sampler>,
    inbox: Inbox<PixelBuffer>,
}

impl Source for Stream {
    fn now(&self) -> i64 {
        super::host_time()
    }
    fn set_pointer(&mut self, on: bool) {
        self.pointer = None;
        if on {
            match Sampler::start(self.inbox.clone()) {
                Ok(s) => self.pointer = Some(s),
                Err(e) => {
                    let now = super::host_time();
                    self.inbox.deliver(now, now, Event::Warning(format!("the pointer track is not being saved: {e}")));
                }
            }
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let (tx, rx) = mpsc::channel::<()>();
        let done = RcBlock::new(move |_: *mut NSError| {
            let _ = tx.send(());
        });
        // SAFETY: the block takes the (nullable) error the method documents and only sends on a
        // channel. Stopping a stream that already stopped reports an error, which is fine.
        unsafe { self.stream.stop(Some(&done)) };
        // the output must outlive the last call into it
        if rx.recv_timeout(Duration::from_secs(3)).is_err() {
            log::warn!("the screen stream did not stop in time");
        }
    }
}

/// What to record, as ScreenCaptureKit wants it, with the part of a display to cut out.
fn filter(content: &SCShareableContent, plan: &CapturePlan) -> Result<(Retained<SCContentFilter>, Option<CGRect>), String> {
    let (display, cut) = match plan.target {
        Target::Window { id } => {
            let w = content.windows().iter().find(|w| w.window_id() == id).ok_or("that window is no longer open")?;
            return Ok((SCContentFilter::with_window(SCContentFilter::alloc(), &w), None));
        }
        Target::Display { id } => (id, None),
        Target::Region { display, area: a } => {
            (display, Some(CGRect { origin: CGPoint { x: a.x, y: a.y }, size: CGSize { width: a.width, height: a.height } }))
        }
        Target::Camera => return Err("the camera is not on the screen".into()),
    };
    let d = content.displays().iter().find(|d| d.display_id() == display).ok_or("that display is no longer connected")?;
    let own = std::process::id() as libc::pid_t;
    let excluded: Vec<Retained<SCRunningApplication>> =
        if plan.exclude_app { content.applications().iter().filter(|a| a.process_id() == own).collect() } else { Vec::new() };
    let none = NSArray::<SCWindow>::new();
    Ok((SCContentFilter::with_display(SCContentFilter::alloc(), &d, &NSArray::from_retained_slice(&excluded), &none), cut))
}

fn configuration(plan: &CapturePlan, cut: Option<CGRect>) -> Retained<SCStreamConfiguration> {
    let c = SCStreamConfiguration::new();
    c.set_width(plan.width as usize);
    c.set_height(plan.height as usize);
    c.set_minimum_frame_interval(CMTime { value: 1, timescale: plan.fps.max(1) as i32, flags: CMTimeFlags::Valid, epoch: 0 });
    c.set_pixel_format(super::pixel::NV12_VIDEO);
    c.set_scales_to_fit(true);
    c.set_shows_cursor(plan.show_pointer);
    c.set_queue_depth(8);
    // SAFETY: reading immutable framework constants.
    unsafe {
        c.set_color_space_name(kCGColorSpaceSRGB);
        c.set_color_matrix(kCVImageBufferYCbCrMatrix_ITU_R_709_2);
    }
    if let Some(r) = cut {
        c.set_source_rect(r);
    }
    if plan.system_audio && system_sound().is_ok() {
        c.set_captures_audio(true);
        c.set_sample_rate(48_000);
        c.set_channel_count(2);
        // the editor's own playback is not part of what is recorded
        c.set_excludes_current_process_audio(true);
    }
    c
}

fn system_sound() -> Result<(), String> {
    if sck_ffi::has(c"SCStreamConfiguration", sel!(setCapturesAudio:)) { Ok(()) } else { Err(NO_SOUND.into()) }
}

/// Open the screen (and microphone) of `plan`. Runs on the recorder's thread, which may wait.
fn open(plan: &CapturePlan, inbox: Inbox<PixelBuffer>) -> Result<Box<dyn Source>, String> {
    let content = content()?;
    let (filter, cut) = filter(&content, plan)?;
    let configuration = configuration(plan, cut);
    let window = matches!(plan.target, Target::Window { .. });
    let output = Output::new(Ivars {
        inbox: inbox.clone(),
        status_key: sck_ffi::constant(c"SCStreamFrameInfoStatus"),
        screen_key: window.then(|| sck_ffi::constant(c"SCStreamFrameInfoScreenRect")).flatten(),
        unread: AtomicBool::new(false),
    });
    // SAFETY: the delegate is kept alongside the stream in `Stream` and outlives it (Drop stops
    // the stream first).
    let stream = unsafe { SCStream::with_filter(SCStream::alloc(), &filter, &configuration, Some(ProtocolObject::from_ref(&*output))) };
    let screen_queue = dispatch2::DispatchQueue::new("screen-recorder.picture", None);
    let sound_queue = dispatch2::DispatchQueue::new("screen-recorder.sound", None);
    // SAFETY: the output accepts calls on any queue: it is Sync and only posts to the inbox.
    unsafe {
        stream.add_output(ProtocolObject::from_ref(&*output), OUTPUT_SCREEN, Some(&screen_queue)).map_err(|e| explain(&e))?;
        if plan.system_audio {
            system_sound()?;
            stream.add_output(ProtocolObject::from_ref(&*output), OUTPUT_AUDIO, Some(&sound_queue)).map_err(|e| explain(&e))?;
        }
    }
    // the microphone first: a device that cannot be opened is known before the screen is recorded
    let microphone = plan.microphone.as_deref().map(|id| Microphone::open(id, inbox.clone())).transpose().map_err(|e| format!("microphone: {e}"))?;
    let (tx, rx) = mpsc::channel::<Option<String>>();
    let started = RcBlock::new(move |error: *mut NSError| {
        // SAFETY: the system passes a valid error or null.
        let _ = tx.send(unsafe { error.as_ref() }.map(explain));
    });
    // from here on dropping the value stops the stream
    let source = Stream { stream, _output: output, _microphone: microphone, pointer: None, inbox };
    // SAFETY: the block takes the (nullable) error the method documents and only sends on a channel.
    unsafe { source.stream.start(Some(&started)) };
    match rx.recv_timeout(ANSWER) {
        Ok(None) => Ok(Box::new(source)),
        Ok(Some(e)) => Err(e),
        Err(_) => Err("the system did not start the recording".into()),
    }
}

// ------------------------------------------------------------------------------------- the system

/// macOS as a [`System`].
#[derive(Default)]
pub struct MacOs {
    sources: Arc<Mutex<Sources>>,
    /// The user answered the prompt or was sent to System Settings.
    asked: bool,
    microphones: Mutex<Option<(Instant, Vec<MicrophoneInfo>)>>,
    cameras: Mutex<Option<(Instant, Vec<CameraInfo>)>>,
}

impl System for MacOs {
    fn capabilities(&self) -> Capabilities {
        if !sck_ffi::load() {
            return Capabilities::unavailable(TOO_OLD);
        }
        Capabilities { screen: Ok(()), system_audio: system_sound(), microphone: Ok(()), pointer_track: Ok(()), camera: Ok(()) }
    }

    fn permissions(&self) -> Permissions {
        let screen = match (CGPreflightScreenCaptureAccess(), self.asked) {
            (true, _) => Permission::Granted,
            (false, true) => Permission::Denied,
            (false, false) => Permission::NotAsked,
        };
        Permissions { screen, microphone: microphone::permission(), camera: camera::permission() }
    }

    #[cfg(test)]
    fn request_permission(&mut self, _: PermissionKind) -> Result<(), String> {
        Err(NOT_IN_TESTS.into())
    }
    #[cfg(not(test))]
    fn request_permission(&mut self, kind: PermissionKind) -> Result<(), String> {
        match kind {
            PermissionKind::Screen => {
                self.asked = true;
                objc2_core_graphics::CGRequestScreenCaptureAccess();
                Ok(())
            }
            PermissionKind::Microphone => microphone::request(),
            PermissionKind::Camera => camera::request(),
        }
    }

    fn refresh_sources(&mut self) -> Result<(), String> {
        if !CGPreflightScreenCaptureAccess() {
            return Err(NOT_ALLOWED.into());
        }
        {
            let mut s = lock(&self.sources);
            if s.loading {
                return Ok(());
            }
            s.loading = true;
        }
        let (names, sources) = (display_names(), self.sources.clone());
        let body = move || {
            let listed = std::panic::catch_unwind(|| content().map(|c| list(&c, &names)));
            let mut s = lock(&sources);
            match listed.unwrap_or_else(|_| Err("listing the displays failed".into())) {
                Ok(new) => *s = new,
                Err(e) => (s.loading, s.error) = (false, Some(e)),
            }
        };
        std::thread::Builder::new().name("screen sources".into()).spawn(body).map(|_| ()).map_err(|e| {
            lock(&self.sources).loading = false;
            e.to_string()
        })
    }

    fn sources(&self) -> Sources {
        lock(&self.sources).clone()
    }

    fn microphones(&self) -> Vec<MicrophoneInfo> {
        // asked for every frame by the panel; devices come and go rarely
        let mut cached = lock(&self.microphones);
        match &*cached {
            Some((at, list)) if at.elapsed() < Duration::from_secs(3) => list.clone(),
            _ => {
                let list = microphone::list();
                *cached = Some((Instant::now(), list.clone()));
                list
            }
        }
    }

    fn cameras(&self) -> Vec<CameraInfo> {
        let mut cached = lock(&self.cameras);
        match &*cached {
            Some((at, list)) if at.elapsed() < Duration::from_secs(3) => list.clone(),
            _ => {
                let list = camera::list();
                *cached = Some((Instant::now(), list.clone()));
                list
            }
        }
    }

    fn opener(&self) -> OpenSource<PixelBuffer> {
        Box::new(|plan, inbox| if plan.target == Target::Camera { camera::open(plan, inbox) } else { open(plan, inbox) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real system in a test build: it cannot list the screen, open it or ask for anything.
    #[test]
    fn a_test_build_cannot_look_at_the_real_screen() {
        assert_eq!(content().map(|_| ()).unwrap_err(), NOT_IN_TESTS);
        let mut m = MacOs::default();
        assert_eq!(m.request_permission(PermissionKind::Screen).unwrap_err(), NOT_IN_TESTS);
        assert_eq!(m.request_permission(PermissionKind::Microphone).unwrap_err(), NOT_IN_TESTS);
        let plan = super::super::synthetic::plan("/nonexistent/x.mov", 320, 240, 30);
        assert_eq!(open(&plan, Inbox::default()).err().as_deref(), Some(NOT_IN_TESTS));
        assert!(m.sources().displays.is_empty() && m.sources().windows.is_empty());
    }
}
