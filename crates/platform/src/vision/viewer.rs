//! What is in a picture, for the engine's footage search: things and scenes, writing, and a print to compare looks with.

use filmcraft_engine::media_search::{Seen, Sight, Viewer};
use filmcraft_engine::smart_mask::segment::Picture;
use objc2::ClassType;
use objc2::rc::autoreleasepool;
use objc2_foundation::NSArray;
use objc2_vision::{
    VNClassifyImageRequest, VNDetectFaceRectanglesRequest, VNDetectHumanRectanglesRequest, VNElementType, VNGenerateAttentionBasedSaliencyImageRequest,
    VNGenerateImageFeaturePrintRequest, VNGenerateObjectnessBasedSaliencyImageRequest, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel,
};

use super::requests::{handler, said};

/// The most labels kept for a picture; Vision names over a thousand, nearly all of them at next to nothing.
const LABELS: usize = 24;
/// The most lines of writing kept for a picture.
const LINES: usize = 24;
/// Writing Vision is less sure of than this is left out.
const READABLE: f32 = 0.5;

/// The system's Vision framework, looking at whole pictures.
pub struct Look;

impl Viewer for Look {
    fn subjects(&self, picture: Picture) -> Result<Vec<Seen>, String> {
        autoreleasepool(|_| subjects(picture))
    }

    fn look(&self, picture: Picture) -> Result<Sight, String> {
        autoreleasepool(|_| {
            let handler = handler(picture)?;
            // SAFETY: plain initialisers, and two settings documented for the text request.
            let (scene, text, print) = unsafe {
                let text = VNRecognizeTextRequest::new();
                text.setRecognitionLevel(VNRequestTextRecognitionLevel::Fast);
                text.setUsesLanguageCorrection(false);
                (VNClassifyImageRequest::new(), text, VNGenerateImageFeaturePrintRequest::new())
            };
            // One at a time: a model that does not work on this Mac takes nothing from the others. (The accurate text
            // model fails on some, after more than a minute of trying; the fast one is what is used.)
            let done = |request: &VNRequest| {
                handler.performRequests_error(&NSArray::from_slice(&[request])).map_err(|e| said("macOS could not look at the picture", &e))
            };
            let (scene_done, text_done, print_done) = (done(scene.as_super().as_super()), done(text.as_super().as_super()), done(print.as_super().as_super()));
            if let (Err(e), Err(_), Err(_)) = (&scene_done, &text_done, &print_done) {
                return Err(e.clone());
            }
            let mut sight = Sight::default();
            // SAFETY: reading the results of requests that were performed and are no longer running; every observation
            // is retained by the arrays while it is read.
            unsafe {
                for seen in scene.results().iter().flat_map(|r| r.iter()) {
                    let sure = seen.confidence();
                    if sure > 0.05 {
                        // `sunset_sunrise`: two words to search for
                        sight.labels.push((seen.identifier().to_string().replace('_', " "), sure));
                    }
                }
                for line in text.results().iter().flat_map(|r| r.iter()) {
                    if let Some(best) = line.topCandidates(1).firstObject().filter(|b| b.confidence() >= READABLE) {
                        sight.text.push(best.string().to_string());
                    }
                }
                if let Some(seen) = print.results().and_then(|r| r.firstObject())
                    && seen.elementType() == VNElementType::Float
                {
                    let bytes = seen.data().to_vec();
                    sight.print = bytes.as_chunks::<4>().0.iter().map(|b| f32::from_ne_bytes(*b)).collect();
                    if sight.print.len() != seen.elementCount() {
                        sight.print.clear();
                    }
                }
            }
            sight.labels.sort_by(|a, b| b.1.total_cmp(&a.1));
            sight.labels.truncate(LABELS);
            sight.text.truncate(LINES);
            Ok(sight)
        })
    }
}

/// How much a box matters: by its size, so that somebody near counts more than somebody far away. Vision measures from
/// the bottom left.
fn seen(b: objc2_core_foundation::CGRect, weight: f64) -> Option<Seen> {
    let (w, h) = (b.size.width, b.size.height);
    let good = [b.origin.x, b.origin.y, w, h].iter().all(|v| v.is_finite()) && w > 0.0 && h > 0.0;
    good.then(|| Seen { x: b.origin.x + w / 2.0, y: 1.0 - (b.origin.y + h / 2.0), w, h, weight: weight * (w * h).sqrt() })
}

