//! The VST3 effects installed on the Mac, as effects of the mixer.
//!
//! [`Vst3`] is a `PluginHost` of `filmcraft_render::audio_fx::plugins` like the Audio Units are, and
//! `crate::audio_plugins` hands both over together. The program itself never loads a plug-in: that
//! happens in helper processes (`crate::plugin_process`), where `service` answers what `host` asks.
//!
//! VST is a trademark of Steinberg Media Technologies GmbH.

#[allow(unsafe_code)]
mod abi;
mod host;
#[allow(unsafe_code)]
mod objects;
#[allow(unsafe_code)]
mod plug;
mod preset;
mod scan;
pub(crate) mod service;

pub use host::Vst3;
pub use scan::PATH_VARIABLE;

/// The number of a class as projects and preset files write it: 32 capital hexadecimal digits.
fn id_text(id: &abi::Tuid) -> String {
    id.iter().map(|b| format!("{b:02X}")).collect()
}

fn id_from_text(text: &str) -> Option<abi::Tuid> {
    if text.len() != 32 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u128::from_str_radix(text, 16).ok().map(u128::to_be_bytes)
}

#[cfg(test)]
mod tests;
