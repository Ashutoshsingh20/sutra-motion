//! Counted references to a plug-in's objects, and the objects a plug-in expects from its host.
//!
//! An object of ours is an [`Object`]: a table of functions, a count and its data. Plug-ins hold on
//! to them, pass them to their other half and call them from their own threads, so every kind keeps
//! its data under a lock and lives until the last reference is given up.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char};
use std::marker::PhantomData;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::abi::{self, FALSE, INVALID_ARGUMENT, Interface, NO_INTERFACE, NOT_IMPLEMENTED, OK, OUT_OF_MEMORY, Text, This, Tuid, Unknown};

/// The most a plug-in may write into its settings here. Projects keep less.
const MAX_STREAM: usize = 128 << 20;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A counted reference to an object with the function table `V`.
pub struct Ref<V> {
    raw: NonNull<*const V>,
    // plug-in objects stay on the thread that made them
    one_thread: PhantomData<*const ()>,
}

impl<V> Drop for Ref<V> {
    fn drop(&mut self) {
        // SAFETY: `raw` is an object we own one count of (from_owned), and every table starts with
        // the functions of `Unknown`.
        unsafe { ((*(*self.raw.as_ptr()).cast::<Unknown>()).release)(self.this()) };
    }
}

impl<V> Ref<V> {
    /// Take over one count of `raw`. `None` for null.
    ///
    /// # Safety
    /// `raw` is null or an object whose table is a `V`, with a count that is given to this value.
    pub unsafe fn from_owned(raw: This) -> Option<Self> {
        Some(Self { raw: NonNull::new(raw.cast())?, one_thread: PhantomData })
    }
    pub fn this(&self) -> This {
        self.raw.as_ptr().cast()
    }
    /// The function table.
    pub fn table(&self) -> &V {
        // SAFETY: an object with a count is alive, and its table with it (from_owned).
        unsafe { &**self.raw.as_ptr() }
    }
    /// Another interface of the same object.
    pub fn query<W: Interface>(&self) -> Option<Ref<W>> {
        let mut out: This = std::ptr::null_mut();
        // SAFETY: the object is alive; queryInterface reads 16 bytes and writes one pointer, which
        // has a count for us when it says OK. `W::IID` is the number of the table `W`.
        unsafe {
            let r = ((*(*self.raw.as_ptr()).cast::<Unknown>()).query_interface)(self.this(), &W::IID, &mut out);
            if r == OK { Ref::from_owned(out) } else { None }
        }
    }
}

/// An object of the host.
#[repr(C)]
struct Object<V: 'static, D> {
    table: &'static V,
    count: AtomicU32,
    data: D,
}

/// The data of an object of ours.
trait Data: Sized {
    type Table: 'static;
    const IID: Tuid;
    fn make(self, table: &'static Self::Table) -> Ref<Self::Table> {
        let raw = Box::into_raw(Box::new(Object { table, count: AtomicU32::new(1), data: self }));
        // SAFETY: a new object with a count of one; `Object` is `repr(C)` and starts with its table.
        // Box::into_raw is never null, so the reference is always there.
        unsafe { Ref::from_owned(raw.cast()).unwrap_unchecked() }
    }
}

/// The data of the object `this`.
///
/// # Safety
/// `this` is a live object made by `D::make`.
unsafe fn data<'a, D: Data>(this: This) -> &'a D {
    // SAFETY: the caller's promise; the tables below pair every function with its own `D`.
    unsafe { &(*this.cast::<Object<D::Table, D>>()).data }
}

