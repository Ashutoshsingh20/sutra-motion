//! An OpenFX plug-in file and the effects in it (in the helper process).

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_int, c_void};
use std::path::{Path, PathBuf};
use std::ptr::{from_ref, null, null_mut};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::abi::{FAILED, Handle, Host, OK, Plugin, REPLY_DEFAULT};
use super::props::Props;
use super::suites::{self, Effect, Param, Picture, Shape, Stage, Track, shape};
use crate::plugin_process::Refusal;

const FILTER: &str = "OfxImageEffectContextFilter";
const GENERAL: &str = "OfxImageEffectContextGeneral";
const RGBA: &str = "OfxImageComponentRGBA";
/// What a picture may be made of, best first, and the bytes of a pixel.
const DEPTHS: [(&str, usize); 3] = [("OfxBitDepthFloat", 16), ("OfxBitDepthShort", 8), ("OfxBitDepthByte", 4)];

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn failed(what: impl Into<String>) -> Refusal {
    Refusal::Failed(what.into())
}

/// What a plug-in is told about this program.
fn host() -> &'static Host {
    /// The address of properties that live as long as the process.
    struct Forever(Host, #[allow(dead_code)] Box<Props>);
    // SAFETY: the properties are behind a lock, and the rest never changes.
    unsafe impl Send for Forever {}
    // SAFETY: as above.
    unsafe impl Sync for Forever {}
    static HOST: std::sync::OnceLock<Forever> = std::sync::OnceLock::new();
    let made = HOST.get_or_init(|| {
        let p = Props::default()
            .with("OfxPropType", ["OfxTypeImageEffectHost"])
            .with("OfxPropName", ["in.sutrify.SutraMotion"])
            .with("OfxPropLabel", ["Sutra Motion"])
            .with("OfxPropAPIVersion", [1, 4])
            .with("OfxPropVersion", [0, 3, 0])
            .with("OfxPropVersionLabel", ["0.3.0"])
            .with("OfxImageEffectHostPropIsBackground", [0])
            .with("OfxImageEffectPropSupportsOverlays", [0])
            .with("OfxImageEffectPropSupportsMultiResolution", [0])
            .with("OfxImageEffectPropSupportsTiles", [0])
            .with("OfxImageEffectPropTemporalClipAccess", [1])
            .with("OfxImageEffectPropSupportedComponents", [RGBA])
            .with("OfxImageEffectPropSupportedContexts", [FILTER, GENERAL])
            .with("OfxImageEffectPropSupportedPixelDepths", DEPTHS.map(|d| d.0))
            .with("OfxImageEffectPropMultipleClipDepths", [0])
            .with("OfxImageEffectPropSupportsMultipleClipPARs", [0])
            .with("OfxImageEffectPropSetableFrameRate", [0])
            .with("OfxImageEffectPropSetableFielding", [0])
            .with("OfxImageEffectInstancePropSequentialRender", [0])
            .with("OfxImageEffectPropOpenGLRenderSupported", ["false"])
            .with("OfxImageEffectPropOpenCLRenderSupported", ["false"])
            .with("OfxImageEffectPropCudaRenderSupported", ["false"])
            .with("OfxImageEffectPropCudaStreamSupported", ["false"])
            .with("OfxImageEffectPropMetalRenderSupported", ["false"])
            .with("OfxImageEffectPropCPURenderSupported", ["true"])
            .with("OfxImageEffectPropRenderQualityDraft", [1])
            .with("OfxParamHostPropSupportsParametricAnimation", [0])
            .with("OfxImageEffectHostPropNativeOrigin", ["kOfxImageEffectHostPropNativeOriginTopLeft"])
            .with("OfxParamHostPropSupportsStringAnimation", [0])
            .with("OfxParamHostPropSupportsCustomInteract", [0])
            .with("OfxParamHostPropSupportsChoiceAnimation", [1])
            .with("OfxParamHostPropSupportsBooleanAnimation", [1])
            .with("OfxParamHostPropSupportsCustomAnimation", [0])
            .with("OfxParamHostPropSupportsStrChoice", [1])
            .with("OfxParamHostPropSupportsStrChoiceAnimation", [0])
            .with("OfxParamHostPropMaxParameters", [-1])
            .with("OfxParamHostPropMaxPages", [0])
            .with("OfxParamHostPropPageRowColumnCount", [0, 0])
            .with("OfxPropHostOSHandle", [null_mut::<c_void>()]);
        let p = Box::new(p);
        Forever(Host { properties: p.handle(), fetch_suite: suites::fetch }, p)
    });
    &made.0
}

