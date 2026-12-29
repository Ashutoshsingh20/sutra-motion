//! The functions OpenFX plug-ins call: their clips and pictures, their parameters, memory, threads.
//!
//! A handle is the address of an [`Effect`], a [`Clip`], a [`Param`] or a property set, all of which
//! live at least as long as the plug-in may use them. They are only read through shared references;
//! what changes is behind a lock, because plug-ins ask from the threads they render with.

use std::cell::Cell;
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::ptr::{from_ref, null_mut};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::ThreadId;

use super::abi::{
    BAD_HANDLE, BAD_INDEX, BAD_VALUE, EXISTS, FAILED, Handle, ImageEffectSuite, MEMORY, MISSING_FEATURE, MemorySuite, MessageSuite, MultiThreadSuite, OK,
    ParameterSuite, ProgressSuite, REPLY_DEFAULT, RectD, ThreadFunction, TimeLineSuite, UNKNOWN, UNSUPPORTED,
};
use super::props::{self, Props};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// ------------------------------------------------------------------------------------- what handles are

/// How many values of which C type a parameter has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Ints(usize),
    Doubles(usize),
    Text,
    /// Groups, pages, buttons and what this host does not know.
    None,
}

pub fn shape(kind: &str) -> Shape {
    match kind.strip_prefix("OfxParamType").unwrap_or_default() {
        "Integer" | "Boolean" | "Choice" => Shape::Ints(1),
        "Integer2D" => Shape::Ints(2),
        "Integer3D" => Shape::Ints(3),
        "Double" => Shape::Doubles(1),
        "Double2D" => Shape::Doubles(2),
        "Double3D" | "RGB" => Shape::Doubles(3),
        "RGBA" => Shape::Doubles(4),
        "String" | "Custom" | "StrChoice" => Shape::Text,
        _ => Shape::None,
    }
}

/// The value of a parameter over time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    pub now: Vec<f64>,
    pub text: CString,
    /// Times of its keyframes, in frames.
    pub keys: Vec<f64>,
    /// Its values around now, for a parameter with keyframes. In order of time.
    pub samples: Vec<(f64, Vec<f64>)>,
}

impl Track {
    pub fn at(&self, time: f64, smooth: bool) -> Vec<f64> {
        let next = self.samples.iter().position(|s| s.0 >= time);
        match next {
            None => self.samples.last().map_or_else(|| self.now.clone(), |s| s.1.clone()),
            Some(0) => self.samples[0].1.clone(),
            Some(i) => {
                let ((ta, a), (tb, b)) = (&self.samples[i - 1], &self.samples[i]);
                let k = if *tb > *ta { (time - ta) / (tb - ta) } else { 1.0 };
                if !smooth {
                    return if k >= 1.0 { b.clone() } else { a.clone() };
                }
                a.iter().zip(b).map(|(a, b)| a + (b - a) * k).collect()
            }
        }
    }
}

pub struct Param {
    pub name: String,
    pub kind: String,
    pub props: Props,
    pub track: Mutex<Track>,
}

pub struct Clip {
    pub name: String,
    pub props: Props,
    /// Its effect's stage: a clip handle is all a plug-in passes when it asks for a picture.
    stage: Arc<Mutex<Stage>>,
}

/// One picture in shared memory. Rows go from the bottom up, without gaps.
#[derive(Clone, Copy, Debug)]
pub struct Picture {
    pub time: f64,
    pub data: usize,
}

/// What there is to render just now.
#[derive(Clone, Debug, Default)]
pub struct Stage {
    pub time: f64,
    pub length: f64,
    pub width: i32,
    pub height: i32,
    pub scale: f64,
    pub depth: &'static str,
    pub pixel: usize,
    pub source: Vec<Picture>,
    pub output: Option<Picture>,
}

impl Stage {
    /// The whole picture in canonical coordinates, which count full-resolution pixels.
    pub fn region(&self) -> RectD {
        let s = if self.scale > 0.0 { self.scale } else { 1.0 };
        RectD { x1: 0.0, y1: 0.0, x2: f64::from(self.width) / s, y2: f64::from(self.height) / s }
    }
}

/// A description of an effect, or an instance of one.
#[derive(Default)]
pub struct Effect {
    pub props: Props,
    pub param_props: Props,
    pub params: Mutex<Vec<Arc<Param>>>,
    pub clips: Mutex<Vec<Arc<Clip>>>,
    pub stage: Arc<Mutex<Stage>>,
    /// What the plug-in said last, for when it fails.
    pub said: Mutex<String>,
}

impl Effect {
    pub fn handle(&self) -> Handle {
        from_ref(self).cast_mut().cast()
    }
    pub fn param(&self, name: &str) -> Option<Arc<Param>> {
        lock(&self.params).iter().find(|p| p.name == name).cloned()
    }
    pub fn clip(&self, name: &str) -> Option<Arc<Clip>> {
        lock(&self.clips).iter().find(|c| c.name == name).cloned()
    }
    pub fn add_clip(&self, name: &str, props: Props) -> Arc<Clip> {
        let clip = Arc::new(Clip { name: name.to_owned(), props, stage: self.stage.clone() });
        lock(&self.clips).push(clip.clone());
        clip
    }
}

/// # Safety
/// `h` is null or the handle of a live `T`.
unsafe fn get<'a, T>(h: Handle) -> Option<&'a T> {
    // SAFETY: the caller's promise.
    unsafe { h.cast::<T>().as_ref() }
}

/// # Safety
/// `p` is null or a C string.
unsafe fn string(p: *const c_char) -> String {
    // SAFETY: the caller's promise.
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}

