//! Property sets: named lists of values, which is how OpenFX plug-ins and hosts tell each other
//! nearly everything.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::abi::{BAD_HANDLE, BAD_INDEX, BAD_VALUE, OK, PropertySuite, UNKNOWN};

#[derive(Clone, Debug)]
pub enum Value {
    Int(c_int),
    Double(f64),
    Text(CString),
    Pointer(usize),
}

impl From<i32> for Value {
    fn from(v: i32) -> Self {
        Self::Int(v)
    }
}
impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Self::Double(v)
    }
}
impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Self::Text(CString::new(v.replace('\0', "")).unwrap_or_default())
    }
}
impl From<*mut c_void> for Value {
    fn from(v: *mut c_void) -> Self {
        Self::Pointer(v as usize)
    }
}

/// A property set. Plug-ins hold its address and may ask from several threads.
#[derive(Default)]
pub struct Props(Mutex<HashMap<String, Vec<Value>>>);

impl Clone for Props {
    fn clone(&self) -> Self {
        Self(Mutex::new(self.all().clone()))
    }
}

impl Props {
    fn all(&self) -> MutexGuard<'_, HashMap<String, Vec<Value>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// With one more property.
    pub fn with<V: Into<Value>, const N: usize>(self, name: &str, values: [V; N]) -> Self {
        self.set(name, values);
        self
    }
    pub fn set<V: Into<Value>, const N: usize>(&self, name: &str, values: [V; N]) {
        self.all().insert(name.to_owned(), values.into_iter().map(Into::into).collect());
    }
    /// The handle plug-ins know it by.
    pub fn handle(&self) -> *mut c_void {
        std::ptr::from_ref(self).cast_mut().cast()
    }
    pub fn len(&self, name: &str) -> usize {
        self.all().get(name).map_or(0, Vec::len)
    }
    pub fn number(&self, name: &str, i: usize) -> Option<f64> {
        match self.all().get(name)?.get(i)? {
            Value::Int(v) => Some(f64::from(*v)),
            Value::Double(v) => Some(*v),
            _ => None,
        }
    }
    pub fn flag(&self, name: &str) -> bool {
        self.number(name, 0).is_some_and(|v| v != 0.0)
    }
    pub fn text(&self, name: &str) -> String {
        self.texts(name).into_iter().next().unwrap_or_default()
    }
    pub fn texts(&self, name: &str) -> Vec<String> {
        let text = |v: &Value| if let Value::Text(t) = v { Some(t.to_string_lossy().into_owned()) } else { None };
        self.all().get(name).map(|l| l.iter().filter_map(text).collect()).unwrap_or_default()
    }
    pub fn numbers(&self, name: &str) -> Vec<f64> {
        (0..self.len(name)).filter_map(|i| self.number(name, i)).collect()
    }
}

/// The set and the name a plug-in passed.
///
/// # Safety
/// `set` is null or the handle of a live [`Props`], `name` is null or a C string.
unsafe fn named<'a>(set: *mut c_void, name: *const c_char) -> Option<(&'a Props, String)> {
    if set.is_null() || name.is_null() {
        return None;
    }
    // SAFETY: the caller's promise.
    unsafe { Some((&*set.cast::<Props>(), CStr::from_ptr(name).to_string_lossy().into_owned())) }
}

/// # Safety
/// As for `named`.
unsafe fn put(set: *mut c_void, name: *const c_char, from: usize, values: Vec<Value>) -> c_int {
    // SAFETY: the caller's promise.
    let Some((props, name)) = (unsafe { named(set, name) }) else { return BAD_HANDLE };
    if from > 4096 {
        return BAD_INDEX;
    }
    let mut all = props.all();
    let list = all.entry(name).or_default();
    for (i, v) in values.into_iter().enumerate() {
        while list.len() <= from + i {
            list.push(v.clone());
        }
        list[from + i] = v;
    }
    OK
}

/// # Safety
/// As for `named`, and `out` has room for `count` values.
unsafe fn take<T>(set: *mut c_void, name: *const c_char, from: usize, count: usize, out: *mut T, read: impl Fn(&Value) -> Option<T>) -> c_int {
    if out.is_null() {
        return BAD_VALUE;
    }
    // SAFETY: the caller's promise.
    let Some((props, name)) = (unsafe { named(set, name) }) else { return BAD_HANDLE };
    let all = props.all();
    let Some(list) = all.get(&name) else { return UNKNOWN };
    for i in 0..count {
        let Some(v) = list.get(from + i) else { return BAD_INDEX };
        let Some(v) = read(v) else { return BAD_VALUE };
        // SAFETY: `i` is below `count`, for which there is room.
        unsafe { out.add(i).write(v) };
    }
    OK
}

fn as_int(v: &Value) -> Option<c_int> {
    match v {
        Value::Int(v) => Some(*v),
        Value::Double(v) => Some(*v as c_int),
        _ => None,
    }
}
fn as_double(v: &Value) -> Option<f64> {
    match v {
        Value::Int(v) => Some(f64::from(*v)),
        Value::Double(v) => Some(*v),
        _ => None,
    }
}
/// The text stays where it is until the property is set again, as the interface says.
fn as_text(v: &Value) -> Option<*mut c_char> {
    if let Value::Text(t) = v { Some(t.as_ptr().cast_mut()) } else { None }
}
fn as_pointer(v: &Value) -> Option<*mut c_void> {
    match v {
        Value::Pointer(p) => Some(*p as *mut c_void),
        _ => None,
    }
}

