//! Clips replaced by a rendered file (Clip ▸ Render and Replace…).
//!
//! The record belongs to the project item of the rendered file (`Project::rendered`, keyed by the
//! item id), so every clip of that item, cut, moved or copied, can be turned back into the clip it
//! was rendered from.

use filmcraft_time::Tick;
use serde::{Deserialize, Serialize};

use crate::TrackItem;

/// What a rendered file was made from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RenderedClip {
    /// The clip as it was, with its effects.
    pub original: TrackItem,
    /// The timeline time, where the original stood, of the file's first frame. The file starts
    /// before the clip by the handle rendered with it.
    pub origin: Tick,
}

impl RenderedClip {
    /// The media time of the file at which the original clip starts.
    pub fn handle(&self) -> Tick {
        self.original.start - self.origin
    }
}