/// Write `v` where a plug-in wants it, if it wants it.
///
/// # Safety
/// `out` is null or has room for a `T`.
unsafe fn give<T>(out: *mut T, v: T) {
    if !out.is_null() {
        // SAFETY: not null, and the caller's promise.
        unsafe { out.write(v) };
    }
}

// SAFETY (every function below): OpenFX promises that handles are ones this host gave out for that
// kind of thing, that strings are C strings, and that pointers for results have room for them. Null
// is refused or skipped.

// ------------------------------------------------------------------------------------- pictures

unsafe extern "C" fn effect_props(e: Handle, out: *mut Handle) -> c_int {
    // SAFETY: see above.
    unsafe {
        let Some(e) = get::<Effect>(e) else { return BAD_HANDLE };
        give(out, e.props.handle());
    }
    OK
}
unsafe extern "C" fn effect_params(e: Handle, out: *mut Handle) -> c_int {
    // SAFETY: see above. A parameter set is the effect it belongs to.
    unsafe {
        if get::<Effect>(e).is_none() {
            return BAD_HANDLE;
        }
        give(out, e);
    }
    OK
}
unsafe extern "C" fn clip_define(e: Handle, name: *const c_char, out: *mut Handle) -> c_int {
    // SAFETY: see above.
    unsafe {
        let (Some(e), name) = (get::<Effect>(e), string(name)) else { return BAD_HANDLE };
        if e.clip(&name).is_some() {
            return EXISTS;
        }
        let props = Props::default()
            .with("OfxPropType", ["OfxTypeClip"])
            .with("OfxPropName", [name.as_str()])
            .with("OfxPropLabel", [name.as_str()])
            .with("OfxPropShortLabel", [name.as_str()])
            .with("OfxPropLongLabel", [name.as_str()])
            .with::<&str, 0>("OfxImageEffectPropSupportedComponents", [])
            .with("OfxImageEffectPropTemporalClipAccess", [0])
            .with("OfxImageClipPropOptional", [0])
            .with("OfxImageClipPropFieldExtraction", ["OfxFieldDoubled"])
            .with("OfxImageClipPropIsMask", [0])
            .with("OfxImageEffectPropSupportsTiles", [1]);
        give(out, e.add_clip(&name, props).props.handle());
    }
    OK
}
unsafe extern "C" fn clip_handle(e: Handle, name: *const c_char, clip: *mut Handle, props: *mut Handle) -> c_int {
    // SAFETY: see above.
    unsafe {
        let Some(e) = get::<Effect>(e) else { return BAD_HANDLE };
        let Some(c) = e.clip(&string(name)) else { return UNKNOWN };
        give(props, c.props.handle());
        give(clip, Arc::as_ptr(&c).cast_mut().cast());
    }
    OK
}
unsafe extern "C" fn clip_props(c: Handle, out: *mut Handle) -> c_int {
    // SAFETY: see above.
    unsafe {
        let Some(c) = get::<Clip>(c) else { return BAD_HANDLE };
        give(out, c.props.handle());
    }
    OK
}

unsafe extern "C" fn clip_image(c: Handle, time: f64, _: *const RectD, out: *mut Handle) -> c_int {
    // SAFETY: see above.
    let Some(c) = (unsafe { get::<Clip>(c) }) else { return BAD_HANDLE };
    if out.is_null() {
        return BAD_VALUE;
    }
    let s = lock(&c.stage).clone();
    let near =
        |list: &[Picture]| list.iter().copied().filter(|p| (p.time - time).abs() < 0.26).min_by(|a, b| (a.time - time).abs().total_cmp(&(b.time - time).abs()));
    let picture = match c.name.as_str() {
        "Output" => s.output,
        // a frame that was not announced is not there
        "Source" => near(&s.source),
        _ => None,
    };
    let Some(picture) = picture else { return FAILED };
    let r = s.region();
    let image = Props::default()
        .with("OfxPropType", ["OfxTypeImage"])
        .with("OfxImageEffectPropPixelDepth", [s.depth])
        .with("OfxImageEffectPropComponents", ["OfxImageComponentRGBA"])
        .with("OfxImageEffectPropPreMultiplication", ["OfxImageAlphaPremultiplied"])
        .with("OfxImageEffectPropRenderScale", [s.scale, s.scale])
        .with("OfxImageEffectPropOpenCLImage", [null_mut::<c_void>()])
        .with("OfxImagePropPixelAspectRatio", [1.0])
        .with("OfxImagePropData", [picture.data as *mut c_void])
        .with("OfxImagePropBounds", [0, 0, s.width, s.height])
        .with("OfxImagePropRegionOfDefinition", [0, 0, s.width, s.height])
        .with("OfxImageEffectPropRegionOfDefinition", [r.x1, r.y1, r.x2, r.y2])
        .with("OfxImagePropRowBytes", [s.width * s.pixel as i32])
        .with("OfxImagePropField", ["OfxFieldNone"])
        .with("OfxImagePropUniqueIdentifier", [format!("{}@{}", c.name, picture.time).as_str()]);
    // SAFETY: not null; `clip_release` takes the box back.
    unsafe { out.write(Box::into_raw(Box::new(image)).cast()) };
    OK
}
unsafe extern "C" fn clip_release(image: Handle) -> c_int {
    if image.is_null() {
        return BAD_HANDLE;
    }
    // SAFETY: only `clip_image` gives out image handles, and each is released once.
    drop(unsafe { Box::from_raw(image.cast::<Props>()) });
    OK
}
unsafe extern "C" fn clip_region(c: Handle, _: f64, out: *mut RectD) -> c_int {
    // SAFETY: see above.
    unsafe {
        let Some(c) = get::<Clip>(c) else { return BAD_HANDLE };
        give(out, lock(&c.stage).region());
    }
    OK
}
/// A render that is not wanted any more is stopped with the whole process.
unsafe extern "C" fn abort(_: Handle) -> c_int {
    0
}

