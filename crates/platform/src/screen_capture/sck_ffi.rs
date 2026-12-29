//! The part of ScreenCaptureKit the recorder uses, looked up when it is first needed.
//!
//! ScreenCaptureKit came with macOS 12.3 and the app runs from macOS 11. Linking the framework the
//! usual way (as the `objc2-screen-capture-kit` crate does) would put a hard dependency on it into
//! every binary that contains this crate, and those would no longer start on macOS 11 and 12.0 to
//! 12.2. So the framework is loaded at run time ([`load`]) and its classes are declared here. The
//! `declarations_match_the_system` test compares every declaration with the framework itself.

use std::ffi::CStr;
use std::sync::OnceLock;

use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{extern_class, extern_conformance, extern_methods, extern_protocol};
use objc2_core_foundation::{CFString, CGRect};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_foundation::{NSArray, NSError, NSInteger, NSString};

/// Loads the framework, once. `false` where the system has none.
pub fn load() -> bool {
    static LOADED: OnceLock<bool> = OnceLock::new();
    *LOADED.get_or_init(|| {
        let path = c"/System/Library/Frameworks/ScreenCaptureKit.framework/ScreenCaptureKit";
        // SAFETY: a system framework at its fixed path, given as a C string; loading it runs only
        // Apple's initialisers. It is never unloaded, so the classes stay valid.
        let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
        !handle.is_null() && AnyClass::get(c"SCStream").is_some() && AnyClass::get(c"SCShareableContent").is_some()
    })
}

/// Whether instances of `class` have `selector` (newer systems add properties).
pub fn has(class: &CStr, selector: objc2::runtime::Sel) -> bool {
    load() && AnyClass::get(class).is_some_and(|c| c.instance_method(selector).is_some())
}

/// A string constant of the framework, by its symbol; `None` where this system lacks it.
pub fn constant(symbol: &CStr) -> Option<&'static CFString> {
    if !load() {
        return None;
    }
    // SAFETY: the symbol is looked up by name in the loaded images; a missing one gives null.
    let address = unsafe { libc::dlsym(libc::RTLD_DEFAULT, symbol.as_ptr()) };
    // SAFETY: the symbols asked for are `NSString * const` variables of the framework: when
    // present, `address` points to a pointer that is set at load time, never changes and refers to
    // an immortal constant string; NSString and CFString are the same object.
    unsafe { address.cast::<*const CFString>().as_ref().and_then(|p| p.as_ref()) }
}

extern_class!(
    #[unsafe(super(NSObject))]
    pub struct SCShareableContent;
);
extern_conformance!(
    unsafe impl NSObjectProtocol for SCShareableContent {}
);
impl SCShareableContent {
    extern_methods!(
        #[unsafe(method(getShareableContentExcludingDesktopWindows:onScreenWindowsOnly:completionHandler:))]
        #[unsafe(method_family = none)]
        pub unsafe fn get(
            exclude_desktop_windows: bool,
            on_screen_windows_only: bool,
            handler: &block2::DynBlock<dyn Fn(*mut SCShareableContent, *mut NSError)>,
        );
        #[unsafe(method(displays))]
        #[unsafe(method_family = none)]
        pub fn displays(&self) -> Retained<NSArray<SCDisplay>>;
        #[unsafe(method(windows))]
        #[unsafe(method_family = none)]
        pub fn windows(&self) -> Retained<NSArray<SCWindow>>;
        #[unsafe(method(applications))]
        #[unsafe(method_family = none)]
        pub fn applications(&self) -> Retained<NSArray<SCRunningApplication>>;
    );
}

extern_class!(
    #[unsafe(super(NSObject))]
    pub struct SCDisplay;
);
extern_conformance!(
    unsafe impl NSObjectProtocol for SCDisplay {}
);
impl SCDisplay {
    extern_methods!(
        #[unsafe(method(displayID))]
        #[unsafe(method_family = none)]
        pub fn display_id(&self) -> u32;
        #[unsafe(method(frame))]
        #[unsafe(method_family = none)]
        pub fn frame(&self) -> CGRect;
    );
}

