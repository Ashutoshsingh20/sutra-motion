//! Captured pictures: CoreVideo pixel buffers, mostly the ones ScreenCaptureKit delivers.

use std::ptr::NonNull;

use objc2_core_foundation::{CFDictionary, CFRetained, CFString, CFType};
use objc2_core_video::{
    CVImageBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeightOfPlane,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetPlaneCount, CVPixelBufferGetWidthOfPlane, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferIOSurfacePropertiesKey,
};

use super::recorder::Picture;

/// Biplanar 4:2:0, video range: what the recorder asks ScreenCaptureKit for and hands the encoder.
pub const NV12_VIDEO: u32 = u32::from_be_bytes(*b"420v");
const NV12_FULL: u32 = u32::from_be_bytes(*b"420f");

/// A retained pixel buffer.
#[derive(Clone)]
pub struct PixelBuffer(CFRetained<CVImageBuffer>);

// SAFETY: CVPixelBuffer is a CoreFoundation object: retaining, releasing and passing one to
// another thread is allowed from any thread, and its bytes are only touched here between a lock and
// an unlock of its base address, which CoreVideo synchronises. The recorder never writes to a
// buffer once it was handed on.
unsafe impl Send for PixelBuffer {}

struct Locked<'a>(&'a CVImageBuffer, CVPixelBufferLockFlags);

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        // SAFETY: the buffer was locked with the same flags when this guard was made.
        unsafe { CVPixelBufferUnlockBaseAddress(self.0, self.1) };
    }
}

impl PixelBuffer {
    pub fn new(buffer: CFRetained<CVImageBuffer>) -> Self {
        Self(buffer)
    }
    pub fn buffer(&self) -> &CVImageBuffer {
        &self.0
    }

    fn lock(&self, flags: CVPixelBufferLockFlags) -> Option<Locked<'_>> {
        // SAFETY: the buffer is valid (retained by `self`); the guard unlocks it.
        (unsafe { CVPixelBufferLockBaseAddress(&self.0, flags) } == 0).then_some(Locked(&self.0, flags))
    }

    /// A plane's base address, stride, width and height, when it is mapped and consistent.
    fn plane(&self, i: usize) -> Option<(NonNull<u8>, usize, usize, usize)> {
        let base = NonNull::new(CVPixelBufferGetBaseAddressOfPlane(&self.0, i).cast::<u8>())?;
        let stride = CVPixelBufferGetBytesPerRowOfPlane(&self.0, i);
        let (w, h) = (CVPixelBufferGetWidthOfPlane(&self.0, i), CVPixelBufferGetHeightOfPlane(&self.0, i));
        (stride > 0 && w > 0 && h > 0 && stride.checked_mul(h).is_some()).then_some((base, stride, w, h))
    }

    /// A new `width` × `height` NV12 buffer, filled by `fill(luma, luma stride, chroma, chroma
    /// stride)`: for the made-up source of tests.
    pub fn nv12(width: usize, height: usize, fill: impl FnOnce(&mut [u8], usize, &mut [u8], usize)) -> Result<Self, String> {
        // SAFETY: reading an immutable framework constant.
        let key: &CFString = unsafe { kCVPixelBufferIOSurfacePropertiesKey };
        let empty = CFDictionary::<CFString, CFType>::empty();
        // IOSurface-backed like the system's own buffers, so the encoder takes them the same way
        let attributes = CFDictionary::<CFString, CFType>::from_slices(&[key], &[empty.as_ref()]);
        let mut raw: *mut CVImageBuffer = std::ptr::null_mut();
        // SAFETY: the attributes are a dictionary of CoreFoundation types and `raw` is a valid
        // out-pointer.
        let status = unsafe { CVPixelBufferCreate(None, width, height, NV12_VIDEO, Some(attributes.as_ref()), NonNull::from(&mut raw)) };
        let raw = NonNull::new(raw).filter(|_| status == 0).ok_or_else(|| format!("cannot allocate a picture ({status})"))?;
        // SAFETY: the buffer is returned retained (+1).
        let buffer = Self(unsafe { CFRetained::from_raw(raw) });
        {
            let _lock = buffer.lock(CVPixelBufferLockFlags(0)).ok_or("cannot lock a new picture")?;
            let (y, ys, _, yh) = buffer.plane(0).ok_or("a new picture has no luma plane")?;
            let (c, cs, _, ch) = buffer.plane(1).ok_or("a new picture has no chroma plane")?;
            // SAFETY: the buffer is locked for writing until `_lock` drops, nothing else has it
            // yet, and CoreVideo maps `bytes per row × height` bytes from each plane's base; the
            // two planes do not overlap.
            let (luma, chroma) = unsafe { (std::slice::from_raw_parts_mut(y.as_ptr(), ys * yh), std::slice::from_raw_parts_mut(c.as_ptr(), cs * ch)) };
            fill(luma, ys, chroma, cs);
        }
        Ok(buffer)
    }
}