unsafe extern "C" fn image_memory_alloc(_: Handle, bytes: usize, out: *mut Handle) -> c_int {
    // SAFETY: see above. The memory is its own handle.
    unsafe { memory_alloc(null_mut(), bytes, out) }
}
unsafe extern "C" fn image_memory_free(m: Handle) -> c_int {
    // SAFETY: a handle of `image_memory_alloc`.
    unsafe { memory_free(m) }
}
unsafe extern "C" fn image_memory_lock(m: Handle, out: *mut *mut c_void) -> c_int {
    if m.is_null() {
        return BAD_HANDLE;
    }
    // SAFETY: see above.
    unsafe { give(out, m) };
    OK
}
unsafe extern "C" fn image_memory_unlock(_: Handle) -> c_int {
    OK
}

static IMAGE_EFFECT: ImageEffectSuite = ImageEffectSuite {
    get_property_set: effect_props,
    get_param_set: effect_params,
    clip_define,
    clip_get_handle: clip_handle,
    clip_get_property_set: clip_props,
    clip_get_image: clip_image,
    clip_release_image: clip_release,
    clip_get_region_of_definition: clip_region,
    abort,
    image_memory_alloc,
    image_memory_free,
    image_memory_lock,
    image_memory_unlock,
};

// ------------------------------------------------------------------------------------- parameters

/// What every parameter starts with.
fn param_defaults(kind: &str, name: &str) -> Props {
    let p = Props::default()
        .with("OfxPropType", ["OfxTypeParameter"])
        .with("OfxParamPropType", [kind])
        .with("OfxPropName", [name])
        .with("OfxPropLabel", [name])
        .with("OfxPropShortLabel", [name])
        .with("OfxPropLongLabel", [name])
        .with("OfxParamPropScriptName", [name])
        .with("OfxParamPropHint", [""])
        .with("OfxParamPropParent", [""])
        .with("OfxParamPropSecret", [0])
        .with("OfxParamPropEnabled", [1])
        .with("OfxParamPropCanUndo", [1])
        .with("OfxParamPropDataPtr", [null_mut::<c_void>()])
        .with("OfxParamPropAnimates", [1])
        .with("OfxParamPropIsAnimating", [0])
        .with("OfxParamPropIsAutoKeying", [0])
        .with("OfxParamPropPersistant", [1])
        .with("OfxParamPropEvaluateOnChange", [1])
        .with("OfxParamPropPluginMayWrite", [0])
        .with("OfxParamPropCacheInvalidation", ["OfxParamInvalidateValueChange"]);
    let fill = |p: Props, name: &str, n: usize, v: f64| {
        (0..n).for_each(|i| {
            let c = CString::new(name).unwrap_or_default();
            // SAFETY: the set and the name are alive.
            unsafe { (props::SUITE.set_double)(p.handle(), c.as_ptr(), i as c_int, v) };
        });
        p
    };
    match shape(kind) {
        Shape::Ints(n) => {
            let p = fill(p, "OfxParamPropDefault", n, 0.0);
            let p = [("OfxParamPropMin", -2_147_483_648.0), ("OfxParamPropDisplayMin", -2_147_483_648.0)].into_iter().fold(p, |p, (k, v)| fill(p, k, n, v));
            let p = [("OfxParamPropMax", 2_147_483_647.0), ("OfxParamPropDisplayMax", 2_147_483_647.0)].into_iter().fold(p, |p, (k, v)| fill(p, k, n, v));
            p.with::<&str, 0>("OfxParamPropChoiceOption", []).with::<i32, 0>("OfxParamPropChoiceOrder", []).with("OfxParamPropDimensionLabel", ["x", "y", "z"])
        }
        Shape::Doubles(n) => {
            let p = fill(p, "OfxParamPropDefault", n, 0.0);
            let p = ["OfxParamPropMin", "OfxParamPropDisplayMin"].into_iter().fold(p, |p, k| fill(p, k, n, -f64::MAX));
            let p = ["OfxParamPropMax", "OfxParamPropDisplayMax"].into_iter().fold(p, |p, k| fill(p, k, n, f64::MAX));
            p.with("OfxParamPropIncrement", [1.0])
                .with("OfxParamPropDigits", [2])
                .with("OfxParamPropDoubleType", ["OfxParamDoubleTypePlain"])
                .with("OfxParamPropDefaultCoordinateSystem", ["OfxParamCoordinatesCanonical"])
                .with("OfxParamPropShowTimeMarker", [0])
                .with("OfxParamPropDimensionLabel", ["x", "y", "z"])
        }
        Shape::Text => p
            .with("OfxParamPropDefault", [""])
            .with("OfxParamPropStringMode", ["OfxParamStringIsSingleLine"])
            .with("OfxParamPropStringFilePathExists", [1])
            .with("OfxParamPropCustomCallbackV1", [null_mut::<c_void>()])
            .with::<&str, 0>("OfxParamPropChoiceOption", [])
            .with::<&str, 0>("OfxParamPropChoiceEnum", []),
        Shape::None => p.with("OfxParamPropGroupOpen", [1]).with::<&str, 0>("OfxParamPropPageChild", []),
    }
}

