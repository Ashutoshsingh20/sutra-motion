//! The movie file: AVFoundation's `AVAssetWriter`, which encodes the picture in hardware and
//! interleaves it with the sound.
//!
//! The movie is written in fragments of [`FRAGMENT`] seconds, each complete in itself. A recording
//! that is cut off (a crash, a power cut) therefore plays up to its last whole fragment;
//! completing the file turns it into an ordinary movie. Sound is stored uncompressed (24-bit), each
//! source on its own track, so it starts on the exact sample and is ready to edit.
//!
//! AVFoundation reports misuse and some internal failures by raising Objective-C exceptions, which
//! must not reach Rust: every call that may raise goes through [`guarded`].

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::Message;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_av_foundation::{
    AVAssetWriter, AVAssetWriterInput, AVAssetWriterInputPixelBufferAdaptor, AVAssetWriterStatus, AVFileTypeQuickTimeMovie, AVMediaTypeAudio, AVMediaTypeVideo,
    AVVideoAllowFrameReorderingKey, AVVideoAverageBitRateKey, AVVideoCodecKey, AVVideoCodecTypeH264, AVVideoCodecTypeHEVC, AVVideoColorPrimaries_ITU_R_709_2,
    AVVideoColorPrimariesKey, AVVideoColorPropertiesKey, AVVideoCompressionPropertiesKey, AVVideoExpectedSourceFrameRateKey, AVVideoHeightKey,
    AVVideoMaxKeyFrameIntervalKey, AVVideoProfileLevelH264HighAutoLevel, AVVideoProfileLevelKey, AVVideoTransferFunction_ITU_R_709_2,
    AVVideoTransferFunctionKey, AVVideoWidthKey, AVVideoYCbCrMatrix_ITU_R_709_2, AVVideoYCbCrMatrixKey,
};
use objc2_avf_audio::{
    AVFormatIDKey, AVLinearPCMBitDepthKey, AVLinearPCMIsBigEndianKey, AVLinearPCMIsFloatKey, AVLinearPCMIsNonInterleaved, AVNumberOfChannelsKey,
    AVSampleRateKey,
};
use objc2_core_audio_types::{AudioStreamBasicDescription, kAudioFormatFlagIsFloat, kAudioFormatFlagIsPacked, kAudioFormatLinearPCM};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{
    CMAudioFormatDescriptionCreate, CMAudioSampleBufferCreateWithPacketDescriptions, CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMTime, CMTimeFlags,
    kCMBlockBufferAssureMemoryNowFlag,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};

use filmcraft_engine::capture::geometry::VideoCodec;
use filmcraft_engine::capture::{AudioKind, CapturePlan};

use super::audio::RATE;
use super::pixel::PixelBuffer;
use super::recorder::Writer;

/// Seconds in one fragment: what a crash can cost.
const FRAGMENT: i64 = 2;
/// Completing a movie copies its index; this is far more than a long recording needs.
const FINISH_LIMIT: Duration = Duration::from_secs(120);

fn time(value: i64, timescale: i32) -> CMTime {
    CMTime { value, timescale, flags: CMTimeFlags::Valid, epoch: 0 }
}

/// A closure on its way through Objective-C's exception handler, and its result.
struct Call<F, R> {
    f: Option<F>,
    out: Option<R>,
}

impl<F: FnOnce() -> R, R> Call<F, R> {
    /// The function the handler calls with this value as its context.
    fn entry(&self) -> extern "C-unwind" fn(*mut c_void) {
        extern "C-unwind" fn call<F: FnOnce() -> R, R>(context: *mut c_void) {
            // SAFETY: `context` is the `Call<F, R>` that `guarded` passes with this very function,
            // alive and not used otherwise during the call.
            let c = unsafe { &mut *context.cast::<Call<F, R>>() };
            if let Some(f) = c.f.take() {
                c.out = Some(f());
            }
        }
        call::<F, R>
    }
}

