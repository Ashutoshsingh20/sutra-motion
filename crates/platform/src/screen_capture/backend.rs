//! The engine's [`ScreenRecorder`], on top of a [`System`] (macOS, or a made-up one).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use filmcraft_engine::capture::{
    CameraInfo, Capabilities, CapturePlan, MicrophoneInfo, Permission, PermissionKind, Permissions, Phase, Preview, START_BYTES, ScreenRecorder, Sources,
    Status, Target,
};

use super::pixel::PixelBuffer;
use super::recorder::{Begins, Control, Handle, OpenSource, Start};
use super::writer::MovieWriter;

/// The operating system's side: what exists, what is allowed, and how to open a source.
pub trait System: Send {
    fn capabilities(&self) -> Capabilities;
    fn permissions(&self) -> Permissions;
    /// May show the system's prompt.
    fn request_permission(&mut self, kind: PermissionKind) -> Result<(), String>;
    fn refresh_sources(&mut self) -> Result<(), String>;
    fn sources(&self) -> Sources;
    fn microphones(&self) -> Vec<MicrophoneInfo>;
    fn cameras(&self) -> Vec<CameraInfo>;
    /// Opens a plan's source, screen or camera; runs on the recorder's thread.
    fn opener(&self) -> OpenSource<PixelBuffer>;
}

pub struct Recorder<S> {
    system: S,
    running: Option<Handle<PixelBuffer>>,
    /// The camera recorded beside it, into a movie of its own.
    camera: Option<Handle<PixelBuffer>>,
    /// The end of the last recording, until it is taken.
    result: Option<Status>,
    /// How long a picture may wait for the encoder: short for a live screen.
    patience: Duration,
    free_space: fn(&Path) -> Option<u64>,
}

impl<S: System> Recorder<S> {
    pub fn new(system: S) -> Self {
        Self { system, running: None, camera: None, result: None, patience: Duration::from_millis(100), free_space: super::free_space }
    }

    /// Let pictures wait for the encoder: for a source that does not run by the clock.
    pub fn patient(mut self) -> Self {
        self.patience = Duration::from_secs(10);
        self
    }

    fn control(&self, c: Control) -> Result<(), String> {
        let Some(h) = self.running.as_ref().filter(|h| !h.is_over()) else { return Err("nothing is being recorded".into()) };
        // both movies take it at the same moment, so they stay in step
        let now = super::host_time();
        h.control(c, now);
        if let Some(camera) = &self.camera {
            camera.control(c, now);
        }
        Ok(())
    }

    /// Whether the camera goes on although what it accompanied ended by itself.
    fn end_camera(&self, keep: bool) {
        if let Some(camera) = self.camera.as_ref().filter(|c| !c.is_over()) {
            camera.control(Control::Stop(keep), super::host_time());
        }
    }

    /// Keep the result of a recording that ended, once its camera movie is complete too.
    fn settle(&mut self) {
        if !self.running.as_ref().is_some_and(Handle::is_over) {
            return;
        }
        if self.camera.as_ref().is_some_and(|c| !c.is_over()) {
            let kept = self.running.as_ref().is_some_and(|h| h.status().finished.is_some());
            self.end_camera(kept);
            return;
        }
        if let Some(mut h) = self.running.take() {
            h.join(Duration::from_secs(1));
            let mut s = h.status();
            if let Some(mut camera) = self.camera.take() {
                camera.join(Duration::from_secs(1));
                add_camera(&mut s, &camera.status());
            }
            if matches!(s.phase, Phase::Finished | Phase::Failed) {
                self.result = Some(s);
            }
        }
    }
}

/// Tells in `status` what became of the camera recorded beside it.
fn add_camera(status: &mut Status, camera: &Status) {
    if let Some(why) = camera.error.as_ref().or(camera.ended.as_ref()) {
        status.warnings.push(format!("the camera is not being recorded: {why}"));
    }
    status.bytes += camera.bytes;
    status.dropped += camera.dropped;
    if let (Some(finished), Some(camera)) = (status.finished.as_mut(), &camera.finished) {
        finished.bytes += camera.bytes;
        finished.camera = Some(camera.path.clone());
    }
}

impl<S: System> ScreenRecorder for Recorder<S> {
    fn capabilities(&self) -> Capabilities {
        self.system.capabilities()
    }
    fn permissions(&self) -> Permissions {
        self.system.permissions()
    }
    fn request_permission(&mut self, kind: PermissionKind) -> Result<(), String> {
        self.system.request_permission(kind)
    }
    fn refresh_sources(&mut self) -> Result<(), String> {
        self.system.refresh_sources()
    }
    fn sources(&self) -> Sources {
        self.system.sources()
    }
    fn microphones(&self) -> Vec<MicrophoneInfo> {
        self.system.microphones()
    }
    fn cameras(&self) -> Vec<CameraInfo> {
        self.system.cameras()
    }
    fn camera_preview(&self) -> Option<Arc<Preview>> {
        self.camera.as_ref().and_then(Handle::preview)
    }