unsafe extern "C" fn param_define(e: Handle, kind: *const c_char, name: *const c_char, out: *mut Handle) -> c_int {
    // SAFETY: see above.
    unsafe {
        let Some(e) = get::<Effect>(e) else { return BAD_HANDLE };
        let (kind, name) = (string(kind), string(name));
        if e.param(&name).is_some() {
            return EXISTS;
        }
        let p = Arc::new(Param { props: param_defaults(&kind, &name), name, kind, track: Mutex::default() });
        give(out, p.props.handle());
        lock(&e.params).push(p);
    }
    OK
}
unsafe extern "C" fn param_handle(e: Handle, name: *const c_char, param: *mut Handle, props: *mut Handle) -> c_int {
    // SAFETY: see above.
    unsafe {
        let Some(e) = get::<Effect>(e) else { return BAD_HANDLE };
        let Some(p) = e.param(&string(name)) else { return UNKNOWN };
        give(props, p.props.handle());
        give(param, Arc::as_ptr(&p).cast_mut().cast());
    }
    OK
}
unsafe extern "C" fn param_set_props(e: Handle, out: *mut Handle) -> c_int {
    // SAFETY: see above.
    unsafe {
        let Some(e) = get::<Effect>(e) else { return BAD_HANDLE };
        give(out, e.param_props.handle());
    }
    OK
}
unsafe extern "C" fn param_props(p: Handle, out: *mut Handle) -> c_int {
    // SAFETY: see above.
    unsafe {
        let Some(p) = get::<Param>(p) else { return BAD_HANDLE };
        give(out, p.props.handle());
    }
    OK
}

/// Whether values between two keyframes mean anything.
fn smooth(p: &Param) -> bool {
    matches!(shape(&p.kind), Shape::Doubles(_)) || p.kind.starts_with("OfxParamTypeInteger")
}

/// Write the values of `p` to the places in `out`.
///
/// # Safety
/// `p` is null or a parameter, and `out` has as many places of its type as it has values.
unsafe fn read(p: Handle, out: [*mut c_void; 4], value: impl Fn(&Param, &Track) -> Vec<f64>) -> c_int {
    // SAFETY: the caller's promise, here and below.
    let Some(p) = (unsafe { get::<Param>(p) }) else { return BAD_HANDLE };
    let track = lock(&p.track);
    let places = |n: usize| out[..n].iter().any(|o| o.is_null());
    match shape(&p.kind) {
        Shape::Ints(n) | Shape::Doubles(n) if places(n) => return BAD_VALUE,
        Shape::Ints(n) => {
            let v = value(p, &track);
            // SAFETY: checked above.
            (0..n).for_each(|i| unsafe { out[i].cast::<c_int>().write(v.get(i).map_or(0, |v| v.round() as c_int)) });
        }
        Shape::Doubles(n) => {
            let v = value(p, &track);
            // SAFETY: checked above.
            (0..n).for_each(|i| unsafe { out[i].cast::<f64>().write(v.get(i).copied().unwrap_or(0.0)) });
        }
        // SAFETY: `give` checks. The text stays until the next picture, as the interface asks for.
        Shape::Text => unsafe { give(out[0].cast::<*const c_char>(), track.text.as_ptr()) },
        Shape::None => return UNSUPPORTED,
    }
    OK
}

/// Take new values of `p` from the arguments in `raw`. They count until the host sends its own.
///
/// # Safety
/// `p` is null or a parameter, and `raw` holds as many arguments of its type as it has values.
unsafe fn write(p: Handle, ints: [u64; 4], doubles: [u64; 4]) -> c_int {
    // SAFETY: the caller's promise, here and below.
    let Some(p) = (unsafe { get::<Param>(p) }) else { return BAD_HANDLE };
    let mut track = lock(&p.track);
    match shape(&p.kind) {
        Shape::Ints(n) => track.now = ints[..n].iter().map(|v| f64::from(*v as u32 as c_int)).collect(),
        Shape::Doubles(n) => track.now = doubles[..n].iter().map(|v| f64::from_bits(*v)).collect(),
        // SAFETY: a C string by the interface.
        Shape::Text => track.text = CString::new(unsafe { string(ints[0] as usize as *const c_char) }).unwrap_or_default(),
        Shape::None => return UNSUPPORTED,
    }
    track.samples.clear();
    track.keys.clear();
    OK
}

/// The parameter functions of C end in `...`, which Rust can call but not define. How such arguments
/// arrive is fixed by the calling convention, so a function that names those places can take them.
///
/// On Apple silicon everything behind the last named argument is on the stack, eight bytes each.
/// A function gets an argument from the stack when the eight integer registers are used up, so the
/// ones a plug-in does not fill are named here and not looked at.
#[cfg(target_arch = "aarch64")]
#[allow(clippy::too_many_arguments)] // the registers have to be counted off; there is no shorter way to say it
mod variadic {
    use super::{Handle, Param, Track, c_int, c_void, integral, read, slope, smooth, write};

    type Out = *mut c_void;
    type Skip = u64;
    pub type GetValue = unsafe extern "C" fn(Handle, Skip, Skip, Skip, Skip, Skip, Skip, Skip, Out, Out, Out, Out) -> c_int;
    pub type GetValueAtTime = unsafe extern "C" fn(Handle, f64, Skip, Skip, Skip, Skip, Skip, Skip, Skip, Out, Out, Out, Out) -> c_int;
    pub type GetIntegral = unsafe extern "C" fn(Handle, f64, f64, Skip, Skip, Skip, Skip, Skip, Skip, Skip, Out, Out, Out, Out) -> c_int;
    pub type SetValue = unsafe extern "C" fn(Handle, Skip, Skip, Skip, Skip, Skip, Skip, Skip, u64, u64, u64, u64) -> c_int;
    pub type SetValueAtTime = unsafe extern "C" fn(Handle, f64, Skip, Skip, Skip, Skip, Skip, Skip, Skip, u64, u64, u64, u64) -> c_int;

