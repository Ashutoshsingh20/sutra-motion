//! What the renderer sees of the OpenFX plug-ins on this Mac.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use filmcraft_color::{linear_to_srgb, srgb_to_linear};
use filmcraft_project::effect::plugin;
use filmcraft_render::image::Image;
use filmcraft_render::video_plugins::{Job, PluginError, VideoPluginDescription, VideoPluginHost, VideoPluginInfo};
use rayon::prelude::*;

use super::memory::Shared;
use super::params::{self, Entry};
use super::service::{Ask, Class, Classes, Described, Needs, Size};
use crate::plugin_process::{self as process, Fault, Helper, Refusal};
use crate::plugin_shelf::{Found, Listed, Shelf};

/// More folders to look in, separated by colons: the variable of the OpenFX standard.
pub const PATH_VARIABLE: &str = "OFX_PLUGIN_PATH";
/// Longest to wait for a file or a plug-in to describe itself.
const DESCRIBE_LIMIT: Duration = Duration::from_secs(30);
/// Longest to wait for the first search to come across a plug-in that is needed now.
const SEARCH_LIMIT: Duration = Duration::from_secs(60);
const LIST_WAIT: Duration = Duration::from_millis(150);
const RESCAN_WAIT: Duration = Duration::from_secs(10);
/// Longest to wait for a picture, for the monitor and for an export.
const PICTURE_LIMIT: Duration = Duration::from_secs(20);
const EXPORT_LIMIT: Duration = Duration::from_secs(300);
/// Pictures start at an address that every kind of fast code can take.
const ALIGN: usize = 4096;

impl Listed for Class {
    const SUFFIX: &'static str = ".ofx.bundle";
    const WHAT: &'static str = "OpenFX";

    fn id(&self) -> String {
        plugin::video_effect_id(&self.name, self.major)
    }
    fn order(&self) -> (String, String) {
        (self.group.to_lowercase(), self.label.to_lowercase())
    }
    fn read(path: &std::path::Path) -> Result<(Vec<Self>, Option<String>), String> {
        let ask = process::Ask::OpenFx(Ask::Classes { path: path.to_owned() });
        let c: Classes = Helper::start().and_then(|mut h| h.ask(&ask, &[], &mut Vec::new(), DESCRIBE_LIMIT)).map_err(Fault::sentence)?;
        let others = c.others.iter().map(|(name, why)| format!("{name} {why}")).collect::<Vec<_>>().join("; ");
        Ok((c.usable, (!others.is_empty()).then(|| format!("holds plug-ins that are not offered: {others}"))))
    }
}

/// The folder of the standard, and those of [`PATH_VARIABLE`].
fn folders() -> Vec<PathBuf> {
    let extra = std::env::var_os(PATH_VARIABLE).map(|v| std::env::split_paths(&v).filter(|p| !p.as_os_str().is_empty()).collect::<Vec<_>>());
    extra.unwrap_or_default().into_iter().chain(["/Library/OFX/Plugins".into()]).collect()
}