/// A loaded plug-in file. It is never unloaded: the helper ends instead.
pub struct Module {
    bundle: PathBuf,
    plugins: Vec<&'static Plugin>,
    /// The ones that were told to load, which happens once in a process.
    loaded: RefCell<Vec<&'static Plugin>>,
}

/// The program of a bundle: `X.ofx.bundle/Contents/MacOS/X.ofx`.
fn program(bundle: &Path) -> Option<PathBuf> {
    let name = bundle.file_stem()?;
    ["MacOS", "MacOS-arm-64", "MacOS-x86-64"].iter().map(|d| bundle.join("Contents").join(d).join(name)).find(|p| p.is_file())
}

impl Module {
    pub fn load(bundle: &Path) -> Result<Self, Refusal> {
        let file = program(bundle).ok_or_else(|| Refusal::Unsupported("there is no program for macOS in it".into()))?;
        let path = CString::new(file.as_os_str().as_encoded_bytes()).map_err(|_| Refusal::Missing)?;
        // SAFETY: runs the plug-in's own start code, which is what this process is for.
        let library = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
        if library.is_null() {
            // SAFETY: dlerror returns null or a C string that lives until the next call.
            let why = unsafe { libc::dlerror().as_ref() }.map(|e| unsafe { CStr::from_ptr(e) }.to_string_lossy().into_owned()).unwrap_or_default();
            let wrong = why.contains("incompatible architecture");
            return Err(if wrong { Refusal::Unsupported("it is not made for the processor of this Mac".into()) } else { failed(format!("macOS says: {why}")) });
        }
        // SAFETY: an open library and a C string.
        let find = |name: &CStr| unsafe { libc::dlsym(library, name.as_ptr()) };
        let (count, get) = (find(c"OfxGetNumberOfPlugins"), find(c"OfxGetPlugin"));
        if count.is_null() || get.is_null() {
            return Err(Refusal::Unsupported("it is not an OpenFX plug-in".into()));
        }
        // SAFETY: the functions every OpenFX file exports under these names, with these signatures.
        let (count, get) = unsafe {
            (
                std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> c_int>(count),
                std::mem::transmute::<*mut c_void, unsafe extern "C" fn(c_int) -> *const Plugin>(get),
            )
        };
        // SAFETY: `get` is called with numbers below the count. Its results are the file's own
        // static data, and the file stays loaded until the process ends.
        let plugins = unsafe { (0..count().clamp(0, 4096)).filter_map(|i| get(i).as_ref()).collect() };
        Ok(Self { bundle: bundle.to_owned(), plugins, loaded: RefCell::default() })
    }

