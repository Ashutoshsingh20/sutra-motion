//! The part of the VST3 interfaces that a host of audio effects needs, as C sees them on macOS.
//!
//! Written by hand after the headers in Steinberg's `vst3_pluginterfaces` 3.8.1 (MIT licence,
//! Copyright (c) 2026, Steinberg Media Technologies GmbH). An object is a pointer to a pointer to a
//! table of functions; the first three of every table are those of [`Unknown`]. Methods this host
//! never calls keep their place as [`Unused`].

use std::ffi::{c_char, c_void};

pub type This = *mut c_void;
pub type Tuid = [u8; 16];
pub type Unused = unsafe extern "C" fn();
pub type Text = [u16; 128];

pub const OK: i32 = 0;
/// "No", which is also what many methods say when they have nothing to do.
pub const FALSE: i32 = 1;
pub const NO_INTERFACE: i32 = -1;
pub const INVALID_ARGUMENT: i32 = 2;
pub const NOT_IMPLEMENTED: i32 = 3;
pub const OUT_OF_MEMORY: i32 = 6;

const fn uid(a: u32, b: u32, c: u32, d: u32) -> Tuid {
    ((a as u128) << 96 | (b as u128) << 64 | (c as u128) << 32 | d as u128).to_be_bytes()
}

pub const UNKNOWN: Tuid = uid(0x0000_0000, 0x0000_0000, 0xC000_0000, 0x0000_0046);
pub const HOST_APPLICATION: Tuid = uid(0x58E5_95CC, 0xDB2D_4969, 0x8B6A_AF8C, 0x36A6_64E5);
pub const MESSAGE: Tuid = uid(0x936F_033B, 0xC6C0_47DB, 0xBB08_82F8, 0x13C1_E613);
pub const ATTRIBUTE_LIST: Tuid = uid(0x1E5F_0AEB, 0xCC7F_4533, 0xA254_4011, 0x38AD_5EE4);
pub const STREAM: Tuid = uid(0xC3BF_6EA2, 0x3099_4752, 0x9B6B_F990, 0x1EE3_3E9B);
pub const COMPONENT_HANDLER: Tuid = uid(0x93A0_BEA3, 0x0BD0_45DB, 0x8E89_0B0C, 0xC1E4_6AC6);
pub const PARAMETER_CHANGES: Tuid = uid(0xA477_9663, 0x0BB6_4A56, 0xB443_84A8, 0x466F_EB9D);
pub const PARAM_VALUE_QUEUE: Tuid = uid(0x0126_3A18, 0xED07_4F6F, 0x98C9_D356, 0x4686_F9BA);

/// An interface: its number and its table of functions.
pub trait Interface {
    const IID: Tuid;
}

#[repr(C)]
pub struct Unknown {
    pub query_interface: unsafe extern "C" fn(This, *const Tuid, *mut This) -> i32,
    pub add_ref: unsafe extern "C" fn(This) -> u32,
    pub release: unsafe extern "C" fn(This) -> u32,
}

#[repr(C)]
pub struct Factory {
    pub unknown: Unknown,
    pub get_factory_info: unsafe extern "C" fn(This, *mut FactoryInfo) -> i32,
    pub count_classes: unsafe extern "C" fn(This) -> i32,
    pub get_class_info: unsafe extern "C" fn(This, i32, *mut ClassInfo) -> i32,
    pub create_instance: unsafe extern "C" fn(This, *const Tuid, *const Tuid, *mut This) -> i32,
}
impl Interface for Factory {
    const IID: Tuid = uid(0x7A4D_811C, 0x5211_4A1F, 0xAED9_D2EE, 0x0B43_BF9F);
}

#[repr(C)]
pub struct Factory2 {
    pub factory: Factory,
    pub get_class_info2: unsafe extern "C" fn(This, i32, *mut ClassInfo2) -> i32,
}
impl Interface for Factory2 {
    const IID: Tuid = uid(0x0007_B650, 0xF24B_4C0B, 0xA464_EDB9, 0xF00B_2ABB);
}

#[repr(C)]
pub struct Factory3 {
    pub factory: Factory2,
    pub get_class_info_unicode: unsafe extern "C" fn(This, i32, *mut ClassInfoW) -> i32,
    pub set_host_context: unsafe extern "C" fn(This, This) -> i32,
}
impl Interface for Factory3 {
    const IID: Tuid = uid(0x4555_A2AB, 0xC123_4E57, 0x9B12_2910, 0x3687_8931);
}

