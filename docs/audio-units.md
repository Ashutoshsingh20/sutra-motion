# Audio Units

The audio effects installed on the Mac (component types `aufx` and `aumf`) work as effects on clips and in mixer
slots. They are listed under Effects › Audio Effects › Audio Units, in a mixer slot's menu, and by
`audioUnits.list`.

## Using them

- Drag one onto a clip, double-click it with clips selected, or pick it in a mixer slot. By command: `effects.apply` and
  `mixer.addInsert` take the id (`au:aufx:lpas:appl`) or the name (`AULowpass`).
- Its parameters are rows in Effect Controls, with the plug-in's names, units, ranges and groups. A parameter can have
  keyframes unless the plug-in says that it must not change while it plays. A mixer slot's **Edit…** opens the same
  parameters in a window. Of a plug-in with more than 512 parameters the first 512 are shown; the others keep the values
  in its saved settings.
- **Presets** in the Plug-in row, or in the slot's menu, are the ones the plug-in comes with.
- Right-click the Audio Units folder to look for plug-ins again after installing one.

The plug-in's own window is not opened. AUNetSend is not listed, because it sends sound over the network.

## What a project keeps

Which plug-in it is, its parameters with their keyframes, and the plug-in's own saved settings, up to 8 MB. On a Mac
without the plug-in the project opens whole: the sound passes through unchanged, the plug-in is named in a message and in
Effect Controls, and saving keeps its settings. An export says in its warnings which plug-ins were not heard.

## When a plug-in fails

macOS runs the plug-ins in a helper process, so one that crashes does not close Sutra Motion. A plug-in that macOS can
only run inside the program is the exception (`separateProcess` in `audioUnits.describe`).

| What happens | What is heard | Until |
|---|---|---|
| It crashes | It is started again with its settings; after a second crash the sound without it | Try Again |
| It does not answer (half a second while playing, 2 s for its first blocks, 30 s in an export) | The sound without it | Try Again |
| It costs a second more than its sound lasts, while playing | The sound without it; exports still use it | Try Again |
| It sends something that is not a number, or an error | The sound without it | the next start of playback |

The sound without a plug-in stays in time with the rest. `audioUnits.status` lists what is missing or bypassed.

## How it works

`filmcraft_render::audio_fx::plugins` defines what a plug-in system is (`PluginHost`) and runs one plug-in as an
`AudioEffect`; `filmcraft_platform::audio_units` is the one for Audio Units, handed over by `filmcraft_platform::register`.
A plug-in gets blocks of 512 samples counted from the start of its chain, however the mix is requested, so playback and
export sound the same. That delay and the plug-in's own are made up for by the mixer. Every start of playback, seek and
export opens the plug-in anew with its saved settings and runs it ahead for the length of its tail (at most 8 s on a clip and
3 s in the mixer). Changes of a parameter inside a block split the block there.
