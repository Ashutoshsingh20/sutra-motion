# Sutra Motion 0.3.0: what works

Last updated 29 December 2026, on a MacBook with an M2 chip and 16 GB of memory.

**How to read this**

- **Proven**: the result was checked from outside the app. Exported files were compared frame by frame or measured with
  ffmpeg (`tests/acceptance/acceptance.py`), or the app itself was run and looked at.
- **Unit tests only**: the code's own tests pass. Nobody has used it in real work.
- **Partly**: it works with the limits given.
- **Missing**: not in the app.

**Test runs on this version:** all 60 outside checks, four times in a row on the packaged app; 1,401 interface tests, 1,634 engine
tests, 1,882 core tests, 277 recorder and Mac tests and 133 app and command-line tests, all passing. The core tests ran before the last
fixes, which touched other parts. Screen recording was tested live on 0.1.0. The recorder has changed since, for the camera, and was
tested again with a made-up screen and camera, not live.

**Faults found and fixed in 0.3.0**, all of them also in 0.2.0:

- The app redrew its monitors all day and kept a processor core busy. An untouched window now uses about 0.1 % of one.
- An export with missing media could stand still for ever.
- Masks for people could end the app: Apple's Vision does not stand several such requests at once. They take turns now, which makes
  that analysis about half as slow again.

Most of the editor is FilmCraft's work. FilmCraft calls itself alpha. It estimates that it has about 86 % of the features of
a professional editor and is about 56 % ready for real work. Those are its figures, not ours.

## The interface

Compared on 28 December 2026 with the pictures and tables in Adobe's public help. The layout, order of controls, names of
panels, workspaces and shortcuts follow Premiere. The icons, the name and the artwork are this app's own.

| Part | State |
|---|---|
| Panel titles with the menu button beside them, blue outline around the panel in use, tools without a title | As in Premiere, seen in the app |
| Program and Source monitors: time, zoom, quality, settings and duration on one line | As in Premiere, seen in the app |
| Timeline: the sequence's name as its tab, three video and three audio tracks in a sequence made from a clip, `[V]` and `[A]` on linked clips | As in Premiere, seen in the app |
| Home: New Project and Open Project on the left, recent projects beside them | As in Premiere, seen in the app |
| Export page | Had Premiere's layout already |
| Workspaces | 15. New: Essentials, Text-Based Editing, Metalogging, Libraries. Premiere's Production is left out: the app has no Productions |

## Editing

| Feature | State |
|---|---|
| Insert, overwrite, lift, extract, cut, ripple, roll, slip, slide, ripple delete, undo and redo | Proven, every frame |
| Three-point editing, source and sequence marks | Proven |
| Speed, reverse, rate stretch, speed ramps (picture, sound and clip length) | Proven. A ramp cannot play backwards or stop inside itself |
| Nested sequences, linked picture and sound | Proven |
| Long projects | Proven with 400 clips on 8 tracks. Larger ones are not tested |
| Render and Replace, and Restore Unrendered | Proven: same frames and sound, and the exact clip comes back. Sound and blend modes are not rendered in |
| Track names, custom effect bins, Delete with Options | Proven, and used in the app |
| Auto Reframe Sequence: a vertical, square, portrait or wide copy that stays on the subject | Proven with a moving ball: it stays in the picture from the first second to the last, and one undo takes the copy away. Not judged on real footage |
| Search panel: finds clips by objects and scenes in the picture, large writing, words said, names, notes and markers | Proven: writing and notes in the outside check; on 37 real photographs the clip asked for came first for zebra, owl, penguin, guitar, piano and drum, "bird" found all 4 birds, "flower" 8 of 9 and "ball" 6 of 10. Runs on the Mac, offline: 40 short clips in 6 seconds |
| Sequence Index: the timeline as a table, with filters for flash frames and offline media, and a CSV file | Proven, and seen in the app |
| Multicam, trim mode, markers, project search | Unit tests only |
| Opening Premiere projects (`.prproj`) | Partly: import only. New: captions (proven with a made file) and the words of text graphics (font, size and place are not read). Opacity and many effects are left out and reported. **Not tried with a project saved by Premiere itself** |

## Picture

| Feature | State |
|---|---|
| Motion, keyframes, blend modes, crop, blur, masks, green-screen key, LUTs, basic colour, titles, adjustment layers | Proven |
| Cutting an object out of a clip (Select Object, Remove Background) | Proven with a drawn moving ball: 98 % overlap with its true outline in every frame measured. Runs on the Mac, offline |
| Cutting people out (People) | Unit tests, and the case with nobody in the clip. **Not tried with a real person** |
| Automatic colour (Auto in Basic Correction) | Proven on test charts: removes a cast, brightens, leaves a good picture nearly alone. Not judged on real footage |
| Transitions | 9 proven. More than 100 others ran without an error, but nobody has judged how they look |
| Other video effects, curves, colour wheels, scopes | Unit tests only |
| Dragging, scaling and rotating a clip with handles on the picture | Works: double-click the picture in the Program monitor. Seen in the running app; unit tests cover the drags |
| OpenFX video filters installed on the Mac | Proven with a test filter: measured in the export, kept in the project, and a crash is survived. The official samples run too. Filters sold by other companies are not tried. No transitions, generators, graphics-card rendering or controls on the picture |
| After Effects plug-ins | Missing |

