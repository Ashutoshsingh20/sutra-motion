//! What the engine asks of the host: to find the things and the people in one picture.
//!
//! The desktop app and the command line install the system's own ([`Segmenter`], from
//! `filmcraft-platform`); tests install made-up ones whose answers are known. Nothing here keeps
//! anything between pictures: following a subject through a clip is [`super::follow`]'s work.

pub use filmcraft_render::matte::Matte;

/// An upright picture, 8-bit R, G, B, A for each pixel, row by row.
#[derive(Clone, Copy)]
pub struct Picture<'a> {
    pub w: usize,
    pub h: usize,
    pub rgba: &'a [u8],
}

impl Picture<'_> {
    /// Whether there are as many bytes as its size asks for.
    pub fn is_sound(&self) -> bool {
        self.w > 0 && self.h > 0 && self.w.checked_mul(self.h).and_then(|n| n.checked_mul(4)) == Some(self.rgba.len())
    }
}

/// Where each separate thing in a picture is: 0 for the background, else the thing's number. It
/// covers the whole picture, usually with fewer pixels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ObjectMap {
    pub w: usize,
    pub h: usize,
    pub label: Vec<u8>,
}

impl ObjectMap {
    /// The number of the thing at a place given as fractions (0..1) of the picture's size.
    pub fn at(&self, fx: f64, fy: f64) -> u8 {
        if !(0.0..1.0).contains(&fx) || !(0.0..1.0).contains(&fy) {
            return 0;
        }
        let (x, y) = ((fx * self.w as f64) as usize, (fy * self.h as f64) as usize);
        self.label.get(y * self.w + x).copied().unwrap_or(0)
    }
}

/// The things found in one picture.
pub trait Found {
    fn map(&self) -> &ObjectMap;
    /// One matte, as large as the picture that was given, of the things with these numbers together.
    fn matte(&self, numbers: &[u8]) -> Result<Matte, String>;
}

/// What this computer can do. Each `Err` is the reason shown to the user.
#[derive(Clone, Debug, PartialEq)]
pub struct Support {
    pub objects: Result<(), String>,
    pub people: Result<(), String>,
}

impl Support {
    pub fn none(why: &str) -> Self {
        Self { objects: Err(why.to_string()), people: Err(why.to_string()) }
    }
}

/// Finds things and people in pictures, on this computer.
pub trait Segmenter: Send + Sync {
    /// Try both kinds on a made-up picture. The first call may take seconds, so it is made off the
    /// interface's thread.
    fn check(&self) -> Support;
    fn objects(&self, picture: Picture) -> Result<Box<dyn Found>, String>;
    /// One matte of every person in the picture (empty when there is nobody).
    fn people(&self, picture: Picture) -> Result<Matte, String>;
}
