//! How SQLite protects a write, which depends on the drive that holds the file.
//!
//! WAL mode is fast, but all programs that have the file open share memory, and programs on
//! two computers can't. So a drive that may be a network drive gets the classic mode, a
//! rollback journal. It only needs file locks.

use crate::options::{DriveKind, Notice, NoticeKind};
use ruflow_core::error::{ErrorCode::TemporarilyUnavailable, MlflowError};
use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode};
use std::path::Path;
use std::time::Duration;

/// Before the first look at a file that may not be changed or converted afterwards.
pub(super) fn keep_file(conn: &Connection) -> rusqlite::Result<()> {
    // Closing the last connection would move a leftover `-wal` file into the database.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    Ok(())
}

/// Read a file whose journal mode isn't decided yet, without shared memory on a network drive.
pub(super) fn peek(conn: &Connection, drive: DriveKind) -> rusqlite::Result<()> {
    if drive == DriveKind::Local {
        return Ok(());
    }
    // With exclusive locking, SQLite reads a WAL without shared memory. It then also keeps
    // its lock while it waits for another program, so two that wait would block each other.
    // That's why it doesn't wait here.
    conn.busy_timeout(Duration::ZERO)?;
    conn.execute_batch("PRAGMA locking_mode = EXCLUSIVE")
}

/// Choose the journal mode of a new connection. Call it before anything that reads the file.
///
/// The error is [`is_busy`] if the file has to leave WAL mode, but another program uses it.
pub(super) fn set_mode(conn: &Connection, drive: DriveKind) -> rusqlite::Result<()> {
    if drive != DriveKind::Local {
        return leave_wal(conn, drive);
    }
    // If the switch fails, the file stays as it was. NORMAL is only safe with WAL.
    let wal = mode(conn, "PRAGMA journal_mode = WAL").is_ok_and(|m| m == "wal");
    conn.execute_batch(if wal {
        "PRAGMA synchronous = NORMAL"
    } else {
        "PRAGMA synchronous = FULL"
    })
}

fn leave_wal(conn: &Connection, drive: DriveKind) -> rusqlite::Result<()> {
    peek(conn, drive)?;
    if mode(conn, "PRAGMA journal_mode")? == "wal" {
        if mode(conn, "PRAGMA journal_mode = DELETE")? != "delete" {
            let busy = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY);
            return Err(rusqlite::Error::SqliteFailure(busy, None));
        }
        // A crashed program leaves its shared memory behind, and SQLite only removes what it used.
        if let Some(file) = conn.path() {
            let _ = std::fs::remove_file(format!("{file}-shm"));
        }
    }
    conn.busy_timeout(super::BUSY_TIMEOUT)?;
    // SQLite gives the lock back after the next read, so read something.
    conn.execute_batch(
        "PRAGMA locking_mode = NORMAL;
         PRAGMA synchronous = FULL;
         SELECT 1 FROM sqlite_master LIMIT 1;",
    )
}

pub(super) fn is_busy(e: &rusqlite::Error) -> bool {
    e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
}

/// Run a `PRAGMA journal_mode` and return the mode that SQLite ended up in.
fn mode(conn: &Connection, pragma: &str) -> rusqlite::Result<String> {
    let mut stmt = conn.prepare(pragma)?;
    let mut rows = stmt.query([])?;
    let mode = match rows.next()? {
        Some(row) => row.get(0)?,
        None => String::new(),
    };
    // SQLite answers first and writes the switch to the file when the statement ends.
    rows.next()?;
    Ok(mode)
}

/// What the user should know about a database that isn't on a local drive.
pub(super) fn drive_notice(path: &Path, drive: DriveKind) -> Option<Notice> {
    let (is, hint) = match drive {
        DriveKind::Local => return None,
        DriveKind::Network => ("is", ""),
        DriveKind::Unknown => (
            "may be",
            " If it is on a disk of this computer, you can ignore this.",
        ),
    };
    let message = format!(
        "The database '{}' {is} on a network drive. If several computers open the file at the \
         same time, it can be damaged. Run `ruflow server` on the computer that has the file, \
         and let the others connect to that server.{hint}",
        path.display()
    );
    Some(Notice::new(NoticeKind::NetworkDrive, message))
}

pub(super) fn busy_error(path: &Path) -> MlflowError {
    let message = format!(
        "Can't open the database '{}', because another program is using it. On a drive that may \
         be a network drive, ru-flow needs the file for itself for a moment. Close the other \
         program and try again. If there is none, the drive may not support file locks: then run \
         `ruflow server` on the computer that has the file.",
        path.display()
    );
    MlflowError::new(TemporarilyUnavailable, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Only a power failure would show the difference from outside.
    #[test]
    fn every_write_reaches_the_disk_without_wal() {
        let dir = tempfile::tempdir().unwrap();
        for (drive, expected) in [
            (DriveKind::Local, 1),   // NORMAL
            (DriveKind::Network, 2), // FULL
            (DriveKind::Unknown, 2),
        ] {
            let conn = Connection::open(dir.path().join(format!("{drive:?}.db"))).unwrap();
            set_mode(&conn, drive).unwrap();
            let synchronous: i64 = conn
                .query_row("PRAGMA synchronous", [], |r| r.get(0))
                .unwrap();
            assert_eq!(synchronous, expected, "{drive:?}");
        }
    }
}
