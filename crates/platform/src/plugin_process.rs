//! The helper process that runs other makers' plug-ins, so one that crashes or hangs does not take
//! the program with it.
//!
//! The helper is a small program next to this one, `filmcraft-plugin-host`; without it, this program
//! is started again with [`FLAG`] as its only argument. The two talk over a Unix socket that is the
//! helper's standard input. A message is a JSON header with bytes behind it, and every request gets
//! one reply. A helper holds one plug-in file and one open plug-in at a time. When the plug-in is
//! closed the helper stays for a while ([`lend`]), because playback closes and opens the same
//! plug-ins again and again.
//!
//! In the helper everything runs on the main thread, as in the test programs of the plug-in makers:
//! plug-ins expect most calls there, and several of them only work while its run loop turns.

use std::ffi::OsString;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use filmcraft_render::audio_fx::plugins::PluginError;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

#[allow(unsafe_code)]
pub(crate) mod sys;

/// The argument that makes the program a plug-in helper.
pub const FLAG: &str = "--plug-in-host";
/// Names of the helper program, in the build folder and in the app.
const PROGRAMS: [&str; 2] = ["filmcraft-plugin-host", "Sutra Motion Plug-in Host"];
/// The most bytes of a header and of the data behind it. A damaged message must not ask for all memory.
const MAX_HEADER: usize = 64 << 20;
const MAX_DATA: usize = 256 << 20;
/// Helpers that wait for more work, and for how long.
const MAX_IDLE: usize = 8;
const IDLE: Duration = Duration::from_secs(20);
/// How long a plug-in may take to clean up before its helper is stopped.
const GOODBYE: Duration = Duration::from_secs(2);

/// Why the helper could not do what it was asked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Refusal {
    Missing,
    Unsupported(String),
    Failed(String),
}

/// Why there is no answer from the helper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    Refused(Refusal),
    TimedOut,
    Crashed,
}

impl Fault {
    /// The end of a sentence that starts with the plug-in file that was being read.
    pub fn sentence(self) -> String {
        match self {
            Self::Refused(Refusal::Missing) => "could not be opened".into(),
            Self::Refused(Refusal::Unsupported(why) | Refusal::Failed(why)) => format!("could not be opened: {why}"),
            Self::Crashed => "crashed while it was opened".into(),
            Self::TimedOut => "did not answer while it was opened".into(),
        }
    }
}

