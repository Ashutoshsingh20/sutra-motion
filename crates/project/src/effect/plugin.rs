//! Plug-ins as effects: ids, the settings a project keeps, and the definitions of the
//! plug-ins on this computer.
//!
//! Every other effect is an entry of the static table in [`super::effect_defs`]. Which plug-ins
//! exist and what parameters they have is only known while the program runs, so their definitions
//! are made the first time one is asked for ([`set_resolver`]) and kept until the program ends.
//! They are ordinary [`EffectDef`]s: panels, keyframes and commands treat a plug-in like a
//! built-in effect. `effect_defs()` never lists them.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{EffectDef, EffectKind};

/// Folder of the Effects panel that lists Audio Units.
pub const AUDIO_UNITS: &[&str] = &["Audio Effects", "Audio Units"];
/// Folder of the Effects panel that lists VST3 plug-ins.
pub const VST3: &[&str] = &["Audio Effects", "VST3"];
/// Folder of a video plug-in that names none, or that is not installed.
pub const OPEN_FX: &[&str] = &["Video Effects", "OpenFX"];
/// The folders of audio plug-ins, in the order they are listed.
pub const AUDIO_FOLDERS: &[&[&str]] = &[AUDIO_UNITS, VST3];

/// The most bytes of plug-in settings one effect may keep in the project. Settings are normally a
/// few kilobytes; a plug-in that stores whole recordings in them would make every save slow.
pub const MAX_STATE_BYTES: usize = 8 << 20;

const PREFIX: &str = "au:";
/// The effect id of a VST3 plug-in is this and the 32 capital hexadecimal digits of its class.
/// Projects store it, so it must never change.
pub const VST3_PREFIX: &str = "vst3:";
const VIDEO_PREFIX: &str = "ofx:";

/// The three four-character codes that name an Audio Unit on every Mac.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AudioUnitId {
    pub kind: u32,
    pub subtype: u32,
    pub maker: u32,
}

impl AudioUnitId {
    /// The effect id, `au:aufx:lpas:appl`. Projects store it, so it must never change. Characters
    /// other than ASCII letters and digits are written as `%XX`.
    pub fn effect_id(self) -> String {
        let mut s = String::from("au");
        for code in [self.kind, self.subtype, self.maker] {
            s.push(':');
            for b in code.to_be_bytes() {
                if b.is_ascii_alphanumeric() {
                    s.push(b as char);
                } else {
                    s.push_str(&format!("%{b:02X}"));
                }
            }
        }
        s
    }

    pub fn parse(id: &str) -> Option<Self> {
        fn code(s: &str) -> Option<u32> {
            let (mut out, mut n, mut b) = (0u32, 0, s.bytes());
            while let Some(c) = b.next() {
                let v = if c == b'%' {
                    let hex = [b.next()?, b.next()?];
                    u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?
                } else {
                    c
                };
                out = out << 8 | u32::from(v);
                n += 1;
            }
            (n == 4).then_some(out)
        }
        let mut parts = id.strip_prefix(PREFIX)?.split(':');
        let (kind, subtype, maker) = (code(parts.next()?)?, code(parts.next()?)?, code(parts.next()?)?);
        parts.next().is_none().then_some(Self { kind, subtype, maker })
    }
}

/// Whether an effect id names an audio plug-in, installed or not.
pub fn is_plugin(effect: &str) -> bool {
    effect.starts_with(PREFIX) || effect.starts_with(VST3_PREFIX)
}

/// Whether an effect id names a video plug-in, installed or not.
pub fn is_video(effect: &str) -> bool {
    effect.starts_with(VIDEO_PREFIX)
}

/// The effect id of an OpenFX plug-in, `ofx:net%2Eexample%2Eglow:2`: its own name and main version.
/// Projects store it, so it must never change. Characters other than ASCII letters, digits, `-` and
/// `_` are written as `%XX`.
pub fn video_effect_id(name: &str, major: u32) -> String {
    let mut s = String::from(VIDEO_PREFIX);
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_') {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s.push_str(&format!(":{major}"));
    s
}

/// The folder of the Effects panel for the audio plug-in `effect`.
pub fn folder(effect: &str) -> &'static [&'static str] {
    if effect.starts_with(VST3_PREFIX) { VST3 } else { AUDIO_UNITS }
}

/// The complete settings of a plug-in as it saved them. Only the plug-in can read them. Cheap to
/// clone, and written to the project as base64.
#[derive(Clone, Default)]
pub struct PluginState {
    bytes: Arc<[u8]>,
    identity: u64,
}

