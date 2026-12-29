//! The microphone, through an `AVCaptureSession` of its own, so it works the same on every macOS
//! the recorder runs on and its sound arrives with capture times.

use objc2::rc::{Allocated, Retained};
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send, sel};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureAudioDataOutput, AVCaptureAudioDataOutputSampleBufferDelegate, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceInput,
    AVCaptureOutput, AVCaptureSession, AVMediaTypeAudio,
};
use objc2_core_media::{CMClock, CMSampleBuffer, CMSyncConvertTime};
use objc2_foundation::NSString;

use filmcraft_engine::capture::{AudioKind, MicrophoneInfo, Permission};

use super::pixel::PixelBuffer;
use super::recorder::{Event, Inbox};

/// Whether this app may use the microphone. Never asks.
pub fn permission() -> Permission {
    // SAFETY: reading an immutable framework constant.
    let Some(audio) = (unsafe { AVMediaTypeAudio }) else { return Permission::Denied };
    // SAFETY: a class method that only reads the recorded decision.
    match unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) } {
        AVAuthorizationStatus::Authorized => Permission::Granted,
        AVAuthorizationStatus::NotDetermined => Permission::NotAsked,
        _ => Permission::Denied,
    }
}

/// Show the system's microphone prompt. The answer shows in [`permission`].
#[cfg(not(test))]
pub fn request() -> Result<(), String> {
    // SAFETY: reading an immutable framework constant.
    let audio = unsafe { AVMediaTypeAudio }.ok_or("this system has no sound input")?;
    let answered =
        block2::RcBlock::new(|granted: objc2::runtime::Bool| log::info!("microphone access: {}", if granted.as_bool() { "allowed" } else { "refused" }));
    // SAFETY: the block takes the BOOL the method documents, is copied by it and only logs.
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &answered) };
    Ok(())
}

/// The sound input devices. Listing them needs no permission and opens none.
pub fn list() -> Vec<MicrophoneInfo> {
    // SAFETY: reading an immutable framework constant.
    let Some(audio) = (unsafe { AVMediaTypeAudio }) else { return Vec::new() };
    // SAFETY: a class method returning an array of devices, of which only names are read.
    // (Deprecated for the discovery session, whose device types differ between macOS versions.)
    #[allow(deprecated)]
    unsafe {
        AVCaptureDevice::devicesWithMediaType(audio)
            .iter()
            .map(|d| MicrophoneInfo { id: d.uniqueID().to_string(), name: d.localizedName().to_string() })
            .collect()
    }
}

struct Ivars {
    inbox: Inbox<PixelBuffer>,
    /// The clock the session stamps its samples with.
    clock: Retained<CMClock>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class implements no Drop.
    #[unsafe(super(NSObject))]
    #[name = "SutraMicrophoneOutput"]
    #[ivars = Ivars]
    struct Output;

    unsafe impl NSObjectProtocol for Output {}

    unsafe impl AVCaptureAudioDataOutputSampleBufferDelegate for Output {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        unsafe fn received(&self, _: &AVCaptureOutput, sample: &CMSampleBuffer, _: &AVCaptureConnection) {
            // no panic may reach AVFoundation
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.take(sample)));
        }
    }
);

impl Output {
    fn new(ivars: Ivars) -> Retained<Self> {
        let this: Allocated<Self> = Self::alloc();
        let this = this.set_ivars(ivars);
        // SAFETY: NSObject's designated initialiser.
        unsafe { msg_send![super(this), init] }
    }

    fn take(&self, sample: &CMSampleBuffer) {
        let v = self.ivars();
        // SAFETY: a valid sample buffer, and two valid clocks: the function takes either a clock or
        // a timebase.
        let at = unsafe { CMSyncConvertTime(sample.presentation_time_stamp(), v.clock.as_ref(), CMClock::host_time_clock().as_ref()) };
        let (Some(at), Some(s)) = (super::nanoseconds(at), super::sound::samples(sample)) else { return };
        v.inbox.deliver(at, super::host_time(), Event::Sound { kind: AudioKind::Microphone, rate: s.rate, channels: s.channels, samples: s.data });
    }
}

/// An open microphone; dropping it closes it.
pub struct Microphone {
    session: Retained<AVCaptureSession>,
    output: Retained<AVCaptureAudioDataOutput>,
    _delegate: Retained<Output>,
}

impl Microphone {
    /// Open the device with `id` ("" = the system's default input). The caller checked the
    /// permission: opening a device without it would make the system ask.
    pub fn open(id: &str, inbox: Inbox<PixelBuffer>) -> Result<Self, String> {
        if permission() != Permission::Granted {
            return Err("microphone access is not allowed".into());
        }
        // SAFETY: plain AVFoundation set-up on objects created here: input and output are added
        // only after the session said it takes them, and the delegate outlives the output (both
        // are owned by the returned value, whose Drop stops the session and clears the delegate).
        unsafe {
            let audio = AVMediaTypeAudio.ok_or("this system has no sound input")?;
            let device =
                if id.is_empty() { AVCaptureDevice::defaultDeviceWithMediaType(audio) } else { AVCaptureDevice::deviceWithUniqueID(&NSString::from_str(id)) };
            let device = device
                .ok_or_else(|| if id.is_empty() { "there is no microphone".to_string() } else { "the chosen microphone is not connected".to_string() })?;
            let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&device).map_err(|e| e.localizedDescription().to_string())?;
            let session = AVCaptureSession::new();
            if !session.canAddInput(&input) {
                return Err("the microphone cannot be used".into());
            }
            session.addInput(&input);
            let output = AVCaptureAudioDataOutput::new();
            output.setAudioSettings(Some(&*super::writer::float_settings()?));
            if !session.canAddOutput(&output) {
                return Err("the microphone cannot be recorded".into());
            }
            session.addOutput(&output);
            // `synchronizationClock` replaced `masterClock` in macOS 12.3
            let clock: Option<Retained<CMClock>> =
                if session.respondsToSelector(sel!(synchronizationClock)) { session.synchronizationClock() } else { msg_send![&*session, masterClock] };
            let clock = clock.unwrap_or_else(|| CMClock::host_time_clock().into());
            let delegate = Output::new(Ivars { inbox, clock });
            let queue = dispatch2::DispatchQueue::new("screen-recorder.microphone", None);
            output.setSampleBufferDelegate_queue(Some(ProtocolObject::from_ref(&*delegate)), Some(&queue));
            session.startRunning();
            Ok(Self { session, output, _delegate: delegate })
        }
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        // SAFETY: both objects are valid; `stopRunning` returns once no more samples are taken, and
        // after the delegate is cleared none is delivered.
        unsafe {
            self.session.stopRunning();
            self.output.setSampleBufferDelegate_queue(None::<&ProtocolObject<dyn AVCaptureAudioDataOutputSampleBufferDelegate>>, None);
        }
    }
}