/// Run `f`, turning a raised Objective-C exception into an error.
fn guarded<R>(what: &str, f: impl FnOnce() -> R) -> Result<R, String> {
    let mut c = Call { f: Some(f), out: None };
    let entry = c.entry();
    let mut raised: *mut AnyObject = std::ptr::null_mut();
    // SAFETY: `entry` is made for the type of `c`, which outlives the call; `raised` is a valid
    // out-pointer that receives a retained exception object or stays null.
    let failed = unsafe { objc2_exception_helper::try_catch(entry, (&raw mut c).cast(), (&raw mut raised).cast()) } != 0;
    // SAFETY: the helper returns the exception retained (+1), or null.
    let exception = unsafe { Retained::from_raw(raised) };
    match c.out {
        Some(r) if !failed => Ok(r),
        _ => Err(exception.map_or_else(|| format!("{what} failed"), |e| format!("{what} failed: {}", describe(&e)))),
    }
}

fn describe(e: &AnyObject) -> String {
    // SAFETY: `-description` is an NSObject method that takes nothing and returns an NSString; the
    // helper only catches Objective-C objects.
    let text: Option<Retained<NSString>> = unsafe { objc2::msg_send![e, description] };
    text.map(|t| t.to_string()).unwrap_or_default()
}

pub type Settings = Retained<NSDictionary<NSString, AnyObject>>;

