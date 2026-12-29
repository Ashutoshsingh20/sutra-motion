//! The samples inside a CoreMedia sample buffer.

use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, kAudioFormatFlagIsBigEndian, kAudioFormatFlagIsFloat, kAudioFormatFlagIsNonInterleaved, kAudioFormatLinearPCM,
};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{CMAudioFormatDescriptionGetStreamBasicDescription, CMBlockBuffer, CMSampleBuffer};

/// Interleaved samples with their rate and channel count.
pub struct Samples {
    pub rate: u32,
    pub channels: usize,
    pub data: Vec<f32>,
}

const MAX_CHANNELS: usize = 32;
/// The largest buffer read (ten seconds of eight channels).
const MAX_SAMPLES: usize = 48_000 * 10 * 8;

/// Room for a buffer list with one buffer per channel. `AudioBufferList` declares one; CoreMedia
/// writes as many as there are.
#[repr(C)]
struct List {
    list: AudioBufferList,
    more: [AudioBuffer; MAX_CHANNELS - 1],
}

/// The samples of `buffer`, whether 32-bit float or 16- or 32-bit integer, one buffer or one per
/// channel. `None` for anything else.
pub fn samples(buffer: &CMSampleBuffer) -> Option<Samples> {
    // SAFETY: `buffer` is a valid sample buffer; the description is retained.
    let format = unsafe { buffer.format_description() }?;
    // SAFETY: `format` is valid; the returned pointer is null for anything but sound, and points
    // into `format`, which outlives the copy made here.
    let asbd = *unsafe { CMAudioFormatDescriptionGetStreamBasicDescription(&format).as_ref() }?;
    let (flags, bits, channels) = (asbd.mFormatFlags, asbd.mBitsPerChannel, asbd.mChannelsPerFrame as usize);
    if asbd.mFormatID != kAudioFormatLinearPCM || flags & kAudioFormatFlagIsBigEndian != 0 || channels == 0 || channels > MAX_CHANNELS {
        return None;
    }
    let float = flags & kAudioFormatFlagIsFloat != 0;
    if !(matches!((float, bits), (true, 32) | (false, 16) | (false, 32)) && asbd.mSampleRate >= 1000.0 && asbd.mSampleRate <= 1e6) {
        return None;
    }
    // CoreMedia refuses a list of any other size than the one it asks for, a larger one too
    let mut needed = 0usize;
    // SAFETY: only the size is asked for: it goes to a valid out-pointer, the others may be null.
    let status = unsafe { buffer.audio_buffer_list_with_retained_block_buffer(&raw mut needed, std::ptr::null_mut(), 0, None, None, 0, std::ptr::null_mut()) };
    if status != 0 || needed < std::mem::size_of::<AudioBufferList>() || needed > std::mem::size_of::<List>() {
        return None;
    }
    // SAFETY: an all-zero value is valid for these plain structures of integers and pointers.
    let mut list: List = unsafe { std::mem::zeroed() };
    let mut block: *mut CMBlockBuffer = std::ptr::null_mut();
    // SAFETY: `list` has room for `needed` bytes, checked above. `block` is a valid out-pointer.
    let status =
        unsafe { buffer.audio_buffer_list_with_retained_block_buffer(std::ptr::null_mut(), (&raw mut list).cast(), needed, None, None, 0, &mut block) };
    // SAFETY: the block buffer is returned retained (+1), or null. It owns the memory the list
    // points to, so it is kept until the samples are copied.
    let _block = std::ptr::NonNull::new(block).map(|b| unsafe { CFRetained::from_raw(b) })?;
    if status != 0 {
        return None;
    }
    let count = list.list.mNumberBuffers as usize;
    let separate = flags & kAudioFormatFlagIsNonInterleaved != 0;
    // one buffer with every channel, or one per channel
    if count == 0 || count > MAX_CHANNELS || (separate && count != channels) || (!separate && count != 1) {
        return None;
    }
    let mut planes: Vec<Vec<f32>> = Vec::with_capacity(count);
    let first: *const AudioBuffer = (&raw const list).cast::<u8>().wrapping_add(std::mem::offset_of!(AudioBufferList, mBuffers)).cast();
    for i in 0..count {
        // SAFETY: `i < count <= MAX_CHANNELS`, and `List` lays its buffers out contiguously from
        // `mBuffers` on (both structs are `repr(C)` with the same element type).
        let b = unsafe { first.wrapping_add(i).read_unaligned() };
        let size = b.mDataByteSize as usize;
        if b.mData.is_null() || size / 2 > MAX_SAMPLES {
            return None;
        }
        // SAFETY: CoreMedia filled `size` bytes at `mData`, alive while `_block` is.
        let bytes = unsafe { std::slice::from_raw_parts(b.mData.cast::<u8>().cast_const(), size) };
        planes.push(if float {
            bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect()
        } else if bits == 16 {
            bytes.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32_768.0).collect()
        } else {
            bytes.as_chunks::<4>().0.iter().map(|b| (f64::from(i32::from_le_bytes(*b)) / 2_147_483_648.0) as f32).collect()
        });
    }
    let data = match <[Vec<f32>; 1]>::try_from(planes) {
        Ok([interleaved]) => interleaved,
        Err(planes) => {
            let frames = planes.iter().map(Vec::len).min().unwrap_or(0);
            (0..frames).flat_map(|i| planes.iter().map(move |p| p.get(i).copied().unwrap_or(0.0))).collect()
        }
    };
    Some(Samples { rate: asbd.mSampleRate.round() as u32, channels, data })
}

