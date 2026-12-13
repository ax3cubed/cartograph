//! Failpoints (HD-08): named places on the write path where `xtask chaos` can make a write fail.
//!
//! Without the `failpoints` feature every function here is an empty inline function, so a release
//! build carries no failpoint code. With it, a point fires when the `FAILPOINTS` environment
//! variable names it (`FAILPOINTS="store::batch_commit=return(diskfull)"`, `;`-separated, read once
//! by [`init`]); the action's argument says which fault: `diskfull`, `readonly` or `fsync`. Other
//! `fail` actions work too (`sleep(ms)` holds a run at a point, `panic`).
//!
//! The names, one per write site:
//! `store::batch_commit` (each batch commit), `store::batch_finish` (the last commit and WAL
//! truncate), `store::install_fsync` and `store::install_rename` (the rebuild's rename into place),
//! `store::progress_write`, `core::write_private_fsync` and `core::write_private_rename` (the
//! registry and the other private files), `facts::cache_put` (the fact cache) and
//! `index::snapshot_write` (the replay snapshot).

use std::io;

/// The fault a point was told to inject: the argument of `return(...)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    DiskFull,
    ReadOnly,
    Fsync,
}

#[cfg(feature = "failpoints")]
pub fn init() {
    // The scenario's drop would clear the configuration, so it is kept for the process's life.
    std::mem::forget(fail::FailScenario::setup());
}

#[cfg(not(feature = "failpoints"))]
#[inline(always)]
pub fn init() {}

/// The fault configured at `name`, if any.
#[cfg(feature = "failpoints")]
pub fn at(name: &str) -> Option<Fault> {
    fail::eval(name, |arg| match arg.as_deref() {
        Some("readonly") => Fault::ReadOnly,
        Some("fsync") => Fault::Fsync,
        _ => Fault::DiskFull,
    })
}

#[cfg(not(feature = "failpoints"))]
#[inline(always)]
pub fn at(_name: &str) -> Option<Fault> {
    None
}

/// `Err` with the OS-level error a real fault would give, when `name` is configured.
#[inline]
pub fn io(name: &str) -> io::Result<()> {
    match at(name) {
        None => Ok(()),
        Some(Fault::DiskFull) => Err(io::Error::new(
            io::ErrorKind::StorageFull,
            "No space left on device (injected)",
        )),
        Some(Fault::ReadOnly) => Err(io::Error::new(
            io::ErrorKind::ReadOnlyFilesystem,
            "Read-only file system (injected)",
        )),
        Some(Fault::Fsync) => Err(io::Error::other(
            "fsync failed: Input/output error (injected)",
        )),
    }
}

/// The SQLite primary result code a fault of that kind gives: SQLITE_FULL, SQLITE_READONLY,
/// SQLITE_IOERR. For the crates that wrap it in `rusqlite::Error::SqliteFailure`.
#[inline]
pub fn sqlite_code(name: &str) -> Option<i32> {
    at(name).map(|f| match f {
        Fault::DiskFull => 13,
        Fault::ReadOnly => 8,
        Fault::Fsync => 10,
    })
}