unsafe extern "C" fn query<D: Data>(this: This, iid: *const Tuid, out: *mut This) -> i32 {
    if iid.is_null() || out.is_null() {
        return INVALID_ARGUMENT;
    }
    // SAFETY: both pointers were checked, and `this` is one of ours: only our tables hold this function.
    unsafe {
        if *iid == abi::UNKNOWN || *iid == D::IID {
            add_ref::<D>(this);
            *out = this;
            return OK;
        }
        *out = std::ptr::null_mut();
    }
    NO_INTERFACE
}
unsafe extern "C" fn add_ref<D: Data>(this: This) -> u32 {
    // SAFETY: see `query`.
    unsafe { (*this.cast::<Object<D::Table, D>>()).count.fetch_add(1, Ordering::Relaxed) + 1 }
}
unsafe extern "C" fn release<D: Data>(this: This) -> u32 {
    let object = this.cast::<Object<D::Table, D>>();
    // SAFETY: see `query`; the object is freed by whoever gives up the last count, and nobody else
    // may use it then.
    unsafe {
        let left = (*object).count.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            drop(Box::from_raw(object));
        }
        left
    }
}
const fn unknown<D: Data>() -> Unknown {
    Unknown { query_interface: query::<D>, add_ref: add_ref::<D>, release: release::<D> }
}

// ------------------------------------------------------------------------------------- the host

/// The object that says who we are and makes the messages the halves of a plug-in exchange.
struct Application;

impl Data for Application {
    type Table = abi::HostApplication;
    const IID: Tuid = abi::HOST_APPLICATION;
}

pub fn application() -> Ref<abi::HostApplication> {
    static TABLE: abi::HostApplication = abi::HostApplication { unknown: unknown::<Application>(), get_name, create_instance };
    unsafe extern "C" fn get_name(_: This, name: *mut Text) -> i32 {
        if name.is_null() {
            return INVALID_ARGUMENT;
        }
        // SAFETY: not null, and the interface promises a String128.
        unsafe { *name = text("Sutra Motion") };
        OK
    }
    unsafe extern "C" fn create_instance(_: This, class: *const Tuid, iid: *const Tuid, out: *mut This) -> i32 {
        if class.is_null() || iid.is_null() || out.is_null() {
            return INVALID_ARGUMENT;
        }
        // SAFETY: all three were checked.
        unsafe {
            *out = std::ptr::null_mut();
            let made = match *class {
                abi::MESSAGE if *iid == abi::MESSAGE => message().this_owned(),
                abi::ATTRIBUTE_LIST if *iid == abi::ATTRIBUTE_LIST => attributes().this_owned(),
                _ => return FALSE,
            };
            *out = made;
        }
        OK
    }
    Application.make(&TABLE)
}

impl<V> Ref<V> {
    /// Give the count this reference holds to somebody else.
    fn this_owned(self) -> This {
        std::mem::ManuallyDrop::new(self).this()
    }
}

/// UTF-16 with a zero at the end, cut to 127 units.
pub fn text(s: &str) -> Text {
    let mut t = [0; 128];
    t.iter_mut().take(127).zip(s.encode_utf16()).for_each(|(a, b)| *a = b);
    t
}

/// The reverse of [`text`].
pub fn string(t: &[u16]) -> String {
    let end = t.iter().position(|c| *c == 0).unwrap_or(t.len());
    String::from_utf16_lossy(&t[..end]).trim().to_owned()
}

// ------------------------------------------------------------------------------------- messages

struct MessageData {
    id: Mutex<Option<CString>>,
    attributes: Ref<abi::AttributeList>,
}

impl Data for MessageData {
    type Table = abi::Message;
    const IID: Tuid = abi::MESSAGE;
}

fn message() -> Ref<abi::Message> {
    static TABLE: abi::Message = abi::Message { unknown: unknown::<MessageData>(), get_message_id, set_message_id, get_attributes };
    unsafe extern "C" fn get_message_id(this: This) -> *const c_char {
        // SAFETY: only our table holds this function. The text lives until the next set_message_id.
        lock(unsafe { &data::<MessageData>(this).id }).as_ref().map_or(std::ptr::null(), |s| s.as_ptr())
    }
    unsafe extern "C" fn set_message_id(this: This, id: *const c_char) {
        // SAFETY: as above, and the interface promises a C string or null.
        unsafe { *lock(&data::<MessageData>(this).id) = (!id.is_null()).then(|| CStr::from_ptr(id).to_owned()) };
    }
    unsafe extern "C" fn get_attributes(this: This) -> This {
        // SAFETY: as above; the list belongs to the message and is lent, as the interface says.
        unsafe { data::<MessageData>(this).attributes.this() }
    }
    MessageData { id: Mutex::new(None), attributes: attributes() }.make(&TABLE)
}

