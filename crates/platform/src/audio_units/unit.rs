//! One open Audio Unit, behind safe functions. The only file of the plug-in host that calls macOS.
//!
//! A [`Unit`] stays on the thread that opened it (it holds a raw pointer, so it is not `Send`);
//! [`super::worker`] gives each its own. macOS runs the plug-in's code in a helper process when
//! [`Unit::open`] says so: a crash there is an error from the next call here.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use objc2_audio_toolbox as at;
use objc2_audio_toolbox::{
    AudioComponentDescription, AudioComponentInstantiationOptions, AudioUnitParameterOptions, AudioUnitPropertyID, AudioUnitRenderActionFlags,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp, AudioTimeStampFlags, kAudioFormatFlagIsFloat, kAudioFormatFlagIsNonInterleaved,
    kAudioFormatFlagIsPacked, kAudioFormatLinearPCM,
};
use objc2_core_foundation::{CFArray, CFData, CFDictionary, CFPropertyList, CFPropertyListFormat, CFRetained, CFString, CFType};

use filmcraft_project::effect::plugin::AudioUnitId;
use filmcraft_render::audio_fx::plugins::PluginError;

/// Most channels a unit is given (5.1 has six).
pub const MAX_CHANNELS: usize = 8;

type Status = i32;

/// What a failed call means for the plug-in.
pub fn error(status: Status) -> PluginError {
    match status {
        at::kAudioComponentErr_InstanceInvalidated => PluginError::Interrupted,
        // the helper process went away while it was working on the block
        at::kAudioUnitErr_RenderTimeout => PluginError::Crashed,
        at::kAudioComponentErr_InstanceTimedOut => PluginError::TimedOut,
        at::kAudioUnitErr_FormatNotSupported => PluginError::Unsupported("it does not take this kind of sound".into()),
        at::kAudioUnitErr_InvalidPropertyValue => PluginError::Unsupported("it does not accept these settings".into()),
        s => PluginError::Failed(format!("macOS error {s}")),
    }
}

/// An installed effect, as macOS lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Component {
    pub id: AudioUnitId,
    /// "Maker: Name".
    pub name: String,
    pub version: u32,
}

const EFFECT: u32 = u32::from_be_bytes(*b"aufx");
const MUSIC_EFFECT: u32 = u32::from_be_bytes(*b"aumf");

fn description(kind: u32, subtype: u32, maker: u32) -> AudioComponentDescription {
    AudioComponentDescription { componentType: kind, componentSubType: subtype, componentManufacturer: maker, componentFlags: 0, componentFlagsMask: 0 }
}

/// Every effect installed on this Mac. Reads macOS's register of components and opens none.
pub fn components() -> Vec<Component> {
    let mut out = Vec::new();
    for kind in [EFFECT, MUSIC_EFFECT] {
        let mut wanted = description(kind, 0, 0);
        let mut at_component: at::AudioComponent = std::ptr::null_mut();
        loop {
            // SAFETY: `wanted` is a valid description, and the component is null or one this
            // function returned; components stay valid for the life of the process.
            at_component = unsafe { at::AudioComponentFindNext(at_component, NonNull::from(&mut wanted)) };
            if at_component.is_null() {
                break;
            }
            let (mut d, mut version) = (description(0, 0, 0), 0u32);
            let mut name: *const CFString = std::ptr::null();
            // SAFETY: `at_component` is a component from the list, and each call fills the one
            // variable it is given a pointer to.
            let ok = unsafe {
                at::AudioComponentGetDescription(at_component, NonNull::from(&mut d)) == 0
                    && at::AudioComponentCopyName(at_component, NonNull::from(&mut name)) == 0
                    && at::AudioComponentGetVersion(at_component, NonNull::from(&mut version)) == 0
            };
            // SAFETY: a "Copy" function hands over one reference to the string, or null.
            let name = NonNull::new(name.cast_mut()).map(|n| unsafe { CFRetained::from_raw(n) }).map(|n| n.to_string());
            if let (true, Some(name)) = (ok, name) {
                let id = AudioUnitId { kind: d.componentType, subtype: d.componentSubType, maker: d.componentManufacturer };
                out.push(Component { id, name, version });
            }
        }
    }
    out
}

