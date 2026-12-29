//! Every plug-in system of the Mac as the one the mixer knows: each plug-in goes to the system its
//! id names.

use std::sync::Arc;

use filmcraft_project::effect::plugin::{PluginState, VST3_PREFIX};
use filmcraft_render::audio_fx::plugins::{self, PluginConfig, PluginDescription, PluginError, PluginHost, PluginInfo, PluginInstance};

use crate::audio_units::AudioUnits;
use crate::vst3::Vst3;

#[derive(Default)]
pub struct AudioPlugins {
    units: AudioUnits,
    vst3: Vst3,
}

/// Make the audio plug-ins on this Mac available as effects (once, when the program starts).
pub fn register() {
    plugins::set_host(Some(Arc::new(AudioPlugins::default())));
}

impl AudioPlugins {
    /// With VST3 plug-ins from somewhere else than where this Mac keeps them.
    pub fn with_vst3(vst3: Vst3) -> Self {
        Self { units: AudioUnits::default(), vst3 }
    }

    fn of(&self, id: &str) -> &dyn PluginHost {
        if id.starts_with(VST3_PREFIX) { &self.vst3 } else { &self.units }
    }
}

impl PluginHost for AudioPlugins {
    fn list(&self) -> Vec<PluginInfo> {
        let mut list = self.units.list();
        list.extend(self.vst3.list());
        list
    }
    fn rescan(&self) -> Vec<PluginInfo> {
        let mut list = self.units.rescan();
        list.extend(self.vst3.rescan());
        list
    }
    fn searching(&self) -> bool {
        self.vst3.searching()
    }
    fn unreadable(&self) -> Vec<(String, String)> {
        self.vst3.unreadable()
    }
    fn describe(&self, id: &str, state: Option<&PluginState>) -> Result<PluginDescription, PluginError> {
        self.of(id).describe(id, state)
    }
    fn describe_preset(&self, id: &str, preset: usize) -> Result<PluginDescription, PluginError> {
        self.of(id).describe_preset(id, preset)
    }
    fn save_state(&self, id: &str, state: &PluginState, params: &[(String, f32)]) -> Result<Vec<u8>, PluginError> {
        self.of(id).save_state(id, state, params)
    }
    fn create(&self, config: &PluginConfig) -> Result<Box<dyn PluginInstance>, PluginError> {
        self.of(config.id).create(config)
    }
}