enum Attribute {
    Int(i64),
    Float(f64),
    Text(Vec<u16>),
    Bytes(Vec<u8>),
}

#[derive(Default)]
struct Attributes(Mutex<HashMap<CString, Attribute>>);

impl Data for Attributes {
    type Table = abi::AttributeList;
    const IID: Tuid = abi::ATTRIBUTE_LIST;
}

impl Attributes {
    /// # Safety
    /// `this` is one of our attribute lists and `id` null or a C string.
    unsafe fn put(this: This, id: *const c_char, value: Attribute) -> i32 {
        if id.is_null() {
            return INVALID_ARGUMENT;
        }
        // SAFETY: the caller's promise.
        unsafe { lock(&data::<Attributes>(this).0).insert(CStr::from_ptr(id).to_owned(), value) };
        OK
    }
    /// # Safety
    /// As for `put`.
    unsafe fn get(this: This, id: *const c_char, f: impl FnOnce(&Attribute) -> i32) -> i32 {
        if id.is_null() {
            return INVALID_ARGUMENT;
        }
        // SAFETY: the caller's promise.
        unsafe { lock(&data::<Attributes>(this).0).get(CStr::from_ptr(id)).map_or(FALSE, f) }
    }
}

fn attributes() -> Ref<abi::AttributeList> {
    static TABLE: abi::AttributeList =
        abi::AttributeList { unknown: unknown::<Attributes>(), set_int, get_int, set_float, get_float, set_string, get_string, set_binary, get_binary };
    // SAFETY (all of these): only our table holds these functions, so `this` is an attribute list;
    // the interface promises C strings and pointers to the sizes it names, and null is refused.
    unsafe extern "C" fn set_int(this: This, id: *const c_char, v: i64) -> i32 {
        // SAFETY: see above.
        unsafe { Attributes::put(this, id, Attribute::Int(v)) }
    }
    unsafe extern "C" fn set_float(this: This, id: *const c_char, v: f64) -> i32 {
        // SAFETY: see above.
        unsafe { Attributes::put(this, id, Attribute::Float(v)) }
    }
    unsafe extern "C" fn get_int(this: This, id: *const c_char, out: *mut i64) -> i32 {
        // SAFETY: see above.
        unsafe {
            Attributes::get(this, id, |a| match a {
                Attribute::Int(v) if !out.is_null() => {
                    *out = *v;
                    OK
                }
                _ => FALSE,
            })
        }
    }
    unsafe extern "C" fn get_float(this: This, id: *const c_char, out: *mut f64) -> i32 {
        // SAFETY: see above.
        unsafe {
            Attributes::get(this, id, |a| match a {
                Attribute::Float(v) if !out.is_null() => {
                    *out = *v;
                    OK
                }
                _ => FALSE,
            })
        }
    }
    unsafe extern "C" fn set_string(this: This, id: *const c_char, s: *const u16) -> i32 {
        if s.is_null() {
            return INVALID_ARGUMENT;
        }
        // SAFETY: see above; the string ends with a zero.
        unsafe {
            let n = (0..).take_while(|i| *s.add(*i) != 0).count();
            Attributes::put(this, id, Attribute::Text(std::slice::from_raw_parts(s, n).to_vec()))
        }
    }
    unsafe extern "C" fn get_string(this: This, id: *const c_char, out: *mut u16, bytes: u32) -> i32 {
        let room = bytes as usize / 2;
        if out.is_null() || room == 0 {
            return INVALID_ARGUMENT;
        }
        // SAFETY: see above; `out` has room for `bytes`.
        unsafe {
            Attributes::get(this, id, |a| match a {
                Attribute::Text(t) => {
                    let n = t.len().min(room - 1);
                    std::ptr::copy_nonoverlapping(t.as_ptr(), out, n);
                    *out.add(n) = 0;
                    OK
                }
                _ => FALSE,
            })
        }
    }
    unsafe extern "C" fn set_binary(this: This, id: *const c_char, bytes: *const u8, size: u32) -> i32 {
        if bytes.is_null() && size > 0 {
            return INVALID_ARGUMENT;
        }
        // SAFETY: see above; `bytes` has `size` bytes.
        unsafe {
            let v = if size == 0 { Vec::new() } else { std::slice::from_raw_parts(bytes, size as usize).to_vec() };
            Attributes::put(this, id, Attribute::Bytes(v))
        }
    }
    unsafe extern "C" fn get_binary(this: This, id: *const c_char, out: *mut *const u8, size: *mut u32) -> i32 {
        // SAFETY: see above; the bytes stay where they are until the attribute is set again.
        unsafe {
            Attributes::get(this, id, |a| match a {
                Attribute::Bytes(v) if !out.is_null() && !size.is_null() => {
                    *out = v.as_ptr();
                    *size = v.len() as u32;
                    OK
                }
                _ => FALSE,
            })
        }
    }
    Attributes::default().make(&TABLE)
}