    /// The effects in the file, by name and main version. Of two versions the newer one counts.
    fn effects(&self) -> Vec<(&'static Plugin, String)> {
        let mut list: Vec<(&'static Plugin, String)> = Vec::new();
        for p in &self.plugins {
            if p.api.is_null() || p.identifier.is_null() || p.main.is_none() || p.api_version != 1 {
                continue;
            }
            // SAFETY: not null, and C strings by the interface.
            let (api, name) = unsafe { (CStr::from_ptr(p.api), CStr::from_ptr(p.identifier).to_string_lossy().into_owned()) };
            if api != c"OfxImageEffectPluginAPI" {
                continue;
            }
            match list.iter_mut().find(|(o, n)| *n == name && o.major == p.major) {
                Some(have) if have.0.minor < p.minor => *have = (p, name),
                Some(_) => {}
                None => list.push((p, name)),
            }
        }
        list
    }

    /// Every effect that can be described, or why it cannot be used.
    pub fn open_all(&self) -> Vec<(String, Result<Kind, Refusal>)> {
        self.effects().into_iter().map(|(p, name)| (name.clone(), self.ready(p).and_then(|()| Kind::open(&self.bundle, p, name)))).collect()
    }

    pub fn open(&self, name: &str, major: u32) -> Result<Kind, Refusal> {
        let (p, name) = self.effects().into_iter().find(|(p, n)| n == name && p.major == major).ok_or(Refusal::Missing)?;
        self.ready(p)?;
        Kind::open(&self.bundle, p, name)
    }

    /// Introduce the host to a plug-in and have it load, once.
    fn ready(&self, p: &'static Plugin) -> Result<(), Refusal> {
        if self.loaded.borrow().iter().any(|l| std::ptr::eq(*l, p)) {
            return Ok(());
        }
        if let Some(set_host) = p.set_host {
            // SAFETY: the host lives as long as the process.
            unsafe { set_host(host()) };
        }
        let status = act(p, c"OfxActionLoad", None, None, None);
        if !fine(status) {
            return Err(failed(format!("it could not be loaded (error {status})")));
        }
        self.loaded.borrow_mut().push(p);
        Ok(())
    }
}

impl Drop for Module {
    fn drop(&mut self) {
        // its instances are gone: the service lets go of them first
        for p in self.loaded.get_mut().drain(..) {
            act(p, c"OfxActionUnload", None, None, None);
        }
    }
}

/// An effect of a file, described and ready to make instances of.
pub struct Kind {
    plugin: &'static Plugin,
    pub name: String,
    /// What it said about itself in general, and for the context it is used in.
    pub about: Box<Effect>,
    pub described: Box<Effect>,
    context: &'static str,
    pub depth: (&'static str, usize),
}

/// Call the plug-in.
fn act(p: &Plugin, action: &CStr, on: Option<&Effect>, input: Option<&Props>, output: Option<&Props>) -> c_int {
    let set = |s: Option<&Props>| s.map_or(null_mut(), Props::handle);
    let Some(main) = p.main else { return FAILED };
    // SAFETY: the plug-in's entry point with an action it knows or refuses, and handles that live
    // through the call.
    unsafe { main(action.as_ptr(), on.map_or(null(), |e| from_ref(e).cast()), set(input), set(output)) }
}

/// An action that may be left to the host.
fn fine(status: c_int) -> bool {
    status == OK || status == REPLY_DEFAULT
}

fn refusal(e: &Effect, what: &str, status: c_int) -> Refusal {
    let said = lock(&e.said).clone();
    failed(if said.is_empty() { format!("{what} (error {status})") } else { format!("{what}: {said}") })
}

fn descriptor(bundle: &Path) -> Box<Effect> {
    let mut e = Box::new(Effect::default());
    e.props = Props::default()
        .with("OfxPropType", ["OfxTypeImageEffect"])
        .with("OfxPropLabel", [""])
        .with("OfxPropShortLabel", [""])
        .with("OfxPropLongLabel", [""])
        .with("OfxPropPluginDescription", [""])
        .with("OfxPropVersion", [0])
        .with("OfxPropVersionLabel", [""])
        .with::<&str, 0>("OfxImageEffectPropSupportedContexts", [])
        .with::<&str, 0>("OfxImageEffectPropSupportedPixelDepths", [])
        .with("OfxImageEffectPluginPropGrouping", [""])
        .with("OfxImageEffectPluginPropSingleInstance", [0])
        .with("OfxImageEffectPluginRenderThreadSafety", ["OfxImageEffectRenderInstanceSafe"])
        .with("OfxImageEffectPluginPropHostFrameThreading", [1])
        .with("OfxImageEffectPropSupportsMultiResolution", [1])
        .with("OfxImageEffectPropSupportsTiles", [1])
        .with("OfxImageEffectPropTemporalClipAccess", [0])
        .with("OfxImageEffectPluginPropFieldRenderTwiceAlways", [1])
        .with("OfxImageEffectPropMultipleClipDepths", [0])
        .with("OfxImageEffectPropSupportsMultipleClipPARs", [0])
        .with("OfxImageEffectPropClipPreferencesSlaveParam", [""])
        .with("OfxImageEffectPropOpenGLRenderSupported", ["false"])
        .with("OfxImageEffectPropCPURenderSupported", ["true"])
        .with("OfxImageEffectPluginPropOverlayInteractV1", [null_mut::<c_void>()])
        .with("OfxPluginPropFilePath", [bundle.to_string_lossy().as_ref()]);
    e
}

impl Kind {
    fn open(bundle: &Path, plugin: &'static Plugin, name: String) -> Result<Self, Refusal> {
        let about = descriptor(bundle);
        let status = act(plugin, c"OfxActionDescribe", Some(&about), None, None);
        if !fine(status) {
            return Err(refusal(&about, "it could not describe itself", status));
        }
        if about.props.text("OfxImageEffectPropCPURenderSupported") == "false" {
            return Err(Refusal::Unsupported("it only works on the graphics card, which is not offered to plug-ins yet".into()));
        }
        let depths = about.props.texts("OfxImageEffectPropSupportedPixelDepths");
        let depth = DEPTHS.into_iter().find(|d| depths.iter().any(|x| x == d.0));
        let depth = depth.ok_or_else(|| Refusal::Unsupported("it takes no kind of picture that this program has".into()))?;
        let contexts = about.props.texts("OfxImageEffectPropSupportedContexts");
        let context = [FILTER, GENERAL].into_iter().find(|c| contexts.iter().any(|x| x == c));
        let context = context.ok_or_else(|| Refusal::Unsupported("it is not a filter".into()))?;
        let mut described = descriptor(bundle);
        described.props = about.props.clone();
        let input = Props::default().with("OfxImageEffectPropContext", [context]);
        let status = act(plugin, c"OfxImageEffectActionDescribeInContext", Some(&described), Some(&input), None);
        if !fine(status) {
            return Err(refusal(&described, "it could not describe itself", status));
        }
        let kind = Self { plugin, name, about, described, context, depth };
        kind.check_clips()?;
        Ok(kind)
    }

