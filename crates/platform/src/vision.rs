//! Cutting people and objects out of a picture with the system's own Vision framework, for the
//! engine's subject masks ([`filmcraft_engine::smart_mask`]). Everything runs on this Mac: Vision
//! brings its models with macOS, and nothing is sent or fetched.
//!
//! | module | what | `unsafe` |
//! |---|---|---|
//! | `pixels` | CoreVideo pictures in and mattes out | yes |
//! | `requests` | the two Vision requests | yes |
//! | `viewer` | what is in a picture, for searching footage | yes |
//! | `sample` | the made-up picture the support check tries them on | no |

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod pixels;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod requests;
#[cfg(target_os = "macos")]
mod sample;
#[cfg(all(test, target_os = "macos"))]
mod tests;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod viewer;

/// This Mac's viewer for searching footage. `None` on other systems.
#[cfg(target_os = "macos")]
pub fn viewer() -> Option<std::sync::Arc<dyn filmcraft_engine::media_search::Viewer>> {
    Some(std::sync::Arc::new(viewer::Look))
}
#[cfg(not(target_os = "macos"))]
pub fn viewer() -> Option<std::sync::Arc<dyn filmcraft_engine::media_search::Viewer>> {
    None
}

/// This Mac's segmenter. `None` on other systems.
#[cfg(target_os = "macos")]
pub fn segmenter() -> Option<std::sync::Arc<dyn filmcraft_engine::smart_mask::segment::Segmenter>> {
    Some(std::sync::Arc::new(requests::Vision))
}
#[cfg(not(target_os = "macos"))]
pub fn segmenter() -> Option<std::sync::Arc<dyn filmcraft_engine::smart_mask::segment::Segmenter>> {
    None
}
