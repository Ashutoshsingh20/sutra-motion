//! Memory that the program and a helper both see, for pictures: a 1080p picture in float is 33 MB,
//! which is slow to send and quick to share.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, Ordering};

/// The most one helper may be given: a few 8K pictures in float.
pub const MAX_BYTES: usize = 6 << 30;

/// A piece of shared memory. The two sides take turns: the program fills it before it asks, and
/// reads it after the reply; the helper only touches it in between.
pub struct Shared {
    at: NonNull<u8>,
    len: usize,
    name: String,
    /// This side made it, so it removes the name.
    ours: bool,
}

// SAFETY: plain memory that belongs to this value; nothing in it is tied to a thread.
unsafe impl Send for Shared {}

fn map(fd: &OwnedFd, len: usize) -> io::Result<NonNull<u8>> {
    // SAFETY: a new mapping of an open descriptor, at an address the system picks.
    let at = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
    if at == libc::MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    NonNull::new(at.cast()).ok_or_else(|| io::ErrorKind::OutOfMemory.into())
}

fn open(name: &str, flags: i32) -> io::Result<OwnedFd> {
    let name = CString::new(name)?;
    // SAFETY: a C string that outlives the call; only this user may read or write the memory.
    let fd = unsafe { libc::shm_open(name.as_ptr(), flags, 0o600) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a descriptor the call just opened, owned by nobody else.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

impl Shared {
    pub fn create(len: usize) -> io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        if len == 0 || len > MAX_BYTES {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // macOS allows 31 characters
        let name = format!("/sm.{}.{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let fd = open(&name, libc::O_CREAT | libc::O_EXCL | libc::O_RDWR)?;
        // from here on the name is removed when this value goes, whatever happens next
        let mut s = Self { at: NonNull::dangling(), len: 0, name, ours: true };
        let size = libc::off_t::try_from(len).map_err(io::Error::other)?;
        // SAFETY: a descriptor we own; this sets the size of the new, empty memory.
        if unsafe { libc::ftruncate(fd.as_raw_fd(), size) } != 0 {
            return Err(io::Error::last_os_error());
        }
        s.at = map(&fd, len)?;
        s.len = len;
        Ok(s)
    }

    /// The memory another process made under `name`.
    pub fn attach(name: &str, len: usize) -> io::Result<Self> {
        if len == 0 || len > MAX_BYTES {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let fd = open(name, libc::O_RDWR)?;
        // SAFETY: `stat` is plain numbers, for which zeroes are valid, and fstat fills it in.
        let size = unsafe {
            let mut st: libc::stat = std::mem::zeroed();
            if libc::fstat(fd.as_raw_fd(), &mut st) != 0 {
                return Err(io::Error::last_os_error());
            }
            st.st_size
        };
        // reading past its end would be a crash, not an error
        if usize::try_from(size).unwrap_or(0) < len {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(Self { at: map(&fd, len)?, len, name: name.to_owned(), ours: false })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: `len` bytes are mapped at `at` until this value is dropped, and `&mut self` makes
        // this the only reference on this side. The other side keeps to its turn (see above); one
        // that does not can only spoil pixels, for which every value is valid.
        unsafe { std::slice::from_raw_parts_mut(self.at.as_ptr(), self.len) }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        if self.len > 0 {
            // SAFETY: the mapping of this value, which nothing refers to any more.
            unsafe { libc::munmap(self.at.as_ptr().cast(), self.len) };
        }
        if self.ours
            && let Ok(name) = CString::new(self.name.as_str())
        {
            // SAFETY: a C string that outlives the call. A helper that still has the memory keeps it.
            unsafe { libc::shm_unlink(name.as_ptr()) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_one_side_writes_the_other_reads_and_the_name_goes_with_its_maker() {
        let mut a = Shared::create(100_000).unwrap();
        let mut b = Shared::attach(a.name(), 100_000).unwrap();
        a.bytes()[99_999] = 7;
        assert_eq!(b.bytes()[99_999], 7);
        b.bytes()[0] = 9;
        assert_eq!(a.bytes()[0], 9);
        let name = a.name().to_owned();
        assert!(Shared::attach(&name, 10_000_000).is_err(), "more than there is");
        drop(a);
        assert!(Shared::attach(&name, 1).is_err(), "the name is gone");
        assert_eq!(b.bytes()[99_999], 7, "and the memory stays for who has it");
        assert!(Shared::create(0).is_err() && Shared::create(MAX_BYTES + 1).is_err());
    }
}
