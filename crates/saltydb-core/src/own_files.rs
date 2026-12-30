//! The files a database keeps in its data folder: its logs, checkpoints, run
//! files, consensus logs, its audit log and its lock. A process may have the
//! data folder for its own files (it is the default of
//! `Processes.FileDirectory`), and is kept from these: they hold the hashes of
//! passwords and every cell, and one written or deleted is data or a record
//! lost. The folder of its backups holds copies of the same.
//!
//! A file is told by where it is and what it is named there, however it was
//! named to the process (`..`, another spelling of the folder, a short name, a
//! link), and one of several names (a hard link) by being the same file.

use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;

/// The data folders of the databases open in this process, and the folders of
/// their backups.
static FOLDERS: Mutex<Vec<Folder>> = Mutex::new(Vec::new());

#[derive(Clone)]
struct Folder {
    number: u64,
    path: PathBuf,
    /// Its folders are backups, each a data folder of its own.
    of_backups: bool,
}

/// Holds a database's folders among those looked at while it is open.
pub(crate) struct Held(u64);

/// Has the files of the database opened in `folder` kept from processes, and
/// those of the backups it writes into `backups`, there yet or not.
pub(crate) fn hold(folder: &Path, backups: Option<&Path>) -> Held {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut all = FOLDERS.lock();
    for (path, of_backups) in [(Some(folder), false), (backups, true)] {
        let Some(path) = path else { continue };
        let path = std::path::absolute(path).ok().and_then(|p| leads_to(&p)).unwrap_or_else(|| path.to_path_buf());
        all.push(Folder { number, path, of_backups });
    }
    Held(number)
}

impl Folder {
    /// Whether the database keeps a file of this name here (its path below
    /// the folder).
    fn keeps(&self, name: &Path) -> bool {
        if !self.of_backups {
            return own_name(name);
        }
        // (Below the backup's own folder.)
        let mut parts = name.components();
        parts.next();
        let name = parts.as_path();
        own_name(name) || names_equal(name, crate::database::BACKUP_MANIFEST)
    }
}

fn names_equal(name: &Path, other: &str) -> bool {
    name.to_string_lossy().trim_end_matches([' ', '.']).eq_ignore_ascii_case(other)
}

impl Drop for Held {
    fn drop(&mut self) {
        FOLDERS.lock().retain(|f| f.number != self.0);
    }
}

/// Whether the file at `path`, there or not, is one an open database keeps
/// in its data folder or in a backup.
pub fn is_own(path: &Path) -> bool {
    let folders = FOLDERS.lock().clone();
    if folders.is_empty() {
        return false;
    }
    let Ok(absolute) = std::path::absolute(path) else { return true };
    // By where the name leads (links followed), and by the name as it is
    // spelled: a folder on the way that is not there yet may be made.
    if [leads_to(&absolute), without_dots(&absolute)].iter().flatten().any(|p| named_as_own(&folders, p)) {
        return true;
    }
    // (Several names of one file: is it one of theirs?)
    id_of(&absolute).is_some_and(|(id, names)| {
        names > 1
            && folders
                .iter()
                .any(|folder| own_files_of(folder).any(|own| id_of(&own).is_some_and(|(own, _)| own == id)))
    })
}

/// Where a path leads: the part of it that is there, links followed, and the
/// rest below that.
fn leads_to(path: &Path) -> Option<PathBuf> {
    let mut there = path;
    let mut rest = Vec::new();
    loop {
        if let Ok(real) = std::fs::canonicalize(there) {
            let mut whole = real;
            whole.extend(rest.iter().rev());
            return without_dots(&whole);
        }
        rest.push(there.components().next_back()?.as_os_str().to_os_string());
        there = there.parent()?;
    }
}

/// A path without its `.` and `..`.
fn without_dots(path: &Path) -> Option<PathBuf> {
    let mut plain = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                plain.pop();
            }
            other => plain.push(other.as_os_str()),
        }
    }
    Some(plain)
}

/// Whether a path is below one of the folders, where a database keeps a
/// file of its own.
fn named_as_own(folders: &[Folder], path: &Path) -> bool {
    // (Which directory each is, whatever leads to it; that of the backups may
    // have been made since.)
    let ids: Vec<Option<Id>> = folders.iter().map(|f| id_of(&f.path).map(|(id, _)| id)).collect();
    path.ancestors().skip(1).any(|above| {
        let id = id_of(above).map(|(id, _)| id);
        let Ok(name) = path.strip_prefix(above) else { return false };
        folders.iter().zip(&ids).any(|(f, of)| (f.path == above || (id.is_some() && *of == id)) && f.keeps(name))
    })
}

