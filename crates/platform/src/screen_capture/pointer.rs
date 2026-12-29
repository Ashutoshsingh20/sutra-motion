//! Reads where the pointer is and whether a mouse button is down, for the optional pointer track.
//!
//! The readings come from the window server's current state, which any app may ask for: there is no
//! event tap or global event monitor here, so macOS asks for neither Accessibility nor Input
//! Monitoring access, and keystrokes cannot be seen. The reading thread exists only while a
//! recording that saves a pointer track is running (not during its countdown or a pause).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use objc2_core_graphics::{CGEvent, CGEventSource, CGEventSourceStateID, CGEventType, CGMouseButton};

use super::pixel::PixelBuffer;
use super::recorder::{Event, Inbox, PointerReading};

/// 125 readings a second: a short tap still shows in the press counters between two of them.
const INTERVAL: Duration = Duration::from_millis(8);

/// The pointer now.
fn read() -> Option<PointerReading> {
    let state = CGEventSourceStateID::CombinedSessionState;
    let event = CGEvent::new(None)?;
    let at = CGEvent::location(Some(&event));
    Some(PointerReading {
        x: at.x,
        y: at.y,
        left: CGEventSource::button_state(state, CGMouseButton::Left),
        right: CGEventSource::button_state(state, CGMouseButton::Right),
        left_presses: CGEventSource::counter_for_event_type(state, CGEventType::LeftMouseDown),
        right_presses: CGEventSource::counter_for_event_type(state, CGEventType::RightMouseDown),
    })
}

/// The reading thread; dropping it ends it.
pub struct Sampler {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Sampler {
    pub fn start(inbox: Inbox<PixelBuffer>) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let body = move || {
            while !stopped.load(Ordering::Relaxed) && !inbox.is_closed() {
                if let Some(r) = read() {
                    let now = super::host_time();
                    inbox.deliver(now, now, Event::Pointer(r));
                }
                std::thread::sleep(INTERVAL);
            }
        };
        let thread = std::thread::Builder::new().name("pointer track".into()).spawn(body).map_err(|e| e.to_string())?;
        Ok(Self { stop, thread: Some(thread) })
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