/// A parameter in the plug-in's own terms.
#[derive(Clone, Debug, PartialEq)]
pub struct RawParam {
    pub number: u32,
    pub name: String,
    pub group: Option<String>,
    pub unit: u32,
    pub custom_unit: Option<String>,
    pub min: f32,
    pub max: f32,
    pub value: f32,
    /// It may change while the plug-in runs.
    pub live: bool,
    /// The names of its values from `min` up, for a list.
    pub names: Vec<String>,
}

/// What the render callback reads: the block going in.
struct Feed {
    /// Start of each channel. Valid only during [`Unit::render`], null otherwise.
    channels: [*const f32; MAX_CHANNELS],
    frames: usize,
    /// Samples already handed out.
    taken: usize,
    /// Memory for a unit that asks without bringing its own.
    spare: Vec<Vec<f32>>,
}

/// A buffer list with room for [`MAX_CHANNELS`]: the layout of `AudioBufferList`, whose array has
/// as many entries as it says.
#[repr(C)]
struct Buffers {
    count: u32,
    buffers: [AudioBuffer; MAX_CHANNELS],
}

pub struct Unit {
    raw: at::AudioUnit,
    channels: usize,
    block: usize,
    /// Boxed: the unit keeps a pointer to it.
    feed: Box<Feed>,
    position: f64,
    /// A parameter that was set and may still be on its way.
    unsettled: Option<u32>,
    /// macOS runs it in a helper process.
    pub separate_process: bool,
}

impl Drop for Unit {
    fn drop(&mut self) {
        // SAFETY: `raw` was opened by `open` and is closed only here. Closing it also ends its use
        // of `feed`, which is freed after this.
        unsafe { at::AudioComponentInstanceDispose(self.raw) };
    }
}

/// A unit on its way from the thread macOS opened it on to the one that asked for it.
struct Handed(at::AudioUnit);

// SAFETY: a unit may be used from any thread, one at a time. The thread that opened it lets go of it
// when it hands it over, and exactly one thread takes it out.
unsafe impl Send for Handed {}

/// Where macOS puts the opened unit; it answers on a thread of its own choice.
enum Opening {
    Waiting,
    Done(Handed, Status),
    /// Nobody waits any more: the unit is closed as soon as it arrives.
    GivenUp,
}

fn instantiate(component: at::AudioComponent, options: AudioComponentInstantiationOptions, limit: Duration) -> Result<at::AudioUnit, PluginError> {
    let slot = Arc::new((Mutex::new(Opening::Waiting), Condvar::new()));
    let answer = slot.clone();
    let done = block2::RcBlock::new(move |unit: at::AudioUnit, status: Status| {
        let mut g = answer.0.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(*g, Opening::GivenUp) {
            if !unit.is_null() {
                // SAFETY: the unit was just opened for us and nothing else knows it.
                unsafe { at::AudioComponentInstanceDispose(unit) };
            }
            return;
        }
        *g = Opening::Done(Handed(unit), status);
        answer.1.notify_all();
    });
    // SAFETY: `component` is from the component list. macOS copies the block, which owns
    // everything it uses, and calls it once.
    unsafe { at::AudioComponentInstantiate(component, options, &done) };
    let g = slot.0.lock().unwrap_or_else(PoisonError::into_inner);
    let (mut g, _) = slot.1.wait_timeout_while(g, limit, |s| matches!(s, Opening::Waiting)).unwrap_or_else(PoisonError::into_inner);
    match std::mem::replace(&mut *g, Opening::GivenUp) {
        Opening::Done(Handed(unit), 0) if !unit.is_null() => Ok(unit),
        Opening::Done(_, status) => Err(error(status)),
        _ => Err(PluginError::TimedOut),
    }
}

