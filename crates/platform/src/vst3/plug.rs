//! A VST3 plug-in file and one open plug-in of it (in the helper process).
//!
//! Everything here is called from the helper's main thread, in the order the VST3 documentation
//! gives for a host: load, create, initialize, connect, restore, arrange the buses, set up, activate,
//! process, and all of it backwards.

use std::ffi::c_void;
use std::path::Path;

use objc2_core_foundation::{CFBundle, CFError, CFRetained, CFString, CFURL};

use super::abi::{self, AUDIO, BusBuffers, INPUT, Interface, OK, OUTPUT, Text, This, Tuid};
use super::objects::{self, Ref};
use crate::plugin_process::Refusal;

fn failed(what: impl Into<String>) -> Refusal {
    Refusal::Failed(what.into())
}

/// Text in a fixed field of bytes, up to its first zero.
fn field(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
}

/// A class of a plug-in file.
#[derive(Clone, Debug, PartialEq)]
pub struct Class {
    pub id: Tuid,
    pub category: String,
    pub name: String,
    pub maker: String,
    pub version: String,
    pub kinds: String,
}

/// A loaded plug-in file.
pub struct Module {
    factory: Ref<abi::Factory>,
    host: Ref<abi::HostApplication>,
    bundle: CFRetained<CFBundle>,
    entered: bool,
}

impl Module {
    pub fn load(path: &Path) -> Result<Self, Refusal> {
        crate::plugin_process::check_architecture(path)?;
        let url = CFURL::from_directory_path(path).ok_or(Refusal::Missing)?;
        let bundle = CFBundle::new(None, Some(&url)).ok_or_else(|| Refusal::Unsupported("it is not a plug-in bundle".into()))?;
        let mut error: *mut CFError = std::ptr::null_mut();
        // SAFETY: runs the plug-in's own start code, which is what this process is for. `error` gets
        // an error we own, or stays null.
        if !unsafe { bundle.load_executable_and_return_error(&mut error) } {
            let why = std::ptr::NonNull::new(error).map(|e| {
                // SAFETY: a non-null error comes with a count for the caller (documented).
                unsafe { CFRetained::from_raw(e) }.failure_reason().map(|r| r.to_string()).unwrap_or_default()
            });
            let why = why.filter(|w| !w.is_empty()).unwrap_or_else(|| "macOS does not load it".into());
            return Err(failed(format!("macOS says: {}", why.trim_end_matches('.'))));
        }
        let find = |name: &str| bundle.function_pointer_for_name(Some(&CFString::from_str(name)));
        let entry = find("bundleEntry");
        let entered = !entry.is_null();
        if entered {
            // SAFETY: the function every VST3 bundle exports under this name, with this signature.
            let entry: unsafe extern "C" fn(*const CFBundle) -> bool = unsafe { std::mem::transmute(entry) };
            // SAFETY: called once, before anything else of the plug-in, with its own bundle.
            if !unsafe { entry(&*bundle) } {
                return Err(failed("it refused to start"));
            }
        }
        let get = find("GetPluginFactory");
        if get.is_null() {
            return Err(Refusal::Unsupported("it is not a VST3 plug-in".into()));
        }
        // SAFETY: as for the entry function.
        let get: unsafe extern "C" fn() -> This = unsafe { std::mem::transmute(get) };
        // SAFETY: returns the factory with a count for us, or null.
        let factory = unsafe { Ref::<abi::Factory>::from_owned(get()) }.ok_or_else(|| failed("it has no list of plug-ins"))?;
        let host = objects::application();
        if let Some(f) = factory.query::<abi::Factory3>() {
            // SAFETY: both objects are alive.
            unsafe { (f.table().set_host_context)(f.this(), host.this()) };
        }
        Ok(Self { factory, host, bundle, entered })
    }