// ------------------------------------------------------------------------------------- the handler

/// What a controller tells its host. Only that something about the plug-in changed matters here:
/// no window of a plug-in is open whose edits would have to be recorded.
#[derive(Default)]
struct Handler {
    changed: AtomicI32,
}

impl Data for Handler {
    type Table = abi::ComponentHandler;
    const IID: Tuid = abi::COMPONENT_HANDLER;
}

pub fn handler() -> Ref<abi::ComponentHandler> {
    static TABLE: abi::ComponentHandler =
        abi::ComponentHandler { unknown: unknown::<Handler>(), begin_edit, perform_edit, end_edit: begin_edit, restart_component };
    unsafe extern "C" fn begin_edit(_: This, _: u32) -> i32 {
        OK
    }
    unsafe extern "C" fn perform_edit(_: This, _: u32, _: f64) -> i32 {
        OK
    }
    unsafe extern "C" fn restart_component(this: This, flags: i32) -> i32 {
        // SAFETY: only our table holds this function.
        unsafe { data::<Handler>(this) }.changed.fetch_or(flags, Ordering::AcqRel);
        OK
    }
    Handler::default().make(&TABLE)
}

/// The changes `handler` was told since the last call.
pub fn take_changes(handler: &Ref<abi::ComponentHandler>) -> i32 {
    // SAFETY: `handler()` is the only source of references with this table.
    unsafe { data::<Handler>(handler.this()) }.changed.swap(0, Ordering::AcqRel)
}

// ------------------------------------------------------------------------------------- streams

/// Bytes in memory a plug-in reads its settings from or writes them to.
#[derive(Default)]
struct Memory(Mutex<(Vec<u8>, usize)>);

impl Data for Memory {
    type Table = abi::Stream;
    const IID: Tuid = abi::STREAM;
}

pub fn stream(bytes: Vec<u8>) -> Ref<abi::Stream> {
    static TABLE: abi::Stream = abi::Stream { unknown: unknown::<Memory>(), read, write, seek, tell };
    unsafe extern "C" fn read(this: This, to: *mut u8, n: i32, done: *mut i32) -> i32 {
        // SAFETY: only our table holds this function; the interface promises room for `n` bytes at
        // `to`, and `done` is null or a number.
        unsafe {
            let mut g = lock(&data::<Memory>(this).0);
            let (bytes, at) = &mut *g;
            let k = usize::try_from(n).unwrap_or(0).min(bytes.len().saturating_sub(*at));
            if k > 0 {
                if to.is_null() {
                    return INVALID_ARGUMENT;
                }
                std::ptr::copy_nonoverlapping(bytes.as_ptr().add(*at), to, k);
                *at += k;
            }
            if !done.is_null() {
                *done = k as i32;
            }
        }
        OK
    }
    unsafe extern "C" fn write(this: This, from: *const u8, n: i32, done: *mut i32) -> i32 {
        let n = usize::try_from(n).unwrap_or(0);
        if from.is_null() && n > 0 {
            return INVALID_ARGUMENT;
        }
        // SAFETY: as for `read`, with `n` bytes at `from`.
        unsafe {
            let mut g = lock(&data::<Memory>(this).0);
            let (bytes, at) = &mut *g;
            let end = at.saturating_add(n);
            if end > MAX_STREAM {
                return OUT_OF_MEMORY;
            }
            if bytes.len() < end {
                bytes.resize(end, 0);
            }
            if n > 0 {
                std::ptr::copy_nonoverlapping(from, bytes.as_mut_ptr().add(*at), n);
            }
            *at = end;
            if !done.is_null() {
                *done = n as i32;
            }
        }
        OK
    }
    unsafe extern "C" fn seek(this: This, by: i64, from: i32, out: *mut i64) -> i32 {
        // SAFETY: only our table holds this function, and `out` is null or a number.
        unsafe {
            let mut g = lock(&data::<Memory>(this).0);
            let (bytes, at) = &mut *g;
            let start = match from {
                0 => 0,
                1 => *at as i64,
                2 => bytes.len() as i64,
                _ => return INVALID_ARGUMENT,
            };
            *at = start.saturating_add(by).clamp(0, MAX_STREAM as i64) as usize;
            if !out.is_null() {
                *out = *at as i64;
            }
        }
        OK
    }
    unsafe extern "C" fn tell(this: This, out: *mut i64) -> i32 {
        if out.is_null() {
            return INVALID_ARGUMENT;
        }
        // SAFETY: only our table holds this function, and `out` is not null.
        unsafe { *out = lock(&data::<Memory>(this).0).1 as i64 };
        OK
    }
    Memory(Mutex::new((bytes, 0))).make(&TABLE)
}

