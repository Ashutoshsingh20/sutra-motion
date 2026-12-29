use super::format::ExportSettings;
use super::{Arc, ExportError, Mutex, PoisonError, Result, Write, pcm};

/// Receives in-memory export output: `(path, bytes)` per finished file.
#[derive(Clone)]
pub struct OutputSink(pub Arc<dyn Fn(&str, Vec<u8>) -> std::io::Result<()> + Send + Sync>);

impl std::fmt::Debug for OutputSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OutputSink")
    }
}

/// How an audio-only export codes its samples.
pub(crate) enum AudioWriter {
    Pcm(pcm::PcmContainer),
    Flac(Box<craft_audio::flac::Encoder>),
}

/// An export's output file: on disk, or in memory for an [`OutputSink`].
pub(crate) enum Out {
    File(std::io::BufWriter<std::fs::File>),
    /// Written beside its destination and moved there by [`Out::finish_path`]. The writer comes
    /// first so that it is closed before the guard removes an unfinished file.
    Staged(std::io::BufWriter<std::fs::File>, StagedFile),
    Mem(std::io::Cursor<Vec<u8>>),
}

/// The temporary file of an export that has not finished. Cancelling or failing drops it, which
/// removes the partial file and leaves whatever was at the destination as it was.
pub(crate) struct StagedFile {
    temp: std::path::PathBuf,
    target: std::path::PathBuf,
    committed: bool,
}

impl StagedFile {
    /// Open a new file next to `path`, or `None` when the export has to write to `path` itself:
    /// the destination is a device, a folder, a read-only file or a dangling link (opening it
    /// directly reports what is wrong), or its folder takes no new files while the file does.
    fn open(path: &str) -> Option<(std::fs::File, StagedFile)> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = std::path::Path::new(path);
        let target = match std::fs::symlink_metadata(path) {
            // through a link, the file it names is the one to replace
            Ok(_) => {
                let target = std::fs::canonicalize(path).ok()?;
                let meta = std::fs::metadata(&target).ok()?;
                if !meta.is_file() || meta.permissions().readonly() {
                    return None;
                }
                target
            }
            Err(_) => path.to_path_buf(),
        };
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let temp = target.with_file_name(format!(".export-{}-{n}.part", std::process::id()));
        let file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&temp).ok()?;
        Some((file, StagedFile { temp, target, committed: false }))
    }

    /// Put the finished file in place, with the permissions of the file it replaces.
    fn commit(mut self) -> std::io::Result<()> {
        if let Ok(meta) = std::fs::metadata(&self.target) {
            let _ = std::fs::set_permissions(&self.temp, meta.permissions());
        }
        std::fs::rename(&self.temp, &self.target)?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        if !self.committed {
            let _ = std::fs::remove_file(&self.temp);
        }
    }
}

impl Out {
    pub(crate) fn create(settings: &ExportSettings) -> Result<Out> {
        if let Some(file) = &settings.output_file {
            let file = file.try_clone().map_err(|e| ExportError::Io(e.to_string()))?;
            return Ok(Out::File(std::io::BufWriter::new(file)));
        }
        Out::create_path(settings, &settings.path)
    }

    /// An output file at `path` (OP-Atom exports write several).
    pub(crate) fn create_path(settings: &ExportSettings, path: &str) -> Result<Out> {
        if settings.sink.is_some() {
            return Ok(Out::Mem(std::io::Cursor::new(Vec::new())));
        }
        if path == settings.path
            && let Some(file) = &settings.output_file
        {
            let file = file.try_clone().map_err(|e| ExportError::Io(e.to_string()))?;
            return Ok(Out::File(std::io::BufWriter::new(file)));
        }
        if !settings.exclusive_output
            && let Some((file, staged)) = StagedFile::open(path)
        {
            return Ok(Out::Staged(std::io::BufWriter::new(file), staged));
        }
        let f = open_output_file(settings, path).map_err(|e| ExportError::Io(format!("{path}: {e}")))?;
        Ok(Out::File(std::io::BufWriter::new(f)))
    }

    /// Flush (and hand in-memory output to the sink); returns the file size.
    pub(crate) fn finish(self, settings: &ExportSettings) -> Result<u64> {
        self.finish_path(settings, &settings.path)
    }

    pub(crate) fn finish_path(self, settings: &ExportSettings, path: &str) -> Result<u64> {
        match self {
            Out::File(mut w) => {
                w.flush().map_err(|e| ExportError::Io(e.to_string()))?;
                if settings.exclusive_output {
                    if !path_is_file(path, w.get_ref()) {
                        return Err(ExportError::Io(format!("{path} was replaced while the export was written")));
                    }
                    return w.get_ref().metadata().map(|m| m.len()).map_err(|e| ExportError::Io(format!("{path}: {e}")));
                }
                Ok(std::fs::metadata(path).map(|m| m.len()).unwrap_or(0))
            }
            Out::Staged(mut w, staged) => {
                let failed = |e: std::io::Error| ExportError::Io(format!("{path}: {e}"));
                w.flush().map_err(failed)?;
                let size = w.get_ref().metadata().map(|m| m.len()).map_err(failed)?;
                drop(w);
                staged.commit().map_err(failed)?;
                Ok(size)
            }
            Out::Mem(c) => write_output(settings, path, c.into_inner()),
        }
    }
}

fn open_output_file(settings: &ExportSettings, path: &str) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(settings.format.is_mp4_with(settings.effective_multiplexer())).write(true);
    if settings.exclusive_output {
        options.create_new(true);
    } else {
        options.create(true).truncate(true);
    }
    options.open(path)
}