/// Whether a database keeps a file of this name in its data folder (`name`:
/// its path below the folder). By the letters whatever their case: some
/// systems tell no case apart, and none keeps two such files.
fn own_name(name: &Path) -> bool {
    let mut parts = name.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase());
    let Some(first) = parts.next() else { return false };
    if let Some(second) = parts.next() {
        return match first.as_str() {
            // (By its kind: a folder of this name may be somebody's own.)
            "runs" => is_kind(&second),
            // (One a shard; a file put into another would be taken for one.)
            "shards" => parts.next().is_some() && second.parse::<u32>().is_ok(),
            // (All of it: with a folder in it, the data folder is a cluster's
            // node's to the next start.)
            "raft" => true,
            _ => first.starts_with(crate::database::BACKUP_STAGING),
        };
    }
    // (`name:stream`, one of a file's streams on Windows, is the file's.)
    let first = first.split(':').next().unwrap_or_default().trim_end_matches([' ', '.']);
    let audit = crate::audit::FILE;
    let stem = audit.split('.').next().unwrap_or(audit);
    first == crate::database::LOCK_FILE
        || first == crate::checkpoint::UNNAMED
        || first.starts_with(audit)
        || (first.starts_with(&format!("{stem}-")) && first.contains(".ndjson"))
        || is_kind(first)
}

/// Whether a file is of one of the kinds a database alone writes, by its name
/// in small letters.
fn is_kind(name: &str) -> bool {
    let name = name.split(':').next().unwrap_or_default().trim_end_matches([' ', '.']);
    let kinds = [".sdtl", ".sdcp", ".sdrun", ".sdflt", ".spill"];
    kinds.iter().any(|kind| name.ends_with(kind) || name.contains(&format!("{kind}.")))
}

/// The files a database keeps in its folder, as they are now.
fn own_files_of(folder: &Folder) -> impl Iterator<Item = PathBuf> + '_ {
    let mut left = vec![folder.path.clone()];
    let mut found: Vec<PathBuf> = Vec::new();
    std::iter::from_fn(move || loop {
        if let Some(file) = found.pop() {
            return Some(file);
        }
        for entry in std::fs::read_dir(left.pop()?).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                left.push(path);
            } else if path.strip_prefix(&folder.path).is_ok_and(|name| folder.keeps(name)) {
                found.push(path);
            }
        }
    })
}

/// Which file of the machine one is: the volume and its number there.
type Id = (u64, u64);

/// Which file or directory a path leads to, and how many names it has. (It is
/// not opened to be read: a pipe would wait for its other end.)
#[cfg(unix)]
fn id_of(path: &Path) -> Option<(Id, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(path).ok()?;
    Some(((m.dev(), m.ino()), m.nlink()))
}

#[cfg(windows)]
fn id_of(path: &Path) -> Option<(Id, u64)> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
    };
    // (The flag a directory is opened with.)
    let file = std::fs::OpenOptions::new().access_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path).ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is the open file's for the length of the call, and
    // `info` is the structure it fills.
    let done = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) };
    let number = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    (done != 0).then_some(((u64::from(info.dwVolumeSerialNumber), number), u64::from(info.nNumberOfLinks)))
}

