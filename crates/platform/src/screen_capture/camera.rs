//! The camera, through an `AVCaptureSession` of its own: the pictures of a movie recorded beside the screen's, or alone.
//! They arrive with capture times on the system's clock, like the screen's and the microphone's.

use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send, sel};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceInput, AVCaptureOutput, AVCaptureSession, AVCaptureSessionPreset,
    AVCaptureSessionPreset1280x720, AVCaptureSessionPreset1920x1080, AVCaptureSessionPresetHigh, AVCaptureVideoDataOutput,
    AVCaptureVideoDataOutputSampleBufferDelegate, AVMediaTypeVideo,
};
use objc2_core_foundation::CFString;
use objc2_core_media::{CMClock, CMSampleBuffer, CMSyncConvertTime, CMVideoFormatDescriptionGetDimensions};
use objc2_core_video::{kCVPixelBufferHeightKey, kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey};
use objc2_foundation::{NSDictionary, NSNumber, NSString};

use filmcraft_engine::capture::{CameraInfo, CapturePlan, Permission};

use super::microphone::Microphone;
use super::pixel::{NV12_VIDEO, PixelBuffer};
use super::recorder::{Event, Inbox, Source};

/// The largest picture recorded: more would cost the encoder what the screen needs.
const LARGEST: (i32, i32) = (1920, 1080);

/// Whether this app may use the camera. Never asks.
pub fn permission() -> Permission {
    // SAFETY: reading an immutable framework constant.
    let Some(video) = (unsafe { AVMediaTypeVideo }) else { return Permission::Denied };
    // SAFETY: a class method that only reads the recorded decision.
    match unsafe { AVCaptureDevice::authorizationStatusForMediaType(video) } {
        AVAuthorizationStatus::Authorized => Permission::Granted,
        AVAuthorizationStatus::NotDetermined => Permission::NotAsked,
        _ => Permission::Denied,
    }
}

/// Show the system's camera prompt. The answer shows in [`permission`].
#[cfg(not(test))]
pub fn request() -> Result<(), String> {
    // SAFETY: reading an immutable framework constant.
    let video = unsafe { AVMediaTypeVideo }.ok_or("this system has no camera support")?;
    let answered = block2::RcBlock::new(|granted: objc2::runtime::Bool| log::info!("camera access: {}", if granted.as_bool() { "allowed" } else { "refused" }));
    // SAFETY: the block takes the BOOL the method documents, is copied by it and only logs.
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(video, &answered) };
    Ok(())
}

/// The recorded size for a camera whose formats have these sizes: its largest one within [`LARGEST`], widescreen before
/// the squarer ones cameras also offer, with even sides.
fn best_size(sizes: impl Iterator<Item = (i32, i32)>) -> (u32, u32) {
    let wide = |(w, h): (i32, i32)| i64::from(w) * 9 >= i64::from(h) * 16;
    let best = sizes.filter(|(w, h)| *w >= 320 && *h >= 240 && *w <= LARGEST.0 && *h <= LARGEST.1).max_by_key(|s| (wide(*s), i64::from(s.0) * i64::from(s.1)));
    let (w, h) = best.unwrap_or((1280, 720));
    (w.unsigned_abs() & !1, h.unsigned_abs() & !1)
}