impl PluginState {
    /// `None` when `bytes` is larger than [`MAX_STATE_BYTES`].
    pub fn new(bytes: &[u8]) -> Option<Self> {
        (bytes.len() <= MAX_STATE_BYTES).then(|| {
            let identity = bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3));
            Self { bytes: bytes.into(), identity }
        })
    }
    pub fn from_base64(text: &str) -> Option<Self> {
        // four characters hold three bytes: refuse before decoding what is too large anyway
        (text.len() / 4 * 3 <= MAX_STATE_BYTES + 3).then(|| crate::gtemplate::base64_decode(text)).flatten().and_then(|b| Self::new(&b))
    }
    pub fn to_base64(&self) -> String {
        crate::gtemplate::base64_encode(&self.bytes)
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
    /// A number that differs between different settings (what sound caches compare).
    pub fn identity(&self) -> u64 {
        self.identity
    }
}

impl PartialEq for PluginState {
    fn eq(&self, other: &Self) -> bool {
        self.identity == other.identity && self.bytes == other.bytes
    }
}

impl std::fmt::Debug for PluginState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PluginState({} bytes, {:016x})", self.bytes.len(), self.identity)
    }
}

impl Serialize for PluginState {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_base64())
    }
}

impl<'de> Deserialize<'de> for PluginState {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        // a damaged entry must not keep the project from opening: the plug-in then starts from its
        // own settings, and the parameters the project lists are applied on top
        Ok(Self::from_base64(&text).unwrap_or_default())
    }
}

/// What a project keeps about a plug-in besides its parameters, so it can be named and restored,
/// also on a computer that does not have it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginRecord {
    pub name: String,
    pub maker: String,
    /// The version that was used, e.g. `1.6.0`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(default, skip_serializing_if = "PluginState::is_empty")]
    pub state: PluginState,
}

/// Opens a plug-in to learn its parameters: its definition and the record a new instance starts with.
pub type Resolver = Arc<dyn Fn(&str) -> Option<(EffectDef, PluginRecord)> + Send + Sync>;

#[derive(Clone)]
struct Entry {
    /// `None`: asked for and not available.
    def: Option<&'static EffectDef>,
    record: PluginRecord,
}

#[derive(Default)]
struct Registry {
    entries: HashMap<String, Entry>,
    /// Stand-in definitions of plug-ins that are not available, by id and name.
    stand_ins: HashMap<(String, String), &'static EffectDef>,
}

static REGISTRY: RwLock<Option<Registry>> = RwLock::new(None);
static RESOLVER: RwLock<Option<Resolver>> = RwLock::new(None);
static VIDEO_RESOLVER: RwLock<Option<Resolver>> = RwLock::new(None);
/// Held while a plug-in is opened, so two threads that need the same one open it once.
static RESOLVING: Mutex<()> = Mutex::new(());

/// A copy of `s` that lives as long as the program. Equal strings share one copy, so describing a
/// plug-in again costs nothing.
pub fn intern(s: &str) -> &'static str {
    static STRINGS: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut g = STRINGS.lock().unwrap_or_else(PoisonError::into_inner);
    let set = g.get_or_insert_default();
    if let Some(have) = set.get(s) {
        return have;
    }
    let new: &'static str = Box::leak(s.to_owned().into_boxed_str());
    set.insert(new);
    new
}

/// [`intern`] for the names of a choice.
pub fn intern_list(names: &[String]) -> &'static [&'static str] {
    static LISTS: Mutex<Vec<&'static [&'static str]>> = Mutex::new(Vec::new());
    let mut g = LISTS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(have) = g.iter().find(|l| l.len() == names.len() && l.iter().zip(names).all(|(a, b)| a == b)) {
        return have;
    }
    let new: &'static [&'static str] = Box::leak(names.iter().map(|n| intern(n)).collect());
    g.push(new);
    new
}

/// Set how audio plug-ins are opened. Everything learned with an earlier resolver is forgotten.
pub fn set_resolver(r: Option<Resolver>) {
    *RESOLVER.write().unwrap_or_else(PoisonError::into_inner) = r;
    forget(is_plugin);
}

/// The same for video plug-ins.
pub fn set_video_resolver(r: Option<Resolver>) {
    *VIDEO_RESOLVER.write().unwrap_or_else(PoisonError::into_inner) = r;
    forget(is_video);
}

/// Forget the definitions of the plug-ins `which` picks: they are opened again when next used.
pub fn forget(which: impl Fn(&str) -> bool) {
    if let Some(r) = REGISTRY.write().unwrap_or_else(PoisonError::into_inner).as_mut() {
        r.entries.retain(|id, _| !which(id));
    }
}

fn known(id: &str) -> Option<Entry> {
    REGISTRY.read().unwrap_or_else(PoisonError::into_inner).as_ref()?.entries.get(id).cloned()
}

/// Whether the plug-in was already opened (or found missing), so asking for it does not wait.
pub fn is_known(id: &str) -> bool {
    known(id).is_some()
}

