//! Mattes on disk: one file for each subject, in `<media cache>/Subject Masks/`.
//!
//! The file's name is its key ([`filmcraft_render::matte::key`]): the media file's content, the
//! kind of subject and the picks. Which part of the media was analysed is kept inside the file, one
//! record for each picture with the time it is shown for, so a clip that is trimmed out later has
//! only its new pictures analysed, and an analysis that was stopped goes on where it was. Records
//! are only ever added at the end; one that was cut short by a crash is dropped when the file is
//! opened, and a later record for a picture replaces the earlier one.
//!
//! [`Store::matte`] is what the renderer reads: the matte of a picture, its edge steadied with the
//! pictures before and after it, or, where the subject was lost for a few pictures only, the
//! nearest one moved to where it should be.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use filmcraft_render::matte::{Matte, MatteSource};
use filmcraft_time::Tick;
use rayon::prelude::*;

use super::follow::Doubt;

/// The media cache subfolder that holds mattes.
pub const FOLDER: &str = "Subject Masks";

const MAGIC: &[u8; 8] = b"SMMATTE1";
/// Longest side of a stored matte.
pub const LONGEST: usize = 1920;
/// Bytes of a record before its picture.
const HEAD: usize = 8 + 8 + 1 + 12 + 4 + 4;
/// A record's picture never takes more than this.
const MAX_PICTURE: usize = 32 << 20;
/// Pictures in a row for which a lost subject is filled in from its neighbours.
pub const FILL: usize = 6;
/// Finished and raw mattes kept in memory for one subject.
const KEEP: usize = 10;

/// What is known about one picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Record {
    /// The media time it is shown from, and until.
    pub from: Tick,
    pub to: Tick,
    pub doubt: Option<Doubt>,
    /// The middle of the subject and its area, in matte pixels; `None` when nothing is covered.
    pub middle: Option<([f32; 2], f32)>,
    at: u64,
    len: u32,
}

fn doubt_code(d: Option<Doubt>) -> u8 {
    match d {
        None => 0,
        Some(Doubt::NotFound) => 1,
        Some(Doubt::Covered) => 2,
        Some(Doubt::Joined) => 3,
    }
}

fn doubt_of(code: u8) -> Option<Option<Doubt>> {
    Some(match code {
        0 => None,
        1 => Some(Doubt::NotFound),
        2 => Some(Doubt::Covered),
        3 => Some(Doubt::Joined),
        _ => return None,
    })
}

fn check(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(*b)).wrapping_mul(0x0100_0193))
}

/// A few most recently used mattes.
#[derive(Default)]
struct Recent(Vec<(i64, Arc<Matte>)>);

impl Recent {
    fn get(&mut self, k: i64) -> Option<Arc<Matte>> {
        let i = self.0.iter().position(|e| e.0 == k)?;
        let e = self.0.remove(i);
        self.0.push(e);
        self.0.last().map(|e| e.1.clone())
    }
    fn put(&mut self, k: i64, m: Arc<Matte>) {
        self.0.retain(|e| e.0 != k);
        if self.0.len() >= KEEP {
            self.0.remove(0);
        }
        self.0.push((k, m));
    }
}

/// The mattes of one subject.
pub struct Store {
    pub path: PathBuf,
    size: (usize, usize),
    file: Mutex<File>,
    index: RwLock<BTreeMap<i64, Record>>,
    /// Where the next record goes. Files only grow, so it also tells one state of one from another.
    end: AtomicU64,
    raw: Mutex<Recent>,
    ready: Mutex<Recent>,
    writing: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `<media cache>/Subject Masks`.
pub fn dir(cache: &Path) -> PathBuf {
    cache.join(FOLDER)
}

pub fn path_of(cache: &Path, key: &str) -> PathBuf {
    dir(cache).join(format!("{key}.mattes"))
}

impl Store {
    /// A new, empty file for mattes of this size.
    pub fn create(path: &Path, size: (usize, usize)) -> std::io::Result<Self> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut file = File::options().read(true).write(true).create(true).truncate(true).open(path)?;
        let mut head = MAGIC.to_vec();
        head.extend((size.0 as u32).to_le_bytes());
        head.extend((size.1 as u32).to_le_bytes());
        file.write_all(&head)?;
        Ok(Self::with(path, size, file, BTreeMap::new(), head.len() as u64))
    }

    fn with(path: &Path, size: (usize, usize), file: File, index: BTreeMap<i64, Record>, end: u64) -> Self {
        Self {
            path: path.to_path_buf(),
            size,
            file: Mutex::new(file),
            index: RwLock::new(index),
            end: AtomicU64::new(end),
            raw: Mutex::default(),
            ready: Mutex::default(),
            writing: AtomicBool::new(false),
        }
    }