/// `IPluginBase`, the start of a component and of a controller.
#[repr(C)]
pub struct Base {
    pub unknown: Unknown,
    pub initialize: unsafe extern "C" fn(This, This) -> i32,
    pub terminate: unsafe extern "C" fn(This) -> i32,
}

#[repr(C)]
pub struct Component {
    pub base: Base,
    pub get_controller_class_id: unsafe extern "C" fn(This, *mut Tuid) -> i32,
    pub set_io_mode: Unused,
    pub get_bus_count: unsafe extern "C" fn(This, i32, i32) -> i32,
    pub get_bus_info: unsafe extern "C" fn(This, i32, i32, i32, *mut BusInfo) -> i32,
    pub get_routing_info: Unused,
    pub activate_bus: unsafe extern "C" fn(This, i32, i32, i32, u8) -> i32,
    pub set_active: unsafe extern "C" fn(This, u8) -> i32,
    pub set_state: unsafe extern "C" fn(This, This) -> i32,
    pub get_state: unsafe extern "C" fn(This, This) -> i32,
}
impl Interface for Component {
    const IID: Tuid = uid(0xE831_FF31, 0xF2D5_4301, 0x928E_BBEE, 0x2569_7802);
}

#[repr(C)]
pub struct Processor {
    pub unknown: Unknown,
    pub set_bus_arrangements: unsafe extern "C" fn(This, *mut u64, i32, *mut u64, i32) -> i32,
    pub get_bus_arrangement: unsafe extern "C" fn(This, i32, i32, *mut u64) -> i32,
    pub can_process_sample_size: unsafe extern "C" fn(This, i32) -> i32,
    pub get_latency_samples: unsafe extern "C" fn(This) -> u32,
    pub setup_processing: unsafe extern "C" fn(This, *mut ProcessSetup) -> i32,
    pub set_processing: unsafe extern "C" fn(This, u8) -> i32,
    pub process: unsafe extern "C" fn(This, *mut ProcessData) -> i32,
    pub get_tail_samples: unsafe extern "C" fn(This) -> u32,
}
impl Interface for Processor {
    const IID: Tuid = uid(0x4204_3F99, 0xB7DA_453C, 0xA569_E79D, 0x9AAE_C33D);
}

#[repr(C)]
pub struct Controller {
    pub base: Base,
    pub set_component_state: unsafe extern "C" fn(This, This) -> i32,
    pub set_state: unsafe extern "C" fn(This, This) -> i32,
    pub get_state: unsafe extern "C" fn(This, This) -> i32,
    pub get_parameter_count: unsafe extern "C" fn(This) -> i32,
    pub get_parameter_info: unsafe extern "C" fn(This, i32, *mut ParameterInfo) -> i32,
    pub get_param_string_by_value: unsafe extern "C" fn(This, u32, f64, *mut Text) -> i32,
    pub get_param_value_by_string: Unused,
    pub normalized_param_to_plain: unsafe extern "C" fn(This, u32, f64) -> f64,
    pub plain_param_to_normalized: unsafe extern "C" fn(This, u32, f64) -> f64,
    pub get_param_normalized: unsafe extern "C" fn(This, u32) -> f64,
    pub set_param_normalized: unsafe extern "C" fn(This, u32, f64) -> i32,
    pub set_component_handler: unsafe extern "C" fn(This, This) -> i32,
    pub create_view: Unused,
}
impl Interface for Controller {
    const IID: Tuid = uid(0xDCD7_BBE3, 0x7742_448D, 0xA874_AACC, 0x979C_759E);
}

#[repr(C)]
pub struct ConnectionPoint {
    pub unknown: Unknown,
    pub connect: unsafe extern "C" fn(This, This) -> i32,
    pub disconnect: unsafe extern "C" fn(This, This) -> i32,
    pub notify: Unused,
}
impl Interface for ConnectionPoint {
    const IID: Tuid = uid(0x70A4_156F, 0x6E6E_4026, 0x9891_48BF, 0xAA60_D8D1);
}