    /// Every class in the file, with the best description the file has of it.
    pub fn classes(&self) -> Vec<Class> {
        // SAFETY: here and in the rest of this function the factory is alive, the structures are plain numbers and text for
        // which all zeroes are valid, and have the sizes of the C headers.
        let n = unsafe { (self.factory.table().count_classes)(self.factory.this()) }.clamp(0, 4096);
        let (wide, second) = (self.factory.query::<abi::Factory3>(), self.factory.query::<abi::Factory2>());
        let mut info: abi::FactoryInfo = unsafe_zero();
        // SAFETY: see above.
        unsafe { (self.factory.table().get_factory_info)(self.factory.this(), &mut info) };
        let maker = field(&info.vendor);
        let mut list = Vec::new();
        for i in 0..n {
            let mut w: abi::ClassInfoW = unsafe_zero();
            if let Some(f) = &wide
                // SAFETY: see above.
                && unsafe { (f.table().get_class_info_unicode)(f.this(), i, &mut w) } == OK
            {
                list.push(Class {
                    id: w.cid,
                    category: field(&w.category),
                    name: objects::string(&w.name),
                    maker: objects::string(&w.vendor),
                    version: objects::string(&w.version),
                    kinds: field(&w.sub_categories),
                });
                continue;
            }
            let mut c: abi::ClassInfo2 = unsafe_zero();
            let found = match &second {
                // SAFETY: see above.
                Some(f) => unsafe { (f.table().get_class_info2)(f.this(), i, &mut c) },
                // SAFETY: see above.
                None => unsafe { (self.factory.table().get_class_info)(self.factory.this(), i, &mut c.start) },
            };
            if found == OK {
                list.push(Class {
                    id: c.start.cid,
                    category: field(&c.start.category),
                    name: field(&c.start.name),
                    maker: field(&c.vendor),
                    version: field(&c.version),
                    kinds: field(&c.sub_categories),
                });
            }
        }
        list.iter_mut().filter(|c| c.maker.is_empty()).for_each(|c| c.maker.clone_from(&maker));
        list
    }

    fn create<V: Interface>(&self, class: &Tuid) -> Option<Ref<V>> {
        let mut out: This = std::ptr::null_mut();
        // SAFETY: the factory is alive; it reads two 16-byte numbers and writes an object with a
        // count for us when it says OK. `V::IID` is the number of the table `V`.
        unsafe {
            let r = (self.factory.table().create_instance)(self.factory.this(), class, &V::IID, &mut out);
            if r == OK { Ref::from_owned(out) } else { None }
        }
    }
}

impl Drop for Module {
    fn drop(&mut self) {
        if !self.entered {
            return;
        }
        let exit = self.bundle.function_pointer_for_name(Some(&CFString::from_str("bundleExit")));
        if !exit.is_null() {
            // SAFETY: the function every VST3 bundle exports under this name. The file stays loaded:
            // threads and timers of a plug-in have outlived it before.
            let exit: unsafe extern "C" fn() -> bool = unsafe { std::mem::transmute::<*mut c_void, _>(exit) };
            // SAFETY: called once, after every plug-in of the file was closed.
            unsafe { exit() };
        }
    }
}

/// A structure of the C headers with nothing in it.
fn unsafe_zero<T: Copy>() -> T {
    // SAFETY: only used for the `Copy` structures of `abi`, made of numbers and arrays of numbers.
    unsafe { std::mem::zeroed() }
}

/// What the plug-in says about one of its parameters.
#[derive(Clone, Debug)]
pub struct RawParam {
    pub number: u32,
    pub title: String,
    pub units: String,
    pub steps: i32,
    pub flags: i32,
    pub group: Option<String>,
}

/// How a plug-in is to be used.
#[derive(Clone, Copy, Debug)]
pub struct Setup {
    pub sample_rate: f64,
    pub channels: usize,
    pub block: usize,
    pub offline: bool,
}

/// Channels of one bus, and room for its samples.
struct Bus {
    buffers: Vec<Vec<f32>>,
    pointers: Vec<*mut f32>,
}

impl Bus {
    fn new(channels: usize, block: usize) -> Self {
        let mut buffers = vec![vec![0.0f32; block]; channels];
        let pointers = buffers.iter_mut().map(Vec::as_mut_ptr).collect();
        Self { buffers, pointers }
    }
}

/// An open plug-in.
pub struct Plug {
    processor: Ref<abi::Processor>,
    controller: Option<Ref<abi::Controller>>,
    /// The controller is an object of its own, with its own start and end.
    split: bool,
    link: Option<(Ref<abi::ConnectionPoint>, Ref<abi::ConnectionPoint>)>,
    handler: Ref<abi::ComponentHandler>,
    component: Ref<abi::Component>,
    sink: Ref<abi::ParameterChanges>,
    setup: Setup,
    inputs: Vec<Bus>,
    outputs: Vec<Bus>,
    active: bool,
    /// Samples processed since it was opened.
    played: i64,
    /// Changes the next block starts with.
    queued: Vec<(u32, f64)>,
}

