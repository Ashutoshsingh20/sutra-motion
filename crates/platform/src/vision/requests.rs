//! The two Vision requests: separate foreground objects, and people.

use std::sync::{Mutex, PoisonError};

use filmcraft_engine::smart_mask::segment::{Found, Matte, ObjectMap, Picture, Segmenter, Support};
use objc2::rc::{Retained, autoreleasepool};
use objc2::{AnyThread, ClassType};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSMutableIndexSet};
use objc2_vision::{
    VNGenerateForegroundInstanceMaskRequest, VNGeneratePersonSegmentationRequest, VNGeneratePersonSegmentationRequestQualityLevel, VNImageRequestHandler,
    VNInstanceMaskObservation, VNRequest,
};

use super::{pixels, sample};

pub(super) fn said(what: &str, e: &NSError) -> String {
    format!("{what}: {}", e.localizedDescription())
}

/// A handler for one picture.
pub(super) fn handler(picture: Picture) -> Result<Retained<VNImageRequestHandler>, String> {
    let buffer = pixels::from_rgba(picture)?;
    let options = NSDictionary::new();
    // SAFETY: the options dictionary is empty, so its value type does not matter; the handler
    // retains the buffer, which nothing writes to after this.
    Ok(unsafe { VNImageRequestHandler::initWithCVPixelBuffer_options(VNImageRequestHandler::alloc(), &buffer, &options) })
}

pub(super) fn perform(handler: &VNImageRequestHandler, request: &VNRequest) -> Result<(), String> {
    handler.performRequests_error(&NSArray::from_slice(&[request])).map_err(|e| said("macOS could not analyse the picture", &e))
}

/// Requests for people take turns. On macOS 27.3 a program that ran several at once died inside
/// `+[VNGenerateSemanticSegmentationCompoundRequest detectorTypeForSemanticSegmentationRequest]`, which releases
/// something the other threads were using. In turn, a picture takes about half as long again.
static PEOPLE: Mutex<()> = Mutex::new(());

/// Vision's answer for one picture. It stays on the thread that asked.
struct Objects {
    map: ObjectMap,
    size: (usize, usize),
    seen: Option<(Retained<VNInstanceMaskObservation>, Retained<VNImageRequestHandler>)>,
}

impl Found for Objects {
    fn map(&self) -> &ObjectMap {
        &self.map
    }
    fn matte(&self, numbers: &[u8]) -> Result<Matte, String> {
        let Some((seen, handler)) = self.seen.as_ref().filter(|_| !numbers.is_empty()) else {
            return Ok(Matte::empty(self.size.0, self.size.1));
        };
        autoreleasepool(|_| {
            let which = NSMutableIndexSet::new();
            for &n in numbers {
                // an unknown number would make Vision raise an exception
                if n == 0 || !self.map.label.contains(&n) {
                    return Err("that object is not in the picture".into());
                }
                which.addIndex(usize::from(n));
            }
            // SAFETY: the observation came from a request this handler performed, and the set holds
            // only numbers of objects it found.
            let buffer = unsafe { seen.generateScaledMaskForImageForInstances_fromRequestHandler_error(&which, handler) }
                .map_err(|e| said("macOS could not cut the object out", &e))?;
            pixels::to_matte(&buffer)
        })
    }
}

/// The system's Vision framework.
pub struct Vision;

impl Vision {
    fn try_objects(&self) -> Result<(), String> {
        let (w, h, rgba) = sample::picture();
        self.objects(Picture { w, h, rgba: &rgba }).map(|_| ())
    }
    fn try_people(&self) -> Result<(), String> {
        let (w, h, rgba) = sample::picture();
        self.people(Picture { w, h, rgba: &rgba }).map(|_| ())
    }
}

impl Segmenter for Vision {
    fn check(&self) -> Support {
        Support { objects: self.try_objects(), people: self.try_people() }
    }

    fn objects(&self, picture: Picture) -> Result<Box<dyn Found>, String> {
        autoreleasepool(|_| {
            let size = (picture.w, picture.h);
            let handler = handler(picture)?;
            // SAFETY: a plain initialiser.
            let request = unsafe { VNGenerateForegroundInstanceMaskRequest::new() };
            perform(&handler, request.as_super().as_super())?;
            // SAFETY: reading the results of a request that was performed and is no longer running.
            let seen = unsafe { request.results() }.and_then(|r| r.firstObject());
            // no result: there is nothing in front of the background
            let Some(seen) = seen else {
                return Ok(Box::new(Objects { map: ObjectMap { w: 1, h: 1, label: vec![0] }, size, seen: None }) as Box<dyn Found>);
            };
            // SAFETY: the observation is retained by `seen`.
            let labels = unsafe { seen.instanceMask() };
            let map = pixels::to_map(&labels)?;
            Ok(Box::new(Objects { map, size, seen: Some((seen, handler)) }) as Box<dyn Found>)
        })
    }

    fn people(&self, picture: Picture) -> Result<Matte, String> {
        autoreleasepool(|_| {
            let (w, h) = (picture.w, picture.h);
            let handler = handler(picture)?;
            // SAFETY: a plain initialiser, and two settings documented for it.
            let request = unsafe {
                let r = VNGeneratePersonSegmentationRequest::new();
                r.setQualityLevel(VNGeneratePersonSegmentationRequestQualityLevel::Accurate);
                r.setOutputPixelFormat(pixels::GRAY8);
                r
            };
            {
                let _turn = PEOPLE.lock().unwrap_or_else(PoisonError::into_inner);
                perform(&handler, request.as_super().as_super())?;
            }
            // SAFETY: reading the results of a request that was performed and is no longer running.
            let seen = unsafe { request.results() }.and_then(|r| r.firstObject());
            let Some(seen) = seen else { return Ok(Matte::empty(w, h)) };
            // SAFETY: the observation is retained by `seen`.
            let people = unsafe { seen.pixelBuffer() };
            pixels::to_matte(&people)
        })
    }
}