    /// The mattes at `path`; `None` when there is no sound file.
    pub fn open(path: &Path) -> Option<Self> {
        // only a plain file: a link leads elsewhere
        if !std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file()) {
            return None;
        }
        let file = File::options().read(true).write(true).open(path).or_else(|_| File::open(path)).ok()?;
        let len = file.metadata().ok()?.len();
        let mut r = std::io::BufReader::new(&file);
        let mut head = [0u8; 16];
        r.read_exact(&mut head).ok()?;
        let word = |i: usize| head.get(i..i + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes);
        let size = (word(8)? as usize, word(12)? as usize);
        if &head[..8] != MAGIC || !(1..=LONGEST).contains(&size.0) || !(1..=LONGEST).contains(&size.1) {
            return None;
        }
        let mut index = BTreeMap::new();
        let mut at = head.len() as u64;
        let mut one = [0u8; HEAD];
        while r.read_exact(&mut one).is_ok() {
            let Some(rec) = parse(&one, at + HEAD as u64) else { break };
            if rec.at + u64::from(rec.len) > len || r.seek_relative(i64::from(rec.len)).is_err() {
                break;
            }
            index.insert(rec.from.0, rec);
            at = rec.at + u64::from(rec.len);
        }
        drop(r);
        // keep what is in use out of the way of "delete what was not used for a while"
        let _ = file.set_modified(std::time::SystemTime::now());
        Some(Self::with(path, size, file, index, at))
    }

    pub fn size(&self) -> (usize, usize) {
        self.size
    }

    /// Whether the file is still where it was, so that it counts as being in the cache.
    pub fn exists(&self) -> bool {
        self.path.is_file()
    }

    fn index(&self) -> std::sync::RwLockReadGuard<'_, BTreeMap<i64, Record>> {
        self.index.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Only one analysis writes at a time. `None` while another one does, in this app or another.
    pub fn write(self: &Arc<Self>) -> Option<Writer> {
        if self.writing.swap(true, Ordering::AcqRel) {
            return None;
        }
        if lock(&self.file).try_lock().is_err() {
            self.writing.store(false, Ordering::Release);
            return None;
        }
        Some(Writer(self.clone()))
    }

    /// Every record that is shown in `from..to`, in time order.
    pub fn records(&self, from: Tick, to: Tick) -> Vec<Record> {
        let index = self.index();
        let first = index.range(..=from.0).next_back().filter(|(_, r)| r.to > from).map(|(k, _)| *k).unwrap_or(from.0);
        index.range(first..to.0.max(first)).map(|(_, r)| *r).collect()
    }

    /// The stretches of `from..to` no picture was analysed for.
    pub fn missing(&self, from: Tick, to: Tick) -> Vec<(Tick, Tick)> {
        let mut out = Vec::new();
        let mut at = from;
        for r in self.records(from, to) {
            if r.from > at {
                out.push((at, r.from));
            }
            at = at.max(r.to);
        }
        if at < to {
            out.push((at, to));
        }
        out
    }

    /// The matte of a picture as it was cut out.
    pub fn raw(&self, r: &Record) -> Option<Arc<Matte>> {
        if r.middle.is_none() {
            return Some(Arc::new(Matte::empty(self.size.0, self.size.1)));
        }
        if let Some(m) = lock(&self.raw).get(r.at as i64) {
            return Some(m);
        }
        let mut bytes = vec![0u8; r.len as usize];
        {
            let mut f = lock(&self.file);
            f.seek(SeekFrom::Start(r.at)).ok()?;
            f.read_exact(&mut bytes).ok()?;
        }
        let m = Arc::new(unpack(&bytes, self.size)?);
        lock(&self.raw).put(r.at as i64, m.clone());
        Some(m)
    }

    fn neighbours(&self, r: &Record) -> [Option<Record>; 2] {
        let index = self.index();
        let before = index.range(..r.from.0).next_back().map(|(_, b)| *b).filter(|b| b.to == r.from);
        let after = index.get(&r.to.0).copied();
        [before, after].map(|n| n.filter(|n| n.middle.is_some() && n.doubt != Some(Doubt::NotFound)))
    }

    /// The nearest picture before and after `r` in which the subject was found, if there are both
    /// and no more than [`FILL`] pictures lie between.
    fn around(&self, r: &Record) -> Option<(Record, Record)> {
        let index = self.index();
        let found = |x: &Record| x.middle.is_some() && x.doubt != Some(Doubt::NotFound);
        let (mut a, mut b, mut n) = (*r, *r, 1);
        while !found(&a) {
            a = index.range(..a.from.0).next_back().map(|(_, x)| *x).filter(|x| x.to == a.from)?;
            n += 1;
        }
        while !found(&b) {
            b = *index.get(&b.to.0)?;
            n += 1;
        }
        (n - 2 <= FILL).then_some((a, b))
    }

    fn finished(&self, r: &Record) -> Option<Matte> {
        if r.doubt == Some(Doubt::NotFound) {
            let Some((a, b)) = self.around(r) else { return Some(Matte::empty(self.size.0, self.size.1)) };
            let k = (r.from - a.from).0 as f32 / (b.from - a.from).0.max(1) as f32;
            let (Some((pa, _)), Some((pb, _))) = (a.middle, b.middle) else { return None };
            let here = [pa[0] + (pb[0] - pa[0]) * k, pa[1] + (pb[1] - pa[1]) * k];
            let (near, from) = if k < 0.5 { (a, pa) } else { (b, pb) };
            return Some(self.raw(&near)?.moved(here[0] - from[0], here[1] - from[1]));
        }
        let own = self.raw(r)?;
        let Some((here, area)) = r.middle else { return Some(Matte::clone(&own)) };
        let mut others = Vec::new();
        for n in self.neighbours(r).into_iter().flatten() {
            let Some((there, size)) = n.middle else { continue };
            if (0.85..1.18).contains(&(size / area.max(1.0))) {
                others.push((self.raw(&n)?, [here[0] - there[0], here[1] - there[1]]));
            }
        }
        Some(steadied(&own, &others))
    }
}