/// `kStereo` and the like: the speakers for a number of channels.
fn speakers(channels: usize) -> Option<u64> {
    Some(match channels {
        1 => 1 << 19,
        2 => 0b11,
        4 => 0b11_0011,
        6 => 0b11_1111,
        8 => 0b110_0011_1111,
        _ => return None,
    })
}

impl Plug {
    /// Open the class `id`. Nothing is set up for sound yet.
    pub fn open(module: &Module, id: &Tuid, setup: Setup) -> Result<Self, Refusal> {
        let component = module.create::<abi::Component>(id).ok_or(Refusal::Missing)?;
        // SAFETY: here and in the rest of this function the objects are alive, and the calls are the
        // ones the interfaces describe, in the order they ask for.
        if unsafe { (component.table().base.initialize)(component.this(), module.host.this()) } != OK {
            return Err(failed("it did not start"));
        }
        let processor = component.query::<abi::Processor>().ok_or_else(|| Refusal::Unsupported("it does not process sound".into()))?;
        let mut split = false;
        let controller = component.query::<abi::Controller>().or_else(|| {
            let mut class: Tuid = [0; 16];
            // SAFETY: see above; `class` has room for the number.
            if unsafe { (component.table().get_controller_class_id)(component.this(), &mut class) } != OK {
                return None;
            }
            let c = module.create::<abi::Controller>(&class)?;
            // SAFETY: see above.
            split = unsafe { (c.table().base.initialize)(c.this(), module.host.this()) } == OK;
            split.then_some(c)
        });
        let handler = objects::handler();
        let mut link = None;
        if let Some(c) = &controller {
            // SAFETY: see above.
            unsafe { (c.table().set_component_handler)(c.this(), handler.this()) };
            if split && let (Some(a), Some(b)) = (component.query::<abi::ConnectionPoint>(), c.query::<abi::ConnectionPoint>()) {
                // SAFETY: see above.
                unsafe {
                    (a.table().connect)(a.this(), b.this());
                    (b.table().connect)(b.this(), a.this());
                }
                link = Some((a, b));
            }
        }
        let plug = Self {
            processor,
            controller,
            split,
            link,
            handler,
            component,
            sink: objects::change_sink(),
            setup,
            inputs: Vec::new(),
            outputs: Vec::new(),
            active: false,
            played: 0,
            queued: Vec::new(),
        };
        // the controller shows what the processor has
        if let Some(state) = plug.component_state()? {
            plug.show(&state);
        }
        Ok(plug)
    }

    fn component_state(&self) -> Result<Option<Vec<u8>>, Refusal> {
        let s = objects::stream(Vec::new());
        // SAFETY: both objects are alive.
        let ok = unsafe { (self.component.table().get_state)(self.component.this(), s.this()) } == OK;
        Ok(ok.then(|| objects::written(&s)))
    }

    /// Tell the controller what the processor was set to.
    fn show(&self, state: &[u8]) {
        if let Some(c) = &self.controller {
            let s = objects::stream(state.to_vec());
            // SAFETY: both objects are alive.
            unsafe { (c.table().set_component_state)(c.this(), s.this()) };
        }
    }

    /// The settings of the processor and of the controller, as each saves them.
    pub fn state(&self) -> Result<(Vec<u8>, Vec<u8>), Refusal> {
        let component = self.component_state()?.unwrap_or_default();
        let mut controller = Vec::new();
        if let Some(c) = self.controller.as_ref().filter(|_| self.split) {
            let s = objects::stream(Vec::new());
            // SAFETY: both objects are alive.
            if unsafe { (c.table().get_state)(c.this(), s.this()) } == OK {
                controller = objects::written(&s);
            }
        }
        Ok((component, controller))
    }

    pub fn set_state(&mut self, component: &[u8], controller: &[u8]) -> Result<(), Refusal> {
        if !component.is_empty() {
            let s = objects::stream(component.to_vec());
            // SAFETY: both objects are alive.
            let r = unsafe { (self.component.table().set_state)(self.component.this(), s.this()) };
            if r != OK && r != abi::NOT_IMPLEMENTED {
                return Err(failed("it does not take these settings"));
            }
            self.show(component);
        }
        if let Some(c) = self.controller.as_ref().filter(|_| self.split && !controller.is_empty()) {
            let s = objects::stream(controller.to_vec());
            // SAFETY: both objects are alive.
            unsafe { (c.table().set_state)(c.this(), s.this()) };
        }
        Ok(())
    }