    /// It can be used as a filter when the only picture it needs is the clip's.
    fn check_clips(&self) -> Result<(), Refusal> {
        let clips = lock(&self.described.clips);
        let source = clips.iter().find(|c| c.name == "Source").ok_or_else(|| Refusal::Unsupported("it is not a filter".into()))?;
        if clips.iter().any(|c| !matches!(c.name.as_str(), "Source" | "Output") && !c.props.flag("OfxImageClipPropOptional")) {
            return Err(Refusal::Unsupported("it needs a second picture".into()));
        }
        let takes = source.props.texts("OfxImageEffectPropSupportedComponents");
        if takes.is_empty() || takes.iter().any(|c| c == RGBA) {
            Ok(())
        } else {
            Err(Refusal::Unsupported("it does not take pictures with transparency".into()))
        }
    }

    pub fn version(&self) -> (u32, u32) {
        (self.plugin.major, self.plugin.minor)
    }
    pub fn temporal(&self) -> bool {
        self.about.props.flag("OfxImageEffectPropTemporalClipAccess")
    }

    pub fn instance(self: &Rc<Self>, about: Project) -> Result<Instance, Refusal> {
        let size = [about.width / about.scale, about.height / about.scale];
        let mut e = Box::<Effect>::default();
        e.props = self
            .described
            .props
            .clone()
            .with("OfxPropType", ["OfxTypeImageEffectInstance"])
            .with("OfxImageEffectPropContext", [self.context])
            .with("OfxPropInstanceData", [null_mut::<c_void>()])
            .with("OfxImageEffectPropPluginHandle", [from_ref::<Effect>(&self.described).cast_mut().cast::<c_void>()])
            .with("OfxImageEffectPropProjectSize", size)
            .with("OfxImageEffectPropProjectExtent", size)
            .with("OfxImageEffectPropProjectOffset", [0.0, 0.0])
            .with("OfxImageEffectPropPixelAspectRatio", [1.0])
            .with("OfxImageEffectInstancePropEffectDuration", [about.length])
            .with("OfxImageEffectInstancePropSequentialRender", [0])
            .with("OfxImageEffectPropFrameRate", [about.rate])
            .with("OfxPropIsInteractive", [0]);
        e.param_props = self.described.param_props.clone();
        *lock(&e.params) = lock(&self.described.params)
            .iter()
            .map(|p| {
                let props = p.props.clone().with("OfxPropType", ["OfxTypeParameterInstance"]);
                let track = Track { now: defaults(p), text: CString::new(p.props.text("OfxParamPropDefault")).unwrap_or_default(), ..Default::default() };
                Arc::new(Param { name: p.name.clone(), kind: p.kind.clone(), props, track: Mutex::new(track) })
            })
            .collect();
        for c in lock(&self.described.clips).iter() {
            let there = matches!(c.name.as_str(), "Source" | "Output");
            let props = c
                .props
                .clone()
                .with("OfxImageClipPropConnected", [i32::from(there)])
                .with("OfxImageEffectPropPixelDepth", [if there { self.depth.0 } else { "OfxBitDepthNone" }])
                .with("OfxImageClipPropUnmappedPixelDepth", [self.depth.0])
                .with("OfxImageEffectPropComponents", [if there { RGBA } else { "OfxImageComponentNone" }])
                .with("OfxImageClipPropUnmappedComponents", [RGBA])
                .with("OfxImageEffectPropPreMultiplication", ["OfxImageAlphaPremultiplied"])
                .with("OfxImagePropPixelAspectRatio", [1.0])
                .with("OfxImageEffectPropFrameRate", [about.rate])
                .with("OfxImageEffectPropFrameRange", [0.0, about.length])
                .with("OfxImageEffectPropUnmappedFrameRate", [about.rate])
                .with("OfxImageEffectPropUnmappedFrameRange", [0.0, about.length])
                .with("OfxImageClipPropFieldOrder", ["OfxFieldNone"])
                .with("OfxImageClipPropContinuousSamples", [0]);
            e.add_clip(&c.name, props);
        }
        *lock(&e.stage) = Stage {
            length: about.length,
            width: about.width as i32,
            height: about.height as i32,
            scale: about.scale,
            depth: self.depth.0,
            pixel: self.depth.1,
            ..Default::default()
        };
        let status = act(self.plugin, c"OfxActionCreateInstance", Some(&e), None, None);
        if !fine(status) {
            return Err(refusal(&e, "it did not start", status));
        }
        let i = Instance { kind: self.clone(), effect: e, about };
        i.settle_formats()?;
        Ok(i)
    }
}

/// The values a parameter starts with, as many as it has.
fn defaults(p: &Param) -> Vec<f64> {
    let n = match shape(&p.kind) {
        Shape::Ints(n) | Shape::Doubles(n) => n,
        _ => 0,
    };
    (0..n).map(|i| p.props.number("OfxParamPropDefault", i).unwrap_or(0.0)).collect()
}

/// The clip an instance works on: the working size in pixels, working pixels for each full-resolution
/// one, frames, and frames per second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Project {
    pub width: f64,
    pub height: f64,
    pub scale: f64,
    pub length: f64,
    pub rate: f64,
}

/// An effect on a clip.
pub struct Instance {
    /// Shared on one thread only: a plug-in's own code need not stand more.
    kind: Rc<Kind>,
    effect: Box<Effect>,
    pub about: Project,
}

/// What a plug-in needs for a picture.
#[derive(Clone, Debug, PartialEq)]
pub enum Need {
    /// It changes nothing at this time.
    Nothing,
    /// These frames of the clip, besides the one at the time itself.
    Frames(Vec<f64>),
}

/// The most frames of a clip a plug-in may ask for at once.
const MAX_FRAMES: usize = 32;

impl Instance {
    fn act(&self, action: &CStr, input: Option<&Props>, output: Option<&Props>) -> c_int {
        act(self.kind.plugin, action, Some(&self.effect), input, output)
    }