/// People and faces, else the things that stand out, else where the eye goes. Vision outlines a thing closely; where the
/// eye goes is a wide area whose middle can be a quarter of the picture away from what is looked at.
fn subjects(picture: Picture) -> Result<Vec<Seen>, String> {
    let handler = handler(picture)?;
    let done =
        |request: &VNRequest| handler.performRequests_error(&NSArray::from_slice(&[request])).map_err(|e| said("macOS could not look at the picture", &e));
    // SAFETY: plain initialisers of requests without options.
    let (people, faces) = unsafe { (VNDetectHumanRectanglesRequest::new(), VNDetectFaceRectanglesRequest::new()) };
    // SAFETY: as above.
    let (things, eye) = unsafe { (VNGenerateObjectnessBasedSaliencyImageRequest::new(), VNGenerateAttentionBasedSaliencyImageRequest::new()) };
    let (a, b) = (done(people.as_super().as_super()), done(faces.as_super().as_super()));
    let mut out: Vec<Seen> = Vec::new();
    // SAFETY: reading the results of requests that were performed and are no longer running; the observations are
    // retained by the arrays while they are read.
    unsafe {
        out.extend(people.results().iter().flat_map(|r| r.iter()).filter_map(|o| seen(o.boundingBox(), f64::from(o.confidence()))));
        out.extend(faces.results().iter().flat_map(|r| r.iter()).filter_map(|o| seen(o.boundingBox(), 2.0 * f64::from(o.confidence()))));
    }
    if !out.is_empty() {
        return Ok(out);
    }
    let c = done(things.as_super().as_super());
    // SAFETY: as above.
    unsafe {
        let boxes = things.results().and_then(|r| r.firstObject()).and_then(|o| o.salientObjects());
        out.extend(boxes.iter().flat_map(|r| r.iter()).filter_map(|o| seen(o.boundingBox(), f64::from(o.confidence()))));
    }
    if !out.is_empty() {
        return Ok(out);
    }
    let d = done(eye.as_super().as_super());
    // SAFETY: as above.
    unsafe {
        let boxes = eye.results().and_then(|r| r.firstObject()).and_then(|o| o.salientObjects());
        out.extend(boxes.iter().flat_map(|r| r.iter()).filter_map(|o| seen(o.boundingBox(), f64::from(o.confidence()))));
    }
    match (a, b, c, d) {
        (Err(e), Err(_), Err(_), Err(_)) => Err(e),
        _ => Ok(out),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture of `w` × `h` where `at` gives each pixel's colour.
    fn drawn(w: usize, h: usize, at: impl Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
        (0..w * h)
            .flat_map(|i| {
                let [r, g, b] = at(i % w, i / w);
                [r, g, b, 255]
            })
            .collect()
    }

    /// Vision itself: a bright ball on a plain ground stands out, and it is found where it is.
    #[test]
    fn the_thing_that_stands_out_is_found_in_its_place() {
        let (w, h) = (480, 270);
        let ball = |x: usize, y: usize| (x as f64 - 380.0).powi(2) + (y as f64 - 80.0).powi(2) < 40.0f64.powi(2);
        let rgba = drawn(w, h, |x, y| if ball(x, y) { [250, 210, 40] } else { [40, 60, 70] });
        let seen = Look.subjects(Picture { w, h, rgba: &rgba }).unwrap();
        let main = seen.iter().max_by(|a, b| a.weight.total_cmp(&b.weight)).expect("something stands out");
        assert!((main.x - 380.0 / 480.0).abs() < 0.05 && (main.y - 80.0 / 270.0).abs() < 0.05, "{seen:?}");
    }

    /// Vision itself names what a picture shows. Which words it uses is Apple's; that there are some, surest first, is ours.
    #[test]
    fn a_picture_gets_labels_with_the_surest_first() {
        let (w, h) = (320, 200);
        let sky = drawn(w, h, |_, y| if y < 120 { [90, 150, 230] } else { [30, 110, 40] });
        let seen = Look.look(Picture { w, h, rgba: &sky }).unwrap();
        assert!(!seen.labels.is_empty() && seen.labels.windows(2).all(|p| p[0].1 >= p[1].1), "{:?}", seen.labels);
        assert!(seen.labels.iter().all(|(name, _)| !name.contains('_')), "{:?}", seen.labels);
    }

    /// Vision itself: a print comes back, and a picture is more like a slightly shifted copy than like another one.
    #[test]
    fn pictures_that_look_alike_have_similar_prints() {
        let (w, h) = (320, 200);
        let checks = |shift: usize| drawn(w, h, move |x, y| if ((x + shift) / 40 + y / 40) % 2 == 0 { [230, 40, 40] } else { [250, 240, 230] });
        let sky = drawn(w, h, |_, y| [20, (y / 2) as u8 + 60, 200 - (y / 3) as u8]);
        let look = |rgba: &[u8]| Look.look(Picture { w, h, rgba }).unwrap().print;
        let (a, b, c) = (look(&checks(0)), look(&checks(6)), look(&sky));
        assert!(a.len() >= 256 && a.len() == b.len(), "{} numbers", a.len());
        let alike = |x: &[f32], y: &[f32]| {
            let dot = |p: &[f32], q: &[f32]| p.iter().zip(q).map(|(a, b)| a * b).sum::<f32>();
            dot(x, y) / (dot(x, x) * dot(y, y)).sqrt()
        };
        assert!(alike(&a, &b) > alike(&a, &c) + 0.1, "{} against {}", alike(&a, &b), alike(&a, &c));
    }
}