    fn bus_channels(&self, direction: i32) -> Vec<usize> {
        let c = self.component.table();
        // SAFETY: here and below the component is alive, and `info` has the size of the C header's.
        let n = unsafe { (c.get_bus_count)(self.component.this(), AUDIO, direction) }.clamp(0, 64);
        (0..n)
            .map(|i| {
                let mut info: abi::BusInfo = unsafe_zero();
                // SAFETY: see above.
                let ok = unsafe { (c.get_bus_info)(self.component.this(), AUDIO, direction, i, &mut info) } == OK;
                if ok { info.channels.clamp(0, 64) as usize } else { 0 }
            })
            .collect()
    }

    /// Ask for `channels` on the main buses, and say how many each has then.
    fn arrange(&self, channels: usize) -> Option<(usize, usize)> {
        let p = self.processor.table();
        let ask = |direction: i32, n: usize| -> Vec<u64> {
            (0..n)
                .map(|i| {
                    let mut now = 0u64;
                    // SAFETY: the processor is alive and writes one number.
                    unsafe { (p.get_bus_arrangement)(self.processor.this(), direction, i as i32, &mut now) };
                    if i == 0 { speakers(channels).unwrap_or(now) } else { now }
                })
                .collect()
        };
        let (mut inputs, mut outputs) = (ask(INPUT, self.bus_channels(INPUT).len()), ask(OUTPUT, self.bus_channels(OUTPUT).len()));
        // SAFETY: the processor is alive and reads as many numbers as it is told there are. What it
        // answers does not matter: what counts is what the buses have afterwards.
        unsafe { (p.set_bus_arrangements)(self.processor.this(), inputs.as_mut_ptr(), inputs.len() as i32, outputs.as_mut_ptr(), outputs.len() as i32) };
        let now = (*self.bus_channels(INPUT).first()?, *self.bus_channels(OUTPUT).first()?);
        (now.0 > 0 && now.1 > 0).then_some(now)
    }

    /// Set up for sound. Returns the channels of the main input and output, which can be fewer or
    /// more than asked for.
    pub fn start(&mut self) -> Result<(usize, usize), Refusal> {
        let s = self.setup;
        let (c, p) = (self.component.table(), self.processor.table());
        // SAFETY: here and in the rest of this function the objects are alive, and the calls are the
        // ones the interfaces describe, in the order they ask for.
        if unsafe { (p.can_process_sample_size)(self.processor.this(), 0) } != OK {
            return Err(Refusal::Unsupported("it does not take 32-bit sound".into()));
        }
        let main = self.arrange(s.channels).ok_or_else(|| Refusal::Unsupported("it has no sound input".into()))?;
        for direction in [INPUT, OUTPUT] {
            let buses = self.bus_channels(direction);
            for i in 0..buses.len() {
                // SAFETY: see above.
                unsafe { (c.activate_bus)(self.component.this(), AUDIO, direction, i as i32, u8::from(i == 0)) };
            }
            let room = buses.into_iter().map(|n| Bus::new(n, s.block)).collect();
            if direction == INPUT { self.inputs = room } else { self.outputs = room }
        }
        let mut setup = abi::ProcessSetup {
            mode: if s.offline { abi::OFFLINE } else { abi::REAL_TIME },
            sample_size: 0,
            max_block: s.block as i32,
            sample_rate: s.sample_rate,
        };
        // SAFETY: see above.
        if unsafe { (p.setup_processing)(self.processor.this(), &mut setup) } != OK {
            return Err(Refusal::Unsupported(format!("it does not take sound at {} Hz", s.sample_rate)));
        }
        self.activate(true)?;
        Ok(main)
    }

    fn activate(&mut self, on: bool) -> Result<(), Refusal> {
        let (c, p) = (self.component.table(), self.processor.table());
        // SAFETY: the objects are alive; processing is only switched on while the plug-in is active.
        unsafe {
            if !on {
                (p.set_processing)(self.processor.this(), 0);
            }
            let r = (c.set_active)(self.component.this(), u8::from(on));
            if on && r != OK && r != abi::FALSE && r != abi::NOT_IMPLEMENTED {
                return Err(failed("it could not be switched on"));
            }
            if on {
                (p.set_processing)(self.processor.this(), 1);
            }
        }
        self.active = on;
        Ok(())
    }