impl Unit {
    /// Open an installed unit, in a helper process if macOS can do that for it.
    pub fn open(id: AudioUnitId, limit: Duration) -> Result<Self, PluginError> {
        let mut wanted = description(id.kind, id.subtype, id.maker);
        // SAFETY: `wanted` is a valid description; null starts at the beginning of the list.
        let component = unsafe { at::AudioComponentFindNext(std::ptr::null_mut(), NonNull::from(&mut wanted)) };
        if component.is_null() {
            return Err(PluginError::Missing);
        }
        let (raw, separate_process) = match instantiate(component, AudioComponentInstantiationOptions::LoadOutOfProcess, limit) {
            Ok(raw) => (raw, true),
            Err(PluginError::TimedOut) => return Err(PluginError::TimedOut),
            Err(e) => {
                log::warn!("audio unit {} cannot run in its own process ({e}); trying inside this one", id.effect_id());
                (instantiate(component, AudioComponentInstantiationOptions::LoadInProcess, limit)?, false)
            }
        };
        let feed = Box::new(Feed { channels: [std::ptr::null(); MAX_CHANNELS], frames: 0, taken: 0, spare: Vec::new() });
        Ok(Self { raw, channels: 0, block: 0, feed, position: 0.0, unsettled: None, separate_process })
    }

    /// Read a property of a plain type.
    ///
    /// # Safety
    /// `T` must be the type Apple documents for property `id`, and any bytes must be a valid `T`.
    unsafe fn get<T: Copy>(&self, id: AudioUnitPropertyID, element: u32, mut value: T) -> Result<T, Status> {
        let mut size = size_of::<T>() as u32;
        // SAFETY: the unit is open, `value` has room for `size` bytes, and the caller vouches for `T`.
        let status =
            unsafe { at::AudioUnitGetProperty(self.raw, id, at::kAudioUnitScope_Global, element, NonNull::from(&mut value).cast(), NonNull::from(&mut size)) };
        if status == 0 { Ok(value) } else { Err(status) }
    }

    /// Set a property.
    ///
    /// # Safety
    /// `T` must be the type Apple documents for property `id`.
    unsafe fn set<T>(&self, id: AudioUnitPropertyID, scope: at::AudioUnitScope, value: &T) -> Result<(), Status> {
        // SAFETY: the unit is open, `value` is `size_of::<T>()` readable bytes that the unit copies,
        // and the caller vouches for `T`.
        let status = unsafe { at::AudioUnitSetProperty(self.raw, id, scope, 0, std::ptr::from_ref(value).cast(), size_of::<T>() as u32) };
        if status == 0 { Ok(()) } else { Err(status) }
    }

    /// Set up the sound it will be given, before [`Self::start`].
    pub fn configure(&mut self, sample_rate: u32, channels: usize, block: usize, offline: bool) -> Result<(), PluginError> {
        if channels == 0 || channels > MAX_CHANNELS {
            return Err(PluginError::Unsupported(format!("it was asked for {channels} channels")));
        }
        let format = AudioStreamBasicDescription {
            mSampleRate: f64::from(sample_rate),
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked | kAudioFormatFlagIsNonInterleaved,
            mBytesPerPacket: 4,
            mFramesPerPacket: 1,
            mBytesPerFrame: 4,
            mChannelsPerFrame: channels as u32,
            mBitsPerChannel: 32,
            mReserved: 0,
        };
        self.feed.spare = vec![vec![0.0; block]; channels];
        let callback = at::AURenderCallbackStruct { inputProc: Some(feed_input), inputProcRefCon: std::ptr::from_mut::<Feed>(&mut self.feed).cast() };
        // SAFETY: the types are the ones Apple documents: UInt32 for the largest block and for
        // offline rendering, AudioStreamBasicDescription for a stream format and
        // AURenderCallbackStruct for the input callback. The callback's context is the boxed feed,
        // which lives until the unit is closed.
        unsafe {
            self.set(at::kAudioUnitProperty_MaximumFramesPerSlice, at::kAudioUnitScope_Global, &(block as u32)).map_err(error)?;
            // many units have no such setting
            let _ = self.set(at::kAudioUnitProperty_OfflineRender, at::kAudioUnitScope_Global, &u32::from(offline));
            self.set(at::kAudioUnitProperty_StreamFormat, at::kAudioUnitScope_Input, &format).map_err(error)?;
            self.set(at::kAudioUnitProperty_StreamFormat, at::kAudioUnitScope_Output, &format).map_err(error)?;
            self.set(at::kAudioUnitProperty_SetRenderCallback, at::kAudioUnitScope_Input, &callback).map_err(error)?;
        }
        (self.channels, self.block) = (channels, block);
        Ok(())
    }