#[cfg(test)]
#[allow(unsafe_code)]
mod tests {
    use std::ptr::{NonNull, null, null_mut};

    use objc2_core_audio_types::{AudioStreamBasicDescription, kAudioFormatFlagIsPacked, kAudioFormatFlagIsSignedInteger};
    use objc2_core_media::{
        CMAudioFormatDescriptionCreate, CMAudioSampleBufferCreateWithPacketDescriptions, CMFormatDescription, CMTime, CMTimeFlags,
        kCMBlockBufferAssureMemoryNowFlag,
    };

    use super::*;

    /// A sample buffer holding `bytes`, as the system hands them to the recorder.
    fn buffer(flags: u32, bits: u32, channels: u32, frames: usize, bytes: &[u8]) -> CFRetained<CMSampleBuffer> {
        let separate = flags & kAudioFormatFlagIsNonInterleaved != 0;
        let frame = bits / 8 * if separate { 1 } else { channels };
        let mut asbd = AudioStreamBasicDescription {
            mSampleRate: 48_000.0,
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: flags,
            mBytesPerPacket: frame,
            mFramesPerPacket: 1,
            mBytesPerFrame: frame,
            mChannelsPerFrame: channels,
            mBitsPerChannel: bits,
            mReserved: 0,
        };
        let (mut format, mut block, mut out): (*const CMFormatDescription, *mut CMBlockBuffer, *mut CMSampleBuffer) = (null(), null_mut(), null_mut());
        // SAFETY: every pointer is a valid in- or out-pointer for the call; the objects made are
        // owned (+1) and wrapped below; `bytes` is as long as stated.
        unsafe {
            assert_eq!(CMAudioFormatDescriptionCreate(None, NonNull::from(&mut asbd), 0, null(), 0, null(), None, NonNull::from(&mut format)), 0);
            let format = CFRetained::from_raw(NonNull::new(format.cast_mut()).unwrap());
            let made = CMBlockBuffer::create_with_memory_block(
                None,
                null_mut(),
                bytes.len(),
                None,
                null(),
                0,
                bytes.len(),
                kCMBlockBufferAssureMemoryNowFlag,
                NonNull::from(&mut block),
            );
            assert_eq!(made, 0);
            let block = CFRetained::from_raw(NonNull::new(block).unwrap());
            assert_eq!(CMBlockBuffer::replace_data_bytes(NonNull::new(bytes.as_ptr().cast_mut().cast()).unwrap(), &block, 0, bytes.len()), 0);
            let at = CMTime { value: 0, timescale: 48_000, flags: CMTimeFlags::Valid, epoch: 0 };
            let made = CMAudioSampleBufferCreateWithPacketDescriptions(
                None,
                Some(&block),
                true,
                None,
                null_mut(),
                &format,
                frames as isize,
                at,
                null(),
                NonNull::from(&mut out),
            );
            assert_eq!(made, 0);
            CFRetained::from_raw(NonNull::new(out).unwrap())
        }
    }

    /// Every layout the system delivers gives the same interleaved samples: screen sound comes one
    /// buffer per channel, a microphone's mostly interleaved, in float or integers.
    #[test]
    fn every_layout_gives_the_samples_that_went_in() {
        const FRAMES: usize = 960;
        for channels in [1u32, 2] {
            let value = |frame: usize, c: usize| ((frame * 7 + c * 300) % 800) as f32 / 1024.0 - 0.25;
            let interleaved: Vec<f32> = (0..FRAMES).flat_map(|f| (0..channels as usize).map(move |c| value(f, c))).collect();
            let planar: Vec<f32> = (0..channels as usize).flat_map(|c| (0..FRAMES).map(move |f| value(f, c))).collect();
            let float = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
            let short = |v: &[f32]| v.iter().flat_map(|x| ((x * 32_768.0) as i16).to_le_bytes()).collect::<Vec<u8>>();
            let packed = kAudioFormatFlagIsPacked;
            for (name, flags, bits, bytes) in [
                ("float", kAudioFormatFlagIsFloat | packed, 32, float(&interleaved)),
                ("float, a buffer per channel", kAudioFormatFlagIsFloat | packed | kAudioFormatFlagIsNonInterleaved, 32, float(&planar)),
                ("16 bit", kAudioFormatFlagIsSignedInteger | packed, 16, short(&interleaved)),
                ("16 bit, a buffer per channel", kAudioFormatFlagIsSignedInteger | packed | kAudioFormatFlagIsNonInterleaved, 16, short(&planar)),
            ] {
                let got = samples(&buffer(flags, bits, channels, FRAMES, &bytes)).unwrap_or_else(|| panic!("{name}, {channels} channels: not read"));
                assert_eq!((got.rate, got.channels, got.data.len()), (48_000, channels as usize, interleaved.len()), "{name}");
                assert!(got.data.iter().zip(&interleaved).all(|(a, b)| (a - b).abs() < 1e-4), "{name}, {channels} channels: other samples");
            }
        }
    }
}