/// The first methods of `IUnitInfo`: groups of parameters, and lists of programs.
#[repr(C)]
pub struct Units {
    pub unknown: Unknown,
    pub get_unit_count: unsafe extern "C" fn(This) -> i32,
    pub get_unit_info: unsafe extern "C" fn(This, i32, *mut UnitInfo) -> i32,
}
impl Interface for Units {
    const IID: Tuid = uid(0x3D4B_D6B5, 0x913A_4FD2, 0xA886_E768, 0xA5EB_92C1);
}

// ---- what this host implements

#[repr(C)]
pub struct HostApplication {
    pub unknown: Unknown,
    pub get_name: unsafe extern "C" fn(This, *mut Text) -> i32,
    pub create_instance: unsafe extern "C" fn(This, *const Tuid, *const Tuid, *mut This) -> i32,
}

#[repr(C)]
pub struct ComponentHandler {
    pub unknown: Unknown,
    pub begin_edit: unsafe extern "C" fn(This, u32) -> i32,
    pub perform_edit: unsafe extern "C" fn(This, u32, f64) -> i32,
    pub end_edit: unsafe extern "C" fn(This, u32) -> i32,
    pub restart_component: unsafe extern "C" fn(This, i32) -> i32,
}

#[repr(C)]
pub struct Stream {
    pub unknown: Unknown,
    pub read: unsafe extern "C" fn(This, *mut u8, i32, *mut i32) -> i32,
    pub write: unsafe extern "C" fn(This, *const u8, i32, *mut i32) -> i32,
    pub seek: unsafe extern "C" fn(This, i64, i32, *mut i64) -> i32,
    pub tell: unsafe extern "C" fn(This, *mut i64) -> i32,
}

#[repr(C)]
pub struct Message {
    pub unknown: Unknown,
    pub get_message_id: unsafe extern "C" fn(This) -> *const c_char,
    pub set_message_id: unsafe extern "C" fn(This, *const c_char),
    pub get_attributes: unsafe extern "C" fn(This) -> This,
}

#[repr(C)]
pub struct AttributeList {
    pub unknown: Unknown,
    pub set_int: unsafe extern "C" fn(This, *const c_char, i64) -> i32,
    pub get_int: unsafe extern "C" fn(This, *const c_char, *mut i64) -> i32,
    pub set_float: unsafe extern "C" fn(This, *const c_char, f64) -> i32,
    pub get_float: unsafe extern "C" fn(This, *const c_char, *mut f64) -> i32,
    pub set_string: unsafe extern "C" fn(This, *const c_char, *const u16) -> i32,
    pub get_string: unsafe extern "C" fn(This, *const c_char, *mut u16, u32) -> i32,
    pub set_binary: unsafe extern "C" fn(This, *const c_char, *const u8, u32) -> i32,
    pub get_binary: unsafe extern "C" fn(This, *const c_char, *mut *const u8, *mut u32) -> i32,
}

#[repr(C)]
pub struct ParameterChanges {
    pub unknown: Unknown,
    pub get_parameter_count: unsafe extern "C" fn(This) -> i32,
    pub get_parameter_data: unsafe extern "C" fn(This, i32) -> This,
    pub add_parameter_data: unsafe extern "C" fn(This, *const u32, *mut i32) -> This,
}

#[repr(C)]
pub struct ParamValueQueue {
    pub unknown: Unknown,
    pub get_parameter_id: unsafe extern "C" fn(This) -> u32,
    pub get_point_count: unsafe extern "C" fn(This) -> i32,
    pub get_point: unsafe extern "C" fn(This, i32, *mut i32, *mut f64) -> i32,
    pub add_point: unsafe extern "C" fn(This, i32, f64, *mut i32) -> i32,
}

