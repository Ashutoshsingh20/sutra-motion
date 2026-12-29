//! CoreVideo pixel buffers for Vision: RGBA pictures in, one-channel mattes and label maps out.

use std::ptr::NonNull;

use filmcraft_engine::smart_mask::segment::{Matte, ObjectMap, Picture};
use objc2_core_foundation::{CFDictionary, CFRetained, CFString, CFType};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType,
    CVPixelBufferGetWidth, CVPixelBufferIsPlanar, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelBufferIOSurfacePropertiesKey,
};

const BGRA: u32 = u32::from_be_bytes(*b"BGRA");
/// One 8-bit value a pixel.
pub const GRAY8: u32 = u32::from_be_bytes(*b"L008");
/// One 32-bit float a pixel.
const GRAY_FLOAT: u32 = u32::from_be_bytes(*b"L00f");

struct Locked<'a>(&'a CVPixelBuffer, CVPixelBufferLockFlags);

impl<'a> Locked<'a> {
    fn new(buffer: &'a CVPixelBuffer, flags: CVPixelBufferLockFlags) -> Result<Self, String> {
        // SAFETY: the buffer is valid for as long as it is borrowed; dropping the guard unlocks it.
        match unsafe { CVPixelBufferLockBaseAddress(buffer, flags) } {
            0 => Ok(Self(buffer, flags)),
            status => Err(format!("a picture could not be read ({status})")),
        }
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        // SAFETY: the buffer was locked with the same flags when this guard was made.
        unsafe { CVPixelBufferUnlockBaseAddress(self.0, self.1) };
    }
}

/// The rows of a one-plane buffer of `bytes` bytes a pixel, handed to `row(y, bytes of the row)`.
fn rows(buffer: &CVPixelBuffer, bytes: usize, mut row: impl FnMut(usize, &[u8])) -> Result<(usize, usize), String> {
    let (w, h, stride) = (CVPixelBufferGetWidth(buffer), CVPixelBufferGetHeight(buffer), CVPixelBufferGetBytesPerRow(buffer));
    let used = w.checked_mul(bytes).filter(|n| *n > 0 && *n <= stride && h > 0 && stride.checked_mul(h).is_some()).ok_or("a matte has no picture")?;
    if CVPixelBufferIsPlanar(buffer) {
        return Err("a matte came in an unknown layout".into());
    }
    let _lock = Locked::new(buffer, CVPixelBufferLockFlags::ReadOnly)?;
    let base = NonNull::new(CVPixelBufferGetBaseAddress(buffer).cast::<u8>()).ok_or("a matte has no memory")?;
    for y in 0..h {
        // SAFETY: the buffer stays locked for reading until `_lock` drops, CoreVideo maps
        // `stride × height` bytes from its base, and `used` ≤ `stride` was checked above.
        row(y, unsafe { std::slice::from_raw_parts(base.as_ptr().add(y * stride), used) });
    }
    Ok((w, h))
}

/// A picture as the buffer Vision reads.
pub fn from_rgba(p: Picture) -> Result<CFRetained<CVPixelBuffer>, String> {
    if !p.is_sound() {
        return Err("the picture is damaged".into());
    }
    // SAFETY: reading an immutable framework constant.
    let key: &CFString = unsafe { kCVPixelBufferIOSurfacePropertiesKey };
    let empty = CFDictionary::<CFString, CFType>::empty();
    // shared memory, so the system can hand it to its own processors without a copy
    let attributes = CFDictionary::<CFString, CFType>::from_slices(&[key], &[empty.as_ref()]);
    let mut raw: *mut CVPixelBuffer = std::ptr::null_mut();
    // SAFETY: the attributes are a dictionary of CoreFoundation types and `raw` is a valid
    // out-pointer.
    let status = unsafe { CVPixelBufferCreate(None, p.w, p.h, BGRA, Some(attributes.as_ref()), NonNull::from(&mut raw)) };
    let raw = NonNull::new(raw).filter(|_| status == 0).ok_or_else(|| format!("there is no memory for a picture ({status})"))?;
    // SAFETY: the buffer is returned retained (+1).
    let buffer = unsafe { CFRetained::from_raw(raw) };
    {
        let _lock = Locked::new(&buffer, CVPixelBufferLockFlags(0))?;
        let stride = CVPixelBufferGetBytesPerRow(&buffer);
        let base = NonNull::new(CVPixelBufferGetBaseAddress(&buffer).cast::<u8>()).filter(|_| stride >= p.w * 4).ok_or("a new picture has no memory")?;
        for (y, line) in p.rgba.chunks_exact(p.w * 4).enumerate() {
            // SAFETY: locked for writing until `_lock` drops, nothing else has the new buffer yet,
            // `y` < height and `w × 4` ≤ stride, so the row lies inside the mapped memory.
            let out = unsafe { std::slice::from_raw_parts_mut(base.as_ptr().add(y * stride), p.w * 4) };
            for (o, i) in out.as_chunks_mut::<4>().0.iter_mut().zip(line.as_chunks::<4>().0) {
                *o = [i[2], i[1], i[0], i[3]];
            }
        }
    }
    Ok(buffer)
}

/// A matte buffer (8-bit or float, 0..1) as the engine keeps it.
pub fn to_matte(buffer: &CVPixelBuffer) -> Result<Matte, String> {
    let mut px = Vec::with_capacity(CVPixelBufferGetWidth(buffer).saturating_mul(CVPixelBufferGetHeight(buffer)).min(1 << 28));
    let (w, h) = match CVPixelBufferGetPixelFormatType(buffer) {
        GRAY8 => rows(buffer, 1, |_, r| px.extend_from_slice(r))?,
        GRAY_FLOAT => rows(buffer, 4, |_, r| {
            px.extend(r.as_chunks::<4>().0.iter().map(|v| (f32::from_ne_bytes(*v).clamp(0.0, 1.0) * 255.0 + 0.5) as u8));
        })?,
        other => return Err(format!("a matte came in an unknown format ({other:#x})")),
    };
    Matte::new(w, h, px).ok_or_else(|| "a matte has no picture".to_string())
}

/// A label map: whole numbers, 8-bit or float.
pub fn to_map(buffer: &CVPixelBuffer) -> Result<ObjectMap, String> {
    let mut label = Vec::new();
    let (w, h) = match CVPixelBufferGetPixelFormatType(buffer) {
        GRAY8 => rows(buffer, 1, |_, r| label.extend_from_slice(r))?,
        GRAY_FLOAT => rows(buffer, 4, |_, r| label.extend(r.as_chunks::<4>().0.iter().map(|v| f32::from_ne_bytes(*v).round() as u8)))?,
        other => return Err(format!("the object map came in an unknown format ({other:#x})")),
    };
    Ok(ObjectMap { w, h, label })
}