/// The cameras, the system's default first. Listing them needs no permission and opens none.
pub fn list() -> Vec<CameraInfo> {
    // SAFETY: reading an immutable framework constant.
    let Some(video) = (unsafe { AVMediaTypeVideo }) else { return Vec::new() };
    // SAFETY: class methods returning devices, of which only names, ids and format sizes are read. (The list is
    // deprecated for the discovery session, whose device types differ between macOS versions.)
    #[allow(deprecated)]
    unsafe {
        let first = AVCaptureDevice::defaultDeviceWithMediaType(video).map(|d| d.uniqueID().to_string());
        let mut found: Vec<CameraInfo> = AVCaptureDevice::devicesWithMediaType(video)
            .iter()
            .map(|d| {
                let sizes =
                    d.formats().iter().map(|f| CMVideoFormatDescriptionGetDimensions(&f.formatDescription())).map(|s| (s.width, s.height)).collect::<Vec<_>>();
                let (width, height) = best_size(sizes.into_iter());
                CameraInfo { id: d.uniqueID().to_string(), name: d.localizedName().to_string(), width, height }
            })
            .collect();
        found.sort_by_key(|c| Some(&c.id) != first.as_ref());
        found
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
    #[name = "SutraCameraOutput"]
    #[ivars = Ivars]
    struct Output;

    unsafe impl NSObjectProtocol for Output {}

    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for Output {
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
        // SAFETY: a valid sample buffer, and two valid clocks: the function takes either a clock or a timebase.
        let at = unsafe { CMSyncConvertTime(sample.presentation_time_stamp(), v.clock.as_ref(), CMClock::host_time_clock().as_ref()) };
        // SAFETY: a valid sample buffer; the picture comes back retained.
        let picture = unsafe { sample.image_buffer() };
        let (Some(at), Some(picture)) = (super::nanoseconds(at), picture) else { return };
        v.inbox.deliver(at, super::host_time(), Event::Picture { picture: PixelBuffer::new(picture), screen: None });
    }
}

/// An open camera; dropping it closes it, and its light goes out.
struct Camera {
    session: Retained<AVCaptureSession>,
    output: Retained<AVCaptureVideoDataOutput>,
    _delegate: Retained<Output>,
    _microphone: Option<Microphone>,
}

/// Open the camera of `plan` for its movie, with the microphone when the plan records it. The caller checked the
/// permissions: opening a device without one would make the system ask.
pub fn open(plan: &CapturePlan, inbox: Inbox<PixelBuffer>) -> Result<Box<dyn Source>, String> {
    if permission() != Permission::Granted {
        return Err("camera access is not allowed".into());
    }
    let camera = plan.camera.as_ref().ok_or("no camera was chosen")?;
    let microphone = plan.microphone.as_ref().map(|id| Microphone::open(id, inbox.clone())).transpose()?;
    // SAFETY: plain AVFoundation set-up on objects created here: input and output are added only after the session said
    // it takes them, the settings hold the number types the keys document, and the delegate outlives the output (both
    // are owned by the returned value, whose Drop stops the session and clears the delegate).
    unsafe {
        let device = AVCaptureDevice::deviceWithUniqueID(&NSString::from_str(&camera.id)).ok_or("the chosen camera is not connected")?;
        let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&device).map_err(|e| e.localizedDescription().to_string())?;
        let session = AVCaptureSession::new();
        if !session.canAddInput(&input) {
            return Err("the camera cannot be used".into());
        }
        session.addInput(&input);
        let full = plan.height > 720;
        let presets: [&AVCaptureSessionPreset; 3] = if full {
            [AVCaptureSessionPreset1920x1080, AVCaptureSessionPreset1280x720, AVCaptureSessionPresetHigh]
        } else {
            [AVCaptureSessionPreset1280x720, AVCaptureSessionPresetHigh, AVCaptureSessionPresetHigh]
        };
        if let Some(preset) = presets.into_iter().find(|p| session.canSetSessionPreset(p)) {
            session.setSessionPreset(preset);
        }
        let output = AVCaptureVideoDataOutput::new();
        let key = |k: &CFString| NSString::from_str(&k.to_string());
        let keys = [key(kCVPixelBufferPixelFormatTypeKey), key(kCVPixelBufferWidthKey), key(kCVPixelBufferHeightKey)];
        let values = [NSNumber::new_u32(NV12_VIDEO), NSNumber::new_u32(plan.width), NSNumber::new_u32(plan.height)];
        let settings: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_retained_objects(
            &keys.each_ref().map(|k| &**k),
            &values.map(|v| Retained::into_super(Retained::into_super(Retained::into_super(v)))),
        );
        output.setVideoSettings(Some(&settings));
        output.setAlwaysDiscardsLateVideoFrames(true);
        if !session.canAddOutput(&output) {
            return Err("the camera cannot be recorded".into());
        }
        session.addOutput(&output);
        // `synchronizationClock` replaced `masterClock` in macOS 12.3
        let clock: Option<Retained<CMClock>> =
            if session.respondsToSelector(sel!(synchronizationClock)) { session.synchronizationClock() } else { msg_send![&*session, masterClock] };
        let clock = clock.unwrap_or_else(|| CMClock::host_time_clock().into());
        let delegate = Output::new(Ivars { inbox, clock });
        let queue = dispatch2::DispatchQueue::new("screen-recorder.camera", None);
        output.setSampleBufferDelegate_queue(Some(ProtocolObject::from_ref(&*delegate)), Some(&queue));
        session.startRunning();
        Ok(Box::new(Camera { session, output, _delegate: delegate, _microphone: microphone }))
    }
}

impl Source for Camera {
    fn now(&self) -> i64 {
        super::host_time()
    }
    fn set_pointer(&mut self, _: bool) {}
}

impl Drop for Camera {
    fn drop(&mut self) {
        // SAFETY: both objects are valid; `stopRunning` returns once no more samples are taken, and after the delegate
        // is cleared none is delivered.
        unsafe {
            self.session.stopRunning();
            self.output.setSampleBufferDelegate_queue(None::<&ProtocolObject<dyn AVCaptureVideoDataOutputSampleBufferDelegate>>, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_camera_records_at_its_largest_widescreen_size_within_full_hd() {
        assert_eq!(best_size([(640, 480), (1920, 1080), (3840, 2160), (1552, 1552)].into_iter()), (1920, 1080));
        assert_eq!(best_size([(1600, 1200), (1280, 720)].into_iter()), (1280, 720), "widescreen first");
        assert_eq!(best_size([(640, 480)].into_iter()), (640, 480));
        assert_eq!(best_size([(4032, 3024)].into_iter()), (1280, 720), "nothing small enough: the system scales");
    }

    /// The Mac's own list: names and ids are there, sizes are usable, and nothing was opened or asked for.
    #[test]
    fn the_cameras_of_this_mac_are_listed_without_opening_one() {
        let before = permission();
        for c in list() {
            assert!(!c.id.is_empty() && !c.name.is_empty(), "{c:?}");
            assert!(c.width >= 320 && c.height >= 240 && c.width % 2 == 0 && c.height % 2 == 0, "{c:?}");
        }
        assert_eq!(permission(), before);
    }
}