## Sound and captions

| Feature | State |
|---|---|
| Volume, fades, keyframes, crossfades, EQ, limiter, loudness target | Proven |
| Mixer, buses, automation, voice-over, noise reduction | Unit tests only |
| Subtitles: SRT and WebVTT in, out and burned in | Proven |
| Speech to text | Not tested. It downloads a model when you ask for it |
| Audio Units plug-ins on clips and in the mixer | Proven with Apple's own (low-pass measured in the export, saved and reopened). Third-party ones are not tried, and a plug-in's own window does not open: its settings are in Effect Controls |
| VST3 plug-ins on clips and in the mixer | Proven with a test plug-in: measured in the export, kept in the project, and a crash is survived, because each runs in a process of its own. Steinberg's samples run too. Plug-ins sold by other companies are not tried, and a plug-in's own window does not open |

## 3D device scenes (new in Sutra Motion)

| Feature | State |
|---|---|
| Phone, laptop, desktop monitor and tablet with your clip on the screen | Proven: rendered, looked at and exported |
| Presets: Reveal, Floating, Turntable, App Walkthrough, Side by Side, Laptop Open | Proven: each exported and looked at |
| Camera, lights, finishes, background, keyframes | Unit tests, and used in the app |
| Your own 3D models (glTF: `.glb`, `.gltf`) with your clip on their screen | Proven with made-up models: colours, picture and screen measured in the export. **No model from Blender or another program has been opened yet.** Animation, transparency and bump pictures are left out, and the panel says so |
| Depth of field, motion blur | Missing |

## Screen recording (new in Sutra Motion)

Tested live on 27 December 2026 on the built-in display, macOS 27.3, with a test window that shows numbered frames and beeps.

| Feature | State |
|---|---|
| Recording a window or an area, 30 and 60 fps | Proven live: 603 of 603 and 1,217 of 1,217 frames, none dropped |
| System sound and microphone, on separate tracks | Proven live: every beep on both tracks, no drift. The microphone is 20 ms after the picture, less than a frame |
| Pause and resume | Proven live: the pause is cut out and the sound stays in step |
| Recovery after a force quit | Proven live: 8.0 of 9.1 seconds came back |
| Zooms from your clicks | Proven live: clicks recorded within a pixel, zooms exported and looked at |
| A whole display, a second display, recordings longer than 21 seconds | Not tried live. A 330 s recording passed with generated pictures and sound |
| Webcam, beside the screen or alone, placed in a corner as a circle, a rounded or a plain rectangle | Proven with a made-up screen and camera: both movies have the same 137 frames, and the clip lands above the recording. **The real camera has not been tried**: macOS asks you first |

## Import and export

| Feature | State |
|---|---|
| Import H.264, HEVC (8 and 10 bit), ProRes, VP9, AV1, common frame rates, rotated phone clips | Proven |
| Interlaced and 4:4:4 H.264, camera RAW other than DNG | Missing or partly |
| Export H.264, HEVC, ProRes, GIF, PNG sequence, WAV; wide, vertical and square | Proven |
| A cancelled export keeps the file it was replacing; the project's own footage is never replaced | Proven |
| Premiere-style XML and OpenTimelineIO, out and back | Proven |
| EDL, out and back | One track of picture, as the format allows |

## Projects

| Feature | State |
|---|---|
| Save, reopen, relink moved media | Proven |
| Unsaved work after the app is killed | Proven. An edit made in the last second can be lost |
| Working offline, no check for updates | Proven at start-up |

## Shortcuts

- **Premiere-compatible set (default):** of 271 published keys, 265 match, 3 differ and 3 are missing. The menu and panel keys were
  compared with Adobe's own page on 28 December 2026, not with a running Premiere. The full table is in [docs/keyboard.md](docs/keyboard.md).
- **Sutra Motion set:** the keys of the product requirements. Choose it in Edit > Keyboard Shortcuts.
- `Cmd+Option+D` shows and hides the Dock on a Mac, so the default video transition has another key.

## Not in the app

- **Generative AI** (Generative Extend, generated music, sound and voices): needs a paid online service, an account and a key.
- **After Effects plug-ins**: they need Adobe's own SDK. OpenFX is the open alternative.
- **Color mode** with its clip grid, Team Projects, Productions, Frame.io, Creative Cloud libraries and Adobe Stock.
- Content credentials, live streaming (SRT), caption translation, DCP and Blu-ray, Windows and Linux builds.

