//! Durable steps on files and directories, shared by the logs, the
//! checkpoints and the server's files of state.

use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

/// Renames `from` over `to`. On Windows a file another program has open
/// (a virus scanner or a backup agent, right after it was written) can be
/// neither renamed nor replaced while it is held: tried again for a second
/// (robustness D4).
pub fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            // (Access denied, a sharing or a lock violation.)
            Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33)) && tries < 40 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            done => return done,
        }
    }
}

/// Makes a directory's entries durable (a file created or renamed in it).
/// Windows keeps a file's name with the file; a directory cannot be
/// synced there.
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Writes the file at `path` whole or not at all: `body` writes it into
/// `<path>.tmp`, which is synced and then renamed over `path` (syncing the
/// directory is the caller's: a checkpoint syncs it once for all its
/// files). `steps`: what is done after the file is created, written and
/// named, for the tests' crash points (see `checkpoint::step`). Gives what
/// `body` gives.
pub fn write_durably<T, E: From<io::Error>>(
    path: &Path,
    steps: Option<[&str; 3]>,
    body: impl FnOnce(&mut BufWriter<File>) -> Result<T, E>,
) -> Result<T, E> {
    write_file(path, false, steps, body)
}

/// [`write_durably`] of `bytes` into a file only its owner reads where the
/// system has file modes (600).
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_file(path, true, None, |w| w.write_all(bytes))
}

fn write_file<T, E: From<io::Error>>(
    path: &Path,
    private: bool,
    steps: Option<[&str; 3]>,
    body: impl FnOnce(&mut BufWriter<File>) -> Result<T, E>,
) -> Result<T, E> {
    let step = |i: usize| {
        if let Some(s) = steps {
            crate::checkpoint::step(s[i]);
        }
    };
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if private {
        // (Made anew: a file left beside it by a stop keeps the mode it
        // was made with, which a mode given here would not change.)
        use std::os::unix::fs::OpenOptionsExt as _;
        let _ = std::fs::remove_file(&tmp);
        options.create_new(true).mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut w = BufWriter::with_capacity(1 << 20, options.open(&tmp)?);
    step(0);
    let out = body(&mut w)?;
    w.flush()?;
    step(1);
    w.get_ref().sync_all()?;
    drop(w);
    rename_over(&tmp, path)?;
    step(2);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file renamed over one another program holds open for a moment (a
    /// scanner, a backup agent) is renamed once it is let go, not refused
    /// (robustness D4); over one nobody holds, at once.
    #[test]
    fn a_rename_waits_out_a_file_held_for_a_moment() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("vote.tmp"), dir.path().join("vote"));
        std::fs::write(&to, b"old").unwrap();
        std::fs::write(&from, b"new").unwrap();
        rename_over(&from, &to).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"new");
        // (Held without leave to delete or replace it, as such programs
        // hold files on Windows; elsewhere a held file is renamed over.)
        std::fs::write(&from, b"newer").unwrap();
        #[cfg(windows)]
        let held = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new().read(true).share_mode(1).open(&to).unwrap()
        };
        #[cfg(not(windows))]
        let held = File::open(&to).unwrap();
        #[cfg(windows)]
        assert!(std::fs::rename(&from, &to).is_err(), "a held file is renamed over: the test tells nothing");
        // (The holder's thread runs before the file is renamed: begun late,
        // on a busy machine, it held the file for longer than the second a
        // rename waits.)
        let (runs, running) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            runs.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(held);
        });
        running.recv().unwrap();
        let began = std::time::Instant::now();
        rename_over(&from, &to).unwrap();
        #[cfg(windows)]
        assert!(began.elapsed() >= std::time::Duration::from_millis(100), "{:?}", began.elapsed());
        let _ = began;
        holder.join().unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"newer");
        assert!(!from.exists());
    }

    /// A file written durably replaces the one there whole, leaving nothing
    /// beside it; one whose writing fails leaves the old one as it was.
    #[test]
    fn a_file_written_durably_replaces_the_old_one_whole_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state");
        std::fs::write(&path, b"old").unwrap();
        let n = write_durably(&path, None, |w| w.write_all(b"new").map(|()| 3)).unwrap();
        assert_eq!((n, std::fs::read(&path).unwrap()), (3, b"new".to_vec()));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "nothing left beside it");
        let failed: io::Result<()> = write_durably(&path, None, |w| {
            w.write_all(b"half")?;
            Err(io::Error::other("disk full"))
        });
        assert!(failed.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        // (Beside it, a file of another's mode a stop left.)
        let mut beside = path.as_os_str().to_os_string();
        beside.push(".tmp");
        std::fs::write(&beside, b"left").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&beside, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        write_private(&path, b"private").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"private");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
}