/// What was written to `stream`.
pub fn written(stream: &Ref<abi::Stream>) -> Vec<u8> {
    // SAFETY: `stream()` is the only source of references with this table.
    std::mem::take(&mut lock(unsafe { &data::<Memory>(stream.this()).0 }).0)
}

// ------------------------------------------------------------------------------------- parameters

/// One parameter's new value at the first sample of a block.
struct Queue {
    id: u32,
    value: f64,
    /// Takes what a plug-in says about its own changes and forgets it.
    sink: bool,
}

impl Data for Queue {
    type Table = abi::ParamValueQueue;
    const IID: Tuid = abi::PARAM_VALUE_QUEUE;
}

fn queue(q: Queue) -> Ref<abi::ParamValueQueue> {
    static TABLE: abi::ParamValueQueue = abi::ParamValueQueue { unknown: unknown::<Queue>(), get_parameter_id, get_point_count, get_point, add_point };
    unsafe extern "C" fn get_parameter_id(this: This) -> u32 {
        // SAFETY: only our table holds this function.
        unsafe { data::<Queue>(this).id }
    }
    unsafe extern "C" fn get_point_count(this: This) -> i32 {
        // SAFETY: as above.
        unsafe { i32::from(!data::<Queue>(this).sink) }
    }
    unsafe extern "C" fn get_point(this: This, index: i32, offset: *mut i32, value: *mut f64) -> i32 {
        // SAFETY: as above, and the pointers are checked.
        unsafe {
            let q = data::<Queue>(this);
            if q.sink || index != 0 || offset.is_null() || value.is_null() {
                return INVALID_ARGUMENT;
            }
            (*offset, *value) = (0, q.value);
        }
        OK
    }
    unsafe extern "C" fn add_point(this: This, _: i32, _: f64, index: *mut i32) -> i32 {
        // SAFETY: as above.
        unsafe {
            if !data::<Queue>(this).sink {
                return NOT_IMPLEMENTED;
            }
            if !index.is_null() {
                *index = 0;
            }
        }
        OK
    }
    q.make(&TABLE)
}

struct Changes {
    queues: Vec<Ref<abi::ParamValueQueue>>,
    sink: Option<Ref<abi::ParamValueQueue>>,
}

impl Data for Changes {
    type Table = abi::ParameterChanges;
    const IID: Tuid = abi::PARAMETER_CHANGES;
}