    /// Have the changes in the queue take effect without a trace in the sound: they go in with a
    /// block of silence, and switching the plug-in off and on empties its delay lines.
    pub fn settle(&mut self) -> Result<(), Refusal> {
        if self.queued.is_empty() {
            return Ok(());
        }
        self.inputs.iter_mut().flat_map(|b| &mut b.buffers).for_each(|b| b.fill(0.0));
        self.process(self.setup.block)?;
        self.activate(false)?;
        self.activate(true)?;
        self.played = 0;
        Ok(())
    }

    pub fn latency(&self) -> usize {
        // SAFETY: the processor is alive.
        let n = unsafe { (self.processor.table().get_latency_samples)(self.processor.this()) };
        // more than ten seconds is no latency; the mixer refuses a graph with it
        (f64::from(n)).min(self.setup.sample_rate * 10.0) as usize
    }

    /// Whether the plug-in said since the last call that its latency is another one.
    pub fn latency_changed(&self) -> bool {
        objects::take_changes(&self.handler) & abi::LATENCY_CHANGED != 0
    }

    /// Seconds the sound goes on after its end.
    pub fn tail(&self) -> f64 {
        // SAFETY: the processor is alive.
        let n = unsafe { (self.processor.table().get_tail_samples)(self.processor.this()) };
        if n == u32::MAX { f64::INFINITY } else { f64::from(n) / self.setup.sample_rate }
    }

    /// A new value (0 to 1) of a parameter, from the next block on.
    pub fn set(&mut self, number: u32, value: f64) {
        if let Some(c) = &self.controller {
            // SAFETY: the controller is alive.
            unsafe { (c.table().set_param_normalized)(c.this(), number, value) };
        }
        match self.queued.iter_mut().find(|q| q.0 == number) {
            Some(q) => q.1 = value,
            None => self.queued.push((number, value)),
        }
    }

    /// The channel `n` of the main input, to be filled before [`Plug::process`].
    pub fn input(&mut self, n: usize) -> Option<&mut [f32]> {
        self.inputs.first_mut()?.buffers.get_mut(n).map(Vec::as_mut_slice)
    }
    /// The channel `n` of the main output after [`Plug::process`].
    pub fn output(&self, n: usize) -> Option<&[f32]> {
        self.outputs.first()?.buffers.get(n).map(Vec::as_slice)
    }

    /// Run the first `n` samples of the main input through it.
    pub fn process(&mut self, n: usize) -> Result<(), Refusal> {
        let n = n.min(self.setup.block);
        // the first is the main bus; the others are switched off, and silent for plug-ins that look anyway
        let list = |buses: &mut [Bus], input: bool| -> Vec<BusBuffers> {
            let one = |(i, b): (usize, &mut Bus)| BusBuffers {
                channels: b.pointers.len() as i32,
                silence: if input && i > 0 { (1u64 << b.pointers.len().min(63)) - 1 } else { 0 },
                buffers: b.pointers.as_mut_ptr(),
            };
            buses.iter_mut().enumerate().map(one).collect()
        };
        let (mut inputs, mut outputs) = (list(&mut self.inputs, true), list(&mut self.outputs, false));
        let changes = objects::changes(&self.queued);
        self.queued.clear();
        // Plug-ins that follow the beat need a tempo. A video has none, so it is always 120.
        let beats = self.played as f64 / self.setup.sample_rate * 2.0;
        let mut context = abi::ProcessContext {
            state: abi::PLAYING
                | abi::TEMPO_VALID
                | abi::TIME_SIGNATURE_VALID
                | abi::PROJECT_TIME_MUSIC_VALID
                | abi::BAR_POSITION_VALID
                | abi::CONTINUOUS_TIME_VALID,
            sample_rate: self.setup.sample_rate,
            project_time: self.played,
            continuous_time: self.played,
            project_time_music: beats,
            bar_position: (beats / 4.0).floor() * 4.0,
            tempo: 120.0,
            signature_top: 4,
            signature_bottom: 4,
            ..Default::default()
        };
        let mut data = abi::ProcessData {
            mode: if self.setup.offline { abi::OFFLINE } else { abi::REAL_TIME },
            sample_size: 0,
            samples: n as i32,
            inputs: inputs.len() as i32,
            outputs: outputs.len() as i32,
            input: inputs.as_mut_ptr(),
            output: outputs.as_mut_ptr(),
            input_changes: changes.this(),
            output_changes: self.sink.this(),
            input_events: std::ptr::null_mut(),
            output_events: std::ptr::null_mut(),
            context: &mut context,
        };
        // SAFETY: the processor is alive and active. Every pointer in `data` is to a local or to a
        // buffer of this value, which are not touched before the call returns; each channel has
        // `setup.block` samples, at least the `n` that are announced.
        let r = unsafe { (self.processor.table().process)(self.processor.this(), &mut data) };
        self.played += n as i64;
        if r == OK || r == abi::FALSE { Ok(()) } else { Err(failed(format!("error {r} while processing"))) }
    }