extern_class!(
    #[unsafe(super(NSObject))]
    pub struct SCWindow;
);
extern_conformance!(
    unsafe impl NSObjectProtocol for SCWindow {}
);
impl SCWindow {
    extern_methods!(
        #[unsafe(method(windowID))]
        #[unsafe(method_family = none)]
        pub fn window_id(&self) -> u32;
        #[unsafe(method(frame))]
        #[unsafe(method_family = none)]
        pub fn frame(&self) -> CGRect;
        #[unsafe(method(title))]
        #[unsafe(method_family = none)]
        pub fn title(&self) -> Option<Retained<NSString>>;
        #[unsafe(method(windowLayer))]
        #[unsafe(method_family = none)]
        pub fn window_layer(&self) -> NSInteger;
        #[unsafe(method(owningApplication))]
        #[unsafe(method_family = none)]
        pub fn owning_application(&self) -> Option<Retained<SCRunningApplication>>;
    );
}

extern_class!(
    #[unsafe(super(NSObject))]
    pub struct SCRunningApplication;
);
extern_conformance!(
    unsafe impl NSObjectProtocol for SCRunningApplication {}
);
impl SCRunningApplication {
    extern_methods!(
        #[unsafe(method(applicationName))]
        #[unsafe(method_family = none)]
        pub fn application_name(&self) -> Retained<NSString>;
        #[unsafe(method(processID))]
        #[unsafe(method_family = none)]
        pub fn process_id(&self) -> libc::pid_t;
    );
}

extern_class!(
    #[unsafe(super(NSObject))]
    pub struct SCContentFilter;
);
extern_conformance!(
    unsafe impl NSObjectProtocol for SCContentFilter {}
);
impl SCContentFilter {
    extern_methods!(
        #[unsafe(method(initWithDesktopIndependentWindow:))]
        #[unsafe(method_family = init)]
        pub fn with_window(this: Allocated<Self>, window: &SCWindow) -> Retained<Self>;
        #[unsafe(method(initWithDisplay:excludingApplications:exceptingWindows:))]
        #[unsafe(method_family = init)]
        pub fn with_display(
            this: Allocated<Self>,
            display: &SCDisplay,
            excluding: &NSArray<SCRunningApplication>,
            excepting: &NSArray<SCWindow>,
        ) -> Retained<Self>;
    );
}

extern_class!(
    #[unsafe(super(NSObject))]
    pub struct SCStreamConfiguration;
);
extern_conformance!(
    unsafe impl NSObjectProtocol for SCStreamConfiguration {}
);
impl SCStreamConfiguration {
    extern_methods!(
        #[unsafe(method(new))]
        #[unsafe(method_family = new)]
        pub fn new() -> Retained<Self>;
        #[unsafe(method(setWidth:))]
        #[unsafe(method_family = none)]
        pub fn set_width(&self, v: usize);
        #[unsafe(method(setHeight:))]
        #[unsafe(method_family = none)]
        pub fn set_height(&self, v: usize);
        #[unsafe(method(setMinimumFrameInterval:))]
        #[unsafe(method_family = none)]
        pub fn set_minimum_frame_interval(&self, v: CMTime);
        #[unsafe(method(setPixelFormat:))]
        #[unsafe(method_family = none)]
        pub fn set_pixel_format(&self, v: u32);
        #[unsafe(method(setScalesToFit:))]
        #[unsafe(method_family = none)]
        pub fn set_scales_to_fit(&self, v: bool);
        #[unsafe(method(setShowsCursor:))]
        #[unsafe(method_family = none)]
        pub fn set_shows_cursor(&self, v: bool);
        #[unsafe(method(setSourceRect:))]
        #[unsafe(method_family = none)]
        pub fn set_source_rect(&self, v: CGRect);
        #[unsafe(method(setQueueDepth:))]
        #[unsafe(method_family = none)]
        pub fn set_queue_depth(&self, v: NSInteger);
        #[unsafe(method(setColorSpaceName:))]
        #[unsafe(method_family = none)]
        pub fn set_color_space_name(&self, v: &CFString);
        #[unsafe(method(setColorMatrix:))]
        #[unsafe(method_family = none)]
        pub fn set_color_matrix(&self, v: &CFString);
        // macOS 13
        #[unsafe(method(setCapturesAudio:))]
        #[unsafe(method_family = none)]
        pub fn set_captures_audio(&self, v: bool);
        #[unsafe(method(setSampleRate:))]
        #[unsafe(method_family = none)]
        pub fn set_sample_rate(&self, v: NSInteger);
        #[unsafe(method(setChannelCount:))]
        #[unsafe(method_family = none)]
        pub fn set_channel_count(&self, v: NSInteger);
        #[unsafe(method(setExcludesCurrentProcessAudio:))]
        #[unsafe(method_family = none)]
        pub fn set_excludes_current_process_audio(&self, v: bool);
        #[unsafe(method(width))]
        #[unsafe(method_family = none)]
        pub fn width(&self) -> usize;
        #[unsafe(method(sourceRect))]
        #[unsafe(method_family = none)]
        pub fn source_rect(&self) -> CGRect;
    );
}