    /// Make it ready to render.
    pub fn start(&mut self) -> Result<(), PluginError> {
        // SAFETY: the unit is open.
        match unsafe { at::AudioUnitInitialize(self.raw) } {
            0 => Ok(()),
            s => Err(error(s)),
        }
    }

    fn seconds(&self, id: AudioUnitPropertyID) -> f64 {
        // SAFETY: latency and tail time are documented as Float64, and any bytes are a valid f64.
        let s = unsafe { self.get(id, 0, 0f64) }.unwrap_or(0.0);
        if s.is_nan() { 0.0 } else { s.max(0.0) }
    }
    pub fn latency(&self) -> f64 {
        self.seconds(at::kAudioUnitProperty_Latency)
    }
    pub fn tail(&self) -> f64 {
        self.seconds(at::kAudioUnitProperty_TailTime)
    }

    /// Read a property that is a Core Foundation object we are handed a reference to.
    ///
    /// # Safety
    /// Property `id` must be documented as an object of type `T` that the caller releases.
    unsafe fn object<T: objc2_core_foundation::Type>(&self, id: AudioUnitPropertyID, element: u32) -> Option<CFRetained<T>> {
        // SAFETY: the property is a pointer, and null is a valid one; the caller vouches for the rest.
        let p = unsafe { self.get::<*const T>(id, element, std::ptr::null()) }.ok()?;
        // SAFETY: a non-null result is an object whose reference is ours.
        NonNull::new(p.cast_mut()).map(|p| unsafe { CFRetained::from_raw(p) })
    }

    /// The numbers of its parameters.
    fn param_numbers(&self) -> Vec<u32> {
        let mut size = 0u32;
        // SAFETY: the unit is open and `size` is where the size goes; null means "not asked for".
        let status = unsafe {
            at::AudioUnitGetPropertyInfo(self.raw, at::kAudioUnitProperty_ParameterList, at::kAudioUnitScope_Global, 0, &mut size, std::ptr::null_mut())
        };
        // more parameters than this is not a list, it is a mistake
        if status != 0 || size == 0 || size > 1 << 20 {
            return Vec::new();
        }
        let mut numbers = vec![0u32; size as usize / size_of::<u32>()];
        let mut room = (numbers.len() * size_of::<u32>()) as u32;
        let Some(out) = NonNull::new(numbers.as_mut_ptr()) else { return Vec::new() };
        // SAFETY: `numbers` has room for `room` bytes, and the unit says how many it wrote.
        let status = unsafe {
            at::AudioUnitGetProperty(self.raw, at::kAudioUnitProperty_ParameterList, at::kAudioUnitScope_Global, 0, out.cast(), NonNull::from(&mut room))
        };
        if status != 0 {
            return Vec::new();
        }
        numbers.truncate(room as usize / size_of::<u32>());
        numbers
    }

    fn info(&self, number: u32) -> Option<at::AudioUnitParameterInfo> {
        let blank = at::AudioUnitParameterInfo {
            name: [0; 52],
            unitName: std::ptr::null(),
            clumpID: 0,
            cfNameString: std::ptr::null(),
            unit: at::AudioUnitParameterUnit(0),
            minValue: 0.0,
            maxValue: 0.0,
            defaultValue: 0.0,
            flags: AudioUnitParameterOptions(0),
        };
        // SAFETY: the property is documented as this struct for the parameter given as the element,
        // and every field is plain data or a pointer that is null or valid.
        unsafe { self.get(at::kAudioUnitProperty_ParameterInfo, number, blank) }.ok()
    }

    /// The range of one parameter at the current sample rate.
    pub fn range(&self, number: u32) -> Option<(f32, f32)> {
        self.info(number).map(|i| (i.minValue, i.maxValue))
    }

    /// The parameters a user can set, in the plug-in's order.
    pub fn params(&self) -> Vec<RawParam> {
        self.param_numbers().into_iter().filter_map(|n| self.param(n)).collect()
    }