// ---- structures

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FactoryInfo {
    pub vendor: [u8; 64],
    pub url: [u8; 256],
    pub email: [u8; 128],
    pub flags: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClassInfo {
    pub cid: Tuid,
    pub cardinality: i32,
    pub category: [u8; 32],
    pub name: [u8; 64],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClassInfo2 {
    pub start: ClassInfo,
    pub flags: u32,
    pub sub_categories: [u8; 128],
    pub vendor: [u8; 64],
    pub version: [u8; 64],
    pub sdk_version: [u8; 64],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClassInfoW {
    pub cid: Tuid,
    pub cardinality: i32,
    pub category: [u8; 32],
    pub name: [u16; 64],
    pub flags: u32,
    pub sub_categories: [u8; 128],
    pub vendor: [u16; 64],
    pub version: [u16; 64],
    pub sdk_version: [u16; 64],
}

pub const AUDIO: i32 = 0;
pub const INPUT: i32 = 0;
pub const OUTPUT: i32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BusInfo {
    pub media: i32,
    pub direction: i32,
    pub channels: i32,
    pub name: Text,
    /// 0 for the main bus, 1 for an auxiliary one.
    pub kind: i32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UnitInfo {
    pub id: i32,
    pub parent: i32,
    pub name: Text,
    pub program_list: i32,
}

pub const CAN_AUTOMATE: i32 = 1 << 0;
pub const READ_ONLY: i32 = 1 << 1;
pub const LIST: i32 = 1 << 3;
pub const HIDDEN: i32 = 1 << 4;
pub const PROGRAM_CHANGE: i32 = 1 << 15;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ParameterInfo {
    pub id: u32,
    pub title: Text,
    pub short_title: Text,
    pub units: Text,
    pub steps: i32,
    pub default: f64,
    pub unit: i32,
    pub flags: i32,
}

pub const LATENCY_CHANGED: i32 = 1 << 3;

pub const REAL_TIME: i32 = 0;
pub const OFFLINE: i32 = 2;

#[repr(C)]
pub struct ProcessSetup {
    pub mode: i32,
    /// 0: 32-bit samples.
    pub sample_size: i32,
    pub max_block: i32,
    pub sample_rate: f64,
}

#[repr(C)]
pub struct BusBuffers {
    pub channels: i32,
    /// One bit per channel that is silent.
    pub silence: u64,
    pub buffers: *mut *mut f32,
}

#[repr(C)]
pub struct ProcessData {
    pub mode: i32,
    pub sample_size: i32,
    pub samples: i32,
    pub inputs: i32,
    pub outputs: i32,
    pub input: *mut BusBuffers,
    pub output: *mut BusBuffers,
    pub input_changes: This,
    pub output_changes: This,
    pub input_events: This,
    pub output_events: This,
    pub context: *mut ProcessContext,
}

pub const PLAYING: u32 = 1 << 1;
pub const PROJECT_TIME_MUSIC_VALID: u32 = 1 << 9;
pub const TEMPO_VALID: u32 = 1 << 10;
pub const BAR_POSITION_VALID: u32 = 1 << 11;
pub const TIME_SIGNATURE_VALID: u32 = 1 << 13;
pub const CONTINUOUS_TIME_VALID: u32 = 1 << 17;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ProcessContext {
    pub state: u32,
    pub sample_rate: f64,
    pub project_time: i64,
    pub system_time: i64,
    pub continuous_time: i64,
    pub project_time_music: f64,
    pub bar_position: f64,
    pub cycle_start: f64,
    pub cycle_end: f64,
    pub tempo: f64,
    pub signature_top: i32,
    pub signature_bottom: i32,
    /// `Chord`: two bytes and an i16.
    pub chord: [u16; 2],
    pub smpte_offset: i32,
    /// `FrameRate`: frames per second and flags.
    pub frame_rate: [u32; 2],
    pub samples_to_next_clock: i32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    /// The sizes in `vststructsizecheck.h` of the VST3 SDK, for 64-bit macOS.
    #[test]
    fn structures_have_the_sizes_of_the_c_headers() {
        assert_eq!(size_of::<FactoryInfo>(), 452);
        assert_eq!(size_of::<ClassInfo>(), 116);
        assert_eq!(size_of::<ClassInfo2>(), 440);
        assert_eq!(size_of::<ClassInfoW>(), 696);
        assert_eq!(size_of::<BusInfo>(), 276);
        assert_eq!(size_of::<UnitInfo>(), 268);
        assert_eq!(size_of::<ParameterInfo>(), 792);
        assert_eq!(size_of::<ProcessSetup>(), 24);
        assert_eq!(size_of::<BusBuffers>(), 24);
        assert_eq!(size_of::<ProcessData>(), 80);
        assert_eq!(size_of::<ProcessContext>(), 112);
        assert_eq!(offset_of!(ProcessContext, tempo), 72);
    }
}
