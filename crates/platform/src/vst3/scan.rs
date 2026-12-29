//! Where VST3 plug-ins are looked for.

use std::path::{Path, PathBuf};

/// More folders to look in, separated by colons.
pub const PATH_VARIABLE: &str = "SUTRA_VST3_PATH";

/// The folders macOS has for VST3 plug-ins, and those of [`PATH_VARIABLE`].
pub fn folders() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(|h| Path::new(&h).join("Library/Audio/Plug-Ins/VST3"));
    let extra = std::env::var_os(PATH_VARIABLE).map(|v| std::env::split_paths(&v).filter(|p| !p.as_os_str().is_empty()).collect::<Vec<_>>());
    home.into_iter().chain(["/Library/Audio/Plug-Ins/VST3".into()]).chain(extra.unwrap_or_default()).collect()
}