impl MatteSource for Store {
    fn matte(&self, media_time: Tick) -> Option<Arc<Matte>> {
        let r = self.records(media_time, media_time + Tick(1)).first().copied()?;
        if let Some(m) = lock(&self.ready).get(r.from.0) {
            return Some(m);
        }
        let before = self.stamp();
        let m = Arc::new(self.finished(&r)?);
        // a neighbour that arrived meanwhile would have changed it
        if self.stamp() == before {
            lock(&self.ready).put(r.from.0, m.clone());
        }
        Some(m)
    }
    fn stamp(&self) -> u64 {
        self.end.load(Ordering::Acquire)
    }
}

/// Matte pixels an edge may be off its neighbours' for them to have a say in it.
const AGREE: f32 = 3.0;

/// `own` with its edge moved to the average of itself and its neighbours', each brought to where
/// the subject is now. A neighbour whose edge is further off (a moving arm) is not listened to
/// there, so nothing trails behind; the edge keeps its own softness.
fn steadied(own: &Matte, others: &[(Arc<Matte>, [f32; 2])]) -> Matte {
    let mut out = own.clone();
    if others.is_empty() {
        return out;
    }
    let field = own.field();
    out.px.par_chunks_mut(own.w).enumerate().for_each(|(y, row)| {
        for (x, p) in row.iter_mut().enumerate() {
            let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
            let sd = field.sample(cx, cy);
            if sd.abs() > 2.0 * AGREE + 6.0 {
                continue;
            }
            let mut push = 0.0;
            for (m, by) in others {
                let d = m.field().sample(cx - by[0], cy - by[1]) - sd;
                let k = 1.0 - (d / AGREE) * (d / AGREE);
                if k > 0.0 {
                    push += d * k * k;
                }
            }
            push /= (others.len() + 1) as f32;
            if push.abs() > 0.02 {
                let (gx, gy) = field.inward(cx, cy);
                *p = (own.sample(cx + gx * push, cy + gy * push) * 255.0 + 0.5) as u8;
            }
        }
    });
    out
}

/// The one that adds records.
pub struct Writer(Arc<Store>);

impl Drop for Writer {
    fn drop(&mut self) {
        let _ = lock(&self.0.file).unlock();
        self.0.writing.store(false, Ordering::Release);
    }
}

/// A matte made ready to be written, which takes longer than writing it.
pub struct Packed {
    size: (usize, usize),
    middle: Option<([f32; 2], f32)>,
    picture: Vec<u8>,
}

impl Packed {
    pub fn new(matte: &Matte) -> std::io::Result<Self> {
        let middle = matte.middle();
        Ok(Self { size: (matte.w, matte.h), middle, picture: if middle.is_some() { pack(matte)? } else { Vec::new() } })
    }
    /// Whether it covers anything.
    pub fn covers(&self) -> bool {
        self.middle.is_some()
    }
}