fn settings(entries: &[(Option<&'static NSString>, Retained<AnyObject>)]) -> Result<Settings, String> {
    let mut keys: Vec<&NSString> = Vec::new();
    let mut values: Vec<&AnyObject> = Vec::new();
    for (key, value) in entries {
        keys.push(key.ok_or("a recording setting is missing on this system")?);
        values.push(value);
    }
    Ok(NSDictionary::from_slices(&keys, &values))
}

fn number(v: impl Into<f64>) -> Retained<AnyObject> {
    let v = v.into();
    let n = if v.fract() == 0.0 { NSNumber::new_i64(v as i64) } else { NSNumber::new_f64(v) };
    n.into()
}
fn flag(v: bool) -> Retained<AnyObject> {
    NSNumber::new_bool(v).into()
}
fn text(s: Option<&'static NSString>) -> Result<Retained<AnyObject>, String> {
    Ok(s.ok_or("a recording setting is missing on this system")?.retain().into())
}

fn video_settings(plan: &CapturePlan) -> Result<Settings, String> {
    // SAFETY: reading immutable framework constants.
    unsafe {
        let mut compression = vec![
            (AVVideoAverageBitRateKey, number(plan.bitrate as f64)),
            (AVVideoExpectedSourceFrameRateKey, number(plan.fps)),
            // one key frame a second: scrubbing the recording stays quick
            (AVVideoMaxKeyFrameIntervalKey, number(plan.fps)),
            (AVVideoAllowFrameReorderingKey, flag(false)),
        ];
        let codec = match plan.codec {
            VideoCodec::H264 => {
                compression.push((AVVideoProfileLevelKey, text(AVVideoProfileLevelH264HighAutoLevel)?));
                AVVideoCodecTypeH264
            }
            VideoCodec::H265 => AVVideoCodecTypeHEVC,
        };
        let color = settings(&[
            (AVVideoColorPrimariesKey, text(AVVideoColorPrimaries_ITU_R_709_2)?),
            (AVVideoTransferFunctionKey, text(AVVideoTransferFunction_ITU_R_709_2)?),
            (AVVideoYCbCrMatrixKey, text(AVVideoYCbCrMatrix_ITU_R_709_2)?),
        ])?;
        settings(&[
            (AVVideoCodecKey, text(codec)?),
            (AVVideoWidthKey, number(plan.width)),
            (AVVideoHeightKey, number(plan.height)),
            (AVVideoColorPropertiesKey, color.into()),
            (AVVideoCompressionPropertiesKey, settings(&compression)?.into()),
        ])
    }
}

fn sound_settings(channels: u32) -> Result<Settings, String> {
    // SAFETY: reading immutable framework constants.
    unsafe {
        settings(&[
            (AVFormatIDKey, number(kAudioFormatLinearPCM)),
            (AVSampleRateKey, number(RATE)),
            (AVNumberOfChannelsKey, number(channels)),
            (AVLinearPCMBitDepthKey, number(24u32)),
            (AVLinearPCMIsFloatKey, flag(false)),
            (AVLinearPCMIsBigEndianKey, flag(false)),
            (AVLinearPCMIsNonInterleaved, flag(false)),
        ])
    }
}

/// Samples as the recorder wants them: 32-bit float at its own rate, one buffer.
pub fn float_settings() -> Result<Settings, String> {
    // SAFETY: reading immutable framework constants.
    unsafe {
        settings(&[
            (AVFormatIDKey, number(kAudioFormatLinearPCM)),
            (AVSampleRateKey, number(RATE)),
            (AVLinearPCMBitDepthKey, number(32u32)),
            (AVLinearPCMIsFloatKey, flag(true)),
            (AVLinearPCMIsBigEndianKey, flag(false)),
            (AVLinearPCMIsNonInterleaved, flag(false)),
        ])
    }
}

struct SoundTrack {
    input: Retained<AVAssetWriterInput>,
    /// Interleaved 32-bit float, as the recorder hands samples on.
    format: CFRetained<CMFormatDescription>,
    channels: u32,
}

pub struct MovieWriter {
    writer: Retained<AVAssetWriter>,
    video: Retained<AVAssetWriterInput>,
    adaptor: Retained<AVAssetWriterInputPixelBufferAdaptor>,
    sound: Vec<SoundTrack>,
    fps: i32,
    /// How long to wait for the encoder before a picture counts as dropped.
    patience: Duration,
}

// SAFETY: AVAssetWriter and its inputs may be used from any thread as long as calls do not overlap
// (Apple's own samples append from a private serial queue). The recorder owns the writer and calls
// it from one thread at a time (`&mut self`); it is only moved between threads.
unsafe impl Send for MovieWriter {}

impl MovieWriter {
    /// Start `plan.path`. `patience`: how long a picture may wait for the encoder.
    pub fn new(plan: &CapturePlan, patience: Duration) -> Result<Self, String> {
        autoreleasepool(|_| guarded("starting the movie file", || Self::open(plan, patience))?)
    }

    fn open(plan: &CapturePlan, patience: Duration) -> Result<Self, String> {
        // SAFETY: every object is created here and used on this thread; the settings dictionaries
        // hold the keys and value types AVFoundation documents; inputs are added before writing
        // starts and only after `canAddInput`. Exceptions are caught by the caller.
        unsafe {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&plan.path));
            let kind = AVFileTypeQuickTimeMovie.ok_or("this system cannot write QuickTime movies")?;
            let writer = AVAssetWriter::assetWriterWithURL_fileType_error(&url, kind).map_err(|e| e.localizedDescription().to_string())?;
            writer.setMovieFragmentInterval(time(FRAGMENT, 1));

            let add = |media, settings: &Settings| -> Result<Retained<AVAssetWriterInput>, String> {
                if !writer.canApplyOutputSettings_forMediaType(Some(settings), media) {
                    return Err(format!("this Mac cannot record {} × {} at {} frames a second", plan.width, plan.height, plan.fps));
                }
                let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(media, Some(settings));
                input.setExpectsMediaDataInRealTime(true);
                if !writer.canAddInput(&input) {
                    return Err("the movie file does not take this kind of track".into());
                }
                writer.addInput(&input);
                Ok(input)
            };
            let video = add(AVMediaTypeVideo.ok_or("no video support")?, &video_settings(plan)?)?;
            video.setMediaTimeScale(6_000);
            let adaptor =
                AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(&video, None);
            let mut sound = Vec::new();
            for kind in plan.audio() {
                let channels = if kind == AudioKind::System { 2 } else { 1 };
                let input = add(AVMediaTypeAudio.ok_or("no audio support")?, &sound_settings(channels)?)?;
                sound.push(SoundTrack { input, format: float_format(channels)?, channels });
            }
            if !writer.startWriting() {
                return Err(reason(&writer));
            }
            writer.startSessionAtSourceTime(time(0, 1));
            Ok(Self { writer, video, adaptor, sound, fps: plan.fps.max(1) as i32, patience })
        }
    }

    /// Wait until `input` takes more. False after `limit`; an error once the writer failed.
    fn ready(&self, input: &AVAssetWriterInput, limit: Duration) -> Result<bool, String> {
        let t0 = Instant::now();
        loop {
            // SAFETY: reading properties of objects this thread owns.
            let (status, ready) = unsafe { (self.writer.status(), input.isReadyForMoreMediaData()) };
            if status != AVAssetWriterStatus::Writing {
                return Err(reason(&self.writer));
            }
            if ready {
                return Ok(true);
            }
            if t0.elapsed() >= limit {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn reason(writer: &AVAssetWriter) -> String {
    // SAFETY: reading a property of a valid object.
    let error = unsafe { writer.error() };
    match error {
        // the error a full disk ends in, in words that say what to do
        Some(e) if [-11823, 28, 640].contains(&e.code()) => "the disk is full".into(),
        Some(e) => format!("the movie file could not be written: {}", e.localizedDescription()),
        None => "the movie file could not be written".into(),
    }
}

fn float_format(channels: u32) -> Result<CFRetained<CMFormatDescription>, String> {
    let bytes = 4 * channels;
    let mut asbd = AudioStreamBasicDescription {
        mSampleRate: f64::from(RATE),
        mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
        mBytesPerPacket: bytes,
        mFramesPerPacket: 1,
        mBytesPerFrame: bytes,
        mChannelsPerFrame: channels,
        mBitsPerChannel: 32,
        mReserved: 0,
    };
    let mut raw: *const CMFormatDescription = std::ptr::null();
    // SAFETY: `asbd` is a valid description that is copied, there is no layout, cookie or
    // extension, and `raw` is a valid out-pointer.
    let status =
        unsafe { CMAudioFormatDescriptionCreate(None, NonNull::from(&mut asbd), 0, std::ptr::null(), 0, std::ptr::null(), None, NonNull::from(&mut raw)) };
    let raw = NonNull::new(raw.cast_mut()).filter(|_| status == 0).ok_or_else(|| format!("cannot describe the sound format ({status})"))?;
    // SAFETY: the description is returned retained (+1).
    Ok(unsafe { CFRetained::from_raw(raw) })
}

/// A sample buffer with a copy of `samples` (interleaved), starting at sample `start`.
fn sample_buffer(track: &SoundTrack, start: i64, samples: &[f32]) -> Result<CFRetained<CMSampleBuffer>, String> {
    let bytes = std::mem::size_of_val(samples);
    let frames = samples.len() / track.channels.max(1) as usize;
    let source = NonNull::new(samples.as_ptr().cast_mut().cast::<c_void>()).filter(|_| frames > 0).ok_or("no sound to write")?;
    let mut block: *mut CMBlockBuffer = std::ptr::null_mut();
    // SAFETY: with a null memory block CoreMedia allocates `bytes` bytes itself (at once, by the
    // flag); `block` is a valid out-pointer.
    let status = unsafe {
        CMBlockBuffer::create_with_memory_block(
            None,
            std::ptr::null_mut(),
            bytes,
            None,
            std::ptr::null(),
            0,
            bytes,
            kCMBlockBufferAssureMemoryNowFlag,
            NonNull::from(&mut block),
        )
    };
    let block = NonNull::new(block).filter(|_| status == 0).ok_or_else(|| format!("cannot allocate a sound buffer ({status})"))?;
    // SAFETY: the block is returned retained (+1).
    let block = unsafe { CFRetained::from_raw(block) };
    // SAFETY: `source` points to `bytes` readable bytes, the length of the block.
    let status = unsafe { CMBlockBuffer::replace_data_bytes(source, &block, 0, bytes) };
    if status != 0 {
        return Err(format!("cannot fill a sound buffer ({status})"));
    }
    let mut out: *mut CMSampleBuffer = std::ptr::null_mut();
    // SAFETY: the block holds `frames` packets of the described constant-size format, so no packet
    // descriptions are needed; the data is ready, so there is no callback; `out` is a valid
    // out-pointer.
    let status = unsafe {
        CMAudioSampleBufferCreateWithPacketDescriptions(
            None,
            Some(&block),
            true,
            None,
            std::ptr::null_mut(),
            &track.format,
            frames as isize,
            time(start, RATE as i32),
            std::ptr::null(),
            NonNull::from(&mut out),
        )
    };
    let out = NonNull::new(out).filter(|_| status == 0).ok_or_else(|| format!("cannot make a sound buffer ({status})"))?;
    // SAFETY: the sample buffer is returned retained (+1).
    Ok(unsafe { CFRetained::from_raw(out) })
}

impl Writer for MovieWriter {
    type Picture = PixelBuffer;

    fn picture(&mut self, slot: i64, picture: &PixelBuffer) -> Result<bool, String> {
        autoreleasepool(|_| {
            if !self.ready(&self.video, self.patience)? {
                return Ok(false);
            }
            let at = time(slot, self.fps);
            // SAFETY: the input is attached to a writer that is writing and is ready, times rise
            // (the recorder counts them up), and the buffer is retained by the caller. An
            // exception, should the writer fail in between, is caught.
            let ok = guarded("writing a picture", || unsafe { self.adaptor.appendPixelBuffer_withPresentationTime(picture.buffer(), at) })?;
            if ok { Ok(true) } else { Err(reason(&self.writer)) }
        })
    }

    fn sound(&mut self, track: usize, start: i64, samples: &[f32]) -> Result<(), String> {
        autoreleasepool(|_| {
            let track = self.sound.get(track).ok_or("no such sound track")?;
            let buffer = sample_buffer(track, start, samples)?;
            // sound is small: the encoder being busy is the only reason to wait, and losing some is
            // worse than waiting a little longer
            if !self.ready(&track.input, self.patience.max(Duration::from_secs(3)))? {
                return Err("the disk cannot keep up with the recording".into());
            }
            // SAFETY: as for pictures; the sample buffer matches the input's media type.
            let ok = guarded("writing sound", || unsafe { track.input.appendSampleBuffer(&buffer) })?;
            if ok { Ok(()) } else { Err(reason(&self.writer)) }
        })
    }

    fn finish(&mut self, slots: i64) -> Result<(), String> {
        autoreleasepool(|_| {
            // SAFETY: reading a property of an object this thread owns.
            if unsafe { self.writer.status() } != AVAssetWriterStatus::Writing {
                return Err(reason(&self.writer));
            }
            let (done, finished) = mpsc::channel::<()>();
            let handler = RcBlock::new(move || {
                let _ = done.send(());
            });
            guarded("completing the movie file", || {
                // SAFETY: the writer is writing, no more samples follow, and the block may be
                // called from any thread: it only sends on a channel.
                unsafe {
                    self.video.markAsFinished();
                    for t in &self.sound {
                        t.input.markAsFinished();
                    }
                    self.writer.endSessionAtSourceTime(time(slots, self.fps));
                    self.writer.finishWritingWithCompletionHandler(&handler);
                }
            })?;
            if finished.recv_timeout(FINISH_LIMIT).is_err() {
                return Err("completing the movie file took too long".into());
            }
            // SAFETY: as above.
            if unsafe { self.writer.status() } == AVAssetWriterStatus::Completed { Ok(()) } else { Err(reason(&self.writer)) }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exception_becomes_an_error() {
        assert_eq!(guarded("counting", || 7), Ok(7));
        let e = guarded("asking an array", || {
            let empty = objc2_foundation::NSArray::<NSString>::new();
            // SAFETY: the selector and types are right; the index is out of range, which raises.
            let _: *mut AnyObject = unsafe { objc2::msg_send![&*empty, objectAtIndex: 5usize] };
        });
        assert!(e.unwrap_err().starts_with("asking an array failed: "));
    }

    #[test]
    fn a_place_that_cannot_be_written_is_reported() {
        let plan = super::super::synthetic::plan("/nonexistent-folder/x.mov", 320, 240, 30);
        assert!(MovieWriter::new(&plan, Duration::from_secs(1)).is_err());
    }
}