    // SAFETY (all of these): of the four places only as many are used as the parameter has values,
    // which is how many a plug-in has to pass. Reading the others reads the caller's own stack.
    pub unsafe extern "C" fn get_value(p: Handle, _: Skip, _: Skip, _: Skip, _: Skip, _: Skip, _: Skip, _: Skip, a: Out, b: Out, c: Out, d: Out) -> c_int {
        // SAFETY: see above.
        unsafe { read(p, [a, b, c, d], |_, t| t.now.clone()) }
    }
    pub unsafe extern "C" fn get_value_at_time(
        p: Handle,
        time: f64,
        _: Skip,
        _: Skip,
        _: Skip,
        _: Skip,
        _: Skip,
        _: Skip,
        _: Skip,
        a: Out,
        b: Out,
        c: Out,
        d: Out,
    ) -> c_int {
        // SAFETY: see above.
        unsafe { read(p, [a, b, c, d], |p: &Param, t: &Track| t.at(time, smooth(p))) }
    }
    pub unsafe extern "C" fn get_derivative(
        p: Handle,
        time: f64,
        _: Skip,
        _: Skip,
        _: Skip,
        _: Skip,
        _: Skip,
        _: Skip,
        _: Skip,
        a: Out,
        b: Out,
        c: Out,
        d: Out,
    ) -> c_int {
        // SAFETY: see above.
        unsafe { read(p, [a, b, c, d], |p, t| slope(p, t, time)) }
    }
    pub unsafe extern "C" fn get_integral(
        p: Handle,
        from: f64,
        to: f64,
        _: Skip,
        _: Skip,
        _: Skip,
        _: Skip,
        _: Skip,
        _: Skip,
        _: Skip,
        a: Out,
        b: Out,
        c: Out,
        d: Out,
    ) -> c_int {
        // SAFETY: see above.
        unsafe { read(p, [a, b, c, d], |p, t| integral(p, t, from, to)) }
    }
    pub unsafe extern "C" fn set_value(p: Handle, _: Skip, _: Skip, _: Skip, _: Skip, _: Skip, _: Skip, _: Skip, a: u64, b: u64, c: u64, d: u64) -> c_int {
        // SAFETY: see above.
        unsafe { write(p, [a, b, c, d], [a, b, c, d]) }
    }
    pub unsafe extern "C" fn set_value_at_time(
        p: Handle,
        _: f64,
        _: Skip,
        _: Skip,
        _: Skip,
        _: Skip,
        _: Skip,
        _: Skip,
        _: Skip,
        a: u64,
        b: u64,
        c: u64,
        d: u64,
    ) -> c_int {
        // SAFETY: see above.
        unsafe { write(p, [a, b, c, d], [a, b, c, d]) }
    }
}

/// On Intel Macs such arguments go into the same registers as named ones, whole numbers and pointers
/// into one kind and floating point into the other.
#[cfg(target_arch = "x86_64")]
#[allow(clippy::too_many_arguments)] // both kinds of registers have to be named
mod variadic {
    use super::{Handle, c_int, c_void, integral, read, slope, smooth, write};

    type Out = *mut c_void;
    pub type GetValue = unsafe extern "C" fn(Handle, Out, Out, Out, Out) -> c_int;
    pub type GetValueAtTime = unsafe extern "C" fn(Handle, f64, Out, Out, Out, Out) -> c_int;
    pub type GetIntegral = unsafe extern "C" fn(Handle, f64, f64, Out, Out, Out, Out) -> c_int;
    pub type SetValue = unsafe extern "C" fn(Handle, u64, u64, u64, u64, f64, f64, f64, f64) -> c_int;
    pub type SetValueAtTime = unsafe extern "C" fn(Handle, f64, u64, u64, u64, u64, f64, f64, f64, f64) -> c_int;

    // SAFETY (all of these): only as many of the registers are used as the parameter has values,
    // which is how many a plug-in has to pass.
    pub unsafe extern "C" fn get_value(p: Handle, a: Out, b: Out, c: Out, d: Out) -> c_int {
        // SAFETY: see above.
        unsafe { read(p, [a, b, c, d], |_, t| t.now.clone()) }
    }
    pub unsafe extern "C" fn get_value_at_time(p: Handle, time: f64, a: Out, b: Out, c: Out, d: Out) -> c_int {
        // SAFETY: see above.
        unsafe { read(p, [a, b, c, d], |p, t| t.at(time, smooth(p))) }
    }
    pub unsafe extern "C" fn get_derivative(p: Handle, time: f64, a: Out, b: Out, c: Out, d: Out) -> c_int {
        // SAFETY: see above.
        unsafe { read(p, [a, b, c, d], |p, t| slope(p, t, time)) }
    }
    pub unsafe extern "C" fn get_integral(p: Handle, from: f64, to: f64, a: Out, b: Out, c: Out, d: Out) -> c_int {
        // SAFETY: see above.
        unsafe { read(p, [a, b, c, d], |p, t| integral(p, t, from, to)) }
    }
    pub unsafe extern "C" fn set_value(p: Handle, a: u64, b: u64, c: u64, d: u64, e: f64, f: f64, g: f64, h: f64) -> c_int {
        // SAFETY: see above.
        unsafe { write(p, [a, b, c, d], [e, f, g, h].map(f64::to_bits)) }
    }
    pub unsafe extern "C" fn set_value_at_time(p: Handle, _: f64, a: u64, b: u64, c: u64, d: u64, e: f64, f: f64, g: f64, h: f64) -> c_int {
        // SAFETY: see above.
        unsafe { write(p, [a, b, c, d], [e, f, g, h].map(f64::to_bits)) }
    }
}
pub use variadic::{GetIntegral, GetValue, GetValueAtTime, SetValue, SetValueAtTime};