#[cfg(not(any(unix, windows)))]
fn id_of(_: &Path) -> Option<(Id, u64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_a_database_keeps() {
        let own = |n: &str| own_name(Path::new(n));
        for name in [
            "audit.ndjson",
            "AUDIT.ndjson",
            "audit-20261215T102030Z-000000000042.ndjson",
            "audit.ndjson.rewritten",
            "audit.ndjson.rewriting",
            "audit.ndjson::$DATA",
            "audit.ndjson. ",
            "txlog-00000000000000000001.sdtl",
            "txlog-00000000000000000001.sdtl.damaged",
            "checkpoint-00000000000000000009.sdcp",
            "checkpoint-00000000000000000009.sdcp.tmp",
            "cells-000000000000002a.spill",
            "database.lock",
            "runs/run-0000000000000001.sdrun",
            "shards/0/txlog-00000000000000000001.sdtl",
            "raft/catalog/vote",
            "raft/node",
            "runs/filter-0000000000000002.sdflt.tmp",
            "runs.unnamed",
            "backup-staging-12-3/run-0000000000000001.sdrun",
        ] {
            assert!(own(name), "{name}");
        }
        for name in [
            "sales.csv",
            "audit.csv",
            "auditors.ndjson",
            "my audit-1.ndjson",
            "audits/2026.ndjson",
            "checkpoint-report.csv",
            "4f2a.blb",
            "report.tmp",
            "runs",
            "in/runs/a.csv",
            "runs/2026-12/sales.csv",
            "Runs/sales.csv",
            "shards/list.csv",
            "shards/north/list.csv",
            "sub/audit.ndjson",
        ] {
            assert!(!own(name), "{name}");
        }
    }

    /// Regression: the copies in the folder of a database's backups were read,
    /// written and deleted by processes, the hashes of passwords among them.
    #[test]
    fn a_backups_files_are_kept_as_the_data_folders_are() {
        let dir = tempfile::tempdir().unwrap();
        let (data, backups) = (dir.path().join("data"), dir.path().join("not there yet").join("db"));
        std::fs::create_dir_all(&data).unwrap();
        let held = hold(&data, Some(&backups));
        let one = backups.join("20261230T010203004Z-00000000000000000009");
        let own = [
            one.join("checkpoint-00000000000000000009.sdcp"),
            one.join("audit.ndjson"),
            one.join("runs/run-0000000000000001.sdrun"),
            one.join("Backup.json"),
            backups.join("x.partial/checkpoint-00000000000000000009.sdcp"),
        ];
        let not = [one.join("4f2a.blb"), backups.join("list.csv"), backups.join("../sales.csv")];
        let check = || {
            own.iter().for_each(|f| assert!(is_own(f), "{}", f.display()));
            not.iter().for_each(|f| assert!(!is_own(f), "{}", f.display()));
        };
        check();
        // Written since the database was opened, and by another name.
        std::fs::create_dir_all(one.join("runs")).unwrap();
        std::fs::write(&own[0], "x").unwrap();
        check();
        std::fs::hard_link(&own[0], dir.path().join("mine.txt")).unwrap();
        assert!(is_own(&dir.path().join("mine.txt")));
        drop(held);
        assert!(!is_own(&own[0]));
    }

    /// A file is known by any road to it while its database is open, and
    /// every other file of the folder is left alone.
    #[test]
    fn a_file_is_known_by_any_road_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("Data folder");
        let beside = dir.path().join("beside");
        std::fs::create_dir_all(data.join("runs")).unwrap();
        std::fs::create_dir_all(&beside).unwrap();
        for f in ["audit.ndjson", "sales.csv", "runs/run-0000000000000001.sdrun"] {
            std::fs::write(data.join(f), f).unwrap();
        }
        std::fs::hard_link(data.join("audit.ndjson"), beside.join("log.txt")).unwrap();
        std::fs::hard_link(data.join("runs/run-0000000000000001.sdrun"), beside.join("run.txt")).unwrap();
        std::fs::hard_link(data.join("sales.csv"), beside.join("sales.txt")).unwrap();
        let roads = [
            data.join("audit.ndjson"),
            data.join("not there/../audit.ndjson"),
            data.join("runs/../audit.ndjson"),
            beside.join("../Data folder/audit.ndjson"),
            data.join("txlog-00000000000000000001.sdtl"),
            beside.join("log.txt"),
            beside.join("run.txt"),
        ];
        for road in &roads {
            assert!(!is_own(road), "{}: no database is open there", road.display());
        }
        let held = hold(&data, None);
        for road in &roads {
            assert!(is_own(road), "{}", road.display());
        }
        for other in
            [data.join("sales.csv"), data.join("new.csv"), beside.join("audit.ndjson"), beside.join("sales.txt")]
        {
            assert!(!is_own(&other), "{}", other.display());
        }
        #[cfg(windows)]
        {
            let shouted = PathBuf::from(data.join("audit.ndjson").to_string_lossy().to_uppercase());
            assert!(is_own(&shouted), "{}", shouted.display());
            assert!(is_own(&data.join("audit.ndjson::$DATA")) && is_own(&data.join("audit.ndjson.")));
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&data, beside.join("there")).unwrap();
            std::os::unix::fs::symlink(data.join("audit.ndjson"), beside.join("link")).unwrap();
            assert!(is_own(&beside.join("there/audit.ndjson")) && is_own(&beside.join("link")));
            assert!(!is_own(&beside.join("there/sales.csv")));
        }
        drop(held);
        assert!(!is_own(&roads[0]));
    }
}