    /// Bytes of one picture.
    pub fn bytes(&self) -> Option<usize> {
        (self.about.width as usize).checked_mul(self.about.height as usize)?.checked_mul(self.kind.depth.1)
    }

    /// Hear what the plug-in wants its pictures to be made of; it has to do with what there is.
    fn settle_formats(&self) -> Result<(), Refusal> {
        let out = Props::default()
            .with("OfxImageEffectPropFrameRate", [self.about.rate])
            .with("OfxImageEffectPropPreMultiplication", ["OfxImageAlphaPremultiplied"])
            .with("OfxImageClipPropContinuousSamples", [0])
            .with("OfxImageClipPropFieldOrder", ["OfxFieldNone"])
            .with("OfxImageEffectFrameVarying", [0]);
        for c in lock(&self.effect.clips).iter() {
            out.set(&format!("OfxImageClipPropComponents_{}", c.name), [RGBA]);
            out.set(&format!("OfxImageClipPropDepth_{}", c.name), [self.kind.depth.0]);
            out.set(&format!("OfxImageClipPropPAR_{}", c.name), [1.0]);
        }
        let status = self.act(c"OfxImageEffectActionGetClipPreferences", None, Some(&out));
        if !fine(status) {
            return Err(refusal(&self.effect, "it does not say what pictures it needs", status));
        }
        if ["Source", "Output"].iter().any(|c| out.text(&format!("OfxImageClipPropComponents_{c}")) != RGBA) {
            return Err(Refusal::Unsupported("it does not take pictures with transparency".into()));
        }
        Ok(())
    }

    /// Give parameters their values. Names the plug-in does not have are left out.
    pub fn set(&self, values: Vec<(String, Track)>) {
        for (name, track) in values {
            if let Some(p) = self.effect.param(&name) {
                p.props.set("OfxParamPropIsAnimating", [i32::from(!track.keys.is_empty())]);
                *lock(&p.track) = track;
            }
        }
    }

    fn window(&self) -> [i32; 4] {
        [0, 0, self.about.width as i32, self.about.height as i32]
    }

