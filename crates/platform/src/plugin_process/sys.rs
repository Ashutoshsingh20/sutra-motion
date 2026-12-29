//! The few system calls of the plug-in helper that Rust has no safe way to make.

use std::path::Path;

use objc2_core_foundation::{CFBundle, CFNumber, CFRunLoop, CFURL, kCFRunLoopDefaultMode};

/// `kCFBundleExecutableArchitectureARM64` and `…X86_64`.
pub const ARM64: i32 = 0x0100_000c;
pub const X86_64: i32 = 0x0100_0007;

/// End this process now, without running what plug-ins registered for the end of a program.
pub fn leave() -> ! {
    // SAFETY: `_exit` takes any status, touches no memory of ours and does not return.
    unsafe { libc::_exit(0) }
}

/// Let timers and messages of plug-ins that are due run on this thread.
pub fn turn_run_loop() {
    // SAFETY: a constant string that CoreFoundation sets up when it is loaded.
    let mode = unsafe { kCFRunLoopDefaultMode };
    CFRunLoop::run_in_mode(mode, 0.0, false);
}

/// The processor types the program in the bundle at `path` is made for.
pub fn architectures(path: &Path) -> Option<Vec<i32>> {
    let url = CFURL::from_directory_path(path)?;
    let bundle = CFBundle::new(None, Some(&url))?;
    let list = bundle.executable_architectures()?;
    // SAFETY: CFBundleCopyExecutableArchitectures documents an array of CFNumber.
    let list = unsafe { list.cast_unchecked::<CFNumber>() };
    Some(list.iter().filter_map(|n| n.as_i32()).collect())
}
