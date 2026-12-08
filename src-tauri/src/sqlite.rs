// Opening a Tezcatl database. The desktop app, the command line and agents' MCP servers share
// these files, so a moment of lock contention while one opens is expected: it is retried quietly,
// and only a lock that persists reaches the owner.
use rusqlite::{Connection, ErrorCode};
use std::{path::Path, thread, time::Duration};

fn contended(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(
            ErrorCode::DatabaseBusy
                | ErrorCode::DatabaseLocked
                | ErrorCode::FileLockingProtocolFailed
        )
    )
}

// Opens `path` with a busy timeout and the given pragmas, retrying lock contention up to five
// times over about 1.5 seconds.
pub fn open(path: &Path, pragmas: &str) -> rusqlite::Result<Connection> {
    let attempt = || -> rusqlite::Result<Connection> {
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(2))?;
        db.execute_batch(pragmas)?;
        Ok(db)
    };
    let mut wait = Duration::from_millis(50);
    for _ in 0..5 {
        match attempt() {
            Err(e) if contended(&e) => thread::sleep(wait),
            result => return result,
        }
        wait *= 2;
    }
    attempt()
}

pub(crate) fn open_read_only(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_secs(2))?;
    Ok(db)
}

// The owner-facing words for a lock that outlasted the retries.
pub const LOCKED: &str = "Tezcatl couldn't read its database because another Tezcatl process was using it. It will try again on the next refresh.";

#[cfg(test)]
mod tests {
    #[test]
    fn opens_and_applies_pragmas() {
        let folder = tempfile::tempdir().unwrap();
        let db = super::open(&folder.path().join("a.sqlite"), "PRAGMA journal_mode=WAL;").unwrap();
        let mode: String = db
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
    }
}