impl Writer {
    pub fn store(&self) -> &Arc<Store> {
        &self.0
    }
    /// Keep `matte` as the picture shown in `from..to`.
    pub fn add(&self, from: Tick, to: Tick, matte: &Packed, doubt: Option<Doubt>) -> std::io::Result<()> {
        let s = &self.0;
        if matte.size != s.size || to <= from {
            return Err(std::io::Error::other("a matte of another size"));
        }
        let at = s.end.load(Ordering::Acquire);
        let rec = Record { from, to, doubt, middle: matte.middle, at: at + HEAD as u64, len: matte.picture.len() as u32 };
        let mut bytes = write_head(&rec);
        bytes.extend_from_slice(&matte.picture);
        {
            let mut f = lock(&s.file);
            f.seek(SeekFrom::Start(at))?;
            f.write_all(&bytes)?;
        }
        s.index.write().unwrap_or_else(PoisonError::into_inner).insert(from.0, rec);
        s.end.store(at + bytes.len() as u64, Ordering::Release);
        // the pictures beside it are steadied, or filled in, with it
        lock(&s.ready).0.clear();
        Ok(())
    }
}

fn write_head(r: &Record) -> Vec<u8> {
    let mut b = Vec::with_capacity(HEAD);
    b.extend(r.from.0.to_le_bytes());
    b.extend(r.to.0.to_le_bytes());
    b.push(doubt_code(r.doubt));
    let ([x, y], area) = r.middle.unwrap_or_default();
    for v in [x, y, area] {
        b.extend(v.to_le_bytes());
    }
    b.extend(r.len.to_le_bytes());
    b.extend(check(&b).to_le_bytes());
    b
}

fn parse(b: &[u8; HEAD], at: u64) -> Option<Record> {
    let word = |i: usize| b.get(i..i + 4).and_then(|x| x.try_into().ok()).map(u32::from_le_bytes);
    let long = |i: usize| b.get(i..i + 8).and_then(|x| x.try_into().ok()).map(i64::from_le_bytes);
    if word(HEAD - 4)? != check(b.get(..HEAD - 4)?) {
        return None;
    }
    let real = |i: usize| word(i).map(f32::from_bits).filter(|v| v.is_finite());
    let (from, to, len) = (Tick(long(0)?), Tick(long(8)?), word(29)?);
    let middle = ([real(17)?, real(21)?], real(25)?);
    (to > from && len as usize <= MAX_PICTURE).then_some(Record { from, to, doubt: doubt_of(b[16])?, middle: (middle.1 > 0.0).then_some(middle), at, len })
}

/// Most of a matte is all or nothing: runs of either, then deflate over what is left.
fn pack(m: &Matte) -> std::io::Result<Vec<u8>> {
    let mut out = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut plain = Vec::with_capacity(m.w * 2);
    let px = &m.px;
    let mut i = 0;
    while i < px.len() {
        let v = px[i];
        let same = px[i..].iter().take(u16::MAX as usize).take_while(|p| **p == v).count();
        if same >= 4 {
            // 0, how many, what
            plain.push(0);
            plain.extend((same as u16).to_le_bytes());
            plain.push(v);
            i += same;
        } else {
            // how many, then as they are
            let mut n = same;
            while n < 255 && i + n < px.len() && !px[i + n..].iter().take(4).all(|p| *p == px[i + n]) {
                n += 1;
            }
            plain.push(n as u8);
            plain.extend_from_slice(&px[i..i + n]);
            i += n;
        }
    }
    out.write_all(&plain)?;
    out.finish()
}

fn unpack(bytes: &[u8], (w, h): (usize, usize)) -> Option<Matte> {
    let n = w.checked_mul(h)?;
    let mut plain = Vec::new();
    // no matte needs more than this many bytes of runs
    flate2::read::DeflateDecoder::new(bytes).take(2 * n as u64 + 16).read_to_end(&mut plain).ok()?;
    let mut px = Vec::with_capacity(n);
    let mut i = 0;
    while let Some(&k) = plain.get(i) {
        if k == 0 {
            let run = usize::from(u16::from_le_bytes([*plain.get(i + 1)?, *plain.get(i + 2)?]));
            if px.len() + run > n {
                return None;
            }
            px.resize(px.len() + run, *plain.get(i + 3)?);
            i += 4;
        } else {
            let k = usize::from(k);
            if px.len() + k > n {
                return None;
            }
            px.extend_from_slice(plain.get(i + 1..i + 1 + k)?);
            i += 1 + k;
        }
    }
    Matte::new(w, h, px)
}