fn change_list(c: Changes) -> Ref<abi::ParameterChanges> {
    static TABLE: abi::ParameterChanges = abi::ParameterChanges { unknown: unknown::<Changes>(), get_parameter_count, get_parameter_data, add_parameter_data };
    unsafe extern "C" fn get_parameter_count(this: This) -> i32 {
        // SAFETY: only our table holds this function.
        unsafe { data::<Changes>(this).queues.len() as i32 }
    }
    unsafe extern "C" fn get_parameter_data(this: This, index: i32) -> This {
        // SAFETY: as above; the queue is lent for as long as the list lives, as the interface says.
        let queues = unsafe { &data::<Changes>(this).queues };
        usize::try_from(index).ok().and_then(|i| queues.get(i)).map_or(std::ptr::null_mut(), Ref::this)
    }
    unsafe extern "C" fn add_parameter_data(this: This, _: *const u32, index: *mut i32) -> This {
        // SAFETY: as above, and `index` is checked.
        unsafe {
            if !index.is_null() {
                *index = 0;
            }
            data::<Changes>(this).sink.as_ref().map_or(std::ptr::null_mut(), Ref::this)
        }
    }
    c.make(&TABLE)
}

/// The changes a block starts with: parameter numbers and values from 0 to 1.
pub fn changes(values: &[(u32, f64)]) -> Ref<abi::ParameterChanges> {
    change_list(Changes { queues: values.iter().map(|(id, value)| queue(Queue { id: *id, value: *value, sink: false })).collect(), sink: None })
}

/// A list that takes the changes a plug-in reports (meters, mostly) and forgets them.
pub fn change_sink() -> Ref<abi::ParameterChanges> {
    change_list(Changes { queues: Vec::new(), sink: Some(queue(Queue { id: 0, value: 0.0, sink: true })) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_reads_back_what_was_written_and_counts_its_references() {
        let s = stream(Vec::new());
        let t = s.table();
        let (mut n, mut at) = (0, 0);
        // SAFETY: the stream is alive and every pointer is to a local of the size that is named.
        unsafe {
            assert_eq!((t.write)(s.this(), b"abcdef".as_ptr(), 6, &mut n), OK);
            assert_eq!((n, (t.seek)(s.this(), -4, 2, &mut at), at), (6, OK, 2));
            let mut out = [0u8; 10];
            assert_eq!((t.read)(s.this(), out.as_mut_ptr(), 10, &mut n), OK);
            assert_eq!((n, &out[..5]), (4, &b"cdef\0"[..]));
            assert_eq!((t.unknown.add_ref)(s.this()), 2);
            assert_eq!((t.unknown.release)(s.this()), 1);
        }
        assert_eq!(written(&s), b"abcdef");
    }

    #[test]
    fn a_message_keeps_every_kind_of_attribute() {
        let host = application();
        let mut raw = std::ptr::null_mut();
        // SAFETY: as above; the message comes with a count, which the reference takes over.
        unsafe {
            assert_eq!((host.table().create_instance)(host.this(), &abi::MESSAGE, &abi::MESSAGE, &mut raw), OK);
            let m = Ref::<abi::Message>::from_owned(raw).unwrap();
            (m.table().set_message_id)(m.this(), c"hello".as_ptr());
            assert_eq!(CStr::from_ptr((m.table().get_message_id)(m.this())), c"hello");
            let list = (m.table().get_attributes)(m.this());
            let t = &**list.cast::<*const abi::AttributeList>();
            assert_eq!((t.set_int)(list, c"n".as_ptr(), -7), OK);
            assert_eq!((t.set_string)(list, c"s".as_ptr(), text("naïve").as_ptr()), OK);
            assert_eq!((t.set_binary)(list, c"b".as_ptr(), [1u8, 2, 3].as_ptr(), 3), OK);
            let (mut n, mut s, mut b, mut size) = (0, [9u16; 4], std::ptr::null(), 0);
            assert_eq!(((t.get_int)(list, c"n".as_ptr(), &mut n), n), (OK, -7));
            assert_eq!((t.get_string)(list, c"s".as_ptr(), s.as_mut_ptr(), 8), OK);
            assert_eq!(string(&s), "naï", "cut to the room there is, with its end");
            assert_eq!((t.get_binary)(list, c"b".as_ptr(), &mut b, &mut size), OK);
            assert_eq!(std::slice::from_raw_parts(b, size as usize), [1, 2, 3]);
            assert_eq!((t.get_int)(list, c"s".as_ptr(), &mut n), FALSE, "another kind is not converted");
        }
    }
}