/// BT.709 Y'CbCr (video or full range) to 8-bit R'G'B'.
fn rgb(y: u8, cb: u8, cr: u8, full: bool) -> [u8; 3] {
    let (y, cb, cr) = (f32::from(y), f32::from(cb) - 128.0, f32::from(cr) - 128.0);
    let (y, cb, cr) = if full { (y, cb, cr) } else { ((y - 16.0) * 255.0 / 219.0, cb * 255.0 / 224.0, cr * 255.0 / 224.0) };
    [y + 1.5748 * cr, y - 0.187_32 * cb - 0.468_12 * cr, y + 1.8556 * cb].map(|v| v.round().clamp(0.0, 255.0) as u8)
}

impl Picture for PixelBuffer {
    fn thumbnail(&self, max: usize) -> Option<(usize, usize, Vec<u8>)> {
        let format = CVPixelBufferGetPixelFormatType(&self.0);
        if (format != NV12_VIDEO && format != NV12_FULL) || CVPixelBufferGetPlaneCount(&self.0) != 2 || max == 0 {
            return None;
        }
        let _lock = self.lock(CVPixelBufferLockFlags::ReadOnly)?;
        let (yp, ys, w, h) = self.plane(0)?;
        let (cp, cs, cw, ch) = self.plane(1)?;
        if ys < w || cs < cw * 2 {
            return None;
        }
        // SAFETY: the buffer is locked for reading until `_lock` drops and CoreVideo maps
        // `bytes per row × height` bytes from each plane's base.
        let (luma, chroma) = unsafe { (std::slice::from_raw_parts(yp.as_ptr(), ys * h), std::slice::from_raw_parts(cp.as_ptr(), cs * ch)) };
        // every `step`th pixel, averaged over a few so that text does not sparkle
        let step = w.div_ceil(max).max(1);
        let (tw, th) = ((w / step).max(1), (h / step).max(1));
        let probe = [step / 4, step / 2, (step * 3) / 4];
        let mut out = Vec::with_capacity(tw * th * 4);
        for ty in 0..th {
            for tx in 0..tw {
                let mut sum = 0u32;
                for dy in probe {
                    for dx in probe {
                        let i = (ty * step + dy).min(h - 1) * ys + (tx * step + dx).min(w - 1);
                        sum += u32::from(luma.get(i).copied().unwrap_or(16));
                    }
                }
                let (x, y) = ((tx * step + step / 2).min(w - 1) / 2, (ty * step + step / 2).min(h - 1) / 2);
                let i = y.min(ch - 1) * cs + x.min(cw - 1) * 2;
                let (cb, cr) = (chroma.get(i).copied().unwrap_or(128), chroma.get(i + 1).copied().unwrap_or(128));
                let [r, g, b] = rgb((sum / 9) as u8, cb, cr, format == NV12_FULL);
                out.extend([r, g, b, 255]);
            }
        }
        Some((tw, th, out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thumbnail_keeps_the_colours_and_the_shape() {
        let p = PixelBuffer::nv12(640, 360, |y, ys, c, cs| {
            for (row, line) in y.chunks_mut(ys).enumerate() {
                line.fill(if row < 180 { 235 } else { 63 }); // white above, red below
            }
            for (row, line) in c.chunks_mut(cs).enumerate() {
                for px in line.as_chunks_mut::<2>().0 {
                    *px = if row < 90 { [128, 128] } else { [102, 240] };
                }
            }
        })
        .unwrap();
        let (w, h, rgba) = p.thumbnail(160).unwrap();
        assert_eq!((w, h, rgba.len()), (160, 90, 160 * 90 * 4));
        assert_eq!(&rgba[..4], &[255, 255, 255, 255]);
        let last = &rgba[rgba.len() - 4..];
        assert!(last[0] > 250 && last[1] < 5 && last[2] < 5, "{last:?}");
        assert!(p.thumbnail(0).is_none());
        assert_eq!(p.clone().thumbnail(4000).unwrap().0, 640);
    }
}
