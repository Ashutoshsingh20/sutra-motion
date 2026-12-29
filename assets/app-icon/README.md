# Sutra Motion app icon

A thread (sutra) laid out as an S on a square grid, cut once near its end, as an editor cuts a clip. The piece after
the cut is red. It is original work, drawn by code.

| Colour | Hex | Used for |
|---|---|---|
| Black | `#11100e` | the tile |
| Cream | `#f1e7d3` | the thread |
| Oxide red | `#b5452c` | the piece after the cut |

- The mark stands on 7 by 7 square modules. No gradients, no curves in the mark.
- Every PNG is drawn at its own size on whole pixels, so nothing blurs at 16 px. The 16 px macOS icon has room for 5 by
  5 modules only and leaves out the cut and the turned-up end.
- macOS files use Apple's grid (a round-cornered tile, 824 of 1024 px, transparent margin). The others are square tiles.

| File | What |
|---|---|
| `sutra-motion.svg`, `sutra-motion-macos.svg` | the icon as vectors |
| `sutra-motion-mark.svg`, `sutra-motion-mark-dark.svg` | the mark alone, for the About box |
| `sutra-motion.icns` | macOS bundle icon (`packaging/macos/package.sh`) |
| `sutra-motion-macos-512.png` | Dock icon of a build that runs outside its bundle (`apps/filmcraft/src/main.rs`) |
| `filmcraft.ico`, `hicolor/`, `filmcraft-nightly*` | the same icon under the file names that the Windows, Linux and nightly packaging read |

Regenerate all of them, and the web favicon, with `python3 packaging/icons.py` (Python 3 only; `iconutil` on macOS for
the `.icns`). Each file needs its `.attribution` sidecar and a row in `ATTRIBUTION.md`.