/// # Safety
/// `p` is null or a C string.
unsafe fn text(p: *const c_char) -> Value {
    // SAFETY: the caller's promise.
    Value::Text(if p.is_null() { CString::default() } else { unsafe { CStr::from_ptr(p) }.to_owned() })
}

fn index(i: c_int) -> usize {
    usize::try_from(i).unwrap_or(usize::MAX / 2)
}

// SAFETY (every function of the suite): OpenFX promises handles this host gave out, C strings, and
// arrays of the count that is named; null is refused.
macro_rules! suite {
    ($($set:ident $get:ident $set_n:ident $get_n:ident $c:ty, $make:expr, $read:expr;)*) => {$(
        unsafe extern "C" fn $set(p: *mut c_void, n: *const c_char, i: c_int, v: $c) -> c_int {
            // SAFETY: see above.
            unsafe { put(p, n, index(i), vec![$make(v)]) }
        }
        unsafe extern "C" fn $set_n(p: *mut c_void, n: *const c_char, count: c_int, v: *const $c) -> c_int {
            if v.is_null() {
                return BAD_VALUE;
            }
            // SAFETY: see above.
            unsafe { put(p, n, 0, (0..index(count).min(4096)).map(|i| $make(*v.add(i))).collect()) }
        }
        unsafe extern "C" fn $get(p: *mut c_void, n: *const c_char, i: c_int, v: *mut $c) -> c_int {
            // SAFETY: see above.
            unsafe { take(p, n, index(i), 1, v, $read) }
        }
        unsafe extern "C" fn $get_n(p: *mut c_void, n: *const c_char, count: c_int, v: *mut $c) -> c_int {
            // SAFETY: see above.
            unsafe { take(p, n, 0, index(count).min(4096), v, $read) }
        }
    )*};
}
suite! {
    set_pointer get_pointer set_pointers get_pointers *mut c_void, Value::from, as_pointer;
    set_double get_double set_doubles get_doubles f64, Value::Double, as_double;
    set_int get_int set_ints get_ints c_int, Value::Int, as_int;
    set_text get_text set_texts get_texts *mut c_char, |p: *mut c_char| text(p), as_text;
}

unsafe extern "C" fn reset(p: *mut c_void, n: *const c_char) -> c_int {
    // SAFETY: see above. What a property starts with is what a plug-in finds; nothing keeps older values.
    if unsafe { named(p, n) }.is_some() { OK } else { BAD_HANDLE }
}
unsafe extern "C" fn dimension(p: *mut c_void, n: *const c_char, count: *mut c_int) -> c_int {
    // SAFETY: see above.
    let Some((props, name)) = (unsafe { named(p, n) }) else { return BAD_HANDLE };
    let all = props.all();
    let Some(list) = all.get(&name) else { return UNKNOWN };
    if count.is_null() {
        return BAD_VALUE;
    }
    // SAFETY: not null, and a number by the interface.
    unsafe { *count = list.len() as c_int };
    OK
}

pub static SUITE: PropertySuite = PropertySuite {
    set_pointer,
    set_text,
    set_double,
    set_int,
    set_pointers,
    set_texts,
    set_doubles,
    set_ints,
    get_pointer,
    get_text,
    get_double,
    get_int,
    get_pointers,
    get_texts,
    get_doubles,
    get_ints,
    reset,
    dimension,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn properties_keep_their_values_and_refuse_what_is_not_there() {
        let p = Props::default().with("a", [1, 2]).with("s", ["é"]);
        let (mut i, mut d, mut n, mut s) = (0, 0.0, 0, std::ptr::null_mut());
        // SAFETY: the set lives through the test, and every pointer is to a local of its type.
        unsafe {
            assert_eq!(((SUITE.get_int)(p.handle(), c"a".as_ptr(), 1, &mut i), i), (OK, 2));
            assert_eq!(((SUITE.get_double)(p.handle(), c"a".as_ptr(), 0, &mut d), d), (OK, 1.0), "a whole number is read as any other");
            assert_eq!((SUITE.get_int)(p.handle(), c"a".as_ptr(), 2, &mut i), BAD_INDEX);
            assert_eq!((SUITE.get_int)(p.handle(), c"a".as_ptr(), -1, &mut i), BAD_INDEX);
            assert_eq!((SUITE.get_int)(p.handle(), c"b".as_ptr(), 0, &mut i), UNKNOWN);
            assert_eq!((SUITE.get_int)(p.handle(), c"s".as_ptr(), 0, &mut i), BAD_VALUE);
            assert_eq!((SUITE.get_int)(std::ptr::null_mut(), c"a".as_ptr(), 0, &mut i), BAD_HANDLE);
            assert_eq!((SUITE.set_double)(p.handle(), c"new".as_ptr(), 2, 4.5), OK);
            assert_eq!(((SUITE.dimension)(p.handle(), c"new".as_ptr(), &mut n), n), (OK, 3));
            assert_eq!((SUITE.get_text)(p.handle(), c"s".as_ptr(), 0, &mut s), OK);
            assert_eq!(CStr::from_ptr(s).to_str(), Ok("é"));
        }
        assert_eq!(p.number("new", 2), Some(4.5));
    }
}
