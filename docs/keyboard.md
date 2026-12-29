# Keyboard shortcuts

Edit ▸ Keyboard Shortcuts… (⌥⌘K) lists every command with its keys, searches them, changes them and switches between
these sets:

| Set | What it is |
|---|---|
| **Premiere Pro Compatible** | Premiere's default macOS keys, with our own commands on keys Premiere leaves free. A new installation starts with it. |
| **Sutra Motion** | The product specification's keys (PRD sections 36 to 40) over the Premiere-compatible ones. |
| **Classic** | The commands' own defaults. It was called "FilmCraft Default", and was the default, before. |
| **Final Cut Pro Compatible**, **Avid Media Composer Compatible**, **Edit (A B T, F9 F10)** | Those editors' keys for the commands both have. |

Saved settings keep working. A shortcut file that names "FilmCraft Default", or names no set, loads Classic; so does an
installation that has preferences but never saved a shortcut set, so nobody's keys change with an update.
`shortcuts.loadPreset` takes the old name too. A set of your own that has the name of a built-in one gets a number.
Every saved set is stored as its differences from Classic, and so is a command's Reset in the dialog: with another set in
use, Reset gives the command its Classic key. Choose the set again to get that set's key back.

The tables are in `crates/engine/src/shortcut_presets.rs`: `PREMIERE` and `PREMIERE_PANEL` (Premiere's keys, which Classic
takes where it has none), `PREMIERE_EXTRA` (our commands in the Premiere set), `SUTRA` and `SUTRA_WAITING` (keys kept for
commands that are not written yet). `presets::premiere_set()` and `presets::sutra()` are the whole sets.

Keyboard Shortcuts ▸ Export… / Import… write and read FilmCraft's own JSON preset files. An imported
file becomes a custom preset named after the set in it (or the file), with " (Imported)" added when
that is a built-in preset's name, so an exported built-in set comes back as its own entry (#2489).
Premiere's `.kys` files can't be imported yet: choosing one says so.

Every entry names a FilmCraft command id. Engine commands run through `Session::execute`; UI
commands (frames, panels, monitor zoom, Project and Text panel navigation) run through
`menus::invoke`. Both are reachable by id from the CLI (`filmcraft-cli exec <id>`), the control
channel (`engine.execute` / `ui.menu.invoke`) and MCP (`command_run`).

Tests: `crates/engine/src/keyboard_tests.rs` and `keyboard_editing_tests.rs` (no key used twice in one scope; behaviour of
the keyboard commands, with undo), `crates/engine/src/shortcuts_tests.rs` (sets, files and their migration),
`crates/ui-egui/tests/it/keyboard_ui.rs` (keys pressed in the headless app) and `shortcut_sets_ui.rs` there (the PRD's
rows, and the main editing keys of both sets pressed on a timeline).

## Which command gets a key

In this order:

1. **A dialog, menu or palette in front.** Nothing behind it gets a key. Esc closes it.
2. **A text field or an input method.** Only chords with ⌘, and the function keys, are shortcuts while typing. Letters,
   with or without ⇧, ⌥ or ⌃, are text: ⌥O is ø, ⌥L is @ on a German keyboard, ⌥E and ⌥I are dead keys. ⌘X, ⌘C, ⌘V, ⌘A
   and ⌘Z act on the text.
3. **Recording controls.** The keys bound in the Recording scope, while a screen recording runs, whichever panel is in
   focus: pause (⇧⌘P in the Sutra Motion set) and stop (⇧⌘R).
4. **The focused panel's own keys.** A panel key whose command cannot run now is passed over, which is how one key has two
   meanings in one panel: with the Program monitor in focus the arrows move the item selected on its canvas and, with
   nothing selected, step frames.
5. **The application's keys.**

## The Sutra Motion set

The PRD has 103 rows. 98 run a command of the shortcut list, 3 are the monitors' own (space and drag, zoom, reset zoom),
and 2 have no command yet. Keys that need a panel in focus say so.

