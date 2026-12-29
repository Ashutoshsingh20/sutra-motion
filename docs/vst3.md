# VST3 plug-ins

The VST3 effects installed on the Mac work as effects on clips and in mixer slots, beside
[Audio Units](audio-units.md). Everything that page says about parameters, keyframes, presets, what a project keeps and what
is heard when a plug-in fails holds for them too. This page is what differs.

They are looked for in `~/Library/Audio/Plug-Ins/VST3`, `/Library/Audio/Plug-Ins/VST3` and the folders in the environment
variable `SUTRA_VST3_PATH` (separated by colons), up to four folders deep. They are listed under Effects › Audio Effects ›
VST3, in a mixer slot's menu and by `audioPlugins.list`. Instruments, and effects that only work inside a host with ARA, are left out.

## Using them

- `effects.apply` and `mixer.addInsert` take the id (`vst3:` and the 32 digits of the plug-in's class) or the name.
- `audioPlugins.list`, `rescan`, `describe`, `status`, `retry`, `getState`, `setState` and `applyPreset` are for every kind of
  audio plug-in. The `audioUnits.` commands do the same; only `audioUnits.list` is limited to Audio Units.
- Many VST3 plug-ins tell the host only a position from 0 to 1 and write the real value as text. Where that text is a number
  that rises from end to end in one unit (`-12.0 dB`, `1.2 kHz`), Effect Controls uses it. Otherwise the parameter runs from 0 to 100 %.
- **Presets** are the plug-in's own programs, and the `.vstpreset` files in `Library/Audio/Presets/<maker>/<plug-in>`.
- A plug-in that follows a tempo gets 120 beats per minute in 4/4.
- Playback that starts in the middle runs a plug-in ahead for as long as it says its sound goes on. Some echoes say that theirs ends
  at once; of those the repeats of what came before the start are not heard. An export from the start of the clip has them all.

The first start after plug-ins were installed looks into each of them, in the background; the list grows meanwhile. What was
found is kept in `VST3 Plug-ins.json` in the data folder until a plug-in's files change. A file that could not be read is
named after **Look for Plug-ins Again** and in `audioPlugins.status`, with the reason.

Not there: the plug-in's own window, side chains, instruments, and more than 32-bit samples. Plug-ins made only for Intel Macs
are refused in words.

## The helper process

Sutra Motion never loads a VST3 plug-in into itself. Each open one runs in a process of its own, `Sutra Motion Plug-in Host`
in the app (`filmcraft-plugin-host` in the build folder). Without that program the app starts itself again with `--plug-in-host`.
A helper that crashes or stays silent is stopped, and only its plug-in is affected. One that is done stays for 20 seconds, because
every seek opens the same plug-ins again.

The packaged app is signed with the hardened runtime, which refuses code of other makers. Only the helper is allowed to load it
(`packaging/macos/plugin-host.entitlements`). A plug-in has the user's own rights, as in any host: it can read files and use the
network. Sutra Motion does not pass it the key of its control channel.

## How it works

`filmcraft_platform::vst3` is a `PluginHost` like `audio_units`; `filmcraft_platform::audio_plugins` hands both to the mixer.
`plugin_process` starts, reuses and stops helpers. In the helper, `vst3::plug` is the host side of the VST3 interfaces, which are
declared by hand in `vst3::abi` after the headers of Steinberg's VST3 SDK 3.8.1 (MIT licence). A block of sound goes over a socket and back.
Changes of a parameter inside a block split the block there, so a plug-in that only looks once per block is exact too.
Settings are saved in Steinberg's open preset format.

## Testing

`tests/plug-ins/build.sh` builds samples of the SDK and a plug-in that crashes, hangs and misbehaves on request, outside the
repository. Then:

    SUTRA_VST3_PATH=<folder> cargo test --release --locked -p filmcraft-platform --lib -- --nocapture vst3

Without the variable these tests print that they were skipped.

VST is a trademark of Steinberg Media Technologies GmbH.
