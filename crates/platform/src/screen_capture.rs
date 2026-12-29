//! Screen recording: the desktop app's [`ScreenRecorder`](filmcraft_engine::capture::ScreenRecorder).
//!
//! | module | what | `unsafe` |
//! |---|---|---|
//! | `clock`, `audio` | recording time without pauses, the picture grid, sound kept in step | no |
//! | `recorder` | the state machine and its thread, over a source, a writer and a picture type | no |
//! | `writer` | the movie file (AVAssetWriter, fragmented) | yes |
//! | `pixel`, `sound` | CoreVideo pictures and CoreMedia samples | yes |
//! | `sck_ffi`, `macos`, `microphone`, `camera`, `pointer` | ScreenCaptureKit, AVFoundation, the window server | yes |
//! | `synthetic` | a made-up screen and microphone, for tests and for trying the recorder | no |
//! | `backend` | the engine's trait on top of all that | no |
//!
//! See docs/adr/0003-screen-capture.md for why the pieces are cut this way.

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod audio;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod clock;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod recorder;
#[cfg(test)]
mod recorder_tests;

#[cfg(target_os = "macos")]
mod backend;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod camera;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod macos;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod microphone;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod pixel;
#[cfg(target_os = "macos")]
mod pointer;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod sck_ffi;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod sound;
#[cfg(target_os = "macos")]
pub mod synthetic;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod writer;

#[cfg(target_os = "macos")]
pub use recorder::Control;

/// This Mac's screen recorder. `None` on other systems.
#[cfg(target_os = "macos")]
pub fn recorder() -> Option<Box<dyn filmcraft_engine::capture::ScreenRecorder>> {
    Some(Box::new(backend::Recorder::new(macos::MacOs::default())))
}
#[cfg(not(target_os = "macos"))]
pub fn recorder() -> Option<Box<dyn filmcraft_engine::capture::ScreenRecorder>> {
    None
}

/// A recorder of a made-up screen ([`synthetic`]): real movie files, but nothing real in them.
#[cfg(target_os = "macos")]
pub fn synthetic_recorder(options: synthetic::Options) -> Box<dyn filmcraft_engine::capture::ScreenRecorder> {
    let real_time = options.real_time;
    let r = backend::Recorder::new(synthetic::Synthetic { options, ..Default::default() });
    Box::new(if real_time { r } else { r.patient() })
}

/// Nanoseconds of the system's monotonic clock, the one CoreMedia calls host time. It stands still
/// while the computer sleeps, so a recording has no gap there.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn host_time() -> i64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: a valid clock id and a valid out-pointer.
    if unsafe { libc::clock_gettime(libc::CLOCK_UPTIME_RAW, &mut t) } != 0 {
        return 0;
    }
    t.tv_sec.saturating_mul(recorder::SECOND).saturating_add(t.tv_nsec)
}

/// A CoreMedia time in nanoseconds; `None` unless it is a number.
#[cfg(target_os = "macos")]
fn nanoseconds(t: objc2_core_media::CMTime) -> Option<i64> {
    use objc2_core_media::CMTimeFlags;
    let (value, scale, flags) = (t.value, t.timescale, t.flags);
    let odd = CMTimeFlags::PositiveInfinity.0 | CMTimeFlags::NegativeInfinity.0 | CMTimeFlags::Indefinite.0;
    if flags.0 & CMTimeFlags::Valid.0 == 0 || flags.0 & odd != 0 || scale <= 0 {
        return None;
    }
    i64::try_from(i128::from(value) * i128::from(recorder::SECOND) / i128::from(scale)).ok()
}

/// Bytes free for this user on the disk `path` is (or will be) on.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn free_space(path: &std::path::Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt as _;
    let folder = path.ancestors().skip(1).find(|p| p.is_dir())?;
    let folder = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    // SAFETY: an all-zero statvfs is a valid value of a plain structure.
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a valid C string and a valid out-pointer.
    if unsafe { libc::statvfs(folder.as_ptr(), &mut s) } != 0 {
        return None;
    }
    Some(u64::from(s.f_bavail).saturating_mul(s.f_frsize))
}

#[cfg(all(test, target_os = "macos"))]
mod movie_tests;