| PRD | Action | Key (macOS) | Runs | Note |
|---|---|---|---|---|
| 36 | New project | `⌘N` | `file.newProject` |  |
|  | Open project | `⌘O` | `file.open` |  |
|  | Open recent palette | `⇧⌘O` | `app.openRecent` | A searchable list of the recent projects |
|  | Save | `⌘S` | `file.save` |  |
|  | Save as / copy | `⇧⌘S` | `file.saveAs` | Save a Copy keeps ⌥⌘S |
|  | Close current project/window | `⌘W` | `file.closeProject` |  |
|  | Quit app | `⌘Q` | `app.quit` |  |
|  | Preferences | `⌘,` | `app.settings.general` |  |
|  | Import media | `⌘I` | `file.import` |  |
|  | Export dialog | `⌘E` | `mode.export` |  |
|  | Undo | `⌘Z` | `edit.undo` |  |
|  | Redo | `⇧⌘Z` | `edit.redo` |  |
|  | Cut / copy / paste | `⌘X` `⌘C` `⌘V` | `edit.cut`, `edit.copy`, `edit.paste` |  |
|  | Duplicate selected item | `⌘D` | `timeline.duplicate`, `edit.duplicate` | Clips are copied right after the selection and later clips move right; in the bin, the item |
|  | Select all | `⌘A` | `edit.selectAll` |  |
|  | Find within current panel | `⌘F` | `panel.selectFindBox` | The Project, Effects and Text panels have a search box; other panels go to the Project one |
|  | Command palette | `⇧⌘P` | `app.commandPalette` |  |
|  | Keyboard shortcuts settings | `⌥⌘K` | `app.keyboardShortcuts` |  |
|  | Help / shortcut reference | `F1` | `help.filmcraftHelp` | Opens the documentation in the browser |
|  | Cancel dialog/deselect | `Esc` | `edit.deselectAll` | A dialog, a menu, a text field, a drag and Focus Mode take Esc first |
|  | Rename selected item | `Return` | `projectPanel.rename` | With the Project panel in focus; Return renders elsewhere |
| 37 | Play / pause | `Space` | `playback.toggle` |  |
|  | Reverse / stop / forward | `J` `K` `L` | `playback.reverse`, `playback.stop`, `playback.forward` |  |
|  | Jump to first / last frame | `Home` `End` | `playhead.start`, `playhead.end` |  |
|  | Step one frame | `Left` `Right` | `playhead.stepBack`, `playhead.stepForward` |  |
|  | Step 10 frames | `⇧Left` `⇧Right` | `playhead.stepBack10`, `playhead.stepForward10` | Ten frames whatever Settings ▸ Playback ▸ Step Many says |
|  | Jump edit point | `Up` `Down` | `playhead.prevEdit`, `playhead.nextEdit` |  |
|  | Set range in / out | `I` `O` | `markers.markIn`, `markers.markOut` |  |
|  | Clear range | `⌥X` | `markers.clearInOut` |  |
|  | Selection tool | `V` | `tool.selection` |  |
|  | Blade / razor tool | `B` | `tool.razor` | C still chooses it too |
|  | Split at playhead | `⇧⌘K` | `sequence.addEditAllTracks` | All unlocked tracks; ⌘K cuts the targeted ones |
|  | Delete selected clip | `Forward Delete (⌦)` `Delete (⌫)` | `edit.clear` |  |
|  | Ripple delete selection | `⇧Forward Delete (⌦)` | `edit.rippleDelete` |  |
|  | Nudge selected clip | `⌥Left` `⌥Right` | `timeline.nudgeLeft`, `timeline.nudgeRight` |  |
|  | Toggle snapping | `S` | `sequence.snap` |  |
|  | Add marker at playhead | `M` | `markers.add` |  |
|  | Previous / next marker | `⇧M` `⌥M` | `markers.goPrev`, `markers.goNext` |  |
|  | Zoom timeline in / out | `=` `⇧=` `-` | `view.zoomIn`, `view.zoomOut` |  |
|  | Fit timeline to project | `\` | `view.zoomToSequence` |  |
|  | Toggle linked selection | `⇧⌘L` | `sequence.linkedSelection` |  |
|  | Trim selected start/end to playhead | `Q` `W` | `trim.ripplePrevious`, `trim.rippleNext` | Ripple trims, as in Premiere |
|  | Loop preview range | `⌘L` | `playback.loop` |  |
| 38 | Canvas selection / hand | `V` `H` | `tool.selection`, `tool.hand` |  |
|  | Temporary pan | Hold `Space` and drag | the monitor itself | In every set, with any tool. The press starts or stops playback as Space does; the drag takes that back |
|  | Fit viewport | `⇧F` | `view.programZoomFit`, `view.sourceZoomFit` |  |
|  | Zoom in/out | `⌘+` `⌘-` | the monitor itself | `⌘=` and `⌘-` zoom the monitor in focus, in every set; in the Timeline they size the video tracks |
|  | Reset viewport zoom | `⌘0` | the monitor itself | Back to the fitted picture, for the monitor in focus, in every set |
|  | Nudge selected canvas item | `Left` `Right` `Up` `Down` | `canvas.nudgeLeft`, `canvas.nudgeRight`, `canvas.nudgeUp`, `canvas.nudgeDown` | Only with a graphic layer selected or a Motion or Transform box shown; otherwise the arrows step frames |
|  | Large nudge | `⇧Left` `⇧Right` `⇧Up` `⇧Down` | `canvas.nudgeLeftMany`, `canvas.nudgeRightMany`, `canvas.nudgeUpMany`, `canvas.nudgeDownMany` | Five pixels |
|  | Group / ungroup | `⌘G` `⇧⌘G` | `clip.group`, `clip.ungroup` | In the Timeline ⇧⌘G links and unlinks, as the PRD says there |
|  | Toggle guides | `⌘;` | `view.showGuides` |  |
|  | 3D translate / rotate / scale | `G` `R` `S` | nothing yet | The 3D Device Studio has no move, rotate and scale tools |
|  | Reset selected transform | `⌥R` | `device.resetCamera` | With the 3D Device Studio in focus: the 3D camera |
|  | Keyframe selected property | `⌥K` | `effects.keyframeSelected`, `device.keyCamera` | Every property of the selected effect whose stopwatch is on; with the 3D Device Studio in focus, the 3D camera |
|  | Previous / next keyframe | `[` `]` | `effects.prevKeyframe`, `effects.nextKeyframe` | Of the selected effect, or of all effects of the selected clips |
|  | Toggle inspector | `⇧⌘I` | `window.toggleInspector` | The Properties panel |
|  | Toggle panels / focus mode | `⇧⌘F` | `window.focusMode` | The focused panel alone; Esc or the key again brings the workspace back |
|  | Capture dialog/start | `⇧⌘R` | `capture.toggle` | Starts the recording; with no source chosen, or no permission yet, shows the Screen Recording panel |
|  | Pause/resume active capture | `⇧⌘P` | `capture.togglePause` | While a recording runs, whichever panel is in focus |
|  | Stop capture | `⇧⌘R` | `capture.stop` | While a recording runs, whichever panel is in focus |
|  | Screenshot dialog | `⇧⌘U` | nothing yet | There is no screenshot command |
|  | Export queue | `⇧⌘E` | `mode.export` | The queue is on the Export page, which `⌘E` opens too |
| 39 | Insert source range at playhead | `,` | `source.insert` |  |
|  | Overwrite source range at playhead | `.` | `source.overwrite` |  |
|  | Match frame to source | `F` | `sequence.matchFrame` |  |
|  | Ripple edit tool | `R` | `tool.ripple` |  |
|  | Rolling edit tool | `N` | `tool.rolling` |  |
|  | Slip edit tool | `Y` | `tool.slip` |  |
|  | Slide edit tool | `U` | `tool.slide` |  |
|  | Track select forward/back | `A` `⇧A` | `tool.trackSelectForward`, `tool.trackSelectBackward` |  |
|  | Lift range | `;` | `sequence.lift` |  |
|  | Extract range | `'` | `sequence.extract` |  |
|  | Add default video transition | `⌥⌘T` | `sequence.applyVideoTransition` | **Not the PRD key.** macOS shows and hides the Dock with ⌥⌘D, so the app never sees it |
|  | Link / unlink selected A/V | `⇧⌘G` | `clip.link` |  |
|  | Mark clip range | `X` | `markers.markClip` |  |
|  | Clear source in / out | `⌥X` | `markers.clearInOut` |  |
|  | Focus source viewer | `⇧2` | `window.panel.Source` |  |
|  | Focus program viewer | `⇧3` | `window.panel.Program` |  |
|  | Focus timeline | `⇧4` | `window.panel.Timeline` |  |
|  | Focus media bin | `⇧1` | `window.panel.Project` |  |
|  | Open trim monitor | `T` | `trim.edit` |  |
|  | Toggle full-screen preview | `⌥⌘F` | `view.fullScreenProgram` | ⌃` works too |
| 40 | New sequence | `⌥⌘N` | `file.newSequence` |  |
|  | Next / previous sequence tab | `⌃Tab` `⌃⇧Tab` | `sequence.nextTab`, `sequence.prevTab` |  |
|  | Close active sequence tab | `⌥⌘W` | `sequence.close` |  |
|  | Sequence settings | `⌥⌘,` | `sequence.settings` |  |
|  | Toggle proxies | `⇧P` | `media.toggleProxies` |  |
|  | Render preview range | `Return` | `sequence.renderEffectsInToOut` |  |
|  | Add edit to targeted tracks | `⌘K` | `sequence.addEdit` |  |
|  | Mute selected track | `⇧U` | `timeline.toggleMuteTargetedAudio` | The targeted audio tracks: no track is "selected" in the Timeline or the mixer |
|  | Solo selected track | `⇧S` | `timeline.toggleSoloTargetedAudio` | The targeted audio tracks |
|  | Toggle track lock | `⇧L` | `timeline.toggleLockTargeted` | The targeted tracks, video and audio |
|  | Select next/previous angle | `⇧Right` `⇧Left` | `multicam.nextAngle`, `multicam.prevAngle` | In the multi-camera view, with the Timeline or the Program monitor in focus; elsewhere ten frames |
|  | Cut to multicam angle | `1` to `9` | `multicam.selectCamera1` to `9` | 1 to 9: switches the clip at the playhead, and cuts while multi-camera recording |
|  | Focus effect browser | `⇧5` | `window.panel.Effects` |  |
|  | Focus audio mixer | `⇧6` | `window.panel.AudioTrackMixer` |  |
|  | Focus colour controls | `⇧7` | `window.panel.LumetriColor` |  |
|  | Focus caption editor | `⇧8` | `window.panel.Text` | The Text panel |
|  | Bypass selected effect | `⇧B` | `effects.toggleSelected` |  |
|  | Add default audio transition | `⇧⌘D` | `sequence.applyAudioTransition` |  |
|  | Copy selected effects | `⌥⌘C` | `effects.copy` | The effect selected in Effect Controls, else all of the clip's added effects |
|  | Paste effect attributes | `⌥⌘V` | `effects.paste`, `edit.pasteAttributes` | Pastes copied effects at once; after copying a clip instead, opens Paste Attributes |

### Not bound

`SUTRA_WAITING` in `shortcut_presets.rs` lists the four keys of the last two rows: ⇧⌘U (screenshot), and G, R and S in the
3D Device Studio (move, rotate, scale). ⇧⌘U does nothing; G, R and S are the application's keys there until the tools
exist. The marked place at the end of `SUTRA` is where each goes with its command id.

### Commands whose key the PRD gives to another one

| Command | Premiere set | Sutra Motion set |
|---|---|---|
| Enable | ⇧⌘E | ⌥E |
| Rate Stretch Tool | R | ⇧X |
| Add Caption at Playhead | ⌥⌘C | ⌃⌥C |
| Edit Original | ⌘E | ⌃⌥E |
| Reveal Nested Sequence | ⌥⌘F | ⌃⌥F |
| Clear Selected Marker | ⌥M | ⌃⌥M |
| Left / Right align text | ⇧⌘L / ⇧⌘R | ⌃⇧L / ⌃⇧R |
| Expand All Tracks | ⇧= | ⌃= |
| Effect Controls panel | ⇧5 | ⇧9 |
| Close, Find, Open Search, Step Five Frames, Play In to Out, Clip Volume Up / Down, Media Browser and Audio Clip Mixer panels | ⌘W, ⌘F, ⇧⌘F, ⇧← ⇧→, ⌥K, `]` `[`, ⇧8, ⇧9 | none |

Every one is in the Command Palette, and can be given a key.

## Keys macOS keeps

A test checks that no set counts on a key macOS takes before any app. One PRD key did: ⌥⌘D shows and hides the Dock, so
Apply Video Transition is ⌥⌘T in the Sutra Motion set (⌘D in the Premiere one).

Three of Premiere's own keys can go to macOS first, in Premiere as here. They are kept, because they are Premiere's:

| Key | Command | macOS |
|---|---|---|
| ⌃Space | Play from Playhead to Out Point | Switches the input source when more than one keyboard language is set up |
| ⇧⌘/ | Duplicate (Premiere set) | Opens the Help menu |
| ⌃1 to ⌃9 | Cut to Camera 1 to 9 | Switches desktops, when that is turned on |

Turn the macOS one off in System Settings ▸ Keyboard ▸ Keyboard Shortcuts, or give the command another key.
With the default settings of a Mac keyboard F1 to F12 need Fn.

## Premiere's keys, one by one

The audit of 26 December 2026. Premiere's side is the default macOS keyboard as Adobe publishes it
([default shortcuts](https://helpx.adobe.com/premiere/desktop/get-started/keyboard-shortcuts/default-keyboard-shortcuts.html),
[shortcuts to print](https://helpx.adobe.com/africa/premiere-pro/using/print-premiere-pro-shortcuts-mac.html)).
On 28 December 2026 Adobe's page was opened in a browser and its macOS column compared with this table entry by entry; the
entries that are not on that page (tools, transport, trimming, multi-camera) come from the page to print and from public
lists that copy Adobe's tables. Nobody has compared them with a running Premiere.
Left out: the Titler and Capture panels, which Premiere no longer has, and what is done with the mouse.

Of 271 entries, **265 match, 3 differ and 3 are missing**: "match" means that the set has the same key on the same
action. The three that differ are entries where Adobe's own pages give one key to two commands.

What the audit found and fixed:

- Seven workspaces had other numbers.
- ⇧1 to ⇧9 (panels) and ⇧0 (multi-camera view) did nothing: the framework's own number keys for a tool's opacity took them.
- ⌥⇧M, ⇧⌘H and the four thumbnail keys of the Project panel were in the table, but their commands could not have a key.
- F (Match Frame) and ⇧F (the find box) cycled the framework's screen modes, and ⇧= and ⇧- (Expand and Minimize All
  Tracks) went to its timeline zoom and to blend modes this app does not have.
- With a monitor in focus every arrow key was lost, ⌘ with the arrows included.
- Forward Delete with the Project panel in focus cleared the timeline's selection.
- A key of one panel also worked in every other panel that had nothing on it: ⇧B in Effect Controls made a new bin.

The set has 42 more keys that Adobe's public list does not mention (text styling, the Text panel, monitor zoom, search);
they are unverified.

| Group | Action | Premiere (macOS) | Here | Result | Note |
|---|---|---|---|---|---|
| File | New project | `⌥⌘N` | `⌥⌘N` | matches |  |
|  | New sequence | `⌘N` | `⌘N` | matches |  |
|  | New bin | `⌘B` | `⌘B` | matches |  |
|  | Open project | `⌘O` | `⌘O` | matches |  |
|  | Close | `⌘W` | `⌘W` | matches |  |
|  | Close project | `⇧⌘W` | `⇧⌘W` | matches |  |
|  | Save | `⌘S` | `⌘S` | matches |  |
|  | Save as | `⇧⌘S` | `⇧⌘S` | matches |  |
|  | Save a copy | `⌥⌘S` | `⌥⌘S` | matches |  |
|  | Import from Media Browser | `⌥⌘I` | `⌥⌘I` | matches |  |
|  | Import | `⌘I` | `⌘I` | matches |  |
|  | Export media | `⌘M` | `⌘M` | matches |  |
|  | Send to the encoder queue | `⌥⇧M` | `⌥⇧M` | matches |  |
|  | Properties of the selection | `⇧⌘H` | `⇧⌘H` | matches |  |
|  | Quit | `⌘Q` | `⌘Q` | matches |  |
| Edit | Undo | `⌘Z` | `⌘Z` | matches |  |
|  | Redo | `⇧⌘Z` | `⇧⌘Z` | matches |  |
|  | Cut | `⌘X` | `⌘X` | matches |  |
|  | Copy | `⌘C` | `⌘C` | matches |  |
|  | Paste | `⌘V` | `⌘V` | matches |  |
|  | Paste insert | `⇧⌘V` | `⇧⌘V` | matches |  |
|  | Paste attributes | `⌥⌘V` | `⌥⌘V` | matches |  |
|  | Clear | `Forward Delete (⌦)` | `Forward Delete (⌦)` | matches |  |
|  | Ripple delete | `⇧Forward Delete (⌦)` | `⇧Forward Delete (⌦)` | matches |  |
|  | Duplicate | `⇧⌘/` | `⇧⌘/` | matches |  |
|  | Select all | `⌘A` | `⌘A` | matches |  |
|  | Deselect all | `⇧⌘A` | `⇧⌘A` | matches |  |
|  | Find | `⌘F` | `⌘F` | matches |  |
|  | Edit original | `⌘E` | `⌘E` | matches |  |
|  | Keyboard shortcuts | `⌥⌘K` | `⌥⌘K` | matches |  |
| Clip | Make subclip | `⌘U` | `⌘U` | matches |  |
|  | Audio channels | `⇧G` | `⇧G` | matches |  |
|  | Audio gain | `G` | `G` | matches |  |
|  | Speed / duration | `⌘R` | `⌘R` | matches |  |
|  | Insert | `,` | `,` | matches |  |
|  | Overwrite | `.` | `.` | matches |  |
|  | Enable | `⇧⌘E` | `⇧⌘E` | matches |  |
|  | Link | `⌘L` | `⌘L` | matches |  |
|  | Group | `⌘G` | `⌘G` | matches |  |
|  | Ungroup | `⇧⌘G` | `⇧⌘G` | matches |  |
| Sequence | Render effects In to Out | `Return` | `Return` | matches |  |
|  | Match frame | `F` | `F` | matches |  |
|  | Reverse match frame | `⇧R` | `⇧R` | matches |  |
|  | Add edit | `⌘K` | `⌘K` | matches |  |
|  | Add edit to all tracks | `⇧⌘K` | `⇧⌘K` | matches |  |
|  | Trim edit | `⌘T` | `⇧T` | differs | Adobe's table gives Cmd+T both to this and to New text layer. Its trim-mode pages say Shift+T, which is used here. |
|  | Extend selected edit to playhead | `E` | `E` | matches |  |
|  | Apply video transition | `⌘D` | `⌘D` | matches |  |
|  | Apply audio transition | `⇧⌘D` | `⇧⌘D` | matches |  |
|  | Apply default transitions to selection | `⇧D` | `⇧D` | matches |  |
|  | Lift | `;` | `;` | matches |  |
|  | Extract | `'` | `'` | matches |  |
|  | Zoom in | `=` | `=` | matches |  |
|  | Zoom out | `-` | `-` | matches |  |
|  | Next gap in sequence | `⇧;` | `⇧;` | matches |  |
|  | Previous gap in sequence | `⌥;` | `⌥;` | matches |  |
|  | Snap | `S` | `S` | matches |  |
|  | Make subsequence | `⌘U` | `⇧U` | differs | Adobe's table gives Cmd+U both to this and to Make subclip on macOS. Shift+U, its Windows key, is used here. |
|  | Add caption track | `⌥⌘A` | `⌥⌘A` | matches |  |
|  | Add caption at playhead | `⌥⌘C` | `⌥⌘C` | matches |  |
|  | Next caption | `⌥⌘Down` | `⌥⌘Down` | matches |  |
|  | Previous caption | `⌥⌘Up` | `⌥⌘Up` | matches |  |
| Markers | Mark In | `I` | `I` | matches |  |
|  | Mark Out | `O` | `O` | matches |  |
|  | Mark clip | `X` | `X` | matches |  |
|  | Mark selection | `/` | `/` | matches |  |
|  | Go to In | `⇧I` | `⇧I` | matches |  |
|  | Go to Out | `⇧O` | `⇧O` | matches |  |
|  | Clear In | `⌥I` | `⌥I` | matches |  |
|  | Clear Out | `⌥O` | `⌥O` | matches |  |
|  | Clear In and Out | `⌥X` | `⌥X` | matches |  |
|  | Add marker | `M` | `M` | matches |  |
|  | Next marker | `⇧M` | `⇧M` | matches |  |
|  | Previous marker | `⇧⌘M` | `⇧⌘M` | matches |  |
|  | Clear selected marker | `⌥M` | `⌥M` | matches |  |
|  | Clear all markers | `⌥⌘M` | `⌥⌘M` | matches |  |
| Graphics | New text layer | `⌘T` | `⌘T` | matches |  |
|  | New rectangle | `⌥⌘R` | `⌥⌘R` | matches |  |
|  | New ellipse | `⌥⌘E` | `⌥⌘E` | matches |  |
|  | Bring to front | `⇧⌘]` | `⇧⌘]` | matches |  |
|  | Bring forward | `⌘]` | `⌘]` | matches |  |
|  | Send backward | `⌘[` | `⌘[` | matches |  |
|  | Send to back | `⇧⌘[` | `⇧⌘[` | matches |  |
|  | Select next layer | `⌥⌘]` | `⌥⌘]` | matches |  |
|  | Select previous layer | `⌥⌘[` | `⌥⌘[` | matches |  |
| Workspaces | Reset to saved layout | `⌥⇧0` | `⌥⇧0` | matches |  |
|  | All Panels workspace | `⌥⇧1` | `⌥⇧1` | matches |  |
|  | Assembly workspace | `⌥⇧2` | `⌥⇧2` | matches |  |
|  | Audio workspace | `⌥⇧3` | `⌥⇧3` | matches |  |
|  | Captions and Graphics workspace | `⌥⇧4` | `⌥⇧4` | matches |  |
|  | Color workspace | `⌥⇧5` | `⌥⇧5` | matches |  |
|  | Editing workspace | `⌥⇧6` | `⌥⇧6` | matches |  |
|  | Effects workspace | `⌥⇧7` | `⌥⇧7` | matches |  |
|  | Essential workspace | `⌥⇧8` | `⌥⇧8` | matches |  |
|  | Learning workspace | `⌥⇧9` | `⌥⇧9` | matches |  |
| Panels | Project | `⇧1` | `⇧1` | matches |  |
|  | Source Monitor | `⇧2` | `⇧2` | matches |  |
|  | Timeline | `⇧3` | `⇧3` | matches |  |
|  | Program Monitor | `⇧4` | `⇧4` | matches |  |
|  | Effect Controls | `⇧5` | `⇧5` | matches |  |
|  | Audio Track Mixer | `⇧6` | `⇧6` | matches |  |
|  | Effects | `⇧7` | `⇧7` | matches |  |
|  | Media Browser | `⇧8` | `⇧8` | matches |  |
|  | Audio Clip Mixer | `⇧9` | `⇧9` | matches |  |
|  | Help | `F1` | `F1` | matches |  |
| Tools | Selection | `V` | `V` | matches |  |
|  | Track select forward | `A` | `A` | matches |  |
|  | Track select backward | `⇧A` | `⇧A` | matches |  |
|  | Ripple edit | `B` | `B` | matches |  |
|  | Rolling edit | `N` | `N` | matches |  |
|  | Rate stretch | `R` | `R` | matches |  |
|  | Razor | `C` | `C` | matches |  |
|  | Slip | `Y` | `Y` | matches |  |
|  | Slide | `U` | `U` | matches |  |
|  | Pen | `P` | `P` | matches |  |
|  | Hand | `H` | `H` | matches |  |
|  | Zoom | `Z` | `Z` | matches |  |
|  | Type | `T` | `T` | matches |  |
| Playback and navigation | Play / stop | `Space` | `Space` | matches |  |
|  | Shuttle left | `J` | `J` | matches |  |
|  | Shuttle stop | `K` | `K` | matches |  |
|  | Shuttle right | `L` | `L` | matches |  |
|  | Shuttle slow left | `⇧J` | `⇧J` | matches |  |
|  | Shuttle slow right | `⇧L` | `⇧L` | matches |  |
|  | Play around | `⇧K` | `⇧K` | matches |  |
|  | Play In to Out | `⌥K` | `⌥K` | matches |  |
|  | Play In to Out with preroll | `⇧Space` | `⇧Space` | matches |  |
|  | Play from playhead to Out | `⌃Space` | `⌃Space` | matches |  |
|  | Step back one frame | `Left` | `Left` | matches |  |
|  | Step forward one frame | `Right` | `Right` | matches |  |
|  | Step back five frames | `⇧Left` | `⇧Left` | matches |  |
|  | Step forward five frames | `⇧Right` | `⇧Right` | matches |  |
|  | Previous edit point | `Up` | `Up` | matches |  |
|  | Next edit point | `Down` | `Down` | matches |  |
|  | Previous edit point, any track | `⇧Up` | `⇧Up` | matches |  |
|  | Next edit point, any track | `⇧Down` | `⇧Down` | matches |  |
|  | Sequence start | `Home` | `Home` | matches |  |
|  | Sequence end | `End` | `End` | matches |  |
|  | Selected clip start | `⇧Home` | `⇧Home` | matches |  |
|  | Selected clip end | `⇧End` | `⇧End` | matches |  |
|  | Zoom to sequence | `\` | `\` | matches |  |
|  | Export frame | `⇧E` | `⇧E` | matches |  |
|  | Audio while scrubbing | `⇧S` | `⇧S` | matches |  |
| Selection, targets and tracks | Select clip at playhead | `D` | `D` | matches |  |
|  | Select next clip | `⌘Down` | `⌘Down` | matches |  |
|  | Select previous clip | `⌘Up` | `⌘Up` | matches |  |
|  | All video targets | `⌘0` | `⌘0` | matches |  |
|  | All audio targets | `⌘9` | `⌘9` | matches |  |
|  | All source video | `⌥⌘0` | `⌥⌘0` | matches |  |
|  | All source audio | `⌥⌘9` | `⌥⌘9` | matches |  |
|  | Expand all tracks | `⇧=` | `⇧=` | matches |  |
|  | Minimize all tracks | `⇧-` | `⇧-` | matches |  |
|  | Clip volume up | `]` | `]` | matches |  |
|  | Clip volume down | `[` | `[` | matches |  |
|  | Clip volume up, large | `⇧]` | `⇧]` | matches |  |
|  | Clip volume down, large | `⇧[` | `⇧[` | matches |  |
|  | Set poster frame | `⌘P` | `⌘P` | matches |  |
|  | Clear poster frame | `⌥P` | `⌥P` | matches |  |
| Trimming | Ripple trim previous edit to playhead | `Q` | `Q` | matches |  |
|  | Ripple trim next edit to playhead | `W` | `W` | matches |  |
|  | Trim previous edit to playhead | `⌥Q` | `⌥Q` | matches |  |
|  | Trim next edit to playhead | `⌥W` | `⌥W` | matches |  |
|  | Extend previous edit to playhead | `⇧Q` | `⇧Q` | matches |  |
|  | Extend next edit to playhead | `⇧W` | `⇧W` | matches |  |
|  | Trim backward | `⌥Left` | `⌥Left` | matches |  |
|  | Trim forward | `⌥Right` | `⌥Right` | matches |  |
|  | Trim backward, large | `⌥⇧Left` | `⌥⇧Left` | matches |  |
|  | Trim forward, large | `⌥⇧Right` | `⌥⇧Right` | matches |  |
|  | Toggle trim type | `⌃T` | `⌃T` | matches |  |
|  | Trim monitor: both sides / outgoing / incoming | `⌥1` | `⌥1` | matches | Each press picks the next of the three. |
| Window | Maximize the focused panel | `` ⇧` `` | `` ⇧` `` | matches |  |
|  | Maximize the panel under the pointer | `` ` `` | `` ` `` | matches |  |
|  | Full-screen program | `` ⌃` `` | `` ⌃` `` | matches |  |
|  | Next panel | `⌃⇧.` | `⌃⇧.` | matches |  |
|  | Previous panel | `⌃⇧,` | `⌃⇧,` | matches |  |
|  | Find box | `⇧F` | `⇧F` | matches |  |
|  | Reveal nested sequence | `⇧T` | `⌥⌘F` | differs | Adobe's pages give Shift+T both to this and to Trim edit on macOS. Trim edit keeps it here. |
| Multi-camera | Multi-camera view | `⇧0` | `⇧0` | matches |  |
|  | Record on / off | `0` | `0` | matches |  |
|  | Select camera 1 | `1` | `1` | matches |  |
|  | Select camera 2 | `2` | `2` | matches |  |
|  | Select camera 3 | `3` | `3` | matches |  |
|  | Select camera 4 | `4` | `4` | matches |  |
|  | Select camera 5 | `5` | `5` | matches |  |
|  | Select camera 6 | `6` | `6` | matches |  |
|  | Select camera 7 | `7` | `7` | matches |  |
|  | Select camera 8 | `8` | `8` | matches |  |
|  | Select camera 9 | `9` | `9` | matches |  |
|  | Cut to camera 1 | `⌃1` | `⌃1` | matches |  |
|  | Cut to camera 2 | `⌃2` | `⌃2` | matches |  |
|  | Cut to camera 3 | `⌃3` | `⌃3` | matches |  |
|  | Cut to camera 4 | `⌃4` | `⌃4` | matches |  |
|  | Cut to camera 5 | `⌃5` | `⌃5` | matches |  |
|  | Cut to camera 6 | `⌃6` | `⌃6` | matches |  |
|  | Cut to camera 7 | `⌃7` | `⌃7` | matches |  |
|  | Cut to camera 8 | `⌃8` | `⌃8` | matches |  |
|  | Cut to camera 9 | `⌃9` | `⌃9` | matches |  |
| Timeline panel | Clear selection | `Delete (⌫)` | `Delete (⌫)` | matches |  |
|  | Ripple delete | `⌥Delete (⌫)` | `⌥Delete (⌫)` | matches |  |
|  | Video track height up | `⌘=` | `⌘=` | matches |  |
|  | Video track height down | `⌘-` | `⌘-` | matches |  |
|  | Audio track height up | `⌥=` | `⌥=` | matches |  |
|  | Audio track height down | `⌥-` | `⌥-` | matches |  |
|  | Work area start | `⌥[` | `⌥[` | matches |  |
|  | Work area end | `⌥]` | `⌥]` | matches |  |
|  | Next screen | `PageDown` | `PageDown` | matches |  |
|  | Previous screen | `PageUp` | `PageUp` | matches |  |
|  | Nudge left one frame | `⌘Left` | `⌘Left` | matches |  |
|  | Nudge left five frames | `⇧⌘Left` | `⇧⌘Left` | matches |  |
|  | Nudge right one frame | `⌘Right` | `⌘Right` | matches |  |
|  | Nudge right five frames | `⇧⌘Right` | `⇧⌘Right` | matches |  |
|  | Slide left one frame | `⌥,` | `⌥,` | matches |  |
|  | Slide left five frames | `⌥⇧,` | `⌥⇧,` | matches |  |
|  | Slide right one frame | `⌥.` | `⌥.` | matches |  |
|  | Slide right five frames | `⌥⇧.` | `⌥⇧.` | matches |  |
|  | Slip left one frame | `⌥⌘Left` | `⌥⌘Left` | matches |  |
|  | Slip left five frames | `⌥⇧⌘Left` | `⌥⇧⌘Left` | matches |  |
|  | Slip right one frame | `⌥⌘Right` | `⌥⌘Right` | matches |  |
|  | Slip right five frames | `⌥⇧⌘Right` | `⌥⇧⌘Right` | matches |  |
| Project panel | Delete | `Delete (⌫)` | `Delete (⌫)` | matches |  |
|  | Delete with options | `⌘Forward Delete (⌦)` | `⌘Forward Delete (⌦)` | matches |  |
|  | List view | `⌘PageUp` | `⌘PageUp` | matches |  |
|  | Icon view | `⌘PageDown` | `⌘PageDown` | matches |  |
|  | Toggle view | `⇧\` | `⇧\` | matches |  |
|  | Hover scrub | `⇧H` | `⇧H` | matches |  |
|  | Open in Source Monitor | `⇧O` | `⇧O` | matches |  |
|  | Larger thumbnails | `⇧]` | `⇧]` | matches |  |
|  | Smaller thumbnails | `⇧[` | `⇧[` | matches |  |
|  | Zoom in | `=` | `=` | matches |  |
|  | Zoom out | `-` | `-` | matches |  |
|  | Move selection up | `Up` | `Up` | matches | The bin takes the key itself. |
|  | Move selection down | `Down` | `Down` | matches | The bin takes the key itself. |
|  | Move selection left | `Left` | `Left` | matches | The bin takes the key itself. |
|  | Move selection right | `Right` | `Right` | matches | The bin takes the key itself. |
|  | Move selection to the first item | `Home` | `Home` | matches | The bin takes the key itself. |
|  | Move selection to the last item | `End` | `End` | matches | The bin takes the key itself. |
|  | Move selection up a page | `PageUp` | `PageUp` | matches | The bin takes the key itself. |
|  | Move selection down a page | `PageDown` | `PageDown` | matches | The bin takes the key itself. |
|  | Extend selection up | `⇧Up` | `⇧Up` | matches | The bin takes the key itself. |
|  | Extend selection down | `⇧Down` | `⇧Down` | matches | The bin takes the key itself. |
|  | Extend selection left | `⇧Left` | `⇧Left` | matches | The bin takes the key itself. |
|  | Extend selection right | `⇧Right` | `⇧Right` | matches | The bin takes the key itself. |
|  | Next / previous column field | `Tab` | none | missing | The list has no cells to edit. |
|  | Next / previous row field | `Return` | none | missing | The list has no cells to edit. |
| Program Monitor | Show rulers | `⌘R` | `⌘R` | matches |  |
|  | Show guides | `⌘;` | `⌘;` | matches |  |
|  | Lock guides | `⌥⇧⌘R` | `⌥⇧⌘R` | matches |  |
|  | Snap | `⇧⌘;` | `⇧⌘;` | matches |  |
|  | Nudge object up | `⌘Up` | `⌘Up` | matches |  |
|  | Nudge object down | `⌘Down` | `⌘Down` | matches |  |
|  | Nudge object left | `⌘Left` | `⌘Left` | matches |  |
|  | Nudge object right | `⌘Right` | `⌘Right` | matches |  |
|  | Nudge object up by five | `⇧⌘Up` | `⇧⌘Up` | matches |  |
|  | Nudge object down by five | `⇧⌘Down` | `⇧⌘Down` | matches |  |
|  | Nudge object left by five | `⇧⌘Left` | `⇧⌘Left` | matches |  |
|  | Nudge object right by five | `⇧⌘Right` | `⇧⌘Right` | matches |  |
| Other panels | Audio Track Mixer: show / hide tracks | `⌥⌘T` | `⌥⌘T` | matches |  |
|  | Audio Track Mixer: loop | `⌘L` | `⌘L` | matches |  |
|  | Audio Track Mixer: meter inputs only | `⌃⇧I` | `⌃⇧I` | matches |  |
|  | Effect Controls: remove selected effect | `Delete (⌫)` | `Delete (⌫)` | matches | Clear with the panel in focus; `Forward Delete (⌦)` works too. |
|  | Effect Controls: loop audio-only playback | `⌘L` | none | missing | There is no audio-only playback. |
|  | Effects: new custom bin | `⌘/` | `⌘/` | matches | With the Effects panel in focus. |
|  | Effects: delete custom item | `Delete (⌫)` | `Delete (⌫)` | matches | A custom bin, or an effect in one; effects stay in their own folders. |
|  | History: step back | `Left` | `Left` | matches |  |
|  | History: step forward | `Right` | `Right` | matches |  |
|  | History: delete | `Delete (⌫)` | `Delete (⌫)` | matches |  |
|  | Media Browser: open in Source Monitor | `⇧O` | `⇧O` | matches |  |
|  | Media Browser: select the folder list | `⇧Left` | `⇧Left` | matches |  |
|  | Media Browser: select the media list | `⇧Right` | `⇧Right` | matches |  |
|  | Metadata: loop | `⌘L` | `⌘L` | matches |  |
|  | Metadata: play | `Space` | `Space` | matches |  |

### Our commands in the Premiere set

| Command | Key |
|---|---|
| Command Palette, Open Recent | ⇧⌘P, ⇧⌘O |
| Focus Mode, Show or Hide Properties | ⌃⇧F, ⌃I |
| Next / Previous Sequence | ⌃Tab, ⌃⇧Tab |
| Duplicate Clips (Timeline) | ⌃D, and ⇧⌘/ as Premiere's Duplicate |
| Mute, Solo, Lock the targeted tracks | ⌃⌥M, ⌃⌥S, ⌃⌥L |
| Bypass Selected Effect (Effect Controls) | ⇧B |
| Add Keyframe to Selected Effect, Previous / Next Keyframe | ⌃K, ⌃[, ⌃] |
| Copy / Paste Effects | ⌃⇧C, ⌃⇧V |
| Loop, Linked Selection, Toggle Proxies | ⌃L, ⌃⇧L, ⌃P |
| Start or stop a screen recording; while one runs, pause and stop | ⌃⇧R; ⌃⇧P and ⌃⇧R |
| Add Zoom at Playhead | ⌥Z |
| Reset 3D Camera, Add 3D Camera Keyframe (3D Device Studio) | ⌥R, ⌃K |
| Review workspace | ⌥⇧8 |

## Edit (A B T, F9 F10)

Choose **Edit ▸ Keyboard Shortcuts… ▸ Edit (A B T, F9 F10)** for a layout based on
[DaVinci Resolve's Edit page](https://documents.blackmagicdesign.com/UserManuals/DaVinci-Resolve-20-Editors-Guide.pdf).
Switching shortcut sets leaves the workspace and theme alone. Save any changes to a custom set
before switching. Choose **Premiere Pro Compatible** to go back to the usual shortcuts.

| Action | Windows and Linux | macOS |
|---|---|---|
| Selection, Razor, Ripple Edit | A, B, T | A, B, T |
| Insert, Overwrite from Source | F9, F10 | F9, F10 |
| Add Edit, toggle clip enabled, Match Frame | Ctrl+B, D, F | Command+B, D, F |
| Clear In, Out, both | Alt+I, Alt+O, Alt+X | Option+I, Option+O, Option+X |
| Trim backward, forward | Comma, period | Comma, period |
| Toggle snapping, fit sequence | N, Shift+Z | N, Shift+Z |
| Zoom Timeline in, out | Ctrl+=, Ctrl+- | Command+=, Command+- |
| Clear selected Timeline clips and leave a gap | Backspace | Delete (⌫) |
| Ripple delete selected Timeline clips and close the gap | Delete | Forward Delete (⌦) or Fn+Delete |

T selects FilmCraft's Ripple Edit tool. Roll, Slip and Slide remain separate tools.
The two deletion shortcuts above apply when the Timeline has focus. See the
[agreed key mapping](https://github.com/storytold/filmcraft/issues/6090#issuecomment-7685393612)
and the [Edit page decision in #6107](https://github.com/storytold/filmcraft/issues/6107#resolve-edit-page-decision),
which follows the [DaVinci Resolve 21.1 Reference Manual, chapter 43, pp. 909–910](https://documents.blackmagicdesign.com/UserManuals/DaVinciResolveReferenceManual.pdf#page=909).
Other panels keep their own shortcuts. Undo restores the clips and their positions.
On keyboards that use the function row for system controls, you may need Fn for F9 and F10.

## Keyboard-only commands (M3.12)

Premiere has these as keys only (most are not in a menu). Modules: `filmcraft_engine::keyboard`
(engine) and `filmcraft_ui_egui::panels::keyboard` (UI); their module docs list each id.

| Group | Commands | Keys |
|---|---|---|
| Navigation | Go to Next/Previous Edit Point (targeted tracks), …on Any Track, Go to Selected Clip Start/End, Reveal Nested Sequence | Down/Up, Shift+Down/Up, Shift+Home/End, Cmd+Alt+F |
| Selection | Select Clip at Playhead, Select Next/Previous Clip, Select Find Box, Open Search | D, Cmd+Down/Up, Shift+F, Cmd+Shift+F |
| Trimming | Extend Previous/Next Edit To Playhead; Nudge Clip Selection Left/Right One/Five Frames, Up/Down; Slip and Slide Clip Selection Left/Right One/Five Frames | Shift+Q/W; Cmd+(Shift+)Left/Right, Alt+Up/Down; Cmd+Alt+(Shift+)Left/Right; Alt+(Shift+), / . (Timeline) |
| Targeting | Toggle All Video/Audio Targets, Toggle All Source Video/Audio; Toggle Target Video/Audio 1–8, Move All Video/Audio Targets Up/Down, Toggle Mute/Solo for targeted audio, Toggle Track Output for targeted video (unbound, as in Premiere) | Cmd+0/9, Cmd+Alt+0/9 |
| Tracks | Expand/Minimize All Tracks (again restores), Increase/Decrease Video/Audio Tracks Height, Show Next/Previous Screen | Shift+= / Shift+-, Cmd+= / Cmd+- / Alt+= / Alt+-, PageDown/PageUp (Timeline) |
| Work area | Set Work Area Bar In/Out Point (`sequence.setWorkAreaIn` / `setWorkAreaOut` in `filmcraft_engine::commands`; the Timeline panel menu's Work Area Bar shows and hides the bar) | Alt+[ / Alt+] (Timeline) |
| Monitors | Zoom Program/Source Monitor to 100%/Fit, Full Screen Program Monitor (the picture alone; Esc leaves it), Play In to Out with Preroll/Postroll, Play from Playhead to Out Point, Export Frame, Set/Clear Poster Frame | Cmd+Shift+1/0, Cmd+Alt+Shift+1/0, Ctrl+`, Shift+Space, Ctrl+Space, Shift+E, Cmd+P / Alt+P |
| Panels | Maximize or Restore Active Frame / Frame Under Cursor, Select Next/Previous Panel, Toggle Source/Program Monitor Focus, Workspaces 7–9 | Shift+`, `, Ctrl+Shift+. / ,, Alt+Shift+7/8/9 |
| Audio | Increase/Decrease Clip Volume (1 dB) and …Many (Settings ▸ Audio ▸ Large Volume Adjustment), Nudge Volume ±1/±3 dB, Toggle Audio During Scrubbing (off by default; hold Alt while dragging the playhead to hear it) | ] / [, Shift+] / Shift+[, Shift+S |
| Graphics | Increase/Decrease Font Size and Leading by One/Five Units, Left/Center/Right align text, Begin Text Editing, Nudge Selected Object by one/five (graphic layers, else Motion position) | Cmd+Alt+(Shift+)Left/Right, Alt+(Shift+)Up/Down, Cmd+Shift+L/C/R, Cmd+Alt+', Cmd+(Shift+)arrows (Program, Properties) |
| History panel | Delete (Delete Redoable Actions, which asks for OK first) | Backspace |
| Project panel | List/Icon/Toggle View, Hover Scrub, Thumbnail Size Next/Previous (and = / -), Move/Extend Selection, Mark In / Out of the hover-scrubbed clip | Cmd+PageUp/PageDown, Shift+\, Shift+H, Shift+] / Shift+[, arrows, Home/End, PageUp/PageDown, I / O |
| Text panel | Navigate/Select to Previous/Next Word and Line, Start/End of Segment, Delete (lift), Ripple Delete (extract), Show Program Transcript, Merge/Split Segments | arrows, Shift+arrows, Home/End, Shift+Home, Cmd+Shift+Down, Alt+Backspace, Backspace, Shift+X, Alt+M / Alt+S |
| Lined Script panel | Clear selected mark, candle, or setup thumbnail (the whole setup); text fields keep normal editing | Backspace / Delete |
| Other | Help (F1), Quit (Cmd+Q), Media Browser ▸ Open In Source Monitor (imports the file first), Send to Media Encoder (= Send to Export Queue, Alt+Shift+M), Metadata panel Play/Loop | |

Existing commands that only lacked their Premiere key were added to the table too (Close, Close
Project, Import from Media Browser, Get Media File Properties, Paste Attributes, Find, Edit
Original, Make Subclip, Audio Channels, the Graphics New Layer / Arrange / Select Layer commands,
Program monitor Show Rulers / Show Guides / Snap / Lock Guides, New Bin From Selection, Paste and
Paste Insert in the Timeline, the Audio Track Mixer Loop). The Audio Track Mixer menu's
Show/Hide Tracks… and Meter Input(s) Only are the commands `mixer.showHideTracks` and
`mixer.meterInputOnly`, on Cmd+Alt+T and Ctrl+Shift+I with the Audio Track Mixer focused.

Classic keeps its own keys where they differ (Shift+E is Clip ▸ Enable there, so Export
Frame has no key; the Premiere set moves Shift+E to Export Frame and Enable to ⇧⌘E).

## One key per marker color

Edit ▸ Keyboard Shortcuts lists an Add Marker command for each of the 16 marker colors
(`markers.add.<color>`, under Markers), unbound in every built-in preset. Bind one to add a
marker of that color in one keystroke; it marks the Source clip when the Source monitor has
focus, as Add Marker does. On a frame that already has a marker, the key opens that marker's
Edit Marker dialog instead of adding a second one, as Add Marker's key does. A color renamed in Settings ▸ Labels shows under its new name in
the Markers menu and in `shortcuts.list`; the Keyboard Shortcuts dialog names the built-in color.
Tests: `crates/engine/src/marker_color_commands.rs` and
`crates/ui-egui/tests/it/marker_color_keys_ui.rs`.

## Skipped Premiere default shortcuts

| Premiere command (key, scope) | Reason |
|---|---|
| Generative Media Tool (⇧V) | Adobe Firefly cloud generation; not part of FilmCraft. |
| Add to object / Subtract from object (⌘= / ⌘-) | Refine an AI object mask (Object Mask tool); FilmCraft has no AI object masks. |
| Change Draw Mode (⌥⌘L) | Premiere's shape draw modes for the Pen/shape tools; FilmCraft's shape tools have no draw modes. |
| Production panel: New Project, New Folder, Close Project, Make a Copy, Move Selection Home/End/Page Up/Page Down, Move To Trash, Open Project, Zoom In/Out (12 keys) | Productions (shared multi-project folders) are not implemented; there is no Production panel. |
| Search panel: Open in Source Monitor (⇧O) | No separate Search panel; Open Search (⇧⌘F) focuses the Project panel search. |
| Effect Controls: Loop During Audio-Only Playback (⌘L) | There is no audio-only playback mode. Delete does remove the selected effect. |
| Effects panel: New Custom Bin (⌘/), Delete Custom Item (Delete) | The Effects panel has no custom bins (effect presets live in the Presets bin). |
| Media Browser: Select Directory List / Select Media List (⇧← / ⇧→) | The directory tree and media list take no separate keyboard focus. |
| Project panel: Delete Selection with Options (⌘Delete) | Needs the "delete instances in sequences" dialog; plain Clear (Backspace) deletes. |
| Project panel: Next/Previous Column Field, Next/Previous Row Field (Tab, ⇧Tab, Return, ⇧Return) | The list view has no inline-editable metadata cells. |
| Text panel: Edit Segment (Return) | No inline transcript text editing (corrections go through `transcript.set`). |
| Text panel: Follow Active Monitor (⇧C), Show Source Transcript (⇧Z) | Only sequence transcripts exist; source clips have no transcript view. |

## Numpad keys

FilmCraft's shortcut engine runs on egui, which maps numpad digits to the same `Key::Num*` variants as the main keyboard row. This means **numpad digits cannot currently be bound independently** of their main-keyboard equivalents — binding `0` on the numpad binds `0` everywhere, and vice versa.

This is because egui reports numpad digits as the main-row digit keys (it does not expose distinct `Key::Numpad*` variants).

- `0` is bound to **Multi-Camera Record On/Off Toggle** in the Premiere-compatible preset; rebind it if you rely on numpad `0` for something else (Edit ▸ Keyboard Shortcuts…).

See [#2645](https://github.com/storytold/filmcraft/issues/2645) for upstream egui tracking.
