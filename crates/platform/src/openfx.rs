//! The OpenFX filters installed on the Mac, as effects on clips.
//!
//! [`OpenFx`] is a `VideoPluginHost` of `filmcraft_render::video_plugins`. Like VST3 plug-ins they only
//! ever run in helper processes (`crate::plugin_process`): `host` asks, `service` answers, and the
//! pictures are in memory both sides see (`memory`).
//!
//! OpenFX is an open standard of the Academy Software Foundation.

#[allow(unsafe_code)]
mod abi;
mod host;
#[allow(unsafe_code)]
pub(crate) mod memory;
mod params;
#[allow(unsafe_code)]
mod plug;
#[allow(unsafe_code)]
mod props;
pub(crate) mod service;
#[allow(unsafe_code)]
mod suites;

pub use host::{OpenFx, PATH_VARIABLE, register};

#[cfg(test)]
mod tests;
