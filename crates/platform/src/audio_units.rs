//! The Audio Units installed on the Mac, as effects of the mixer.
//!
//! [`register`] hands [`AudioUnits`] to `filmcraft_render::audio_fx::plugins`, which says how
//! plug-ins behave in a mix. Every open unit has a thread of its own (`worker`), so a plug-in
//! that never answers costs one waiting time and not the mixer, and macOS runs its code in a helper
//! process where it can, so one that crashes does not take the program with it (`unit`).

mod host;
#[allow(unsafe_code)]
mod unit;
mod worker;

pub use host::{AudioUnits, register};

#[cfg(test)]
pub(crate) mod tests;
