# ADR 0003: screen recording FFI in `crates/platform`

- **Status:** proposed (2026-12-27)
- **Requirements:** CAP-01, CAP-02, CAP-03, CAP-05, MAC-02, MAC-03, MAC-05, FX-01, FX-03

## Context

Recording the screen needs ScreenCaptureKit, a movie writer and the microphone: Objective-C APIs, so
`unsafe` Rust. [ADR 0001](0001-platform-ffi.md) allows that in `crates/platform` only.

## Decision

`crates/platform/src/screen_capture` implements the engine's `capture::ScreenRecorder`. Only its FFI
modules (`macos`, `microphone`, `pixel`, `sck_ffi`, `sound`, `writer`, and two functions of the module
root) allow `unsafe`; the state machine (`recorder`, `clock`, `audio`) has none and runs in tests on
every system. The rules of ADR 0001 apply.

1. **ScreenCaptureKit is loaded at run time.** It came with macOS 12.3 and the app runs from 11. The
   `objc2-screen-capture-kit` crate links the framework, which puts an `LC_LOAD_DYLIB` for it into
   every binary that contains this crate; those no longer start on macOS 11 to 12.2. `ld` ignores a
   weak-link request from an object file, so a library cannot soften that by itself. `sck_ffi`
   therefore loads the framework and declares the few classes used; a test compares each declaration
   with the framework's own method types.
2. **AVAssetWriter writes the file**, a QuickTime movie in two-second fragments with uncompressed
   sound, one track per source. A recording cut off by a crash opens up to its last whole fragment.
   AVFoundation raises Objective-C exceptions on misuse; `objc2-exception-helper` (Zlib, Apache-2.0
   or MIT) turns them into errors.
3. **The recording clock is the system's monotonic clock without the pauses.** Every picture, sound
   buffer and pointer reading is placed by when it was captured, not when it arrived. Pictures go on
   a constant frame rate grid. A microphone's own clock drifts, so its buffers are stretched by at
   most one sample in 256 to keep it within about a millisecond.
4. **Nothing asks for permission by itself.** ScreenCaptureKit prompts when its content is listed
   without permission, so one function lists it and checks `CGPreflightScreenCaptureAccess` first.
   Test builds do not contain that call.
5. **The pointer track uses no event tap.** It polls the window server's pointer position, button
   state and press counters, which needs neither Accessibility nor Input Monitoring access and cannot
   see keystrokes. It runs only while a recording that saves a track is running.
6. **Headless sessions have no recorder.** The CLI and headless agents cannot record: there would be
   no window to show the recording indicator in.

## Consequences

- The FFI against a live screen and microphone can only be checked by a person on a Mac that allows
  it. Everything after the system's callbacks is tested with a made-up source
  (`screen_capture::synthetic`, `FILMCRAFT_SYNTHETIC_CAPTURE=1` in the app).
- Uncompressed sound takes 17 MB a minute for system sound and 9 MB for a microphone.