fn slope(p: &Param, t: &Track, time: f64) -> Vec<f64> {
    let s = smooth(p);
    t.at(time + 0.5, s).iter().zip(t.at(time - 0.5, s)).map(|(b, a)| b - a).collect()
}

fn integral(p: &Param, t: &Track, from: f64, to: f64) -> Vec<f64> {
    const STEPS: usize = 64;
    let (s, step) = (smooth(p), (to - from) / STEPS as f64);
    let mut sum = vec![0.0; t.now.len()];
    for i in 0..STEPS {
        sum.iter_mut().zip(t.at(from + (i as f64 + 0.5) * step, s)).for_each(|(a, v)| *a += v * step);
    }
    sum
}

unsafe extern "C" fn key_count(p: Handle, out: *mut c_uint) -> c_int {
    // SAFETY: see above.
    unsafe {
        let Some(p) = get::<Param>(p) else { return BAD_HANDLE };
        give(out, lock(&p.track).keys.len() as c_uint);
    }
    OK
}
unsafe extern "C" fn key_time(p: Handle, n: c_uint, out: *mut f64) -> c_int {
    // SAFETY: see above.
    unsafe {
        let Some(p) = get::<Param>(p) else { return BAD_HANDLE };
        let Some(t) = lock(&p.track).keys.get(n as usize).copied() else { return BAD_INDEX };
        give(out, t);
    }
    OK
}
unsafe extern "C" fn key_index(p: Handle, time: f64, direction: c_int, out: *mut c_int) -> c_int {
    // SAFETY: see above.
    unsafe {
        let Some(p) = get::<Param>(p) else { return BAD_HANDLE };
        let track = lock(&p.track);
        let found = match direction.signum() {
            0 => track.keys.iter().position(|k| (k - time).abs() < 1e-6),
            1 => track.keys.iter().position(|k| *k > time),
            _ => track.keys.iter().rposition(|k| *k < time),
        };
        let Some(i) = found else { return FAILED };
        give(out, i as c_int);
    }
    OK
}
/// Keyframes belong to the project; a plug-in does not take them out of it.
unsafe extern "C" fn key_delete(_: Handle, _: f64) -> c_int {
    UNSUPPORTED
}
unsafe extern "C" fn keys_delete(_: Handle) -> c_int {
    UNSUPPORTED
}
unsafe extern "C" fn param_copy(to: Handle, from: Handle, _: f64, _: *const c_void) -> c_int {
    // SAFETY: see above.
    unsafe {
        let (Some(a), Some(b)) = (get::<Param>(to), get::<Param>(from)) else { return BAD_HANDLE };
        if a.kind != b.kind {
            return BAD_VALUE;
        }
        let track = lock(&b.track).clone();
        *lock(&a.track) = track;
    }
    OK
}
unsafe extern "C" fn edit_begin(_: Handle, _: *const c_char) -> c_int {
    OK
}
unsafe extern "C" fn edit_end(_: Handle) -> c_int {
    OK
}

static PARAMETER: ParameterSuite = ParameterSuite {
    define: param_define,
    get_handle: param_handle,
    set_get_property_set: param_set_props,
    get_property_set: param_props,
    get_value: variadic::get_value,
    get_value_at_time: variadic::get_value_at_time,
    get_derivative: variadic::get_derivative,
    get_integral: variadic::get_integral,
    set_value: variadic::set_value,
    set_value_at_time: variadic::set_value_at_time,
    get_num_keys: key_count,
    get_key_time: key_time,
    get_key_index: key_index,
    delete_key: key_delete,
    delete_all_keys: keys_delete,
    copy: param_copy,
    edit_begin,
    edit_end,
};

// ------------------------------------------------------------------------------------- memory and threads

unsafe extern "C" fn memory_alloc(_: Handle, bytes: usize, out: *mut *mut c_void) -> c_int {
    if out.is_null() {
        return BAD_VALUE;
    }
    // SAFETY: malloc takes any size and says null when it has no memory; `out` is not null.
    unsafe {
        let p = libc::malloc(bytes.max(1));
        out.write(p);
        if p.is_null() { MEMORY } else { OK }
    }
}
unsafe extern "C" fn memory_free(p: *mut c_void) -> c_int {
    // SAFETY: memory of `memory_alloc`, or null, which free takes too.
    unsafe { libc::free(p) };
    OK
}
static MEMORY_SUITE: MemorySuite = MemorySuite { alloc: memory_alloc, free: memory_free };

thread_local! {
    /// The number of a thread of `multi_thread`.
    static INDEX: Cell<Option<c_uint>> = const { Cell::new(None) };
}

fn cpus() -> c_uint {
    std::thread::available_parallelism().map_or(1, |n| n.get().min(64)) as c_uint
}

unsafe extern "C" fn multi_thread(f: Option<ThreadFunction>, threads: c_uint, arg: *mut c_void) -> c_int {
    let Some(f) = f else { return BAD_VALUE };
    if INDEX.get().is_some() {
        return EXISTS;
    }
    // 0 means as many as there are processors
    let n = if threads == 0 { cpus() } else { threads.min(1024) };
    let arg = arg as usize;
    let run = move |i: c_uint| {
        INDEX.set(Some(i));
        // SAFETY: the plug-in's own function, with the argument it gave, which it made for this.
        unsafe { f(i, n, arg as *mut c_void) };
        INDEX.set(None);
    };
    let next = std::sync::atomic::AtomicU32::new(0);
    std::thread::scope(|s| {
        for _ in 0..n.min(cpus()) {
            // more numbers than processors are done one after the other
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= n {
                        return;
                    }
                    run(i);
                }
            });
        }
    });
    OK
}
unsafe extern "C" fn num_cpus(out: *mut c_uint) -> c_int {
    // SAFETY: see above.
    unsafe { give(out, cpus()) };
    OK
}
unsafe extern "C" fn thread_index(out: *mut c_uint) -> c_int {
    // SAFETY: see above.
    unsafe { give(out, INDEX.get().unwrap_or(0)) };
    OK
}
unsafe extern "C" fn is_spawned() -> c_int {
    c_int::from(INDEX.get().is_some())
}