    /// Ask which pictures are needed for the one at `time`.
    pub fn need(&self, time: f64) -> Result<Need, Refusal> {
        lock(&self.effect.stage).time = time;
        lock(&self.effect.said).clear();
        let (s, field) = (self.about.scale, "OfxFieldNone");
        let input = Props::default()
            .with("OfxPropTime", [time])
            .with("OfxImageEffectPropFieldToRender", [field])
            .with("OfxImageEffectPropRenderWindow", self.window())
            .with("OfxImageEffectPropRenderScale", [s, s]);
        let out = Props::default().with("OfxPropName", [""]).with("OfxPropTime", [time]);
        let status = self.act(c"OfxImageEffectActionIsIdentity", Some(&input), Some(&out));
        if status == OK && !out.text("OfxPropName").is_empty() {
            let at = out.number("OfxPropTime", 0).unwrap_or(time);
            if out.text("OfxPropName") == "Source" && (at - time).abs() < 1e-3 {
                return Ok(Need::Nothing);
            }
        } else if !fine(status) && status != OK {
            return Err(refusal(&self.effect, "it reported an error before rendering", status));
        }
        if !self.kind.temporal() {
            return Ok(Need::Frames(Vec::new()));
        }
        let out = Props::default().with("OfxImageClipPropFrameRange_Source", [time, time]);
        let status = self.act(c"OfxImageEffectActionGetFramesNeeded", Some(&Props::default().with("OfxPropTime", [time])), Some(&out));
        if !fine(status) {
            return Err(refusal(&self.effect, "it does not say which frames it needs", status));
        }
        let mut frames = Vec::new();
        for r in out.numbers("OfxImageClipPropFrameRange_Source").as_chunks::<2>().0 {
            let mut t = r[0];
            while t <= r[1] + 1e-6 && frames.len() < MAX_FRAMES {
                if (t - time).abs() > 1e-3 && !frames.iter().any(|f: &f64| (f - t).abs() < 1e-3) {
                    frames.push(t);
                }
                t += 1.0;
            }
        }
        Ok(Need::Frames(frames))
    }

    /// Make the picture at `time` from `source`, which has the frame at that time first.
    pub fn render(&self, time: f64, source: Vec<Picture>, output: Picture) -> Result<(), Refusal> {
        {
            let mut s = lock(&self.effect.stage);
            (s.time, s.source, s.output) = (time, source, Some(output));
        }
        let s = self.about.scale;
        let common = Props::default()
            .with("OfxImageEffectPropRenderScale", [s, s])
            .with("OfxImageEffectPropSequentialRenderStatus", [0])
            .with("OfxImageEffectPropInteractiveRenderStatus", [0])
            .with("OfxImageEffectPropRenderQualityDraft", [0])
            .with("OfxImageEffectPropOpenGLEnabled", [0])
            .with("OfxImageEffectPropOpenCLEnabled", [0])
            .with("OfxImageEffectPropCudaEnabled", [0])
            .with("OfxImageEffectPropMetalEnabled", [0])
            .with("OfxImageEffectPropOpenCLCommandQueue", [null_mut::<c_void>()])
            .with("OfxImageEffectPropCudaStream", [null_mut::<c_void>()])
            .with("OfxImageEffectPropMetalCommandQueue", [null_mut::<c_void>()]);
        let whole =
            common.clone().with("OfxImageEffectPropFrameRange", [time, time]).with("OfxImageEffectPropFrameStep", [1.0]).with("OfxPropIsInteractive", [0]);
        let one =
            common.with("OfxPropTime", [time]).with("OfxImageEffectPropFieldToRender", ["OfxFieldNone"]).with("OfxImageEffectPropRenderWindow", self.window());
        let begin = self.act(c"OfxImageEffectActionBeginSequenceRender", Some(&whole), None);
        let status = if fine(begin) { self.act(c"OfxImageEffectActionRender", Some(&one), None) } else { begin };
        self.act(c"OfxImageEffectActionEndSequenceRender", Some(&whole), None);
        {
            let mut s = lock(&self.effect.stage);
            (s.source, s.output) = (Vec::new(), None);
        }
        // a picture that was not made is not a picture: "leave it to the host" is no answer here
        if status == OK { Ok(()) } else { Err(refusal(&self.effect, "it reported an error while rendering", status)) }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.act(c"OfxActionDestroyInstance", None, None);
    }
}

/// So that handles made of addresses stay honest: nothing here may move behind a plug-in's back.
const _: fn(&Effect) -> Handle = Effect::handle;
