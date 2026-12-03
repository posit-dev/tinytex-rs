//! The process-wide install lock and the per-distribution update flags.
//!
//! One registry entry per distribution holds the lock that serializes
//! installation operations (install, update, format rebuild, remove) and the
//! "update done" and "TeX Live is too old" flags, which every compile of the
//! distribution in the process shares. `Tlmgr` clears them on
//! `set_repository` and when `texlive.tlpdb` changed from outside.
//!
//! The lock has two layers, always taken in this order: the in-process mutex,
//! then an advisory file lock on `<root>/.tinytex-rs.lock`. `tlmgr` does not
//! guard against concurrent writers (eight concurrent installs all exit 0 and
//! only one is recorded in `texlive.tlpdb`), and separate processes (a test
//! runner's per-test processes, a preview plus a render) share no mutex. The
//! file lock serializes them. It is released when its handle closes, so a
//! killed holder releases it. A root that is unknown, or a lock file that
//! cannot be created or locked (a read-only tree), leaves the in-process
//! mutex as the only layer. The lock is advisory: a person running `tlmgr`
//! by hand ignores it.
//!
//! The lock protects an operation, not data, so a poisoned `std` mutex is
//! recovered from. Waiting polls `try_lock` on both layers and gives up when
//! the host's [`Exec::interrupted`] turns true.

use std::collections::HashMap;
use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, SystemTime};

use crate::detect::Distribution;
use crate::exec::Exec;

/// How long a waiter sleeps between `try_lock` attempts.
const POLL: Duration = Duration::from_millis(5);

/// The cross-process lock file, at the distribution root. Not under `tlpkg/`:
/// `tlmgr update --self` replaces files there, and on Windows an open handle
/// inside a directory blocks renaming it. The root is never renamed.
const LOCK_FILE: &str = ".tinytex-rs.lock";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Root(PathBuf),
    BinDir(PathBuf),
}

/// The modification time and size of a `texlive.tlpdb`.
pub(crate) type TlpdbStamp = (SystemTime, u64);

/// What the process has learned about one distribution's updates.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Flags {
    /// Some `tlmgr update` has succeeded.
    pub update_done: bool,
    /// An update reported `(local, remote)`: the local TeX Live is older than
    /// the remote repository, so every later update is skipped.
    pub too_old: Option<(u32, u32)>,
    /// The `texlive.tlpdb` as of the last write of the flags or the last
    /// change this process made to the tree; `None` when there is none.
    pub tlpdb: Option<TlpdbStamp>,
}

/// One distribution's lock and flags.
#[derive(Default)]
pub(crate) struct Entry {
    lock: Mutex<()>,
    flags: Mutex<Flags>,
    /// Where the cross-process lock file lives; `None` when the root is
    /// unknown.
    lock_path: Option<PathBuf>,
}

static REGISTRY: LazyLock<Mutex<HashMap<Key, Arc<Entry>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn key_of(dist: &Distribution) -> Key {
    let canon = |p: &PathBuf| p.canonicalize().unwrap_or_else(|_| p.clone());
    match dist.resolved_root() {
        Some(root) => Key::Root(canon(&root)),
        None => Key::BinDir(canon(&dist.bin_dir)),
    }
}

/// The registry entry for `dist`: the root when known (also through a
/// `texbin` link, so one installation reached both ways is one entry), the
/// canonicalized `bin_dir` otherwise.
pub(crate) fn entry_for(dist: &Distribution) -> Arc<Entry> {
    let mut registry = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    registry
        .entry(key_of(dist))
        .or_insert_with_key(|key| {
            Arc::new(Entry {
                lock_path: match key {
                    Key::Root(root) => Some(root.join(LOCK_FILE)),
                    Key::BinDir(_) => None,
                },
                ..Entry::default()
            })
        })
        .clone()
}

/// Proof that the install lock is held. Inner steps take `&InstallGuard`
/// instead of locking again, because `std::sync::Mutex` is not re-entrant.
pub(crate) struct InstallGuard<'a> {
    // Field order is drop order: the file lock goes before the mutex, the
    // reverse of how they were taken.
    _file: Option<File>,
    _held: MutexGuard<'a, ()>,
}

/// Why a wait for the lock ended without the lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WaitInterrupted;

impl Entry {
    /// Takes both layers, polling until each is free or `x.interrupted()` is
    /// true.
    pub(crate) fn acquire<'a>(&'a self, x: &dyn Exec) -> Result<InstallGuard<'a>, WaitInterrupted> {
        let held = loop {
            match self.lock.try_lock() {
                Ok(held) => break held,
                Err(TryLockError::Poisoned(poisoned)) => break poisoned.into_inner(),
                Err(TryLockError::WouldBlock) => {}
            }
            if x.interrupted() {
                return Err(WaitInterrupted);
            }
            std::thread::sleep(POLL);
        };
        let file = self.lock_file(x)?;
        Ok(InstallGuard {
            _file: file,
            _held: held,
        })
    }

    /// Locks the cross-process file. `Ok(None)` when there is no file lock to
    /// take: the root is unknown, the file cannot be created, or the file
    /// system does not support locks. The tree then has only the in-process
    /// layer.
    fn lock_file(&self, x: &dyn Exec) -> Result<Option<File>, WaitInterrupted> {
        let Some(path) = &self.lock_path else {
            return Ok(None);
        };
        let Ok(file) = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
        else {
            return Ok(None);
        };
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Some(file)),
                Err(fs::TryLockError::WouldBlock) => {}
                Err(fs::TryLockError::Error(_)) => return Ok(None),
            }
            if x.interrupted() {
                return Err(WaitInterrupted);
            }
            std::thread::sleep(POLL);
        }
    }

    pub(crate) fn update_flags(&self, f: impl FnOnce(&mut Flags)) {
        f(&mut self.flags.lock().unwrap_or_else(|e| e.into_inner()));
    }
}