impl From<Fault> for PluginError {
    fn from(f: Fault) -> Self {
        match f {
            Fault::Refused(Refusal::Missing) => Self::Missing,
            Fault::Refused(Refusal::Unsupported(why)) => Self::Unsupported(why),
            Fault::Refused(Refusal::Failed(why)) => Self::Failed(why),
            Fault::TimedOut => Self::TimedOut,
            Fault::Crashed => Self::Crashed,
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// ------------------------------------------------------------------------------------- messages

fn send(link: &mut UnixStream, header: &impl Serialize, data: &[&[u8]]) -> io::Result<()> {
    let header = serde_json::to_vec(header).map_err(io::Error::other)?;
    let length: usize = data.iter().map(|d| d.len()).sum();
    let size = |n: usize| u32::try_from(n).map(u32::to_le_bytes).map_err(io::Error::other);
    // small messages go out in one piece, so the other side wakes up once
    let mut first = Vec::with_capacity(8 + header.len() + if length <= 1 << 16 { length } else { 0 });
    first.extend(size(header.len())?);
    first.extend(size(length)?);
    first.extend(&header);
    if length <= 1 << 16 {
        data.iter().for_each(|d| first.extend_from_slice(d));
        return link.write_all(&first);
    }
    link.write_all(&first)?;
    data.iter().try_for_each(|d| link.write_all(d))
}

/// Fill `to`. `deadline`: give up then with `TimedOut`.
fn fill(link: &mut UnixStream, to: &mut [u8], deadline: Option<Instant>) -> io::Result<()> {
    let mut at = 0;
    while at < to.len() {
        if let Some(d) = deadline {
            let left = d.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(ErrorKind::TimedOut.into());
            }
            link.set_read_timeout(Some(left.max(Duration::from_micros(50))))?;
        }
        match link.read(&mut to[at..]) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(n) => at += n,
            Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// The rest of a message whose first eight bytes are `sizes`: the header, and the data into `data`.
fn receive(link: &mut UnixStream, sizes: [u8; 8], data: &mut Vec<u8>, deadline: Option<Instant>) -> io::Result<Vec<u8>> {
    let [a, b, c, d, e, f, g, h] = sizes;
    let (n, m) = (u32::from_le_bytes([a, b, c, d]) as usize, u32::from_le_bytes([e, f, g, h]) as usize);
    if n > MAX_HEADER || m > MAX_DATA {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut header = vec![0; n];
    fill(link, &mut header, deadline)?;
    data.clear();
    data.resize(m, 0);
    fill(link, data, deadline)?;
    Ok(header)
}

/// Sound as the messages carry it: every channel after the other.
pub(crate) fn sound_bytes(channels: &[Vec<f32>], to: &mut Vec<u8>) {
    to.clear();
    channels.iter().flatten().for_each(|x| to.extend_from_slice(&x.to_le_bytes()));
}

/// The reverse of [`sound_bytes`]. `false` when the lengths do not match.
pub(crate) fn bytes_sound(from: &[u8], channels: &mut [Vec<f32>]) -> bool {
    let whole: usize = channels.iter().map(Vec::len).sum();
    if from.len() != whole * 4 {
        return false;
    }
    let samples = from.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b));
    channels.iter_mut().flatten().zip(samples).for_each(|(x, y)| *x = y);
    true
}

// ------------------------------------------------------------------------------------- our side

static PROGRAM: OnceLock<(PathBuf, Vec<OsString>)> = OnceLock::new();

/// Start helpers with this program and these arguments, which must end up in [`serve`]. For test
/// programs; the first call counts.
pub fn set_program(program: PathBuf, args: Vec<OsString>) {
    let _ = PROGRAM.set((program, args));
}

fn program() -> io::Result<(PathBuf, Vec<OsString>)> {
    if let Some(p) = PROGRAM.get() {
        return Ok(p.clone());
    }
    let me = std::env::current_exe()?;
    let beside = PROGRAMS.iter().filter_map(|n| Some(me.parent()?.join(n))).find(|p| p.is_file());
    Ok((beside.unwrap_or(me), vec![FLAG.into()]))
}

/// A running helper process.
pub(crate) struct Helper {
    child: Option<Child>,
    link: UnixStream,
    /// Replies nobody waits for any more.
    owed: u32,
    /// It crashed, hangs or sent nonsense: it is stopped and not used again.
    dead: bool,
    /// What it was given to share pictures through.
    pub memory: Option<crate::openfx::memory::Shared>,
}

impl Helper {
    pub fn start() -> Result<Self, Fault> {
        let failed = |e: io::Error| Fault::Refused(Refusal::Failed(format!("its helper program could not be started: {e}")));
        let (path, args) = program().map_err(failed)?;
        let (link, theirs) = UnixStream::pair().map_err(failed)?;
        let child = Command::new(path)
            .args(args)
            // the key to the control channel is nothing for a plug-in
            .env_remove("FILMCRAFT_CONTROL_TOKEN")
            .current_dir("/")
            .stdin(Stdio::from(std::os::fd::OwnedFd::from(theirs)))
            .stdout(Stdio::null())
            .spawn()
            .map_err(failed)?;
        Ok(Self { child: Some(child), link, owed: 0, dead: false, memory: None })
    }

    pub fn usable(&mut self) -> bool {
        !self.dead && self.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }

    /// Ask without waiting for the reply.
    pub fn tell(&mut self, ask: &impl Serialize) {
        if self.link.set_write_timeout(Some(Duration::from_millis(200))).is_err() || send(&mut self.link, ask, &[]).is_err() {
            self.dead = true;
        } else {
            self.owed += 1;
        }
    }

    /// Ask, and wait at most `wait` for the reply. The data that comes with it is put into `reply`.
    pub fn ask<A: DeserializeOwned>(&mut self, ask: &impl Serialize, data: &[&[u8]], reply: &mut Vec<u8>, wait: Duration) -> Result<A, Fault> {
        if self.dead {
            return Err(Fault::Crashed);
        }
        let deadline = Instant::now() + wait;
        let result = self.exchange(ask, data, reply, deadline);
        let header = result.map_err(|e| {
            self.dead = true;
            match e.kind() {
                ErrorKind::TimedOut | ErrorKind::WouldBlock => Fault::TimedOut,
                ErrorKind::InvalidData => Fault::Refused(Refusal::Failed("its helper program sent something unreadable".into())),
                _ => Fault::Crashed,
            }
        })?;
        match serde_json::from_slice::<Result<A, Refusal>>(&header) {
            Ok(r) => r.map_err(Fault::Refused),
            Err(e) => {
                self.dead = true;
                Err(Fault::Refused(Refusal::Failed(format!("its helper program sent something unreadable: {e}"))))
            }
        }
    }

    fn exchange(&mut self, ask: &impl Serialize, data: &[&[u8]], reply: &mut Vec<u8>, deadline: Instant) -> io::Result<Vec<u8>> {
        self.link.set_write_timeout(Some(deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(1))))?;
        send(&mut self.link, ask, data)?;
        loop {
            let mut sizes = [0; 8];
            fill(&mut self.link, &mut sizes, Some(deadline))?;
            let header = receive(&mut self.link, sizes, reply, Some(deadline))?;
            if self.owed == 0 {
                return Ok(header);
            }
            self.owed -= 1;
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else { return };
        // The end of the link tells the helper to close the plug-in and go. A thread waits for that:
        // whoever drops a helper may be playing sound.
        let _ = self.link.shutdown(std::net::Shutdown::Both);
        let patience = if self.dead { Duration::ZERO } else { GOODBYE };
        let watch = move || {
            let started = Instant::now();
            while started.elapsed() < patience {
                if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = child.kill();
            let _ = child.wait();
        };
        if let Err(e) = std::thread::Builder::new().name("plug-in-helper-end".into()).spawn(watch) {
            log::debug!("a plug-in helper ends by itself: {e}");
        }
    }
}

struct Idle {
    key: String,
    helper: Helper,
    since: Instant,
}

static POOL: Mutex<Vec<Idle>> = Mutex::new(Vec::new());

/// A helper that has the plug-in file `key` loaded and nothing to do.
pub(crate) fn lend(key: &str) -> Option<Helper> {
    let mut g = lock(&POOL);
    while let Some(i) = g.iter().rposition(|h| h.key == key) {
        let mut h = g.remove(i).helper;
        if h.usable() {
            return Some(h);
        }
    }
    None
}

pub(crate) fn has_idle(key: &str) -> bool {
    lock(&POOL).iter().any(|h| h.key == key)
}

/// Keep `helper`, whose plug-in was closed, for the next time `key` is needed.
pub(crate) fn give_back(key: &str, mut helper: Helper) {
    if !helper.usable() {
        return;
    }
    let mut g = lock(&POOL);
    let reaper_runs = !g.is_empty();
    g.push(Idle { key: key.to_owned(), helper, since: Instant::now() });
    if g.len() > MAX_IDLE {
        g.remove(0);
    }
    drop(g);
    if !reaper_runs {
        let reap = || {
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let mut g = lock(&POOL);
                g.retain(|h| h.since.elapsed() < IDLE);
                if g.is_empty() {
                    return;
                }
            }
        };
        if let Err(e) = std::thread::Builder::new().name("plug-in-helpers".into()).spawn(reap) {
            log::debug!("idle plug-in helpers stay until the program ends: {e}");
        }
    }
}

/// Stop every helper that waits for work (before looking for plug-ins again: a file may be new).
pub(crate) fn dismiss_idle() {
    lock(&POOL).clear();
}

// ------------------------------------------------------------------------------------- the helper

/// Be a plug-in helper if this program was started as one. Call it first thing in `main`, and end
/// the program when it returns `true`.
pub fn run_if_asked() -> bool {
    if std::env::args_os().nth(1).is_none_or(|a| a != FLAG) {
        return false;
    }
    serve();
    true
}

/// What the helper has open.
#[derive(Default)]
struct Bench {
    vst3: crate::vst3::service::Service,
    openfx: crate::openfx::service::Service,
}

/// A request, by plug-in system.
#[derive(Serialize, Deserialize)]
pub(crate) enum Ask {
    Vst3(crate::vst3::service::Ask),
    OpenFx(crate::openfx::service::Ask),
}

/// Serve the program at the other end of standard input until it goes away. Does not return then.
pub fn serve() {
    let link = io::stdin().as_fd().try_clone_to_owned().map(UnixStream::from);
    let Ok(mut link) = link.and_then(|l| l.peer_addr().map(|_| l)) else {
        eprintln!("This program runs plug-ins for Sutra Motion and is started by it.");
        return;
    };
    // A plug-in that hangs does not notice that the program is gone, so somebody else has to.
    let parent = std::os::unix::process::parent_id();
    let watch = move || {
        while std::os::unix::process::parent_id() == parent {
            std::thread::sleep(Duration::from_secs(1));
        }
        sys::leave();
    };
    if std::thread::Builder::new().name("watch".into()).spawn(watch).is_err() {
        return;
    }
    let mut bench = Bench::default();
    if let Err(e) = work(&mut link, &mut bench)
        && e.kind() != ErrorKind::UnexpectedEof
    {
        eprintln!("plug-in helper: {e}");
    }
    drop(bench);
    // the destructors of a plug-in's own globals have crashed many programs that were done
    sys::leave();
}

fn work(link: &mut UnixStream, bench: &mut Bench) -> io::Result<()> {
    let (mut data, mut out) = (Vec::new(), Vec::new());
    let (mut last_message, mut last_turn) = (Instant::now(), Instant::now());
    let mut wait = Duration::ZERO;
    loop {
        // wait shorter while there is work, so a plug-in's timers run on time
        let next = if last_message.elapsed() < Duration::from_secs(1) { Duration::from_millis(5) } else { Duration::from_millis(100) };
        if next != wait {
            link.set_read_timeout(Some(next))?;
            wait = next;
        }
        let mut sizes = [0u8; 8];
        match link.read(&mut sizes) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                link.set_read_timeout(None)?;
                wait = Duration::ZERO;
                fill(link, &mut sizes[n..], None)?;
                let header = receive(link, sizes, &mut data, None)?;
                out.clear();
                let reply = match serde_json::from_slice::<Ask>(&header) {
                    Ok(Ask::Vst3(ask)) => bench.vst3.answer(ask, &data, &mut out),
                    Ok(Ask::OpenFx(ask)) => bench.openfx.answer(ask),
                    Err(e) => serde_json::to_value(Err::<(), _>(Refusal::Failed(format!("its helper program is of another version: {e}")))),
                };
                send(link, &reply.map_err(io::Error::other)?, &[&out])?;
                last_message = Instant::now();
            }
            Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => return Err(e),
        }
        if last_turn.elapsed() >= Duration::from_millis(5) {
            sys::turn_run_loop();
            last_turn = Instant::now();
        }
    }
}

/// Whether the bundle at `path` has code for this Mac, in words when it has not.
pub(crate) fn check_architecture(path: &Path) -> Result<(), Refusal> {
    let arm = cfg!(target_arch = "aarch64");
    match sys::architectures(path) {
        Some(list) if !list.is_empty() && !list.contains(&if arm { sys::ARM64 } else { sys::X86_64 }) => {
            Err(Refusal::Unsupported(if arm { "it is made for Intel Macs only".into() } else { "it is made for Apple silicon only".into() }))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The plug-ins of the whole program, to one test at a time.
    pub static ONE: Mutex<()> = Mutex::new(());
    const ASKED: &str = "SUTRA_TEST_PLUGIN_HOST";

    /// Not a test: the helper process of the tests is this test program, told to run only this.
    #[test]
    fn be_the_helper_process() {
        if std::env::var_os(ASKED).is_some() {
            serve();
        }
    }

    /// Make the helpers of this test program copies of itself.
    pub fn use_test_program() {
        let args = ["-c".into(), format!("{ASKED}=1 exec \"$0\" plugin_process::tests::be_the_helper_process --exact --nocapture --test-threads=1").into()];
        let me = std::env::current_exe().unwrap();
        set_program("/bin/sh".into(), args.into_iter().chain([me.into_os_string()]).collect());
    }

    #[test]
    fn sound_survives_the_way_there_and_back() {
        let sound = vec![vec![0.5, -1.0, f32::MIN_POSITIVE], vec![0.0, 1e9, -0.0]];
        let (mut bytes, mut back) = (Vec::new(), vec![vec![9.0; 3]; 2]);
        sound_bytes(&sound, &mut bytes);
        assert!(bytes_sound(&bytes, &mut back));
        assert_eq!(back, sound);
        assert!(!bytes_sound(&bytes[4..], &mut back), "a short block is refused");
    }

    #[test]
    fn a_message_that_claims_to_be_huge_is_refused() {
        let (mut a, mut b) = UnixStream::pair().unwrap();
        a.write_all(&[0xff; 8]).unwrap();
        let mut sizes = [0; 8];
        fill(&mut b, &mut sizes, None).unwrap();
        assert_eq!(receive(&mut b, sizes, &mut Vec::new(), None).unwrap_err().kind(), ErrorKind::InvalidData);
    }
}