    fn param(&self, number: u32) -> Option<RawParam> {
        let i = self.info(number)?;
        let has = |f: AudioUnitParameterOptions| i.flags.contains(f);
        let name = if has(AudioUnitParameterOptions::Flag_HasCFNameString) && !i.cfNameString.is_null() {
            // SAFETY: the flag says the pointer is a string.
            let text = unsafe { &*i.cfNameString }.to_string();
            if has(AudioUnitParameterOptions::Flag_CFNameRelease)
                && let Some(p) = NonNull::new(i.cfNameString.cast_mut())
            {
                // SAFETY: the flag says the reference is ours to release, and it is not used again.
                drop(unsafe { CFRetained::from_raw(p) });
            }
            text
        } else {
            let bytes: Vec<u8> = i.name.iter().take_while(|c| **c != 0).map(|c| c.cast_unsigned()).collect();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let no_range = i.minValue >= i.maxValue || i.minValue.is_nan() || i.maxValue.is_nan();
        if !has(AudioUnitParameterOptions::Flag_IsWritable) || has(AudioUnitParameterOptions::Flag_MeterReadOnly) || no_range {
            return None;
        }
        let custom_unit = (i.unit == at::AudioUnitParameterUnit::CustomUnit && !i.unitName.is_null()).then(|| {
            // SAFETY: with this unit the pointer is documented to be a string.
            unsafe { &*i.unitName }.to_string()
        });
        let group = has(AudioUnitParameterOptions::Flag_HasClump).then(|| self.group_name(i.clumpID)).flatten();
        Some(RawParam {
            number,
            name: name.trim().to_owned(),
            group,
            unit: i.unit.0,
            custom_unit,
            min: i.minValue,
            max: i.maxValue,
            value: self.value(number).unwrap_or(i.defaultValue),
            live: !has(AudioUnitParameterOptions::Flag_NonRealTime),
            names: self.value_names(number),
        })
    }

    fn value_names(&self, number: u32) -> Vec<String> {
        // SAFETY: documented as an array of strings that the caller releases.
        let Some(list) = (unsafe { self.object::<CFArray>(at::kAudioUnitProperty_ParameterValueStrings, number) }) else { return Vec::new() };
        // SAFETY: the array holds strings, and is kept alive by `list` while they are read.
        (0..list.count()).filter_map(|i| unsafe { list.value_at_index(i).cast::<CFString>().as_ref() }.map(ToString::to_string)).collect()
    }

    fn group_name(&self, group: u32) -> Option<String> {
        let ask = at::AudioUnitParameterNameInfo { inID: group, inDesiredLength: -1, outName: std::ptr::null() };
        // SAFETY: the property is documented as this struct, which says what is asked and gets the answer.
        let got = unsafe { self.get(at::kAudioUnitProperty_ParameterClumpName, 0, ask) }.ok()?;
        // SAFETY: the name is a string that the caller releases, or null.
        let name = NonNull::new(got.outName.cast_mut()).map(|p| unsafe { CFRetained::from_raw(p) })?.to_string();
        (!name.trim().is_empty()).then(|| name.trim().to_owned())
    }

    pub fn value(&self, number: u32) -> Option<f32> {
        let mut v = 0f32;
        // SAFETY: the unit is open and `v` is where the value goes.
        let status = unsafe { at::AudioUnitGetParameter(self.raw, number, at::kAudioUnitScope_Global, 0, NonNull::from(&mut v)) };
        (status == 0 && v.is_finite()).then_some(v)
    }

    pub fn set_value(&mut self, number: u32, value: f32) -> Result<(), PluginError> {
        self.unsettled = Some(number);
        // SAFETY: the unit is open.
        match unsafe { at::AudioUnitSetParameter(self.raw, number, at::kAudioUnitScope_Global, 0, value, 0) } {
            0 => Ok(()),
            s => Err(error(s)),
        }
    }

    /// Its complete settings, as a binary property list.
    pub fn state(&mut self) -> Result<Vec<u8>, PluginError> {
        // A change travels to the helper process on its own, and settings read right after it miss
        // it. Reading a parameter waits for the changes before it.
        if let Some(number) = self.unsettled.take() {
            self.value(number);
        }
        // SAFETY: documented as a property list that the caller releases.
        let Some(list) = (unsafe { self.object::<CFPropertyList>(at::kAudioUnitProperty_ClassInfo, 0) }) else {
            return Err(PluginError::Failed("it did not give its settings".into()));
        };
        // SAFETY: `list` is a property list; null means the error is not asked for.
        let data =
            unsafe { objc2_core_foundation::CFPropertyListCreateData(None, Some(&list), CFPropertyListFormat::BinaryFormat_v1_0, 0, std::ptr::null_mut()) };
        data.map(|d| d.to_vec()).ok_or_else(|| PluginError::Failed("its settings cannot be saved".into()))
    }

    pub fn set_state(&mut self, state: &[u8]) -> Result<(), PluginError> {
        let refused = || PluginError::Unsupported("these are not settings of an audio plug-in".into());
        let data = CFData::from_bytes(state);
        // SAFETY: `data` is valid, and null means format and error are not asked for.
        let list = unsafe { objc2_core_foundation::CFPropertyListCreateWithData(None, Some(&data), 0, std::ptr::null_mut(), std::ptr::null_mut()) }
            .ok_or_else(refused)?;
        // units read their settings as a dictionary without checking
        if AsRef::<CFType>::as_ref(&*list).downcast_ref::<CFDictionary>().is_none() {
            return Err(refused());
        }
        let pointer: *const CFPropertyList = &*list;
        // SAFETY: the property is documented as a pointer to a property list, which the unit keeps
        // a reference of its own to if it needs one.
        unsafe { self.set(at::kAudioUnitProperty_ClassInfo, at::kAudioUnitScope_Global, &pointer) }.map_err(error)
    }

    /// The presets it comes with: number and name.
    pub fn presets(&self) -> Vec<(i32, String)> {
        // SAFETY: documented as an array of AUPreset that the caller releases.
        let Some(list) = (unsafe { self.object::<CFArray>(at::kAudioUnitProperty_FactoryPresets, 0) }) else { return Vec::new() };
        (0..list.count())
            .filter_map(|i| {
                // SAFETY: the array holds pointers to presets, which it keeps alive while `list` does.
                let p = unsafe { list.value_at_index(i).cast::<at::AUPreset>().as_ref() }?;
                // SAFETY: the name of a preset in the list is a string, or null.
                let name = unsafe { p.presetName.as_ref() }?;
                Some((p.presetNumber, name.to_string()))
            })
            .collect()
    }

    pub fn use_preset(&mut self, number: i32) -> Result<(), PluginError> {
        let name = CFString::from_static_str("");
        let preset = at::AUPreset { presetNumber: number, presetName: &*name };
        // SAFETY: documented as an AUPreset; with a number from its own list the unit goes by the
        // number. The name is a valid string for the duration of the call.
        unsafe { self.set(at::kAudioUnitProperty_PresentPreset, at::kAudioUnitScope_Global, &preset) }.map_err(error)
    }

    /// Render the next `frames` samples of `input` into `output`, both from sample `from`. Slices
    /// that are too short, or another number of channels than configured, are an error.
    pub fn render(&mut self, input: &[Vec<f32>], output: &mut [Vec<f32>], from: usize, frames: usize) -> Result<(), PluginError> {
        let end = from + frames;
        let fits = |n: usize, shortest: Option<usize>| n == self.channels && shortest.is_some_and(|l| l >= end);
        if self.channels == 0
            || frames > self.block
            || !fits(input.len(), input.iter().map(Vec::len).min())
            || !fits(output.len(), output.iter().map(Vec::len).min())
        {
            return Err(PluginError::Failed("the sound did not fit".into()));
        }
        if frames == 0 {
            return Ok(());
        }
        for (slot, ch) in self.feed.channels.iter_mut().zip(input) {
            *slot = ch[from..end].as_ptr();
        }
        (self.feed.frames, self.feed.taken) = (frames, 0);
        let bytes = (frames * size_of::<f32>()) as u32;
        let empty = AudioBuffer { mNumberChannels: 1, mDataByteSize: 0, mData: std::ptr::null_mut() };
        let mut list = Buffers { count: self.channels as u32, buffers: [empty; MAX_CHANNELS] };
        for (b, ch) in list.buffers.iter_mut().zip(output.iter_mut()) {
            *b = AudioBuffer { mNumberChannels: 1, mDataByteSize: bytes, mData: ch[from..end].as_mut_ptr().cast() };
        }
        // SAFETY: a time stamp is plain numbers, for which zero is valid.
        let mut time: AudioTimeStamp = unsafe { std::mem::zeroed() };
        time.mSampleTime = self.position;
        time.mFlags = AudioTimeStampFlags::SampleTimeValid;
        let mut flags = AudioUnitRenderActionFlags(0);
        // SAFETY: the unit is open and set up for `channels` separate channels and at least
        // `frames` samples. The list has the layout of AudioBufferList with `count` entries, each
        // `bytes` long and writable. The callback reads the input through `feed`, which stays put
        // and points at `frames` readable samples per channel until the call returns.
        let status = unsafe {
            at::AudioUnitRender(self.raw, &mut flags, NonNull::from(&mut time), 0, frames as u32, NonNull::from(&mut list).cast::<AudioBufferList>())
        };
        self.feed.channels = [std::ptr::null(); MAX_CHANNELS];
        (self.feed.frames, self.feed.taken) = (0, 0);
        self.position += frames as f64;
        if status != 0 {
            return Err(error(status));
        }
        for (b, ch) in list.buffers.iter().zip(output.iter_mut()) {
            let own = ch[from..end].as_mut_ptr();
            // a unit may answer with its own memory instead of filling ours
            if !b.mData.is_null() && !std::ptr::eq(b.mData.cast::<f32>(), own) && b.mDataByteSize >= bytes {
                // SAFETY: the unit says that `mData` holds at least `bytes` bytes, valid until its
                // next call. It is not our buffer; `copy` also allows an overlap.
                unsafe { std::ptr::copy(b.mData.cast::<f32>(), own, frames) };
            }
        }
        Ok(())
    }
}

/// The unit asks for its input. Runs on the thread that is inside [`Unit::render`].
unsafe extern "C-unwind" fn feed_input(
    context: NonNull<c_void>,
    _flags: NonNull<AudioUnitRenderActionFlags>,
    _time: NonNull<AudioTimeStamp>,
    _bus: u32,
    frames: u32,
    data: *mut AudioBufferList,
) -> Status {
    // SAFETY: the context is the boxed `Feed` that `configure` set. `render` does not touch it while
    // macOS is inside the call that leads here, and the unit asks from one thread at a time.
    let feed = unsafe { context.cast::<Feed>().as_mut() };
    let Some(list) = NonNull::new(data) else { return at::kAudioUnitErr_InvalidParameter };
    // SAFETY: macOS passes a valid list; the count is read before any entry.
    let count = unsafe { (*list.as_ptr()).mNumberBuffers as usize };
    // SAFETY: the list has `count` entries starting at `mBuffers`; only the address is taken here.
    let first = unsafe { (&raw mut (*list.as_ptr()).mBuffers).cast::<AudioBuffer>() };
    let wanted = frames as usize;
    let have = wanted.min(feed.frames - feed.taken);
    for c in 0..count {
        // SAFETY: `c` is below the number of entries, and nothing else uses the entry meanwhile.
        let b = unsafe { &mut *first.add(c) };
        if b.mData.is_null() {
            let Some(spare) = feed.spare.get_mut(c).filter(|s| s.len() >= wanted) else { return at::kAudioUnitErr_TooManyFramesToProcess };
            b.mData = spare.as_mut_ptr().cast();
            b.mDataByteSize = frames * 4;
        }
        let room = (b.mDataByteSize as usize / size_of::<f32>()).min(wanted);
        // SAFETY: the entry says that it has room for this many samples, now ours to fill.
        let out = unsafe { std::slice::from_raw_parts_mut(b.mData.cast::<f32>(), room) };
        let from = feed.channels.get(c).copied().unwrap_or(std::ptr::null());
        let n = if from.is_null() { 0 } else { have.min(room) };
        if n > 0 {
            // SAFETY: `render` set `from` to `feed.frames` readable samples, and `taken + n` is not past them.
            out[..n].copy_from_slice(unsafe { std::slice::from_raw_parts(from.add(feed.taken), n) });
        }
        out[n..].fill(0.0);
    }
    feed.taken += have;
    0
}