    // ---- parameters

    pub fn params(&self) -> Vec<RawParam> {
        let Some(c) = &self.controller else { return Vec::new() };
        let groups = self.groups();
        // SAFETY: here and below the controller is alive, and `info` has the size of the C header's.
        let n = unsafe { (c.table().get_parameter_count)(c.this()) }.clamp(0, 65_536);
        (0..n)
            .filter_map(|i| {
                let mut info: abi::ParameterInfo = unsafe_zero();
                // SAFETY: see above.
                let ok = unsafe { (c.table().get_parameter_info)(c.this(), i, &mut info) } == OK;
                ok.then(|| RawParam {
                    number: info.id,
                    title: [&info.title, &info.short_title].into_iter().map(|t| objects::string(t)).find(|t| !t.is_empty()).unwrap_or_default(),
                    units: objects::string(&info.units),
                    steps: info.steps,
                    flags: info.flags,
                    group: groups.iter().find(|g| g.0 == info.unit && g.0 != 0).map(|g| g.1.clone()).filter(|g| !g.is_empty()),
                })
            })
            .collect()
    }

    fn groups(&self) -> Vec<(i32, String)> {
        let Some(u) = self.controller.as_ref().and_then(|c| c.query::<abi::Units>()) else { return Vec::new() };
        // SAFETY: here and below the object is alive, and `info` has the size of the C header's.
        let n = unsafe { (u.table().get_unit_count)(u.this()) }.clamp(0, 4096);
        (0..n)
            .filter_map(|i| {
                let mut info: abi::UnitInfo = unsafe_zero();
                // SAFETY: see above.
                let ok = unsafe { (u.table().get_unit_info)(u.this(), i, &mut info) } == OK;
                ok.then(|| (info.id, objects::string(&info.name)))
            })
            .collect()
    }

    /// The value a parameter has now, from 0 to 1.
    pub fn value(&self, number: u32) -> f64 {
        // SAFETY: the controller is alive.
        self.controller.as_ref().map_or(0.0, |c| unsafe { (c.table().get_param_normalized)(c.this(), number) })
    }
    pub fn to_plain(&self, number: u32, value: f64) -> f64 {
        // SAFETY: the controller is alive.
        self.controller.as_ref().map_or(value, |c| unsafe { (c.table().normalized_param_to_plain)(c.this(), number, value) })
    }
    pub fn to_normalized(&self, number: u32, plain: f64) -> f64 {
        // SAFETY: the controller is alive.
        self.controller.as_ref().map_or(plain, |c| unsafe { (c.table().plain_param_to_normalized)(c.this(), number, plain) })
    }
    /// How the plug-in writes a value.
    pub fn words(&self, number: u32, value: f64) -> String {
        let Some(c) = &self.controller else { return String::new() };
        let mut t: Text = [0; 128];
        // SAFETY: the controller is alive and writes a String128.
        let ok = unsafe { (c.table().get_param_string_by_value)(c.this(), number, value, &mut t) } == OK;
        if ok { objects::string(&t) } else { String::new() }
    }
}

impl Drop for Plug {
    fn drop(&mut self) {
        if self.active {
            let _ = self.activate(false);
        }
        // SAFETY: the objects are alive, and this undoes `open` backwards. Their counts are given up
        // after this function.
        unsafe {
            if let Some((a, b)) = self.link.take() {
                (a.table().disconnect)(a.this(), b.this());
                (b.table().disconnect)(b.this(), a.this());
            }
            if let Some(c) = &self.controller {
                (c.table().set_component_handler)(c.this(), std::ptr::null_mut());
                if self.split {
                    (c.table().base.terminate)(c.this());
                }
            }
            (self.component.table().base.terminate)(self.component.this());
        }
    }
}