/// Whether `path` still names the open `file` (the same device and inode). Another process can
/// replace a reserved output's directory entry while the handle stays open; a write through the
/// handle then lands in a file nobody can reach. Where the identity cannot be read (non-Unix
/// targets) this says yes, as an unchecked write did before.
pub fn path_is_file(path: &str, file: &std::fs::File) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::metadata(path), file.metadata()) {
            (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, file);
        true
    }
}

/// Write one finished output file (to the sink when there is one); returns its size.
pub(crate) fn write_output(settings: &ExportSettings, path: &str, data: Vec<u8>) -> Result<u64> {
    let n = data.len() as u64;
    match (&settings.sink, &settings.output_file) {
        (Some(sink), _) => (sink.0)(path, data),
        // the primary file was reserved and opened by the caller: write through that handle, as
        // reopening the path would follow whatever replaced the entry in the meantime
        (None, Some(file)) if path == settings.path => (|| {
            let mut f = file.try_clone()?;
            f.set_len(0)?;
            std::io::Seek::rewind(&mut f)?;
            f.write_all(&data)?;
            f.flush()?;
            if path_is_file(path, &f) {
                Ok(())
            } else {
                Err(std::io::Error::other(format!("{path} was replaced while the export was written; the export was not saved there")))
            }
        })(),
        (None, _) if settings.exclusive_output => open_output_file(settings, path).and_then(|mut f| {
            f.write_all(&data)?;
            if path_is_file(path, &f) { Ok(()) } else { Err(std::io::Error::other("file was replaced while the export was written")) }
        }),
        (None, _) => match StagedFile::open(path) {
            Some((mut file, staged)) => file.write_all(&data).and_then(|()| {
                drop(file);
                staged.commit()
            }),
            None => std::fs::write(path, &data),
        },
    }
    .map_err(|e| ExportError::Io(if settings.exclusive_output { format!("{path}: {e}") } else { e.to_string() }))?;
    Ok(n)
}

impl Write for Out {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Out::File(w) | Out::Staged(w, _) => w.write(buf),
            Out::Mem(w) => w.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Out::File(w) | Out::Staged(w, _) => w.flush(),
            Out::Mem(w) => w.flush(),
        }
    }
}

impl std::io::Seek for Out {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        match self {
            Out::File(w) | Out::Staged(w, _) => w.seek(pos),
            Out::Mem(w) => w.seek(pos),
        }
    }
}

impl std::io::Read for Out {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Out::File(w) | Out::Staged(w, _) => {
                // Fast-start muxing reads media back to shift it in place. Commit buffered
                // writes before reading through the same file handle and cursor.
                w.flush()?;
                std::io::Read::read(w.get_mut(), buf)
            }
            Out::Mem(w) => std::io::Read::read(w, buf),
        }
    }
}

/// An in-memory writer that stays reachable after the encoder that owns a clone is dropped.
#[derive(Clone, Default)]
pub(crate) struct SharedBuf(pub(crate) Arc<Mutex<Vec<u8>>>);

impl Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_displaced_reservation_is_an_error_and_the_replacement_is_kept() {
        let dir = std::env::temp_dir().join(format!("fc-displaced-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("out.gif");
        let path_str = path.to_string_lossy().into_owned();
        let file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&path).unwrap();
        assert!(path_is_file(&path_str, &file));
        let settings = ExportSettings { path: path_str.clone(), output_file: Some(Arc::new(file)), ..Default::default() };
        assert_eq!(write_output(&settings, &path_str, b"gif".to_vec()).unwrap(), 3);
        assert_eq!(std::fs::read(&path).unwrap(), b"gif");
        // another process replaces the entry
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, b"theirs").unwrap();
        assert!(write_output(&settings, &path_str, b"gif".to_vec()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"theirs");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("sm-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &std::path::Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    /// Cancelling an export drops its output half way: the file it would have replaced stays.
    #[test]
    fn an_unfinished_export_keeps_the_file_it_would_replace_and_leaves_nothing_behind() {
        let dir = folder("unfinished");
        let path = dir.join("film.mp4").to_string_lossy().into_owned();
        std::fs::write(&path, b"last week's film").unwrap();
        let settings = ExportSettings { path: path.clone(), ..Default::default() };
        let mut out = Out::create(&settings).unwrap();
        out.write_all(&[7; 100_000]).unwrap();
        out.flush().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"last week's film", "untouched while the export runs");
        drop(out);
        assert_eq!(std::fs::read(&path).unwrap(), b"last week's film");
        assert_eq!(names(&dir), ["film.mp4"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_finished_export_replaces_the_file_through_links_and_keeps_its_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = folder("finished");
        let real = dir.join("real.mov");
        std::fs::write(&real, b"old").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o640)).unwrap();
        let link = dir.join("link.mov");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let settings = ExportSettings { path: link.to_string_lossy().into_owned(), ..Default::default() };
        let mut out = Out::create(&settings).unwrap();
        out.write_all(b"new film").unwrap();
        assert_eq!(out.finish(&settings).unwrap(), 8);
        assert_eq!(std::fs::read(&real).unwrap(), b"new film");
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(names(&dir), ["link.mov", "real.mov"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_read_only_file_is_refused_not_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let dir = folder("readonly");
        let path = dir.join("locked.mp4");
        std::fs::write(&path, b"keep").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        let settings = ExportSettings { path: path.to_string_lossy().into_owned(), ..Default::default() };
        assert!(Out::create(&settings).is_err());
        assert!(write_output(&settings, &settings.path, b"x".to_vec()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"keep");
        assert_eq!(names(&dir), ["locked.mp4"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