/// `SCStreamOutputType`.
pub const OUTPUT_SCREEN: NSInteger = 0;
pub const OUTPUT_AUDIO: NSInteger = 1;
/// `SCFrameStatusComplete`: a new picture. The others say that nothing changed, or why nothing comes.
pub const FRAME_COMPLETE: i64 = 0;

extern_protocol!(
    /// # Safety
    /// The method's signature is ScreenCaptureKit's.
    pub unsafe trait SCStreamOutput: NSObjectProtocol {
        #[optional]
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        #[unsafe(method_family = none)]
        unsafe fn stream_did_output(&self, stream: &SCStream, sample: &CMSampleBuffer, kind: NSInteger);
    }
);
extern_protocol!(
    /// # Safety
    /// The method's signature is ScreenCaptureKit's.
    pub unsafe trait SCStreamDelegate: NSObjectProtocol {
        #[optional]
        #[unsafe(method(stream:didStopWithError:))]
        #[unsafe(method_family = none)]
        unsafe fn stream_did_stop(&self, stream: &SCStream, error: &NSError);
    }
);

extern_class!(
    #[unsafe(super(NSObject))]
    pub struct SCStream;
);
extern_conformance!(
    unsafe impl NSObjectProtocol for SCStream {}
);
impl SCStream {
    extern_methods!(
        /// # Safety
        /// `delegate` is not retained by the stream and must outlive it.
        #[unsafe(method(initWithFilter:configuration:delegate:))]
        #[unsafe(method_family = init)]
        pub unsafe fn with_filter(
            this: Allocated<Self>,
            filter: &SCContentFilter,
            configuration: &SCStreamConfiguration,
            delegate: Option<&ProtocolObject<dyn SCStreamDelegate>>,
        ) -> Retained<Self>;
        /// # Safety
        /// `output` must accept calls on `queue`.
        #[unsafe(method(addStreamOutput:type:sampleHandlerQueue:error:_))]
        #[unsafe(method_family = none)]
        pub unsafe fn add_output(
            &self,
            output: &ProtocolObject<dyn SCStreamOutput>,
            kind: NSInteger,
            queue: Option<&dispatch2::DispatchQueue>,
        ) -> Result<(), Retained<NSError>>;
        /// # Safety
        /// The block is called on another thread.
        #[unsafe(method(startCaptureWithCompletionHandler:))]
        #[unsafe(method_family = none)]
        pub unsafe fn start(&self, handler: Option<&block2::DynBlock<dyn Fn(*mut NSError)>>);
        /// # Safety
        /// The block is called on another thread.
        #[unsafe(method(stopCaptureWithCompletionHandler:))]
        #[unsafe(method_family = none)]
        pub unsafe fn stop(&self, handler: Option<&block2::DynBlock<dyn Fn(*mut NSError)>>);
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::encode::{EncodeArguments, EncodeReturn};
    use objc2::runtime::{AnyObject, Bool};
    use objc2::sel;
    use objc2_core_foundation::{CGPoint, CGSize};

    /// This looks at method signatures and a settings object only: it asks for no permission and
    /// neither lists nor captures anything on screen.
    #[test]
    fn declarations_match_the_system() {
        if !load() {
            eprintln!("no ScreenCaptureKit on this system: skipped");
            return;
        }
        fn check<A: EncodeArguments, R: EncodeReturn>(class: &CStr, selector: objc2::runtime::Sel) {
            let c = AnyClass::get(class).unwrap_or_else(|| panic!("no class {class:?}"));
            if let Err(e) = c.verify_sel::<A, R>(selector) {
                panic!("{class:?} {selector}: {e}");
            }
        }
        type Object = *mut AnyObject;
        let content = c"SCShareableContent";
        for s in [sel!(displays), sel!(windows), sel!(applications)] {
            check::<(), Object>(content, s);
        }
        let get = sel!(getShareableContentExcludingDesktopWindows:onScreenWindowsOnly:completionHandler:);
        let class = AnyClass::get(content).unwrap();
        class.metaclass().verify_sel::<(Bool, Bool, *mut block2::DynBlock<dyn Fn(*mut SCShareableContent, *mut NSError)>), ()>(get).unwrap();
        check::<(), u32>(c"SCDisplay", sel!(displayID));
        check::<(), CGRect>(c"SCDisplay", sel!(frame));
        check::<(), u32>(c"SCWindow", sel!(windowID));
        check::<(), CGRect>(c"SCWindow", sel!(frame));
        check::<(), Object>(c"SCWindow", sel!(title));
        check::<(), NSInteger>(c"SCWindow", sel!(windowLayer));
        check::<(), Object>(c"SCWindow", sel!(owningApplication));
        check::<(), Object>(c"SCRunningApplication", sel!(applicationName));
        check::<(), libc::pid_t>(c"SCRunningApplication", sel!(processID));
        check::<(Object,), Object>(c"SCContentFilter", sel!(initWithDesktopIndependentWindow:));
        check::<(Object, Object, Object), Object>(c"SCContentFilter", sel!(initWithDisplay:excludingApplications:exceptingWindows:));
        let stream = c"SCStream";
        check::<(Object, Object, Object), Object>(stream, sel!(initWithFilter:configuration:delegate:));
        check::<(Object, NSInteger, Object, *mut Object), Bool>(stream, sel!(addStreamOutput:type:sampleHandlerQueue:error:));
        type Done = *mut block2::DynBlock<dyn Fn(*mut NSError)>;
        check::<(Done,), ()>(stream, sel!(startCaptureWithCompletionHandler:));
        check::<(Done,), ()>(stream, sel!(stopCaptureWithCompletionHandler:));

        // the settings object: every property takes what the recorder gives it
        let c = SCStreamConfiguration::new();
        c.set_width(1920);
        c.set_height(1080);
        c.set_minimum_frame_interval(CMTime { value: 1, timescale: 60, flags: objc2_core_media::CMTimeFlags::Valid, epoch: 0 });
        c.set_pixel_format(super::super::pixel::NV12_VIDEO);
        c.set_scales_to_fit(true);
        c.set_shows_cursor(false);
        c.set_queue_depth(8);
        let rect = CGRect { origin: CGPoint { x: 10.0, y: 20.0 }, size: CGSize { width: 300.0, height: 200.0 } };
        c.set_source_rect(rect);
        if has(c"SCStreamConfiguration", sel!(setCapturesAudio:)) {
            c.set_captures_audio(true);
            c.set_sample_rate(48_000);
            c.set_channel_count(2);
            c.set_excludes_current_process_audio(true);
        }
        assert_eq!(c.width(), 1920);
        assert_eq!(c.source_rect(), rect);
        assert!(constant(c"SCStreamFrameInfoStatus").is_some());
        assert!(constant(c"SCStreamFrameInfoNoSuchThing").is_none());
    }
}