/// A lock that its own thread may take again.
#[derive(Default)]
struct Lock {
    held: Mutex<(Option<ThreadId>, u32)>,
    free: Condvar,
}

impl Lock {
    fn take(&self, wait: bool) -> bool {
        let me = std::thread::current().id();
        let mut g = lock(&self.held);
        while g.0.is_some_and(|t| t != me) {
            if !wait {
                return false;
            }
            g = self.free.wait(g).unwrap_or_else(PoisonError::into_inner);
        }
        *g = (Some(me), g.1 + 1);
        true
    }
    fn give(&self) {
        let mut g = lock(&self.held);
        g.1 = g.1.saturating_sub(1);
        if g.1 == 0 {
            g.0 = None;
            self.free.notify_one();
        }
    }
}

unsafe extern "C" fn mutex_create(out: *mut Handle, count: c_int) -> c_int {
    if out.is_null() {
        return BAD_VALUE;
    }
    let l = Lock::default();
    for _ in 0..count.clamp(0, 1024) {
        l.take(true);
    }
    // SAFETY: not null; `mutex_destroy` takes the box back.
    unsafe { out.write(Box::into_raw(Box::new(l)).cast()) };
    OK
}
unsafe extern "C" fn mutex_destroy(m: Handle) -> c_int {
    if m.is_null() {
        return BAD_HANDLE;
    }
    // SAFETY: only `mutex_create` gives out these handles, and each is destroyed once.
    drop(unsafe { Box::from_raw(m.cast::<Lock>()) });
    OK
}
unsafe extern "C" fn mutex_lock(m: Handle) -> c_int {
    // SAFETY: see above.
    let Some(m) = (unsafe { get::<Lock>(m) }) else { return BAD_HANDLE };
    m.take(true);
    OK
}
unsafe extern "C" fn mutex_unlock(m: Handle) -> c_int {
    // SAFETY: see above.
    let Some(m) = (unsafe { get::<Lock>(m) }) else { return BAD_HANDLE };
    m.give();
    OK
}
unsafe extern "C" fn mutex_try_lock(m: Handle) -> c_int {
    // SAFETY: see above.
    let Some(m) = (unsafe { get::<Lock>(m) }) else { return BAD_HANDLE };
    if m.take(false) { OK } else { FAILED }
}
static MULTI_THREAD: MultiThreadSuite =
    MultiThreadSuite { multi_thread, num_cpus, index: thread_index, is_spawned, mutex_create, mutex_destroy, mutex_lock, mutex_unlock, mutex_try_lock };

// ------------------------------------------------------------------------------------- the rest

unsafe extern "C" fn message(e: Handle, kind: *const c_char, _: *const c_char, format: *const c_char) -> c_int {
    // SAFETY: see above. The handle is an effect, or null while the plug-in is loaded.
    unsafe {
        let (kind, text) = (string(kind), string(format));
        eprintln!("OpenFX plug-in: {text}");
        if let Some(e) = get::<Effect>(e) {
            *lock(&e.said) = text;
        }
        // nobody is asked: a question gets the answer the plug-in has for that
        if kind == "OfxMessageQuestion" { REPLY_DEFAULT } else { OK }
    }
}
unsafe extern "C" fn message_clear(_: Handle) -> c_int {
    OK
}
static MESSAGE: MessageSuite = MessageSuite { message, set_persistent: message, clear_persistent: message_clear };

unsafe extern "C" fn progress_start(_: Handle, _: *const c_char) -> c_int {
    OK
}
unsafe extern "C" fn progress_update(_: Handle, _: f64) -> c_int {
    OK
}
unsafe extern "C" fn progress_end(_: Handle) -> c_int {
    OK
}
static PROGRESS: ProgressSuite = ProgressSuite { start: progress_start, update: progress_update, end: progress_end };

unsafe extern "C" fn time_now(e: Handle, out: *mut f64) -> c_int {
    // SAFETY: see above.
    unsafe {
        let Some(e) = get::<Effect>(e) else { return BAD_HANDLE };
        give(out, lock(&e.stage).time);
    }
    OK
}
unsafe extern "C" fn time_go(_: Handle, _: f64) -> c_int {
    MISSING_FEATURE
}
unsafe extern "C" fn time_bounds(e: Handle, from: *mut f64, to: *mut f64) -> c_int {
    // SAFETY: see above.
    unsafe {
        let Some(e) = get::<Effect>(e) else { return BAD_HANDLE };
        give(from, 0.0);
        give(to, lock(&e.stage).length);
    }
    OK
}
static TIME_LINE: TimeLineSuite = TimeLineSuite { get_time: time_now, goto_time: time_go, get_bounds: time_bounds };

