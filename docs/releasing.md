# Releasing Sutra Motion

Sutra Motion is released for Macs with Apple silicon only. The scripts in `packaging/linux`, `packaging/windows`,
`packaging/freebsd` and `packaging/web` are FilmCraft's. They still carry its name, nobody has run them for this app, and their
"nightly" options need files that were removed here. Do not release with them.

## Build the app and the installer

1. Set the version in `Cargo.toml` (`[workspace.package]`) and run `cargo check` so that `Cargo.lock` follows.
2. Run `packaging/macos/package.sh`. It builds for macOS 14 or later and puts two files into `dist/release/`:
   `sutra-motion-<version>-macos-aarch64.dmg` with the app, and `sutra-motion-cli-<version>-macos-aarch64.zip` with the command
   line program alone.
3. Test the packaged app from outside, which needs ffmpeg:

   ```sh
   A="target/macos-package/Sutra Motion.app/Contents/MacOS"
   python3 -B tests/acceptance/acceptance.py "$A/sutra-motion-cli" --app "$A/Sutra Motion"
   ```

What the package holds:

- `Info.plist` comes from `Info.plist.in`: bundle id `com.sutramotion.app`, the `.sutramotion` document type, the permission
  texts, the version and the build commit.
- The licences, `NOTICE` and `ATTRIBUTION.md` are in `Contents/Resources`, and the command line program is in `Contents/MacOS`.
- `--skip-build` packages the programs that are in the target directory already.

To keep the folder names of your Mac out of the programs, build with
`RUSTFLAGS="--remap-path-prefix=$HOME=/build"`, and `CFLAGS` and `CXXFLAGS` set to `-ffile-prefix-map=$HOME=/build`.

## Signing

The signature is ad hoc unless `MACOS_SIGN_IDENTITY` names an identity. Gatekeeper blocks an ad hoc signed app on other Macs until
its user allows it in System Settings. The hardened runtime is on either way, with the entitlements in `entitlements.plist`.

Notarization runs with a Developer ID identity and `APPLE_ID`, `APPLE_PASSWORD` and `APPLE_TEAM_ID`. It has not been tried yet.