/// The OpenFX filters on this Mac.
pub struct OpenFx {
    shelf: Shelf<Class>,
    /// What is known about the plug-ins that were opened, or why one could not be. An error counts until
    /// somebody asks for the description again, or it would be opened anew for every picture.
    tables: Mutex<HashMap<String, Result<Arc<Vec<Entry>>, PluginError>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Default for OpenFx {
    fn default() -> Self {
        let kept = filmcraft_engine::autosave::default_data_dir().map(|d| d.join("OpenFX Plug-ins.json"));
        Self::new(folders(), kept)
    }
}

/// Make the OpenFX plug-ins on this Mac available as effects (once, when the program starts).
pub fn register() {
    filmcraft_render::video_plugins::set_host(Some(Arc::new(OpenFx::default())));
}

fn info(f: &Found<Class>) -> VideoPluginInfo {
    let c = &f.item;
    VideoPluginInfo { id: c.id(), name: c.label.clone(), version: format!("{}.{}", c.major, c.minor), group: c.group.clone() }
}

fn key(f: &Found<Class>) -> String {
    format!("ofx:{}", f.path.display())
}

/// One picture for the plug-in: display-referred, premultiplied, from the bottom row up.
fn write(img: &Image, slot: &mut [u8], pixel: usize) {
    let (w, h) = (img.w, img.h);
    slot[..w * h * pixel].par_chunks_mut(w * pixel).enumerate().for_each(|(y, row)| {
        let from = &img.px[(h - 1 - y) * w * 4..][..w * 4];
        for (p, out) in from.as_chunks::<4>().0.iter().zip(row.chunks_exact_mut(pixel)) {
            let a = p[3].clamp(0.0, 1.0);
            let part = |c: f32| if a > 0.0 { linear_to_srgb((c / a).max(0.0)) * a } else { 0.0 };
            let v = [part(p[0]), part(p[1]), part(p[2]), a];
            match pixel {
                16 => v.iter().zip(out.as_chunks_mut::<4>().0).for_each(|(v, o)| *o = v.to_le_bytes()),
                8 => v.iter().zip(out.as_chunks_mut::<2>().0).for_each(|(v, o)| *o = ((v.min(1.0) * 65_535.0 + 0.5) as u16).to_le_bytes()),
                _ => v.iter().zip(out).for_each(|(v, o)| *o = (v.min(1.0) * 255.0 + 0.5) as u8),
            }
        }
    });
}

/// The reverse of [`write`].
fn read(slot: &[u8], (w, h): (usize, usize), pixel: usize) -> Image {
    let mut img = Image::new(w, h);
    img.px.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
        let from = &slot[(h - 1 - y) * w * pixel..][..w * pixel];
        for (o, p) in row.as_chunks_mut::<4>().0.iter_mut().zip(from.chunks_exact(pixel)) {
            let v: [f32; 4] = std::array::from_fn(|i| match pixel {
                16 => f32::from_le_bytes([p[i * 4], p[i * 4 + 1], p[i * 4 + 2], p[i * 4 + 3]]),
                8 => f32::from(u16::from_le_bytes([p[i * 2], p[i * 2 + 1]])) / 65_535.0,
                _ => f32::from(p[i]) / 255.0,
            });
            // `clamp` keeps what is not a number, so a broken picture is noticed
            let a = v[3].clamp(0.0, 1.0);
            let part = |c: f32| if a > 0.0 { srgb_to_linear(if c < 0.0 { 0.0 } else { c / a }) * a } else { 0.0 * v[3] };
            *o = [part(v[0]), part(v[1]), part(v[2]), a];
        }
    });
    img
}

impl OpenFx {
    /// `kept`: a file to remember the plug-ins in.
    pub fn new(folders: Vec<PathBuf>, kept: Option<PathBuf>) -> Self {
        Self { shelf: Shelf::new(folders, kept), tables: Mutex::default() }
    }

    fn find(&self, id: &str) -> Result<Found<Class>, PluginError> {
        self.shelf.look(false);
        self.shelf.find(id, SEARCH_LIMIT).ok_or(PluginError::Missing)
    }

    /// Open a plug-in to learn its parameters.
    fn open(&self, f: &Found<Class>) -> Result<(VideoPluginDescription, Vec<Entry>), PluginError> {
        let mut h = process::lend(&key(f)).map_or_else(Helper::start, Ok)?;
        let ask = Ask::Describe { path: f.path.clone(), name: f.item.name.clone(), major: f.item.major };
        let d: Described = h.ask(&process::Ask::OpenFx(ask), &[], &mut Vec::new(), DESCRIBE_LIMIT)?;
        process::give_back(&key(f), h);
        let (params, entries, left_out) = params::table(&d.params);
        Ok((VideoPluginDescription { info: info(f), params, left_out, temporal: d.temporal }, entries))
    }

    fn table(&self, id: &str) -> Result<Arc<Vec<Entry>>, PluginError> {
        if let Some(t) = lock(&self.tables).get(id).cloned() {
            return t;
        }
        self.describe(id)?;
        lock(&self.tables).get(id).cloned().unwrap_or(Err(PluginError::Missing))
    }

