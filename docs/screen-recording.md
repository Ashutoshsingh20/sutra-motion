# Screen recording and zooms

Window ▸ Screen Recording records a display, a window or part of a display, with optional system
sound, microphone and camera, and imports the result. Commands: `capture.*` and `zoom.*`
(`crates/engine/src/capture.rs`, `auto_zoom.rs`). The recorder is
`crates/platform/src/screen_capture` ([ADR 0003](adr/0003-screen-capture.md)).

| | |
|---|---|
| Needs | macOS 12.3; system sound macOS 13. Older systems show the reason and stay disabled |
| File | `<name> <n>.mov`: H.264 (H.265 above 4096 × 2304) at a constant 30 or 60 fps, 24-bit 48 kHz sound, system sound and microphone on separate tracks |
| Saved to | Project Settings ▸ Scratch Disks ▸ Captured, else beside the project, else the data folder |
| While recording | `<movie>.recording` stands beside the movie; if the app stops, the panel offers the movie at the next launch |
| Pointer track | off by default; `<name> <n>.pointer.json`: positions and mouse clicks inside the recording, never keystrokes |
| Ends by itself | when the source goes away, permission is withdrawn, or less than 512 MB is free; the file is completed first |

Zooms are ordinary Position and Scale keyframes. `zoom.suggest` proposes them from the pointer
track, `zoom.accept` / `zoom.reject` answer one proposal or all, `zoom.auto` applies them at once and
`zoom.add` puts one at the playhead on any clip. Motion the user animated by hand is left alone.

## The camera

Record the camera puts a camera's picture into a movie of its own, `<name> <n> camera.mov`, at up to 1920 × 1080 and
30 fps. Both movies start, pause and stop at the same moments. With Add to the timeline, the camera goes on a track above
the screen recording, in the chosen corner, as a circle, a rounded or a plain rectangle: an ordinary clip with Motion and an
Opacity mask, to move, resize or delete. Source ▸ Camera records the camera alone, with the microphone; that needs no
screen permission.

A camera that fails or is unplugged ends its own movie; the screen recording goes on and the panel says so.

## Trying it without recording anything

`FILMCRAFT_SYNTHETIC_CAPTURE=1` starts the app with a made-up display, window, system sound and
microphone. The movies are real, their content is generated, and no permission is asked for. The
tests use the same source.

## Checks that need a person and a real screen

The tests cover everything after the system's callbacks. These have to be done by hand:

1. First use: the panel shows Allow Screen Recording; macOS asks once; after allowing and reopening
   the app, displays and windows are listed. Refusing leaves the panel usable, with the reason.
2. A display, a window and a region each record what was chosen and nothing else; a second display
   with another pixel density records at the right size and place.
3. The app's own windows are absent from a display recording, and present with the switch off.
4. System sound and microphone play in step with the picture at the end of a 30-minute recording.
5. Unplug the microphone, close the recorded window, unplug the recorded display, stop from the menu
   bar, withdraw the permission: each ends or goes on as the panel says, with a playable file.
6. Pause, show something else, resume: nothing shown during the pause is in the movie.
7. With Save pointer track on, clicks (also taps on a trackpad) land where they were made, on a
   Retina display, on a second display and in a window that was moved meanwhile.
8. No Accessibility or Input Monitoring prompt ever appears.
9. Quit, and separately force quit, while recording: the movie opens; after a force quit the panel
   offers it.
10. 1080p60 and the display's native size for ten minutes each: dropped frames stay near zero.
11. The camera's light goes on with Preview or Record and off afterwards; a clap is seen on both movies at the same frame.