fn resolve(id: &str) -> Option<Entry> {
    let resolver = match id {
        _ if is_plugin(id) => &RESOLVER,
        _ if is_video(id) => &VIDEO_RESOLVER,
        _ => return None,
    };
    if let Some(e) = known(id) {
        return Some(e);
    }
    let resolver = resolver.read().unwrap_or_else(PoisonError::into_inner).clone()?;
    let _one = RESOLVING.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(e) = known(id) {
        return Some(e);
    }
    let entry = match resolver(id) {
        Some((def, record)) => Entry { def: Some(&*Box::leak(Box::new(def))), record },
        None => Entry { def: None, record: PluginRecord::default() },
    };
    REGISTRY.write().unwrap_or_else(PoisonError::into_inner).get_or_insert_default().entries.insert(id.to_owned(), entry.clone());
    Some(entry)
}

/// The definition of an installed plug-in. Opens it the first time, which can take a moment.
pub(super) fn find(id: &str) -> Option<&'static EffectDef> {
    resolve(id)?.def
}

/// What a new instance of plug-in `id` keeps in the project.
pub(super) fn new_record(id: &str) -> Option<Box<PluginRecord>> {
    let e = resolve(id)?;
    e.def.is_some().then(|| Box::new(e.record))
}

/// A definition without parameters for a plug-in the project uses and this computer cannot open,
/// so it is still named wherever effects are listed.
pub(super) fn stand_in(id: &str, record: &PluginRecord) -> Option<&'static EffectDef> {
    let video = is_video(id);
    if !video && !is_plugin(id) {
        return None;
    }
    let key = (id.to_owned(), record.name.clone());
    if let Some(d) = REGISTRY.read().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(|r| r.stand_ins.get(&key)) {
        return Some(d);
    }
    let name = if record.name.trim().is_empty() { id } else { record.name.trim() };
    let mut g = REGISTRY.write().unwrap_or_else(PoisonError::into_inner);
    let def = *g.get_or_insert_default().stand_ins.entry(key).or_insert_with(|| {
        Box::leak(Box::new(EffectDef {
            id: intern(id),
            name: intern(&format!("{name} (not available)")),
            kind: if video { EffectKind::Video } else { EffectKind::Audio },
            category: if video { OPEN_FX } else { folder(id) },
            params: Vec::new(),
            intrinsic: false,
            accelerated: false,
            float32: false,
            yuv: false,
        }))
    });
    Some(def)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effect::{EffectInstance, find_effect};
    use crate::keyframe::{Param, ParamValue};

    #[test]
    fn ids_name_the_component_and_survive_any_code() {
        let code = |s: &[u8; 4]| u32::from_be_bytes(*s);
        let id = AudioUnitId { kind: code(b"aufx"), subtype: code(b"lpas"), maker: code(b"appl") };
        assert_eq!(id.effect_id(), "au:aufx:lpas:appl");
        for sub in [*b"a b!", *b"%:.\0", [0xff, 0x80, b'/', b'%']] {
            let id = AudioUnitId { kind: code(b"aumf"), subtype: u32::from_be_bytes(sub), maker: code(b"NoV!") };
            let text = id.effect_id();
            assert_eq!(AudioUnitId::parse(&text), Some(id), "{text}");
            assert!(!text.contains('.') && !text.contains(' ') && text.is_ascii(), "{text}");
        }
        for bad in ["", "au:", "au:aufx:lpas", "au:aufx:lpas:appl:x", "au:aufx:lpa:appl", "au:aufx:lp%4:appl", "au:aufx:lp%zz:appl", "lowpass"] {
            assert_eq!(AudioUnitId::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn settings_round_trip_and_are_limited_in_size() {
        let state = PluginState::new(&[0, 1, 2, 250, 255]).unwrap();
        let text = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<PluginState>(&text).unwrap(), state);
        assert_ne!(PluginState::new(&[1]).unwrap().identity(), state.identity());
        assert!(PluginState::new(&vec![0; MAX_STATE_BYTES + 1]).is_none());
        assert!(PluginState::from_base64(&"A".repeat((MAX_STATE_BYTES + 64) / 3 * 4)).is_none());
        // damaged text does not stop a project from opening
        assert!(serde_json::from_str::<PluginState>("\"*not base64*\"").unwrap().is_empty());
    }

    #[test]
    fn a_missing_plug_in_keeps_everything_and_is_named() {
        let id = "au:aufx:gone:none";
        let mut e = EffectInstance::bare(id);
        e.params.insert("p3".into(), Param::new(ParamValue::Float(0.25)));
        e.plugin = Some(Box::new(PluginRecord {
            name: "Vanished Echo".into(),
            maker: "Nobody".into(),
            version: "2.1.0".into(),
            state: PluginState::new(b"opaque").unwrap(),
        }));
        assert!(find_effect(id).is_none());
        assert!(e.def().unwrap().name.contains("Vanished Echo"));
        let back: EffectInstance = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        assert_eq!(back, e);
        // the same words for the same plug-in, without a new definition each time
        assert!(std::ptr::eq(e.def().unwrap(), back.def().unwrap()));
    }
}