    fn picture(&self, f: &Found<Class>, table: &[Entry], job: &Job, h: &mut Helper) -> Result<Option<Image>, Fault> {
        let wait = if job.offline { EXPORT_LIMIT } else { PICTURE_LIMIT };
        let (img, now) = (job.input, job.seconds * job.frame_rate);
        let too_large = || Fault::Refused(Refusal::Unsupported("the picture is too large for it".into()));
        let side = |n: usize| u32::try_from(n).map_err(|_| too_large());
        let about = Size { width: side(img.w)?, height: side(img.h)?, scale: job.scale, length: (job.length * job.frame_rate).max(1.0), rate: job.frame_rate };
        let sets = table.iter().filter_map(|e| e.set(job)).collect();
        let ask = Ask::Prepare { path: f.path.clone(), name: f.item.name.clone(), major: f.item.major, about, time: now, sets };
        let needs: Needs = h.ask(&process::Ask::OpenFx(ask), &[], &mut Vec::new(), wait)?;
        let Some(frames) = needs.frames else { return Ok(None) };
        let picture = img.w.checked_mul(img.h).and_then(|n| n.checked_mul(needs.pixel)).ok_or_else(too_large)?;
        let slot = picture.next_multiple_of(ALIGN);
        let bytes = slot.checked_mul(frames.len() + 2).ok_or_else(too_large)?;
        if h.memory.as_ref().is_none_or(|m| m.len() < bytes) {
            h.memory = None;
            let made = Shared::create(bytes).map_err(|e| Fault::Refused(Refusal::Failed(format!("there is no memory for its pictures: {e}"))))?;
            h.memory = Some(made);
        }
        let Some(memory) = h.memory.as_mut() else { return Err(too_large()) };
        // what the plug-in does not draw is transparent, and never what was there before
        memory.bytes()[..slot].fill(0);
        write(img, &mut memory.bytes()[slot..2 * slot], needs.pixel);
        for (n, t) in frames.iter().enumerate() {
            // before its start and after its end a clip stands still
            let held = t.clamp(0.0, (about.length - 1.0).max(0.0));
            let other = (job.frame)((held - now) / job.frame_rate).filter(|i| (i.w, i.h) == (img.w, img.h));
            write(other.as_ref().unwrap_or(img), &mut memory.bytes()[(n + 2) * slot..][..slot], needs.pixel);
        }
        let (name, len) = (memory.name().to_owned(), memory.len());
        let ask = Ask::Render { memory: name, bytes: len, slot, time: now, frames };
        h.ask::<()>(&process::Ask::OpenFx(ask), &[], &mut Vec::new(), wait)?;
        let Some(memory) = h.memory.as_mut() else { return Err(too_large()) };
        Ok(Some(read(&memory.bytes()[..slot], (img.w, img.h), needs.pixel)))
    }
}

impl VideoPluginHost for OpenFx {
    fn list(&self) -> Vec<VideoPluginInfo> {
        self.shelf.look(false);
        self.shelf.wait_once(LIST_WAIT);
        self.shelf.list().iter().map(info).collect()
    }

    fn rescan(&self) -> Vec<VideoPluginInfo> {
        self.shelf.wait(RESCAN_WAIT);
        process::dismiss_idle();
        lock(&self.tables).clear();
        self.shelf.look(true);
        self.shelf.wait(RESCAN_WAIT);
        self.shelf.list().iter().map(info).collect()
    }

    fn searching(&self) -> bool {
        self.shelf.busy()
    }

    fn unreadable(&self) -> Vec<(String, String)> {
        self.shelf.unreadable().into_iter().map(|(p, why)| (p.display().to_string(), why)).collect()
    }

    fn describe(&self, id: &str) -> Result<VideoPluginDescription, PluginError> {
        let f = self.find(id)?;
        let d = self.open(&f);
        let known = d.as_ref().map(|d| Arc::new(d.1.clone())).map_err(Clone::clone);
        lock(&self.tables).insert(id.to_owned(), known);
        d.map(|d| d.0)
    }

    /// Several pictures are made at once by as many helpers: each has a process to itself, which is
    /// safe for plug-ins that are not made for it.
    fn render(&self, job: &Job) -> Result<Option<Image>, PluginError> {
        let (f, table) = (self.find(&job.effect.effect)?, self.table(&job.effect.effect)?);
        let mut tries = 0;
        loop {
            let mut h = process::lend(&key(&f)).map_or_else(Helper::start, Ok)?;
            tries += 1;
            match self.picture(&f, &table, job, &mut h) {
                Ok(image) => {
                    process::give_back(&key(&f), h);
                    return Ok(image);
                }
                // once more with a new helper: the crash may have been the picture before
                Err(Fault::Crashed) if tries < 2 => {}
                Err(e) => {
                    if matches!(e, Fault::Refused(_)) {
                        process::give_back(&key(&f), h);
                    }
                    return Err(e.into());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_survives_the_way_there_and_back_and_stands_on_its_feet() {
        let mut img = Image::new(5, 3);
        for (i, p) in img.px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let a = [1.0, 0.5, 0.0][i % 3];
            *p = [0.02 * i as f32 * a, 0.5 * a, 1.0 * a, a];
        }
        for (pixel, close) in [(16, 1e-5), (8, 1e-4), (4, 2e-2)] {
            let mut slot = vec![0u8; 5 * 3 * pixel];
            write(&img, &mut slot, pixel);
            let back = read(&slot, (5, 3), pixel);
            let worst = back.px.iter().zip(&img.px).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(worst < close, "{pixel} bytes: off by {worst}");
            // the first bytes are the bottom left pixel
            let first = &img.px[2 * 5 * 4..][..4];
            assert_eq!(slot[..pixel].iter().all(|b| *b == 0), first[3] == 0.0);
        }
        // more than white stays more than white where the picture can hold it
        img.px[0..4].copy_from_slice(&[4.0, 4.0, 4.0, 1.0]);
        let mut slot = vec![0u8; 5 * 3 * 16];
        write(&img, &mut slot, 16);
        assert!((read(&slot, (5, 3), 16).px[0] - 4.0).abs() < 1e-3);
    }
}