pub unsafe extern "C" fn fetch(_: Handle, name: *const c_char, version: c_int) -> *const c_void {
    // SAFETY: a C string by the interface.
    let name = unsafe { string(name) };
    match (name.as_str(), version) {
        ("OfxPropertySuite", 1) => from_ref(&props::SUITE).cast(),
        ("OfxImageEffectSuite", 1) => from_ref(&IMAGE_EFFECT).cast(),
        ("OfxParameterSuite", 1) => from_ref(&PARAMETER).cast(),
        ("OfxMemorySuite", 1) => from_ref(&MEMORY_SUITE).cast(),
        ("OfxMultiThreadSuite", 1) => from_ref(&MULTI_THREAD).cast(),
        ("OfxMessageSuite", 1 | 2) => from_ref(&MESSAGE).cast(),
        ("OfxProgressSuite", 1 | 2) => from_ref(&PROGRESS).cast(),
        ("OfxTimeLineSuite", 1) => from_ref(&TIME_LINE).cast(),
        // drawing on the monitor and rendering on the graphics card are not offered
        _ => std::ptr::null(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_between_samples_follow_the_line_and_switches_do_not() {
        let t = Track { now: vec![5.0], samples: vec![(0.0, vec![0.0]), (1.0, vec![10.0]), (2.0, vec![10.0])], ..Default::default() };
        assert_eq!((t.at(0.25, true), t.at(0.25, false), t.at(1.0, false)), (vec![2.5], vec![0.0], vec![10.0]));
        assert_eq!((t.at(-9.0, true), t.at(9.0, true)), (vec![0.0], vec![10.0]));
        assert_eq!(Track { now: vec![5.0], ..Default::default() }.at(3.0, true), [5.0], "without keyframes it is always the same");
    }

    /// Rust can call functions with `...`, so this calls the suite as a plug-in in C does.
    #[test]
    fn arguments_of_variadic_calls_arrive() {
        type Get = unsafe extern "C" fn(Handle, ...) -> c_int;
        type GetAt = unsafe extern "C" fn(Handle, f64, ...) -> c_int;
        // A plug-in calls from a file of its own. Here the compiler could see which function is meant and merge it into the
        // test, and then nothing arrives as C passes it.
        use std::hint::black_box;
        let e = Effect::default();
        let mut raw = null_mut();
        // SAFETY: the effect lives through the test, the pointers are to locals of the types the
        // parameters have, and the functions are the ones C declares with these signatures.
        unsafe {
            for (kind, name) in [(c"OfxParamTypeDouble3D", c"d"), (c"OfxParamTypeInteger2D", c"i"), (c"OfxParamTypeString", c"s")] {
                assert_eq!(param_define(e.handle(), kind.as_ptr(), name.as_ptr(), null_mut()), OK);
            }
            let set: Get = std::mem::transmute(black_box(PARAMETER.set_value));
            let get: Get = std::mem::transmute(black_box(PARAMETER.get_value));
            let get_at: GetAt = std::mem::transmute(black_box(PARAMETER.get_value_at_time));
            let set_at: GetAt = std::mem::transmute(black_box(PARAMETER.set_value_at_time));

            assert_eq!(param_handle(e.handle(), c"d".as_ptr(), &mut raw, null_mut()), OK);
            assert_eq!(set(raw, 1.5f64, -2.25f64, 1e300f64), OK);
            let (mut x, mut y, mut z) = (0.0f64, 0.0f64, 0.0f64);
            assert_eq!(get(raw, &mut x as *mut f64, &mut y as *mut f64, &mut z as *mut f64), OK);
            assert_eq!((x, y, z), (1.5, -2.25, 1e300));
            assert_eq!(set_at(raw, 7.0, 4.0f64, 5.0f64, 6.0f64), OK);
            assert_eq!(get_at(raw, 7.0, &mut x as *mut f64, &mut y as *mut f64, &mut z as *mut f64), OK);
            assert_eq!((x, y, z), (4.0, 5.0, 6.0));

            assert_eq!(param_handle(e.handle(), c"i".as_ptr(), &mut raw, null_mut()), OK);
            assert_eq!(set(raw, -3i32, 2_000_000_000i32), OK);
            let (mut m, mut n) = (0i32, 0i32);
            assert_eq!(get(raw, &mut m as *mut i32, &mut n as *mut i32), OK);
            assert_eq!((m, n), (-3, 2_000_000_000));

            assert_eq!(param_handle(e.handle(), c"s".as_ptr(), &mut raw, null_mut()), OK);
            assert_eq!(set(raw, c"héllo".as_ptr()), OK);
            let mut s: *const c_char = std::ptr::null();
            assert_eq!(get(raw, &mut s as *mut *const c_char), OK);
            assert_eq!(CStr::from_ptr(s), c"héllo");
        }
    }

    #[test]
    fn threads_get_every_number_once_and_a_lock_counts_its_holder() {
        unsafe extern "C" fn count(i: c_uint, n: c_uint, arg: *mut c_void) {
            // SAFETY: the list below, which outlives the call.
            let seen = unsafe { &*arg.cast::<Mutex<Vec<c_uint>>>() };
            assert!(i < n);
            lock(seen).push(i);
        }
        let seen: Mutex<Vec<c_uint>> = Mutex::new(Vec::new());
        // SAFETY: the argument is what `count` takes; the lock is destroyed once, after its last use.
        unsafe {
            assert_eq!(multi_thread(Some(count), 100, from_ref(&seen).cast_mut().cast()), OK);
            let mut all = lock(&seen).clone();
            all.sort_unstable();
            assert_eq!(all, (0..100).collect::<Vec<_>>());
            let mut m = null_mut();
            assert_eq!(mutex_create(&mut m, 0), OK);
            assert_eq!((mutex_lock(m), mutex_try_lock(m)), (OK, OK), "its own thread may take it again");
            let at = m as usize;
            let other = move || mutex_try_lock(at as Handle);
            assert_eq!(std::thread::spawn(other).join().unwrap(), FAILED);
            assert_eq!((mutex_unlock(m), mutex_unlock(m)), (OK, OK));
            assert_eq!(
                std::thread::spawn(move || {
                    let r = mutex_try_lock(at as Handle);
                    mutex_unlock(at as Handle);
                    r
                })
                .join()
                .unwrap(),
                OK
            );
            assert_eq!(mutex_destroy(m), OK);
        }
    }
}
