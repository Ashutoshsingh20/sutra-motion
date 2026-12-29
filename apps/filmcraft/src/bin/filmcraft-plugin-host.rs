//! The helper that runs plug-ins for the app, one process for each. It is a program of its own so
//! that only it needs the right to load other makers' code (`packaging/macos/plugin-host.entitlements`)
//! and starts quickly. Started by `filmcraft_platform::plugin_process`; useless by hand.

fn main() {
    #[cfg(target_os = "macos")]
    filmcraft_platform::plugin_process::serve();
    #[cfg(not(target_os = "macos"))]
    eprintln!("Plug-ins run on macOS only.");
}
