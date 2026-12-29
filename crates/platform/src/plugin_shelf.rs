//! Which plug-ins of one system this Mac has.
//!
//! What a file holds is only known once it is loaded, which is slow and can go wrong, so it happens
//! once per file, in a helper process and on a thread of its own, and the answer is kept until the
//! file changes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// A plug-in as its file describes it.
pub trait Listed: Clone + Serialize + DeserializeOwned + Send + Sync + 'static {
    /// How the names of plug-in files end.
    const SUFFIX: &'static str;
    /// The name of the plug-in system, for the log.
    const WHAT: &'static str;
    /// The effect id.
    fn id(&self) -> String;
    /// Where it stands in the list.
    fn order(&self) -> (String, String);
    /// The plug-ins in a file, by asking it in a helper process, and what is to be said about the
    /// file although it could be read. The error and the remark end a sentence that starts with its name.
    fn read(path: &Path) -> Result<(Vec<Self>, Option<String>), String>;
}

/// Folders inside folders: plug-in makers put theirs in one of their own.
const DEPTH: usize = 4;
const MAX_FILES: usize = 5_000;

/// The plug-in files in `folders`, whose names end in `suffix`.
fn bundles(folders: &[PathBuf], suffix: &str) -> Vec<PathBuf> {
    fn walk(dir: &Path, suffix: &str, depth: usize, found: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for p in paths {
            if found.len() >= MAX_FILES {
                return;
            }
            let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            if !p.is_dir() || name.starts_with('.') {
                continue;
            }
            if name.ends_with(suffix) {
                found.push(p);
            } else if depth > 0 {
                walk(&p, suffix, depth - 1, found);
            }
        }
    }
    let mut found = Vec::new();
    folders.iter().for_each(|f| walk(f, suffix, DEPTH, &mut found));
    found
}

/// Something that differs when the plug-in was replaced: the times and sizes of its files.
fn stamp(bundle: &Path) -> String {
    let of = |p: &Path| {
        let m = std::fs::metadata(p).ok()?;
        let t = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some(format!("{}.{}", t.as_millis(), m.len()))
    };
    let programs = std::fs::read_dir(bundle.join("Contents/MacOS")).into_iter().flatten().flatten().map(|e| e.path());
    let mut parts: Vec<String> = programs.chain([bundle.join("Contents/Info.plist")]).filter_map(|p| of(&p)).collect();
    parts.sort();
    parts.join(" ")
}

/// What was learned about one file.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(bound(serialize = "C: Serialize", deserialize = "C: DeserializeOwned"))]
struct Known<C> {
    stamp: String,
    classes: Vec<C>,
    /// Why it could not be read, or what else there is to say about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trouble: Option<String>,
}

/// A plug-in and the file it is in.
#[derive(Clone, Debug)]
pub struct Found<C> {
    pub item: C,
    pub path: PathBuf,
}

struct State<C> {
    started: bool,
    busy: bool,
    /// Somebody already waited for the list to have something in it.
    waited: bool,
    found: Vec<Found<C>>,
    unreadable: Vec<(PathBuf, String)>,
}

/// The list, and the thread that makes it.
pub struct Shelf<C> {
    shared: Arc<(Mutex<State<C>>, Condvar)>,
    folders: Vec<PathBuf>,
    /// Where the answers are kept.
    file: Option<PathBuf>,
}

impl<C> Clone for Shelf<C> {
    fn clone(&self) -> Self {
        Self { shared: self.shared.clone(), folders: self.folders.clone(), file: self.file.clone() }
    }
}

impl<C: Listed> Shelf<C> {
    pub fn new(folders: Vec<PathBuf>, file: Option<PathBuf>) -> Self {
        let state = State { started: false, busy: false, waited: false, found: Vec::new(), unreadable: Vec::new() };
        Self { shared: Arc::new((Mutex::new(state), Condvar::new())), folders, file }
    }

    fn state(&self) -> MutexGuard<'_, State<C>> {
        self.shared.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Start looking, unless that was done. `again`: also look at files that could not be read.
    pub fn look(&self, again: bool) {
        {
            let mut g = self.state();
            if g.busy || (g.started && !again) {
                return;
            }
            (g.started, g.busy) = (true, true);
        }
        let me = self.clone();
        let work = move || {
            /// Says that the search is over, also when a panic ends it.
            struct Over<C: Listed>(Shelf<C>);
            impl<C: Listed> Drop for Over<C> {
                fn drop(&mut self) {
                    self.0.state().busy = false;
                    self.0.shared.1.notify_all();
                }
            }
            let over = Over(me);
            over.0.search(again);
        };
        if let Err(e) = std::thread::Builder::new().name("plug-in-search".into()).spawn(work) {
            log::warn!("{} plug-ins were not looked for: {e}", C::WHAT);
            self.state().busy = false;
        }
    }

    pub fn busy(&self) -> bool {
        self.state().busy
    }

    /// Wait at most `limit` until every file was looked at.
    pub fn wait(&self, limit: Duration) {
        drop(self.shared.1.wait_timeout_while(self.state(), limit, |s| s.busy));
    }

    /// [`Self::wait`], but only the first time: a panel asks for the list in every frame, and must not
    /// stand still in each of them while the search goes on.
    pub fn wait_once(&self, limit: Duration) {
        if !std::mem::replace(&mut self.state().waited, true) {
            self.wait(limit);
        }
    }

    pub fn list(&self) -> Vec<Found<C>> {
        self.state().found.clone()
    }

