# Sutra Motion

A free video editor for the Mac, written in Rust. It has the keyboard shortcuts editors already know from Premiere Pro, records the
screen, and puts clips on 3D phones and laptops.

[Website and download](https://motion.sutrifytech.com) · [What works, and how it was tested](STATUS.md) ·
[Report a problem](https://motion.sutrifytech.com/questions#contact)

**This is an early build.** Expect missing features, rough edges and bugs. Keep copies of your projects and media, and do not use it
for work you cannot redo.

- Runs on Macs with Apple silicon and macOS 14 or later. Other platforms are not built or tested.
- Works offline. There is no account, no telemetry and no update check. Speech-to-text models and natural voices are downloaded only
  when you ask for them, and the app shows the source and size first.
- Projects are saved as `.sutramotion`. FilmCraft projects (`.fcproj`) open too, and Premiere projects (`.prproj`) can be imported in part.
- Settings, auto-saves and logs are in `~/Library/Application Support/Sutra Motion`.

## Where the code comes from

Sutra Motion is based on [FilmCraft](https://github.com/storytold/filmcraft) by the ArtCraft Team and contributors, at commit
`4ef95a7`, and **most of the code is theirs**. It is a separate project: the ArtCraft Team does not make, sponsor or support it.

Of about 596,000 lines of Rust in this repository, about 440,000 came with FilmCraft and about 107,000 are copies of two of its
interface libraries with small changes (`vendor/`). About 50,000 lines are new here. They were written with an AI coding assistant,
Claude, and checked with the tests in this repository. New in this app:

| What | Where to read about it |
|---|---|
| 3D scenes with a phone, a laptop, a monitor, a tablet or your own glTF model | [docs/3d-models.md](docs/3d-models.md) |
| Screen and camera recorder, with zooms suggested from your clicks | [docs/screen-recording.md](docs/screen-recording.md) |
| Premiere-compatible shortcuts, compared one by one | [docs/keyboard.md](docs/keyboard.md) |
| Search by what a clip shows | [docs/media-search.md](docs/media-search.md) |
| Vertical, square and wide copies that follow people | [docs/auto-reframe.md](docs/auto-reframe.md) |
| VST3 and OpenFX plug-ins, in a process of their own | [docs/vst3.md](docs/vst3.md), [docs/openfx.md](docs/openfx.md) |

To see every change, compare this folder with FilmCraft at that commit:

```sh
git clone https://github.com/storytold/filmcraft && git -C filmcraft checkout 4ef95a7
diff -ru filmcraft sutra-motion | less
```

The other pages in [docs/](docs/) come from FilmCraft. Most of what they say applies here, but they use FilmCraft's name, and its
feature lists, scores and performance figures are FilmCraft's own claims, which have not been checked here.

## Check it before you run it

- The app downloads only two kinds of files, voices and speech-to-text models, and asks you first: `crates/tts/src/download.rs`, and
  `crates/engine/src/speech_models.rs` with FilmCraft's library `craft-asr`. The automation server listens on this Mac only. It is
  off unless you start the app with `--control` or allow agents in Settings, AI Integrations.
- Screen, microphone and camera go through the permission questions of macOS. The pointer track holds positions and clicks, never keys.
- VST3 and OpenFX plug-ins run in a separate program. All `unsafe` code of this repository is in `crates/platform`.
  [SECURITY.md](SECURITY.md) says how to report a hole.
- The download on the website was built from this code with `packaging/macos/package.sh`. Your own build will not be the same byte for
  byte: signatures, folder names and compiler versions differ.

## Build

You need a Mac with Apple silicon, the Xcode Command Line Tools and stable Rust 1.95 or later ([rustup](https://rustup.rs)). The
first build downloads the dependencies, needs about 5 GB of disk space, and took about 35 minutes on an M2 with 16 GB of memory.
These settings shorten it, and make the app a little slower:

```sh
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
```

```sh
cargo run --release -p filmcraft              # run the app
cargo run --release -p filmcraft -- --demo    # run it with the demo project
packaging/macos/package.sh                    # build "Sutra Motion.app" and a .dmg into dist/release/
```

The crates and commands keep FilmCraft's names (`filmcraft-*`), so that its fixes can still be merged. The packaged app is signed ad
hoc: it runs on the Mac that built it, and Gatekeeper on other Macs blocks it until you allow it in System Settings.

## Licence

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option, as FilmCraft is. Required notices are in [NOTICE](NOTICE). Fonts,
icons and other assets are listed with their authors and licences in [ATTRIBUTION.md](ATTRIBUTION.md).