    fn start(&mut self, plan: CapturePlan) -> Result<(), String> {
        self.settle();
        // refused here as well as in the commands: nothing opens a source without permission, so
        // the system never has a reason to ask by itself
        let allowed = self.system.permissions();
        if plan.target != Target::Camera && allowed.screen != Permission::Granted {
            return Err("screen recording is not allowed".into());
        }
        if plan.microphone.is_some() && allowed.microphone != Permission::Granted {
            return Err("microphone access is not allowed".into());
        }
        if plan.camera.is_some() && allowed.camera != Permission::Granted {
            return Err("camera access is not allowed".into());
        }
        if let Some(mut h) = self.running.take() {
            if h.status().phase.is_recording() {
                self.running = Some(h);
                return Err("a recording is in progress".into());
            }
            // a preview makes way for the recording
            h.control(Control::Stop(false), super::host_time());
            self.end_camera(false);
            h.join(Duration::from_secs(3));
            if let Some(mut camera) = self.camera.take() {
                camera.join(Duration::from_secs(3));
            }
        }
        if plan.record && (self.free_space)(Path::new(&plan.path)).is_some_and(|f| f < START_BYTES) {
            return Err("there is less than 1 GB free on the disk recordings are saved to".into());
        }
        self.result = None;
        let (patience, free_space) = (self.patience, self.free_space);
        let start =
            |plan: CapturePlan, begins, open| Handle::start(plan, begins, open, Box::new(move |plan| MovieWriter::new(plan, patience)), Box::new(free_space));
        let (begins, camera) = match plan.camera_movie() {
            Some(movie) => {
                // the camera first: it takes longest to open, and it waits for the screen to begin
                let moment = Start::default();
                let begins = if movie.record { Begins::Follows(moment.clone()) } else { Begins::Alone };
                (Begins::Leads(moment), Some(start(movie, begins, self.system.opener())?))
            }
            None => (Begins::Alone, None),
        };
        self.camera = camera;
        match start(plan, begins, self.system.opener()) {
            Ok(handle) => self.running = Some(handle),
            Err(e) => {
                self.end_camera(false);
                self.camera = None;
                return Err(e);
            }
        }
        Ok(())
    }

    fn pause(&mut self) -> Result<(), String> {
        self.control(Control::Pause)
    }
    fn resume(&mut self) -> Result<(), String> {
        self.control(Control::Resume)
    }
    fn stop(&mut self, keep: bool) -> Result<(), String> {
        self.control(Control::Stop(keep))
    }

    fn status(&mut self) -> Status {
        self.settle();
        match (&self.running, &self.result) {
            (Some(h), _) => {
                let mut status = h.status();
                if let Some(camera) = &self.camera {
                    // the screen's movie may be complete before the camera's: the recording ends with both
                    if h.is_over() && !camera.is_over() {
                        status.phase = Phase::Finishing;
                        status.finished = None;
                    }
                    add_camera(&mut status, &camera.status());
                }
                status
            }
            (None, Some(r)) => r.clone(),
            (None, None) => Status::default(),
        }
    }
    fn preview(&self) -> Option<Arc<Preview>> {
        self.running.as_ref().and_then(Handle::preview)
    }
    fn acknowledge(&mut self) {
        self.result = None;
    }

    fn shut_down(&mut self, limit: Duration) -> bool {
        let Some(mut h) = self.running.take() else { return true };
        h.control(Control::Stop(true), super::host_time());
        self.end_camera(true);
        let t0 = std::time::Instant::now();
        let mut done = h.join(limit);
        if let Some(mut camera) = self.camera.take() {
            done &= camera.join(limit.saturating_sub(t0.elapsed()).max(Duration::from_millis(500)));
        }
        if !done {
            log::error!("a screen recording was still being completed at exit; it opens up to its last fragment");
        }
        done
    }
}

impl<S> Drop for Recorder<S> {
    fn drop(&mut self) {
        if let Some(h) = self.running.take() {
            h.control(Control::Stop(true), super::host_time());
            if let Some(mut camera) = self.camera.take() {
                camera.control(Control::Stop(true), super::host_time());
                camera.join(Duration::from_secs(10));
            }
            let mut h = h;
            h.join(Duration::from_secs(10));
        }
    }
}