    pub fn unreadable(&self) -> Vec<(PathBuf, String)> {
        self.state().unreadable.clone()
    }

    /// The plug-in with effect id `id`. While the search goes on, waits at most `limit` for it.
    pub fn find(&self, id: &str, limit: Duration) -> Option<Found<C>> {
        let until = Instant::now() + limit;
        let mut g = self.state();
        loop {
            if let Some(f) = g.found.iter().find(|f| f.item.id() == id) {
                return Some(f.clone());
            }
            let left = until.saturating_duration_since(Instant::now());
            if !g.busy || left.is_zero() {
                return None;
            }
            g = self.shared.1.wait_timeout(g, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn search(&self, again: bool) {
        let read = |f: &PathBuf| serde_json::from_slice::<BTreeMap<PathBuf, Known<C>>>(&std::fs::read(f).ok()?).ok();
        let mut before = self.file.as_ref().and_then(read).unwrap_or_default();
        let mut now: BTreeMap<PathBuf, Known<C>> = BTreeMap::new();
        let (mut fresh, mut new) = (Vec::new(), Vec::new());
        for path in bundles(&self.folders, C::SUFFIX) {
            let stamp = stamp(&path);
            match before.remove(&path) {
                Some(k) if k.stamp == stamp && !(again && k.trouble.is_some()) => drop(now.insert(path, k)),
                _ => fresh.push((path, stamp)),
            }
        }
        self.publish(&now);
        for (path, stamp) in fresh {
            let (classes, trouble) = match C::read(&path) {
                Ok(read) => read,
                Err(why) => {
                    log::warn!("{}: {} {why}", C::WHAT, path.display());
                    (Vec::new(), Some(why))
                }
            };
            now.insert(path.clone(), Known { stamp, classes, trouble });
            new.push(path);
            self.publish(&now);
        }
        // what is gone is forgotten; nothing new and nothing gone needs no writing
        if let Some(file) = self.file.as_ref().filter(|_| !new.is_empty() || !before.is_empty())
            && let Err(e) = save(file, &now)
        {
            log::warn!("the list of {} plug-ins was not kept: {e}", C::WHAT);
        }
    }

    fn publish(&self, known: &BTreeMap<PathBuf, Known<C>>) {
        let mut found: Vec<Found<C>> = Vec::new();
        // in the order of the folders: of two copies the first counts
        let rank = |p: &Path| self.folders.iter().position(|f| p.starts_with(f)).unwrap_or(usize::MAX);
        let mut files: Vec<_> = known.iter().collect();
        files.sort_by_key(|(p, _)| rank(p));
        for (path, k) in files {
            for c in &k.classes {
                if !found.iter().any(|f| f.item.id() == c.id()) {
                    found.push(Found { item: c.clone(), path: path.clone() });
                }
            }
        }
        found.sort_by_cached_key(|f| (f.item.order(), f.item.id()));
        let trouble = |(p, k): (&PathBuf, &Known<C>)| Some((p.clone(), k.trouble.clone()?));
        let mut g = self.state();
        g.found = found;
        g.unreadable = known.iter().filter_map(trouble).collect();
        drop(g);
        self.shared.1.notify_all();
    }
}

fn save(file: &Path, known: &impl Serialize) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let part = file.with_extension("part");
    std::fs::write(&part, serde_json::to_vec(known).map_err(std::io::Error::other)?)?;
    std::fs::rename(&part, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plug_ins_are_found_in_the_folders_of_their_makers_and_not_inside_each_other() {
        let dir = tempfile::tempdir().unwrap();
        for p in ["B.vst3/Contents/MacOS", "Maker/A.VST3/Contents", "Maker/Presets", ".hidden/C.vst3", "B.vst3/Contents/Inner.vst3", "a/b/c/d/e/Deep.vst3"] {
            std::fs::create_dir_all(dir.path().join(p)).unwrap();
        }
        std::fs::write(dir.path().join("file.vst3"), "not a bundle").unwrap();
        let found: Vec<_> = bundles(&[dir.path().into()], ".vst3").iter().map(|p| p.strip_prefix(dir.path()).unwrap().display().to_string()).collect();
        assert_eq!(found, ["B.vst3", "Maker/A.VST3"]);
        assert!(bundles(&[dir.path().join("nowhere")], ".vst3").is_empty());
    }

    #[derive(Clone, Serialize, serde::Deserialize)]
    struct Slow;
    impl Listed for Slow {
        const SUFFIX: &'static str = ".slow";
        const WHAT: &'static str = "slow";
        fn id(&self) -> String {
            "slow".into()
        }
        fn order(&self) -> (String, String) {
            Default::default()
        }
        fn read(_: &Path) -> Result<(Vec<Self>, Option<String>), String> {
            std::thread::sleep(Duration::from_millis(600));
            Ok((vec![Self], None))
        }
    }

    /// The Effects panel asks for the list in every frame.
    #[test]
    fn a_long_search_holds_up_only_the_first_who_asks() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a.slow")).unwrap();
        let shelf = Shelf::<Slow>::new(vec![dir.path().into()], None);
        shelf.look(false);
        shelf.wait_once(Duration::from_millis(100));
        let t = Instant::now();
        (0..50).for_each(|_| shelf.wait_once(Duration::from_millis(100)));
        assert!(t.elapsed() < Duration::from_millis(90) && shelf.busy(), "{:?}", t.elapsed());
        shelf.wait(Duration::from_secs(10));
        assert_eq!(shelf.list().len(), 1);
    }
}
