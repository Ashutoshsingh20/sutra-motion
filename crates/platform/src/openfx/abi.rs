//! The C structures of OpenFX that a host needs.
//!
//! Written by hand after the headers of OpenFX 1.5 (BSD-3-Clause, Copyright (c) 2025, OpenFX and
//! contributors to the OpenFX project). Handles are addresses that only the side that made them reads.

use std::ffi::{c_char, c_int, c_uint, c_void};

pub type Handle = *mut c_void;

pub const OK: c_int = 0;
pub const FAILED: c_int = 1;
pub const UNKNOWN: c_int = 3;
pub const MISSING_FEATURE: c_int = 4;
pub const UNSUPPORTED: c_int = 5;
pub const EXISTS: c_int = 6;
pub const MEMORY: c_int = 8;
pub const BAD_HANDLE: c_int = 9;
pub const BAD_INDEX: c_int = 10;
pub const BAD_VALUE: c_int = 11;
pub const REPLY_DEFAULT: c_int = 14;

#[repr(C)]
pub struct Host {
    pub properties: Handle,
    pub fetch_suite: unsafe extern "C" fn(Handle, *const c_char, c_int) -> *const c_void,
}

#[repr(C)]
pub struct Plugin {
    pub api: *const c_char,
    pub api_version: c_int,
    pub identifier: *const c_char,
    pub major: c_uint,
    pub minor: c_uint,
    pub set_host: Option<unsafe extern "C" fn(*const Host)>,
    pub main: Option<unsafe extern "C" fn(*const c_char, *const c_void, Handle, Handle) -> c_int>,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RectD {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
}

type SetOne<T> = unsafe extern "C" fn(Handle, *const c_char, c_int, T) -> c_int;
type SetMany<T> = unsafe extern "C" fn(Handle, *const c_char, c_int, *const T) -> c_int;
type Get<T> = unsafe extern "C" fn(Handle, *const c_char, c_int, *mut T) -> c_int;

#[repr(C)]
pub struct PropertySuite {
    pub set_pointer: SetOne<*mut c_void>,
    pub set_text: SetOne<*mut c_char>,
    pub set_double: SetOne<f64>,
    pub set_int: SetOne<c_int>,
    pub set_pointers: SetMany<*mut c_void>,
    pub set_texts: SetMany<*mut c_char>,
    pub set_doubles: SetMany<f64>,
    pub set_ints: SetMany<c_int>,
    pub get_pointer: Get<*mut c_void>,
    pub get_text: Get<*mut c_char>,
    pub get_double: Get<f64>,
    pub get_int: Get<c_int>,
    pub get_pointers: Get<*mut c_void>,
    pub get_texts: Get<*mut c_char>,
    pub get_doubles: Get<f64>,
    pub get_ints: Get<c_int>,
    pub reset: unsafe extern "C" fn(Handle, *const c_char) -> c_int,
    pub dimension: unsafe extern "C" fn(Handle, *const c_char, *mut c_int) -> c_int,
}

#[repr(C)]
pub struct ImageEffectSuite {
    pub get_property_set: unsafe extern "C" fn(Handle, *mut Handle) -> c_int,
    pub get_param_set: unsafe extern "C" fn(Handle, *mut Handle) -> c_int,
    pub clip_define: unsafe extern "C" fn(Handle, *const c_char, *mut Handle) -> c_int,
    pub clip_get_handle: unsafe extern "C" fn(Handle, *const c_char, *mut Handle, *mut Handle) -> c_int,
    pub clip_get_property_set: unsafe extern "C" fn(Handle, *mut Handle) -> c_int,
    pub clip_get_image: unsafe extern "C" fn(Handle, f64, *const RectD, *mut Handle) -> c_int,
    pub clip_release_image: unsafe extern "C" fn(Handle) -> c_int,
    pub clip_get_region_of_definition: unsafe extern "C" fn(Handle, f64, *mut RectD) -> c_int,
    pub abort: unsafe extern "C" fn(Handle) -> c_int,
    pub image_memory_alloc: unsafe extern "C" fn(Handle, usize, *mut Handle) -> c_int,
    pub image_memory_free: unsafe extern "C" fn(Handle) -> c_int,
    pub image_memory_lock: unsafe extern "C" fn(Handle, *mut *mut c_void) -> c_int,
    pub image_memory_unlock: unsafe extern "C" fn(Handle) -> c_int,
}

/// Functions with `...` are stored as plain addresses: `suites` says how they take their arguments.
#[repr(C)]
pub struct ParameterSuite {
    pub define: unsafe extern "C" fn(Handle, *const c_char, *const c_char, *mut Handle) -> c_int,
    pub get_handle: unsafe extern "C" fn(Handle, *const c_char, *mut Handle, *mut Handle) -> c_int,
    pub set_get_property_set: unsafe extern "C" fn(Handle, *mut Handle) -> c_int,
    pub get_property_set: unsafe extern "C" fn(Handle, *mut Handle) -> c_int,
    pub get_value: super::suites::GetValue,
    pub get_value_at_time: super::suites::GetValueAtTime,
    pub get_derivative: super::suites::GetValueAtTime,
    pub get_integral: super::suites::GetIntegral,
    pub set_value: super::suites::SetValue,
    pub set_value_at_time: super::suites::SetValueAtTime,
    pub get_num_keys: unsafe extern "C" fn(Handle, *mut c_uint) -> c_int,
    pub get_key_time: unsafe extern "C" fn(Handle, c_uint, *mut f64) -> c_int,
    pub get_key_index: unsafe extern "C" fn(Handle, f64, c_int, *mut c_int) -> c_int,
    pub delete_key: unsafe extern "C" fn(Handle, f64) -> c_int,
    pub delete_all_keys: unsafe extern "C" fn(Handle) -> c_int,
    pub copy: unsafe extern "C" fn(Handle, Handle, f64, *const c_void) -> c_int,
    pub edit_begin: unsafe extern "C" fn(Handle, *const c_char) -> c_int,
    pub edit_end: unsafe extern "C" fn(Handle) -> c_int,
}

#[repr(C)]
pub struct MemorySuite {
    pub alloc: unsafe extern "C" fn(Handle, usize, *mut *mut c_void) -> c_int,
    pub free: unsafe extern "C" fn(*mut c_void) -> c_int,
}

pub type ThreadFunction = unsafe extern "C" fn(c_uint, c_uint, *mut c_void);

#[repr(C)]
pub struct MultiThreadSuite {
    pub multi_thread: unsafe extern "C" fn(Option<ThreadFunction>, c_uint, *mut c_void) -> c_int,
    pub num_cpus: unsafe extern "C" fn(*mut c_uint) -> c_int,
    pub index: unsafe extern "C" fn(*mut c_uint) -> c_int,
    pub is_spawned: unsafe extern "C" fn() -> c_int,
    pub mutex_create: unsafe extern "C" fn(*mut Handle, c_int) -> c_int,
    pub mutex_destroy: unsafe extern "C" fn(Handle) -> c_int,
    pub mutex_lock: unsafe extern "C" fn(Handle) -> c_int,
    pub mutex_unlock: unsafe extern "C" fn(Handle) -> c_int,
    pub mutex_try_lock: unsafe extern "C" fn(Handle) -> c_int,
}

/// Version 2; version 1 is its first function. What comes after the format is not looked at.
#[repr(C)]
pub struct MessageSuite {
    pub message: unsafe extern "C" fn(Handle, *const c_char, *const c_char, *const c_char) -> c_int,
    pub set_persistent: unsafe extern "C" fn(Handle, *const c_char, *const c_char, *const c_char) -> c_int,
    pub clear_persistent: unsafe extern "C" fn(Handle) -> c_int,
}

/// Version 1; the third argument of version 2's `start` is not looked at.
#[repr(C)]
pub struct ProgressSuite {
    pub start: unsafe extern "C" fn(Handle, *const c_char) -> c_int,
    pub update: unsafe extern "C" fn(Handle, f64) -> c_int,
    pub end: unsafe extern "C" fn(Handle) -> c_int,
}

#[repr(C)]
pub struct TimeLineSuite {
    pub get_time: unsafe extern "C" fn(Handle, *mut f64) -> c_int,
    pub goto_time: unsafe extern "C" fn(Handle, f64) -> c_int,
    pub get_bounds: unsafe extern "C" fn(Handle, *mut f64, *mut f64) -> c_int,
}
