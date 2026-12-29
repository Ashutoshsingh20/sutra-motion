# OpenFX plug-ins

OpenFX is an open standard for video effects that many makers support. The OpenFX **filters** installed on the Mac work as effects
on clips. They are looked for in the folders of the environment variable `OFX_PLUGIN_PATH` (separated by colons) and in
`/Library/OFX/Plugins`, up to four folders deep, and are listed under Effects › Video Effects in the folder each plug-in names
for itself.

## Using them

- Drag one onto a clip or double-click it with clips selected. By command, `effects.apply` takes the name or the id
  (`ofx:net%2Eexample%2Eglow:2`: the plug-in's own name and its main version).
- Its parameters are rows in Effect Controls with the plug-in's names, ranges and groups, and take keyframes where the plug-in
  allows it. A size in two or three directions is a row for each; a position that starts in the middle is a point on the monitor.
  Sizes a plug-in gives as a part of the picture are in percent of it.
- Masks, undo, copy and paste, presets and saved projects work as for any effect.
- `videoPlugins.list`, `rescan`, `describe`, `status` and `retry` are the commands only plug-ins have. Right-click a plug-in
  folder to look for plug-ins again after installing one.

A project keeps which plug-in it was, its version, and the parameters with their keyframes. On a Mac without the plug-in the
picture passes through unchanged, the plug-in is named in a message and in Effect Controls, and saving keeps its settings.

## What is not there

- Transitions, generators, and filters that need a second picture. `videoPlugins.status` names the plug-ins left out and why.
- Rendering on the graphics card. A plug-in that can do nothing else is refused in words.
- Controls drawn on the monitor, buttons, custom controls and curves; `videoPlugins.describe` lists those left out of a plug-in.
- The plug-in is not told when a value is changed by hand, so one that sets other parameters in answer does not do so here.

## When a plug-in fails

Each runs in the helper process that [VST3 plug-ins](vst3.md#the-helper-process) use, never in the program itself. When one
crashes, does not answer (20 seconds for the monitor, 5 minutes in an export), reports an error or makes a picture that is no
picture, the clip shows without it and the reason is in a message, in Effect Controls and in the warnings of the export. After a
second crash in a row, or once it did not answer, it is bypassed until **Try Again**. An export says how many pictures were made
without it.

## How it works

`filmcraft_render::video_plugins` defines what a video plug-in system is and applies one as an effect;
`filmcraft_platform::openfx` is the one for OpenFX. The program and a helper share memory for the pictures. A plug-in gets the
clip's layer at its place in the stack of effects as display-referred RGBA with premultiplied transparency, in 32-bit float where
it takes that and else in 16 or 8 bits, whole and not in tiles. It may ask for other frames of the clip; before its first and
after its last frame the clip stands still. Several frames are rendered at once by as many helpers.

On an Apple M2 a 1920 × 1080 picture in float takes 29 ms through the Invert sample of the OpenFX project, with everything:
converting it, the way to the helper and back, and the sample's own work. A preview at half resolution has a quarter of the pixels.

The interfaces are declared by hand in `openfx::abi` after the headers of OpenFX 1.5 (BSD-3-Clause, the Academy Software
Foundation and contributors).

## Testing

    tests/plug-ins/build.sh openfx <sources> <folder>
    OFX_PLUGIN_PATH=<folder> cargo test --release --locked -p filmcraft-platform --lib -- --nocapture openfx

The first builds samples of the OpenFX project and a plug-in that crashes, hangs and misbehaves on request. Without the variable
the tests print that they were skipped.
