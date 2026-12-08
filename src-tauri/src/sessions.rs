use crate::{
    redaction::Redactor,
    vault::{linked, Directory, DirectoryApproval, Error},
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    ffi::OsStr,
    fs,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

#[path = "session_catalog.rs"]
mod catalog;
pub use catalog::{Catalog, CatalogSession, ConversationPage};
#[path = "session_activity.rs"]
mod activity;
pub use activity::{Activity, ActivityTotal, ActivityTurn, ToolContext, Usage};
#[path = "session_packet.rs"]
mod packet;
pub use packet::{HandoffCutoff, HandoffMessage, HandoffSource};
#[path = "teleport.rs"]
pub mod teleport;

type Result<T> = std::result::Result<T, Error>;
// The owner-facing words for a corrupt session index. The index is derived
// from the session files, so rebuilding it loses nothing.
pub const INDEX_DAMAGED: &str = "The session index is damaged. Close Tezcatl, delete session-index.sqlite in its data folder and reopen it to rebuild the index from your session files.";
const SCAN_LOCK: &str = "session-scan.lock";
const CHUNK_CHARS: usize = 32_768;
const CLAUDE_IDENTITY_CHARS: usize = 256;
const PI_PARENT_SESSION_CHARS: usize = 1024;
const SOURCES_DB: &str = "session-sources.sqlite";
const CHUNKS_SCHEMA: &str = "CREATE VIRTUAL TABLE IF NOT EXISTS chunks USING fts5(text,id UNINDEXED,source UNINDEXED,path UNINDEXED,offset UNINDEXED,length UNINDEXED,line UNINDEXED,digest UNINDEXED,session UNINDEXED,project UNINDEXED,timestamp UNINDEXED,role UNINDEXED);";
// CROSS JOIN keeps the indexed file lookup outside the FTS5 rowid lookup.
#[cfg_attr(not(test), allow(dead_code))]
const EVIDENCE_CHUNKS: &str = "SELECT c.text FROM locations l CROSS JOIN chunks c ON c.rowid=l.row
    WHERE l.source=?1 AND l.path=?2 AND c.offset=?3 AND c.digest=?4 ORDER BY c.rowid";
fn error(e: impl ToString) -> Error {
    Error {
        kind: "sessions",
        message: e.to_string(),
    }
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        let locked = matches!(
            e.sqlite_error_code(),
            Some(
                rusqlite::ErrorCode::DatabaseBusy
                    | rusqlite::ErrorCode::DatabaseLocked
                    | rusqlite::ErrorCode::FileLockingProtocolFailed
            )
        );
        let damaged = matches!(
            e.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
        );
        if locked {
            error(crate::sqlite::LOCKED)
        } else if damaged {
            error(INDEX_DAMAGED)
        } else {
            error(e)
        }
    }
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[derive(Clone)]
pub struct Sessions {
    data: PathBuf,
    source_pins: Arc<Mutex<HashMap<String, SourceDirectory>>>,
}
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct ScanReport {
    pub refreshed: u64,
    pub failed: u64,
    pub indexed: u64,
    pub skipped: u64,
    pub malformed: u64,
    pub partial: u64,
    pub unsupported: u64,
    pub bytes: u64,
    pub cancelled: bool,
    pub diagnostics: Vec<String>,
    pub total: u64,
    #[serde(rename = "elapsedMs")]
    pub elapsed_ms: f64,
    #[serde(rename = "lastScan")]
    pub last_scan: String,
    #[serde(rename = "lastSuccess")]
    pub last_success: Option<String>,
    #[serde(rename = "indexDamaged")]
    pub index_damaged: bool,
    // Failures recorded so far; they stay ahead of coverage notes.
    #[serde(skip)]
    problems: usize,
}
impl ScanReport {
    fn diagnose(&mut self, message: String) {
        if self.diagnostics.len() < 100 {
            self.diagnostics.push(message.chars().take(1024).collect());
        }
    }
    // A file or folder that could not be read. Failures go before coverage
    // notes and push them out of the 100-line list, so they are never cut.
    fn fail(&mut self, message: String) {
        self.failed += 1;
        if self.problems >= 100 {
            return;
        }
        self.diagnostics
            .insert(self.problems, message.chars().take(1024).collect());
        self.diagnostics.truncate(100);
        self.problems += 1;
    }
}
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Source {
    pub id: String,
    pub root: String,
}
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Identity {
    #[serde(
        default,
        rename = "parentSession",
        skip_serializing_if = "Option::is_none"
    )]
    pub parent_session: Option<String>,
    pub harness: String,
    pub record: String,
    pub parent: String,
    pub branch: String,
    pub sidechain: bool,
}
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Hit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<Identity>,
    pub id: String,
    pub source: String,
    pub path: String,
    pub offset: i64,
    pub length: i64,
    pub line: i64,
    pub digest: String,
    pub session: String,
    pub project: String,
    pub timestamp: String,
    pub role: String,
    pub text: String,
}
impl Hit {
    pub(crate) fn mask_provider_metadata(&mut self, redactor: &mut Redactor) {
        self.path = redactor.mask(&self.path);
        if let Some(identity) = &mut self.identity {
            let mut mask = |field: &mut String, limit: Option<usize>| {
                // The index may already have cut off the rest of a secret.
                if limit.is_some_and(|limit| field.chars().nth(limit - 1).is_some()) {
                    field.clear();
                } else {
                    *field = redactor.mask(field);
                }
            };
            let limit = (identity.harness == "Claude Code").then_some(CLAUDE_IDENTITY_CHARS);
            for field in [
                &mut identity.record,
                &mut identity.parent,
                &mut identity.branch,
            ] {
                mask(field, limit);
            }
            if let Some(parent_session) = &mut identity.parent_session {
                mask(parent_session, Some(PI_PARENT_SESSION_CHARS));
            }
        }
    }
}
#[derive(Debug, Serialize)]
pub struct Context {
    pub stale: bool,
    pub warning: String,
    pub messages: Vec<Hit>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct SourceDirectory {
    root: DirectoryApproval,
    archive: Option<DirectoryApproval>,
    #[serde(default)]
    codex_parent: Option<DirectoryApproval>,
    #[serde(default)]
    antigravity_parent: Option<DirectoryApproval>,
}

struct OpenSource {
    directory: Directory,
    codex_parent: Option<DirectoryApproval>,
    antigravity_parent: Option<Directory>,
}

impl OpenSource {
    fn antigravity_metadata(&self) -> Option<HashMap<String, AntigravityMeta>> {
        self.antigravity_parent
            .as_ref()
            .and_then(read_antigravity_metadata)
    }
}

impl Sessions {
    pub(crate) fn for_existing_data(data: PathBuf) -> Self {
        Self {
            data,
            source_pins: Arc::default(),
        }
    }
    pub(crate) fn data_dir(&self) -> &Path {
        &self.data
    }
    pub fn new(data: PathBuf) -> Result<Self> {
        let data = crate::legacy::prepare(&data, true)?;
        fs::create_dir_all(&data)?;
        let result = Self::for_existing_data(data.canonicalize()?);
        let state = result.state()?;
        state.execute_batch(
            "CREATE TABLE IF NOT EXISTS sources(id TEXT PRIMARY KEY,root TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS removed_sources(id TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS purged_sources(id TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS source_directories(id TEXT PRIMARY KEY,identity TEXT NOT NULL);",
        )?;
        // Sources recorded before identity pinning are adopted once. Whether any are waiting is
        // fixed when this marker is first written: a new install has none, and a source that
        // loses its identity later is never adopted. Earlier builds adopted only while no source
        // had an identity, so one chosen first left every older source unread.
        state.execute_batch(
            "BEGIN IMMEDIATE;
             CREATE TABLE IF NOT EXISTS source_adoption(id INTEGER PRIMARY KEY CHECK(id=1),pending INTEGER NOT NULL);
             INSERT OR IGNORE INTO source_adoption SELECT 1,EXISTS(SELECT 1 FROM sources WHERE id NOT IN (SELECT id FROM source_directories));
             COMMIT;",
        )?;
        result.index()?.execute_batch(CHUNKS_SCHEMA)?;
        result.index()?.execute_batch(
            "CREATE TABLE IF NOT EXISTS details(id TEXT PRIMARY KEY,value TEXT NOT NULL);",
        )?;
        result.index()?.execute_batch("CREATE TABLE IF NOT EXISTS lineage(source TEXT,path TEXT,record TEXT,parent TEXT,offset INTEGER,length INTEGER,digest TEXT,row INTEGER,PRIMARY KEY(source,path,offset)); CREATE INDEX IF NOT EXISTS lineage_records ON lineage(source,path,record);")?;
        result.index()?.execute_batch("
            CREATE TABLE IF NOT EXISTS files(source TEXT,path TEXT,offset INTEGER,line INTEGER,digest TEXT,session TEXT,project TEXT,PRIMARY KEY(source,path));
            CREATE TABLE IF NOT EXISTS antigravity_workers(source TEXT,path TEXT,session TEXT,PRIMARY KEY(source,path));
            CREATE TABLE IF NOT EXISTS status(id INTEGER PRIMARY KEY,report TEXT);
            CREATE TABLE IF NOT EXISTS index_migrations(name TEXT PRIMARY KEY);")?;
        result.index()?.execute_batch("CREATE TABLE IF NOT EXISTS refresh_files(source TEXT,path TEXT,fingerprint TEXT,PRIMARY KEY(source,path));")?;
        result.index()?.execute_batch("CREATE TABLE IF NOT EXISTS session_coverage(source TEXT,path TEXT,partial INTEGER,malformed INTEGER,unsupported INTEGER,PRIMARY KEY(source,path));")?;
        result.index()?.execute_batch("CREATE TABLE IF NOT EXISTS session_activity(source TEXT,path TEXT,fingerprint TEXT,value TEXT,PRIMARY KEY(source,path));")?;
        let mut db = result.index()?;
        let catalog_id_index: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_index_list('session_catalog') WHERE name='session_catalog_id')",
            [],
            |r| r.get(0),
        )?;
        if !catalog_id_index {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            // Older catalogs can contain unreadable JSON. A missing cache row is rebuilt on demand.
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS session_catalog(source TEXT,path TEXT,fingerprint TEXT,value TEXT,PRIMARY KEY(source,path));
                 DELETE FROM session_catalog WHERE json_valid(value) IS NOT 1;
                 CREATE INDEX IF NOT EXISTS session_catalog_id ON session_catalog(json_extract(value,'$.id'));",
            )?;
            tx.commit()?;
        }
        let locations_migrated = |db: &Connection| {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM index_migrations WHERE name='locations')",
                [],
                |r| r.get::<_, bool>(0),
            )
        };
        if !locations_migrated(&db)? {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if !locations_migrated(&tx)? {
                // Older versions could create the table and quit before copying its rows.
                tx.execute_batch(
                    "CREATE TABLE IF NOT EXISTS locations(id TEXT PRIMARY KEY,row INTEGER,source TEXT,path TEXT);
                     INSERT OR IGNORE INTO locations SELECT id,rowid,source,path FROM chunks;
                     CREATE INDEX IF NOT EXISTS source_paths ON locations(source,path);
                     INSERT INTO index_migrations VALUES('locations');",
                )?;
            }
            tx.commit()?;
        }
        // A failed or busy cleanup leaves the revoked source hidden until the next retry.
        if let Ok(Some(_guard)) = result.scan_guard(false) {
            let _ = result.purge_pending_sources(&state);
        }
        Ok(result)
    }
    fn state(&self) -> Result<Connection> {
        Ok(crate::sqlite::open(
            &self.data.join(SOURCES_DB),
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA cache_size=-4096;",
        )?)
    }
    fn index(&self) -> Result<Connection> {
        Ok(crate::sqlite::open(
            &self.data.join("session-index.sqlite"),
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA cache_size=-4096;",
        )?)
    }
    fn searchable_index(&self) -> Result<Connection> {
        let db = self.index()?;
        db.execute(
            "ATTACH DATABASE ?1 AS source_state",
            [self.data.join(SOURCES_DB).to_string_lossy().as_ref()],
        )?;
        Ok(db)
    }
    pub fn sources(&self) -> Result<Vec<Source>> {
        let db = self.state()?;
        Self::source_rows(&db)
    }
    fn source_rows(db: &Connection) -> Result<Vec<Source>> {
        let mut stmt = db.prepare("SELECT id,root FROM sources ORDER BY root")?;
        let rows = stmt.query_map([], |r| {
            Ok(Source {
                id: r.get(0)?,
                root: r.get(1)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    // Chunks from one message must be joined before masking credentials across a chunk boundary.
    pub(crate) fn search_records(
        db: &Connection,
        session: &CatalogSession,
        mut matched: impl FnMut(&str) -> bool,
    ) -> Result<()> {
        let mut stmt = db.prepare_cached(
            "SELECT c.offset,c.text FROM locations l CROSS JOIN chunks c ON c.rowid=l.row
             WHERE l.source=?1 AND l.path=?2 ORDER BY l.row",
        )?;
        let mut rows = stmt.query(params![session.source, session.path])?;
        let mut offset = None;
        let mut record = String::new();
        while let Some(row) = rows.next()? {
            let next = Some(row.get::<_, i64>(0)?);
            if next != offset && offset.is_some() {
                if matched(&record) {
                    return Ok(());
                }
                record.clear();
            }
            record.push_str(row.get_ref(1)?.as_str().map_err(error)?);
            offset = next;
        }
        if offset.is_some() {
            matched(&record);
        }
        Ok(())
    }
    // Whether a harness's own session folder exists here and could be offered as a source: not
    // enabled, not overlapping one that is (a Codex day folder inside it, say), not removed before.
    pub fn offerable(&self, root: &Path) -> Result<bool> {
        if !fs::symlink_metadata(root).is_ok_and(|m| m.is_dir() && !linked(&m)) {
            return Ok(false);
        }
        let root = root.canonicalize()?;
        let id = digest(root.to_string_lossy().as_bytes());
        let removed = self
            .state()?
            .query_row("SELECT 1 FROM removed_sources WHERE id=?1", [&id], |_| {
                Ok(())
            })
            .optional()?
            .is_some();
        Ok(!removed
            && !self.sources()?.iter().any(|source| {
                let enabled = Path::new(&source.root);
                enabled.starts_with(&root) || root.starts_with(enabled)
            }))
    }
    // New authority comes from the owner: the native folder picker, or the one-click offer of a
    // harness's own session folder, apart from following newer Codex day folders under a sessions
    // folder the owner already chose a day of.
    pub fn enable(&self, root: &Path) -> Result<Source> {
        let _guard = self.scan_guard(true)?;
        self.enable_locked(root)
    }
    fn enable_locked(&self, root: &Path) -> Result<Source> {
        let (root, authority) = Self::approve_root(root)?;
        self.enable_canonical(&root, &authority, true)
    }
    fn approve_root(root: &Path) -> Result<(PathBuf, SourceDirectory)> {
        if linked(&fs::symlink_metadata(root)?) {
            return Err(error(
                "Choose a real source directory, not a junction or symlink.",
            ));
        }
        let root = root.canonicalize()?;
        let (directory, archive) = if let Some((archive_path, _)) = codex_day(&root) {
            let archive = Directory::open(&archive_path)?;
            let identity = archive.approve()?;
            let day = archive.descend(root.strip_prefix(&archive_path).map_err(error)?)?;
            (day, Some(identity))
        } else {
            (Directory::open(&root)?, None)
        };
        let authority = SourceDirectory {
            root: directory.approve()?,
            archive,
            codex_parent: bound_companion_parent(&directory, "sessions")
                .and_then(|parent| parent.approve().ok()),
            antigravity_parent: if companion_parent(&root, "brain").is_some() {
                Some(
                    bound_companion_parent(&directory, "brain")
                        .ok_or_else(antigravity_parent_changed)?
                        .approve()?,
                )
            } else {
                None
            },
        };
        Ok((root, authority))
    }
    // Sources enabled before Tezcatl pinned folder identities have no recorded identity. When no
    // source has one yet, the rows predate pinning and were written by Tezcatl after the owner
    // chose them, so each folder still at its exact canonical path is approved once and recorded,
    // instead of asking for every source again. A folder that moved or became a link still needs
    // the picker, and a single missing identity later on is never filled in this way.
    fn adopt_legacy_sources(&self, db: &Connection) -> Result<()> {
        let pending: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM source_adoption WHERE pending=1)",
            [],
            |r| r.get(0),
        )?;
        if !pending {
            return Ok(());
        }
        for source in Self::source_rows(db)? {
            let recorded: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM source_directories WHERE id=?1)",
                [&source.id],
                |r| r.get(0),
            )?;
            if recorded {
                continue;
            }
            let Ok((root, authority)) = Self::approve_root(Path::new(&source.root)) else {
                continue;
            };
            if root.to_string_lossy() != source.root.as_str() {
                continue;
            }
            db.execute(
                "INSERT OR IGNORE INTO source_directories VALUES(?1,?2)",
                params![source.id, serde_json::to_string(&authority).map_err(error)?],
            )?;
            let pinned = [
                Some(&authority.root),
                authority.archive.as_ref(),
                authority.codex_parent.as_ref(),
                authority.antigravity_parent.as_ref(),
            ]
            .into_iter()
            .flatten()
            .any(DirectoryApproval::is_pinned);
            if pinned {
                self.source_pins
                    .lock()
                    .map_err(error)?
                    .insert(source.id.clone(), authority);
            }
        }
        db.execute("UPDATE source_adoption SET pending=0 WHERE id=1", [])?;
        Ok(())
    }
    fn enable_canonical(
        &self,
        root: &Path,
        authority: &SourceDirectory,
        chosen: bool,
    ) -> Result<Source> {
        if root.starts_with(&self.data) || self.data.starts_with(root) {
            return Err(error(
                "Session sources and application data must be separate directories.",
            ));
        }
        let root = root.to_string_lossy().into_owned();
        let source = Source {
            id: digest(root.as_bytes()),
            root,
        };
        let mut state = self.state()?;
        let pending = state.query_row(
            "SELECT EXISTS(SELECT 1 FROM removed_sources WHERE id=?1 AND id NOT IN (SELECT id FROM purged_sources))",
            [&source.id],
            |r| r.get(0),
        )?;
        // Re-enabling starts from a clean index, even if an earlier removal failed to purge.
        if pending {
            self.purge_revoked_source(&state, &source.id)?;
        }
        let tx = state.transaction()?;
        let added = tx.execute(
            "INSERT OR IGNORE INTO sources VALUES(?1,?2)",
            params![source.id, source.root],
        )?;
        if chosen || added != 0 {
            tx.execute(
                "INSERT OR REPLACE INTO source_directories VALUES(?1,?2)",
                params![source.id, serde_json::to_string(authority).map_err(error)?],
            )?;
        }
        if chosen && added == 0 {
            // An explicitly reselected path may now contain a different archive with preserved mtimes.
            self.index()?
                .execute("DELETE FROM refresh_files WHERE source=?1", [&source.id])?;
        }
        // Choosing a folder again undoes an earlier removal.
        tx.execute("DELETE FROM removed_sources WHERE id=?1", [&source.id])?;
        tx.execute("DELETE FROM purged_sources WHERE id=?1", [&source.id])?;
        tx.commit()?;
        if chosen || added != 0 {
            let mut pins = self.source_pins.lock().map_err(error)?;
            if [
                Some(&authority.root),
                authority.archive.as_ref(),
                authority.codex_parent.as_ref(),
                authority.antigravity_parent.as_ref(),
            ]
            .into_iter()
            .flatten()
            .any(DirectoryApproval::is_pinned)
            {
                pins.insert(source.id.clone(), authority.clone());
            } else {
                pins.remove(&source.id);
            }
        }
        Ok(source)
    }

    fn source_directory(
        &self,
        db: &Connection,
        source: &Source,
    ) -> Result<Option<SourceDirectory>> {
        let lookup = || {
            db.query_row(
                "SELECT identity FROM source_directories WHERE id=?1",
                [&source.id],
                |r| r.get::<_, String>(0),
            )
            .optional()
        };
        let mut identity = lookup()?;
        if identity.is_none() {
            self.adopt_legacy_sources(db)?;
            identity = lookup()?;
        }
        let Some(identity) = identity else {
            return Ok(None);
        };
        let saved: SourceDirectory = serde_json::from_str(&identity).map_err(error)?;
        let pins = self.source_pins.lock().map_err(error)?;
        Ok(Some(
            pins.get(&source.id)
                .filter(|pinned| **pinned == saved)
                .cloned()
                .unwrap_or(saved),
        ))
    }

    fn open_source(&self, db: &Connection, source: &Source) -> Result<OpenSource> {
        let path = Path::new(&source.root);
        let authority = self.source_directory(db, source)?.ok_or_else(|| {
            error("Choose this source folder again to confirm its identity and resume reading.")
        })?;
        let changed =
            || error("The selected source directory changed. Choose it again to resume reading.");
        let directory = if let Some((archive_path, _)) = codex_day(path) {
            let expected = authority.archive.as_ref().ok_or_else(changed)?;
            let archive = Directory::open(&archive_path)?;
            if !expected.matches(&archive)? {
                return Err(changed());
            }
            archive.descend(path.strip_prefix(&archive_path).map_err(error)?)?
        } else {
            Directory::open(path)?
        };
        if !authority.root.matches(&directory)? {
            return Err(changed());
        }
        let antigravity_parent = if companion_parent(path, "brain").is_some() {
            let expected = authority
                .antigravity_parent
                .ok_or_else(antigravity_parent_changed)?;
            let parent = bound_companion_parent(&directory, "brain")
                .ok_or_else(antigravity_parent_changed)?;
            if !expected.matches(&parent)? {
                return Err(antigravity_parent_changed());
            }
            Some(parent)
        } else {
            None
        };
        Ok(OpenSource {
            directory,
            codex_parent: authority.codex_parent,
            antigravity_parent,
        })
    }

    // Codex writes each day's chats to `sessions/YYYY/MM/DD`. A source that is one of those day
    // folders brings in later days under the same `sessions` folder (never earlier ones), so a
    // new day's work is indexed without picking its folder by hand.
    fn follow_codex_days(&self) -> Result<()> {
        let state = self.state()?;
        let mut latest = Vec::<(_, Directory, DirectoryApproval, _, _)>::new();
        for source in self.sources()? {
            let Some((sessions, date)) = codex_day(Path::new(&source.root)) else {
                continue;
            };
            let Some(authority) = self.source_directory(&state, &source)? else {
                continue;
            };
            let Some(expected) = authority.archive else {
                continue;
            };
            if let Some((_, _, _, newest, parent)) = latest
                .iter_mut()
                .find(|(root, _, id, _, _)| *root == sessions && *id == expected)
            {
                if date > *newest {
                    *newest = date;
                    *parent = authority.codex_parent;
                }
            } else if let Ok(archive) = Directory::open(&sessions) {
                if expected.matches(&archive).unwrap_or(false) {
                    latest.push((sessions, archive, expected, date, authority.codex_parent));
                }
            }
        }
        for (_, archive, identity, newest, parent) in latest {
            for (year, year_dir) in numbered(&archive, 4) {
                for (month, month_dir) in numbered(&year_dir, 2) {
                    for (day, day_dir) in numbered(&month_dir, 2) {
                        if (year, month, day) > newest {
                            if let Ok(root) = day_dir.approve() {
                                self.follow(
                                    day_dir.path(),
                                    &SourceDirectory {
                                        root,
                                        archive: Some(identity.clone()),
                                        codex_parent: parent.clone(),
                                        antigravity_parent: None,
                                    },
                                );
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
    // Enables a followed day folder unless the owner removed it. A folder that cannot be read
    // or added is skipped; the next refresh tries again.
    fn follow(&self, folder: &Path, authority: &SourceDirectory) {
        let id = digest(folder.to_string_lossy().as_bytes());
        let removed = self.state().ok().and_then(|db| {
            db.query_row("SELECT 1 FROM removed_sources WHERE id=?1", [&id], |_| {
                Ok(())
            })
            .optional()
            .ok()
        });
        if removed == Some(None) {
            let _ = self.enable_canonical(folder, authority, false);
        }
    }
    // Index version 1 (2026-10-10) adds queued owner prompts, so Claude Code transcripts indexed
    // before it are read again once: an empty digest fails the scan's prefix check. It runs under
    // the scan lock, so a scan by an older running copy cannot write the old digests back.
    fn migrate(&self) -> Result<()> {
        let mut db = self.index()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version < 1 {
            tx.execute_batch(r#"
                UPDATE files SET digest='' WHERE (source,path) IN (SELECT l.source,l.path FROM locations l JOIN details d ON d.id=l.id WHERE d.value LIKE '%"harness":"Claude Code"%');
                DELETE FROM refresh_files WHERE (source,path) IN (SELECT source,path FROM files WHERE digest='');
                PRAGMA user_version=1;"#)?;
        }
        // Re-read older Antigravity passages with the current record validation.
        if version < 2 {
            tx.execute_batch(r#"
                UPDATE files SET digest='' WHERE (source,path) IN (SELECT l.source,l.path FROM locations l JOIN details d ON d.id=l.id WHERE d.value LIKE '%"harness":"Antigravity"%');
                DELETE FROM refresh_files WHERE (source,path) IN (SELECT source,path FROM files WHERE digest='');
                PRAGMA user_version=2;"#)?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn rebuild(&self) -> Result<()> {
        let _guard = self.scan_guard(true)?;
        let mut db = self.index()?;
        let tx = db.transaction()?;
        // Recreate only derived FTS storage instead of deleting every posting individually.
        tx.execute_batch("DROP TABLE chunks;")?;
        tx.execute_batch(CHUNKS_SCHEMA)?;
        tx.execute("DELETE FROM files", [])?;
        tx.execute("DELETE FROM locations", [])?;
        tx.execute("DELETE FROM details", [])?;
        tx.execute("DELETE FROM lineage", [])?;
        tx.execute("DELETE FROM status", [])?;
        tx.execute("DELETE FROM session_catalog", [])?;
        tx.execute("DELETE FROM refresh_files", [])?;
        tx.execute("DELETE FROM session_coverage", [])?;
        tx.execute("DELETE FROM session_activity", [])?;
        tx.commit()?;
        Ok(())
    }
    pub fn remove(&self, id: &str) -> Result<()> {
        let _guard = self.scan_guard(true)?;
        let mut state = self.state()?;
        let tx = state.transaction()?;
        tx.execute("DELETE FROM sources WHERE id=?1", [id])?;
        tx.execute("DELETE FROM source_directories WHERE id=?1", [id])?;
        tx.execute("INSERT OR IGNORE INTO removed_sources VALUES(?1)", [id])?;
        tx.execute("DELETE FROM purged_sources WHERE id=?1", [id])?;
        tx.commit()?;
        self.source_pins.lock().map_err(error)?.remove(id);
        self.purge_revoked_source(&state, id).map_err(|e| {
            error(format!(
                "Source disabled. Index cleanup will retry on the next scan. {}",
                e.message
            ))
        })
    }
    fn purge_pending_sources(&self, state: &Connection) -> Result<()> {
        let mut stmt = state.prepare(
            "SELECT id FROM removed_sources WHERE id NOT IN (SELECT id FROM purged_sources)
             AND id NOT IN (SELECT id FROM sources)",
        )?;
        let ids = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for id in ids {
            self.purge_revoked_source(state, &id)?;
        }
        Ok(())
    }
    fn purge_revoked_source(&self, state: &Connection, id: &str) -> Result<()> {
        let mut db = self.index()?;
        // Only record completion after the index deletion is durable.
        db.pragma_update(None, "synchronous", "FULL")?;
        let tx = db.transaction()?;
        purge(&tx, id, None)?;
        tx.commit()?;
        state.execute("INSERT OR IGNORE INTO purged_sources VALUES(?1)", [id])?;
        Ok(())
    }
    pub fn last_scan(&self) -> Result<Option<ScanReport>> {
        let report: Option<String> = self
            .index()?
            .query_row("SELECT report FROM status WHERE id=1", [], |r| r.get(0))
            .optional()?;
        report
            .map(|json| serde_json::from_str(&json).map_err(error))
            .transpose()
    }
    // The app and the command line share one data folder, so scans and source changes are
    // serialised by a lock file rather than an in-process mutex. Without `wait`, a held lock
    // returns None at once; with it, the caller waits for the other scan to finish.
    fn scan_guard(&self, wait: bool) -> Result<Option<fs::File>> {
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.data.join(SCAN_LOCK))?;
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Some(file)),
                Err(fs::TryLockError::WouldBlock) if !wait => return Ok(None),
                Err(fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(200))
                }
                Err(fs::TryLockError::WouldBlock) => return Err(error("A session scan is running in another Tezcatl window or command. Try again when it finishes.")),
                Err(fs::TryLockError::Error(e)) => return Err(e.into()),
            }
        }
    }
    pub fn scan_running(&self) -> bool {
        fs::OpenOptions::new()
            .write(true)
            .open(self.data.join(SCAN_LOCK))
            .is_ok_and(|file| matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock)))
    }
    pub fn scan(&self, progress: impl FnMut(&ScanReport) -> bool) -> Result<ScanReport> {
        self.run_scan(false, progress)
    }
    pub fn refresh(&self, progress: impl FnMut(&ScanReport) -> bool) -> Result<ScanReport> {
        self.run_scan(true, progress)
    }
    fn run_scan(
        &self,
        changed_only: bool,
        progress: impl FnMut(&ScanReport) -> bool,
    ) -> Result<ScanReport> {
        // A refresh while another process scans is skipped: that scan covers the same files,
        // and the app's timer or the next hook asks again. A full scan waits its turn.
        let Some(_guard) = self.scan_guard(!changed_only)? else {
            let mut report = self.last_scan()?.unwrap_or_default();
            report.diagnostics = vec![
                "Another Tezcatl window or command is already scanning; this refresh was skipped."
                    .into(),
            ];
            return Ok(report);
        };
        self.purge_pending_sources(&self.state()?)?;
        self.follow_codex_days()?;
        self.migrate()?;
        let started = std::time::Instant::now();
        let previous_success = self.last_scan()?.and_then(|r| r.last_success);
        let mut report = self.scan_inner(changed_only, progress)?;
        let db = self.index()?;
        report.total =
            db.query_row("SELECT count(*) FROM locations", [], |r| r.get::<_, i64>(0))? as u64;
        report.elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        let seconds = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(error)?
            .as_secs() as i64;
        report.last_scan = chrono::DateTime::from_timestamp(seconds, 0)
            .ok_or_else(|| error("Invalid scan time"))?
            .to_rfc3339();
        report.last_success = if !report.cancelled
            && report.failed == 0
            && report.partial == 0
            && report.malformed == 0
            && report.unsupported == 0
        {
            Some(report.last_scan.clone())
        } else {
            previous_success
        };
        db.execute(
            "INSERT OR REPLACE INTO status VALUES(1,?1)",
            [serde_json::to_string(&report).map_err(error)?],
        )?;
        Ok(report)
    }
    fn scan_inner(
        &self,
        changed_only: bool,
        mut progress: impl FnMut(&ScanReport) -> bool,
    ) -> Result<ScanReport> {
        let mut report = ScanReport::default();
        let mut db = self.index()?;
        let state = self.state()?;
        for source in self.sources()? {
            let root = PathBuf::from(&source.root);
            let opened = match self.open_source(&state, &source) {
                Ok(opened) => opened,
                Err(e) => {
                    report.fail(format!("{}: {}", source.root, e.message));
                    continue;
                }
            };
            let mut paths = Vec::new();
            if let Err(e) = discover(&opened.directory, &mut paths, &mut || progress(&report)) {
                if e.kind == "cancelled" {
                    report.cancelled = true;
                    return Ok(report);
                }
                report.fail(format!("{}: {}", source.root, e.message));
                continue;
            }
            let relatives: std::collections::BTreeSet<_> = paths
                .iter()
                .map(|path| {
                    path.strip_prefix(&root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/")
                })
                .collect();
            let old: Vec<String> = {
                let mut stmt = db.prepare("SELECT path FROM files WHERE source=?1")?;
                let rows = stmt.query_map([&source.id], |r| r.get(0))?;
                rows.collect::<std::result::Result<_, _>>()?
            };
            for relative in old.into_iter().filter(|p| !relatives.contains(p)) {
                let tx = db.transaction()?;
                purge(&tx, &source.id, Some(&relative))?;
                tx.commit()?;
            }
            let agy_meta = opened.antigravity_metadata().unwrap_or_default();
            for relative in relatives {
                if !progress(&report) {
                    report.cancelled = true;
                    return Ok(report);
                }
                let classification = if agy_meta.is_empty() {
                    None
                } else {
                    antigravity_session_id(&root, &relative)
                        .and_then(|id| antigravity_meta_for(&agy_meta, &id).map(|meta| (id, meta)))
                };
                let agy_project = classification
                    .as_ref()
                    .and_then(|(_, meta)| meta.workspace_label.as_deref());
                if let Some((id, meta)) = classification {
                    catalog::remember_antigravity_worker(&db, &source.id, &relative, &id, meta)?;
                }
                let file = match open_transcript(&opened.directory, &relative) {
                    Ok(file) => file,
                    Err(e) => {
                        report.refreshed += 1;
                        report.fail(format!("{relative}: {}", e.message));
                        continue;
                    }
                };
                let path = root.join(&relative);
                let current_fingerprint = || file_fingerprint(&file, &path, agy_project);
                let fingerprint = current_fingerprint();
                if changed_only {
                    let saved: Option<String> = db
                        .query_row(
                            "SELECT fingerprint FROM refresh_files WHERE source=?1 AND path=?2",
                            params![source.id, relative],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if fingerprint.is_some() && fingerprint == saved {
                        let coverage = file_coverage(&db, &source.id, &relative)?;
                        report.partial += coverage.0;
                        report.malformed += coverage.1;
                        report.unsupported += coverage.2;
                        continue;
                    }
                }
                report.refreshed += 1;
                match Self::scan_file(
                    &mut db,
                    &source,
                    &relative,
                    &file,
                    &agy_meta,
                    &mut report,
                    &mut progress,
                ) {
                    Err(e) if e.kind == "cancelled" => {
                        report.cancelled = true;
                        return Ok(report);
                    }
                    Err(e) => {
                        report.index_damaged |= e.message == INDEX_DAMAGED;
                        report.fail(format!("{relative}: {}", e.message));
                    }
                    Ok(()) => {
                        // If the writer advanced while reading, retry on the next poll.
                        if let Some(before) = fingerprint {
                            if current_fingerprint().as_ref() == Some(&before) {
                                db.execute(
                                    "INSERT OR REPLACE INTO refresh_files VALUES(?1,?2,?3)",
                                    params![source.id, relative, before],
                                )?;
                            }
                        }
                    }
                }
            }
        }
        Ok(report)
    }
    fn scan_file(
        db: &mut Connection,
        source: &Source,
        relative: &str,
        file: &fs::File,
        agy_meta: &HashMap<String, AntigravityMeta>,
        report: &mut ScanReport,
        progress: &mut impl FnMut(&ScanReport) -> bool,
    ) -> Result<()> {
        let root = Path::new(&source.root);
        let path = root.join(relative);
        let mut reader = BufReader::with_capacity(65_536, file);
        // The native layout identifies the transcript even when its first line is unreadable.
        let native_antigravity = is_antigravity_log(&path, "transcript.jsonl");
        let header = if native_antigravity {
            Value::Null
        } else {
            let mut first = Vec::new();
            (&mut reader)
                .take(1_048_576)
                .read_until(b'\n', &mut first)?;
            serde_json::from_slice::<Value>(&first).unwrap_or(Value::Null)
        };
        let antigravity = native_antigravity || is_antigravity_record(&header);
        let pi = !antigravity && header["type"] == "session" && header["version"] == 3;
        // Claude Code names its project folder after the working directory, which for Tezcatl's
        // own runs is a generation scratch folder. Other harnesses' logs there are kept.
        let codex = !antigravity && header["type"] == "session_meta";
        let extraction = ["tezcatl-extraction", crate::legacy::EXTRACTION_SOURCE];
        let agy_session = if antigravity {
            antigravity_session_id(root, relative).unwrap_or_default()
        } else {
            String::new()
        };
        let agy_project = antigravity_meta_for(agy_meta, &agy_session)
            .and_then(|meta| meta.workspace_label.as_deref())
            .unwrap_or_default();
        let saved: Option<(i64, i64, String, String, String)> = db
            .query_row(
                "SELECT offset,line,digest,session,project FROM files WHERE source=?1 AND path=?2",
                params![source.id, relative],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let has_checkpoint = saved.is_some();
        if (codex
            && extraction
                .iter()
                .any(|source| header["payload"]["source"] == *source))
            || (antigravity && extraction_folder(agy_project))
            || (!codex
                && !pi
                && !antigravity
                && relative
                    .split(['/', '\\'])
                    .next()
                    .is_some_and(extraction_folder))
        {
            if has_checkpoint {
                let tx = db.transaction()?;
                purge(&tx, &source.id, Some(relative))?;
                tx.commit()?;
            }
            report.skipped += 1;
            report.diagnose(format!("{relative}: Tezcatl extraction session excluded"));
            return Ok(());
        }
        reader.seek(SeekFrom::Start(0))?;
        let (mut offset, mut line, expected, mut session, mut project) = saved.unwrap_or_default();
        let mut hasher = Sha256::new();
        let metadata_changed = antigravity && (session != agy_session || project != agy_project);
        let mut left = if metadata_changed { 0 } else { offset as u64 };
        let mut buf = [0u8; 65_536];
        while left > 0 {
            if !progress(report) {
                return Err(cancelled());
            }
            let n = reader.read(&mut buf[..left.min(65_536) as usize])?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            left -= n as u64;
        }
        if has_checkpoint
            && (metadata_changed
                || left > 0
                || format!("{:x}", hasher.clone().finalize()) != expected)
        {
            offset = 0;
            line = 0;
            session.clear();
            project.clear();
            hasher = Sha256::new();
            reader.seek(SeekFrom::Start(0))?;
            let tx = db.transaction()?;
            purge(&tx, &source.id, Some(relative))?;
            tx.commit()?;
        }
        if pi {
            session = header["id"].as_str().unwrap_or("").into();
            project = header["cwd"].as_str().unwrap_or("").into();
        } else if antigravity {
            session = agy_session;
            project = agy_project.into();
        }
        let before = (report.partial, report.malformed, report.unsupported);
        let retained = file_coverage(db, &source.id, relative)?;
        report.malformed += retained.1;
        report.unsupported += retained.2;
        let start_offset = offset;
        loop {
            let tx = db.transaction()?;
            let mut stopped = false;
            let mut was_cancelled = false;
            for _ in 0..128 {
                if !progress(report) {
                    was_cancelled = true;
                    break;
                }
                let before = hasher.clone();
                let record = match read_line(&mut reader, &mut hasher, &mut || progress(report)) {
                    Ok(Some(record)) => record,
                    Ok(None) => {
                        stopped = true;
                        break;
                    }
                    Err(e) if e.kind == "cancelled" => {
                        hasher = before;
                        was_cancelled = true;
                        break;
                    }
                    Err(e) => return Err(e),
                };
                if !record.complete {
                    hasher = before;
                    report.partial += 1;
                    stopped = true;
                    break;
                }
                line += 1;
                report.bytes += record.length as u64;
                if record.length > 1_048_576 {
                    report.skipped += 1;
                    report.diagnose(format!("{relative}:{line}: record exceeds 1 MiB; skipped"));
                } else {
                    let record_hash = digest(&record.bytes);
                    let record_length = record.length;
                    match serde_json::from_slice::<Value>(&record.bytes) {
                        Err(_) => report.malformed += 1,
                        Ok(record) => {
                            let mut entry_row = None;
                            let p = &record["payload"];
                            if !antigravity && record["type"] == "session" {
                                report.skipped += 1;
                                if !pi {
                                    report.unsupported += 1;
                                    report.diagnose(format!("{relative}:{line}: unsupported Pi session version {}; only installed v3 is supported", record["version"]));
                                }
                            } else if !antigravity && record["type"] == "session_meta" {
                                session = p["session_id"]
                                    .as_str()
                                    .or(p["id"].as_str())
                                    .unwrap_or("")
                                    .into();
                                project = p["cwd"].as_str().unwrap_or("").into();
                                report.skipped += 1;
                            } else if !antigravity && record["type"] == "turn_context" {
                                if let Some(cwd) = p["cwd"].as_str() {
                                    project = cwd.into();
                                }
                                report.skipped += 1;
                            } else if let Some((role, text)) = message(&record, pi, antigravity) {
                                let mut identity = if pi {
                                    pi_identity(&record)
                                } else if antigravity {
                                    antigravity_identity(&record)
                                } else {
                                    claude_identity(&record)
                                };
                                if pi {
                                    if let Some(identity) = &mut identity {
                                        identity.parent_session =
                                            header["parentSession"].as_str().map(|s| {
                                                s.chars().take(PI_PARENT_SESSION_CHARS).collect()
                                            });
                                    }
                                }
                                if !pi && !antigravity && identity.is_some() {
                                    session = record["sessionId"].as_str().unwrap_or("").into();
                                    project = record["cwd"].as_str().unwrap_or("").into();
                                    if unsupported_claude_content(&record) {
                                        report.unsupported += 1;
                                        report.diagnose(format!("{relative}:{line}: unsupported Claude content; supported text retained"));
                                    }
                                }
                                if pi && unsupported_pi_content(&record) {
                                    report.unsupported += 1;
                                    report.diagnose(format!("{relative}:{line}: unsupported Pi content; supported text retained"));
                                }
                                let timestamp = if antigravity {
                                    antigravity_timestamp(&record)
                                } else {
                                    record["timestamp"]
                                        .as_str()
                                        .or_else(|| record["created_at"].as_str())
                                }
                                .unwrap_or("");
                                let hash = record_hash.clone();
                                for (part, text) in chunks(&text).into_iter().enumerate() {
                                    let id = digest(
                                        format!(
                                            "{}:{relative}:{offset}:{hash}:{CHUNK_CHARS}:{part}",
                                            source.id
                                        )
                                        .as_bytes(),
                                    );
                                    tx.execute("INSERT INTO chunks(text,id,source,path,offset,length,line,digest,session,project,timestamp,role) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",params![text,id,source.id,relative,offset,record_length,line,hash,session,project,timestamp,role])?;
                                    tx.execute(
                                        "INSERT INTO locations VALUES(?1,?2,?3,?4)",
                                        params![id, tx.last_insert_rowid(), source.id, relative],
                                    )?;
                                    entry_row.get_or_insert(tx.last_insert_rowid());
                                    if let Some(identity) = &identity {
                                        tx.execute(
                                            "INSERT INTO details VALUES(?1,?2)",
                                            params![
                                                id,
                                                serde_json::to_string(identity).map_err(error)?
                                            ],
                                        )?;
                                    }
                                    report.indexed += 1;
                                }
                            } else {
                                report.skipped += 1;
                                if !known_nontext(&record, pi, antigravity) {
                                    report.unsupported += 1;
                                    report.diagnose(format!(
                                        "{relative}:{line}: unsupported record {}/{}",
                                        record["type"].as_str().unwrap_or("unknown"),
                                        p["type"].as_str().unwrap_or("unknown")
                                    ));
                                }
                            }
                            if pi {
                                if let Some(identity) = pi_identity(&record) {
                                    tx.execute(
                                        "INSERT INTO lineage VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                                        params![
                                            source.id,
                                            relative,
                                            identity.record,
                                            identity.parent,
                                            offset,
                                            record_length,
                                            record_hash,
                                            entry_row
                                        ],
                                    )?;
                                }
                            }
                        }
                    }
                }
                offset += record.length;
            }
            // A cancelled read at the same boundary has learned nothing about the partial tail.
            if was_cancelled && offset == start_offset {
                report.partial += retained.0;
            }
            tx.execute(
                "INSERT OR REPLACE INTO files VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![
                    source.id,
                    relative,
                    offset,
                    line,
                    format!("{:x}", hasher.clone().finalize()),
                    session,
                    project
                ],
            )?;
            tx.execute(
                "INSERT OR REPLACE INTO session_coverage VALUES(?1,?2,?3,?4,?5)",
                params![
                    source.id,
                    relative,
                    (report.partial - before.0) as i64,
                    (report.malformed - before.1) as i64,
                    (report.unsupported - before.2) as i64
                ],
            )?;
            tx.commit()?;
            if was_cancelled {
                return Err(cancelled());
            }
            if stopped {
                return Ok(());
            }
        }
    }
    pub fn search(&self, query: &str) -> Result<Vec<Hit>> {
        self.search_hits(query, false)
    }
    pub(crate) fn search_masked(&self, query: &str) -> Result<Vec<Hit>> {
        self.search_hits(query, true)
    }
    fn search_hits(&self, query: &str, masked: bool) -> Result<Vec<Hit>> {
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let mut terms: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
        terms.sort_by_key(|term| std::cmp::Reverse(term.len()));
        let query = query
            .split_whitespace()
            .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" AND ");
        let db = self.searchable_index()?;
        // Stable index order keeps common-term queries bounded without scoring every match.
        let limit = if masked { 20 } else { 100 };
        let mut stmt = db.prepare("SELECT id,source,path,offset,length,line,digest,session,project,timestamp,role,text,(SELECT value FROM details WHERE id=chunks.id),rowid FROM chunks WHERE chunks MATCH ?1 AND source IN (SELECT id FROM source_state.sources) ORDER BY rowid DESC LIMIT ?2")?;
        let rows = stmt.query_map(params![query, limit], |row| {
            let mut redactor = Redactor::default();
            let mut hit = hit_row_with(row, masked.then_some(&mut redactor))?;
            let (record, chunk) = if masked {
                indexed_record(&db, row.get(13)?)?
            } else {
                let text: String = row.get(11)?;
                let end = text.len();
                (text, 0..end)
            };
            hit.text = excerpt(&record, chunk, &terms, masked.then_some(&mut redactor));
            Ok(hit)
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }
    // User and assistant passages indexed since `since`, in file order, for finding correction moments.
    pub(crate) fn passages_since(&self, since: &str) -> Result<Vec<Hit>> {
        let db = self.searchable_index()?;
        let mut stmt = db.prepare(
            "SELECT id,source,path,offset,length,line,digest,session,project,timestamp,role,
                    substr(text,1,4096),(SELECT value FROM details WHERE id=chunks.id)
             FROM chunks WHERE role IN ('user','assistant') AND timestamp>=?1
               AND source IN (SELECT id FROM source_state.sources) ORDER BY rowid",
        )?;
        let rows = stmt.query_map([since], hit_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
    pub fn evidence(&self, id: &str) -> Result<Hit> {
        self.evidence_with(id, None)
    }
    pub(crate) fn evidence_with(
        &self,
        id: &str,
        mut redactor: Option<&mut Redactor>,
    ) -> Result<Hit> {
        let db = self.searchable_index()?;
        let (mut hit, row) = db.query_row(
            "SELECT id,source,path,offset,length,line,digest,session,project,timestamp,role,'',(SELECT value FROM details WHERE id=chunks.id),rowid
             FROM chunks WHERE rowid=(SELECT row FROM locations WHERE id=?1)
               AND source IN (SELECT id FROM source_state.sources)",
            [id],
            |r| Ok((hit_row_with(r, redactor.as_deref_mut())?, r.get(13)?)),
        )?;
        let (record, chunk) = indexed_record(&db, row)?;
        hit.text = match redactor {
            Some(redactor) => redactor.mask_range(&record, chunk),
            None => record[chunk].to_owned(),
        };
        if self.open(&hit)?.stale {
            return Err(error(
                "Source evidence changed. Scan again and select a current passage.",
            ));
        }
        Ok(hit)
    }
    pub fn open(&self, hit: &Hit) -> Result<Context> {
        let stale = |warning: &str| Context {
            stale: true,
            warning: warning.into(),
            messages: vec![hit.clone()],
        };
        let Some(source) = self.sources()?.into_iter().find(|s| s.id == hit.source) else {
            return Ok(stale("Source is no longer enabled; retained excerpt."));
        };
        let db = self.index()?;
        let row: Option<i64> = db
            .query_row("SELECT row FROM locations WHERE id=?1", [&hit.id], |r| {
                r.get(0)
            })
            .optional()?;
        let Some(row) = row else {
            return Ok(stale("Evidence is no longer indexed; retained excerpt."));
        };
        let mut stmt=db.prepare("SELECT id,source,path,offset,length,line,digest,session,project,timestamp,role,substr(text,1,4096),(SELECT value FROM details WHERE id=chunks.id) FROM chunks WHERE rowid BETWEEN ?1 AND ?2 AND source=?3 AND path=?4 ORDER BY rowid LIMIT 9")?;
        let rows = stmt.query_map(
            params![row.saturating_sub(4), row + 4, hit.source, hit.path],
            hit_row,
        )?;
        let mut messages = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        let selected = messages.iter().find(|m| m.id == hit.id).cloned();
        let mut branch_records = Vec::new();
        let mut branch_warning = String::new();
        // Claude parents may include non-searchable records. Showing the selected
        // record alone preserves its real identity without inventing adjacency.
        let claude = messages.iter().any(|m| {
            m.id == hit.id
                && m.identity
                    .as_ref()
                    .is_some_and(|i| i.harness == "Claude Code")
        });
        if claude {
            messages.retain(|m| m.id == hit.id);
        }
        if let Some(selected) =
            selected.filter(|m| m.identity.as_ref().is_some_and(|i| i.harness == "Pi"))
        {
            let branch = pi_context(&db, selected)?;
            messages = branch.messages;
            branch_records = branch.records;
            branch_warning = branch.warning;
        }
        if !messages.iter().any(|m| {
            m.id == hit.id
                && m.digest == hit.digest
                && m.offset == hit.offset
                && m.length == hit.length
        }) {
            return Ok(stale("Indexed source identity changed; retained excerpt."));
        }
        // Generated quotes can cross internal chunk boundaries. Validate against
        // the complete indexed record, then verify its original bytes below.
        let (indexed_text, _) = indexed_record(&db, row)?;
        // Retained text was masked before it left this PC, so it may match the masked record.
        let mut masked_text = None;
        if !hit
            .text
            .split('…')
            .filter(|part| !part.is_empty())
            .all(|part| {
                indexed_text.contains(part)
                    || masked_text
                        .get_or_insert_with(|| {
                            crate::redaction::Redactor::default().mask(&indexed_text)
                        })
                        .contains(part)
            })
        {
            return Ok(stale(
                "Excerpt no longer matches the indexed source; retained snapshot.",
            ));
        }
        if let Some(selected) = messages.iter_mut().find(|message| message.id == hit.id) {
            selected.text = hit.text.chars().take(4096).collect();
        }
        let mut file = match self
            .open_source(&self.state()?, &source)
            .and_then(|opened| open_transcript(&opened.directory, &hit.path))
        {
            Ok(file) => file,
            Err(_) => return Ok(stale("Source is missing or changed; retained excerpt.")),
        };
        if let Some(selected) = messages
            .iter()
            .find(|m| m.id == hit.id && m.identity.as_ref().is_some_and(|i| i.harness == "Pi"))
        {
            let mut first = Vec::new();
            BufReader::new((&mut file).take(1_048_576)).read_until(b'\n', &mut first)?;
            let header = serde_json::from_slice::<Value>(&first).unwrap_or(Value::Null);
            if header["type"] != "session"
                || header["version"] != 3
                || header["id"].as_str() != Some(selected.session.as_str())
                || header["cwd"].as_str() != Some(selected.project.as_str())
                || header["parentSession"]
                    .as_str()
                    .map(|s| s.chars().take(PI_PARENT_SESSION_CHARS).collect::<String>())
                    != selected.identity.as_ref().unwrap().parent_session
            {
                return Ok(stale("Pi session header changed; retained excerpt."));
            }
        }
        let mut verified = std::collections::HashSet::new();
        let records = messages
            .iter()
            .map(|m| (m.offset, m.length, m.digest.clone()))
            .chain(branch_records);
        for (offset, length, expected) in records {
            if !verified.insert(offset) {
                continue;
            }
            file.seek(SeekFrom::Start(offset as u64))?;
            let mut bytes = Vec::new();
            (&mut file)
                .take(length.clamp(0, 1_048_576) as u64)
                .read_to_end(&mut bytes)?;
            if digest(&bytes) != expected {
                return Ok(stale("Source context changed; retained excerpt."));
            }
        }
        Ok(Context {
            stale: false,
            warning: if claude {
                "Selected Claude record only; parent/sidechain metadata retained. Adjacent records are omitted.".into()
            } else {
                branch_warning
            },
            messages,
        })
    }
}
struct BranchContext {
    messages: Vec<Hit>,
    records: Vec<(i64, i64, String)>,
    warning: String,
}
fn pi_context(db: &Connection, selected: Hit) -> Result<BranchContext> {
    let identity = selected.identity.as_ref().unwrap();
    let mut result = BranchContext { messages: vec![selected.clone()], records: Vec::new(), warning: "Pi archive parent chain to selected entry; other branches, omitted non-text entries and model context replay are excluded.".into() };
    let mut parent = identity.parent.clone();
    let mut before = selected.offset;
    let mut seen = std::collections::HashSet::from([identity.record.clone()]);
    let duplicates: i64 = db.query_row(
        "SELECT count(*) FROM lineage WHERE source=?1 AND path=?2 AND record=?3",
        params![selected.source, selected.path, identity.record],
        |r| r.get(0),
    )?;
    if duplicates != 1 {
        result
            .warning
            .push_str(" Selected entry ID is ambiguous; only that record shown.");
        return Ok(result);
    }
    for _ in 0..128 {
        if parent.is_empty() {
            break;
        }
        if result.messages.len() == 9 || !seen.insert(parent.clone()) {
            result
                .warning
                .push_str(" Bounded or cyclic lineage; earlier entries omitted.");
            break;
        }
        let mut stmt = db.prepare("SELECT parent,offset,length,digest,row FROM lineage WHERE source=?1 AND path=?2 AND record=?3 LIMIT 2")?;
        let rows = stmt.query_map(params![selected.source, selected.path, parent], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<i64>>(4)?,
            ))
        })?;
        let entries = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        if entries.len() != 1 {
            result
                .warning
                .push_str(" Missing or ambiguous parent; earlier entries omitted.");
            break;
        }
        let (next, offset, length, digest, row) = entries.into_iter().next().unwrap();
        if offset >= before {
            result
                .warning
                .push_str(" Parent is not an earlier source entry; earlier entries omitted.");
            break;
        }
        result.records.push((offset, length, digest));
        if let Some(row) = row {
            let hit = db.query_row("SELECT id,source,path,offset,length,line,digest,session,project,timestamp,role,substr(text,1,4096),(SELECT value FROM details WHERE id=chunks.id) FROM chunks WHERE rowid=?1 AND source=?2 AND path=?3", params![row,selected.source,selected.path], hit_row)?;
            result.messages.push(hit);
        }
        parent = next;
        before = offset;
    }
    if !parent.is_empty() {
        result
            .warning
            .push_str(" Parent chain is incomplete or bounded.");
    }
    result.messages.reverse();
    Ok(result)
}
// Chunk rows for one JSONL record are inserted consecutively. Its byte length bounds their count.
fn indexed_record(db: &Connection, row: i64) -> rusqlite::Result<(String, Range<usize>)> {
    let mut stmt = db.prepare_cached(
        "SELECT c.rowid,c.text FROM chunks s CROSS JOIN chunks c
         WHERE s.rowid=?1 AND c.rowid BETWEEN s.rowid-s.length/?2 AND s.rowid+s.length/?2
         AND c.source=s.source AND c.path=s.path AND c.offset=s.offset AND c.digest=s.digest
         ORDER BY c.rowid",
    )?;
    let mut rows = stmt.query(params![row, CHUNK_CHARS as i64])?;
    let mut record = String::new();
    let mut selected = None;
    while let Some(part) = rows.next()? {
        let text: String = part.get(1)?;
        let start = record.len();
        record.push_str(&text);
        if part.get::<_, i64>(0)? == row {
            selected = Some(start..record.len());
        }
    }
    Ok((
        record,
        selected.ok_or(rusqlite::Error::QueryReturnedNoRows)?,
    ))
}

fn excerpt(
    record: &str,
    chunk: Range<usize>,
    terms: &[String],
    redactor: Option<&mut Redactor>,
) -> String {
    let text = &record[chunk.clone()];
    let lower = text.to_lowercase();
    let at = terms.iter().find_map(|term| lower.find(term)).unwrap_or(0);
    let mut lower_bytes = 0;
    let mut original_chars = 0usize;
    for ch in text.chars() {
        if lower_bytes >= at {
            break;
        }
        lower_bytes += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        original_chars += 1;
    }
    let start = original_chars.saturating_sub(60);
    let prefix = if start > 0 { "…" } else { "" };
    // Anchor on the original match even when the search term is itself masked.
    let at = text
        .char_indices()
        .nth(start)
        .map_or(text.len(), |(i, _)| i);
    let masked = redactor.map(|r| r.mask_range(record, chunk.start + at..chunk.end));
    format!(
        "{prefix}{}",
        masked
            .as_deref()
            .unwrap_or(&text[at..])
            .chars()
            .take(240 - prefix.chars().count())
            .collect::<String>()
    )
}
// A discovery optimization only. Opening evidence still verifies its bytes.
fn file_fingerprint(file: &fs::File, path: &Path, agy_project: Option<&str>) -> Option<String> {
    let metadata = file.metadata().ok()?;
    let modified = metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    let mut fingerprint = format!("{}:{}", metadata.len(), modified.as_nanos());
    if agy_project.is_some() || is_antigravity_log(path, "transcript.jsonl") {
        fingerprint.push_str(&format!(
            ":agy-v1:{}",
            digest(agy_project.unwrap_or_default().as_bytes())
        ));
    }
    Some(fingerprint)
}

fn file_coverage(db: &Connection, source: &str, path: &str) -> Result<(u64, u64, u64)> {
    Ok(db.query_row("SELECT partial,malformed,unsupported FROM session_coverage WHERE source=?1 AND path=?2",params![source,path],|r|Ok((r.get::<_,i64>(0)? as u64,r.get::<_,i64>(1)? as u64,r.get::<_,i64>(2)? as u64))).optional()?.unwrap_or_default())
}

const PURGE_FILE_KEY: &str = "source=?1 AND path=?2";

fn purge(tx: &rusqlite::Transaction<'_>, source: &str, path: Option<&str>) -> Result<()> {
    if path.is_none() {
        tx.execute("DELETE FROM antigravity_workers WHERE source=?1", [source])?;
    }
    let (key, args) = match path {
        Some(_) => (PURGE_FILE_KEY, params![source, path]),
        None => ("source=?1", params![source]),
    };
    tx.execute(
        &format!("DELETE FROM details WHERE id IN (SELECT id FROM locations WHERE {key})"),
        args,
    )?;
    tx.execute(
        &format!("DELETE FROM chunks WHERE rowid IN (SELECT row FROM locations WHERE {key})"),
        args,
    )?;
    for table in [
        "locations",
        "session_coverage",
        "session_activity",
        "refresh_files",
        "session_catalog",
        "lineage",
        "files",
    ] {
        tx.execute(&format!("DELETE FROM {table} WHERE {key}"), args)?;
    }
    Ok(())
}
fn hit_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Hit> {
    hit_row_with(r, None)
}
fn hit_row_with(
    r: &rusqlite::Row<'_>,
    mut redactor: Option<&mut Redactor>,
) -> rusqlite::Result<Hit> {
    let mut field = |column, limit| -> rusqlite::Result<String> {
        let mut value: String = r.get(column)?;
        if let Some(redactor) = redactor.as_deref_mut() {
            value = redactor.mask(&value);
        }
        Ok(value.chars().take(limit).collect())
    };
    Ok(Hit {
        identity: r
            .get::<_, Option<String>>(12)?
            .map(|s| {
                serde_json::from_str(&s).map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        12,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })
            })
            .transpose()?,
        id: r.get(0)?,
        source: r.get(1)?,
        path: r.get(2)?,
        offset: r.get(3)?,
        length: r.get(4)?,
        line: r.get(5)?,
        digest: r.get(6)?,
        session: field(7, 256)?,
        project: field(8, 1024)?,
        timestamp: field(9, 128)?,
        role: field(10, 128)?,
        text: r.get::<_, String>(11)?.chars().take(4096).collect(),
    })
}
fn cancelled() -> Error {
    Error {
        kind: "cancelled",
        message: "Session scan cancelled; checkpoints retained.".into(),
    }
}
fn discover(
    dir: &Directory,
    out: &mut Vec<PathBuf>,
    check: &mut impl FnMut() -> bool,
) -> Result<()> {
    dir.visit_entries(|name, directory| {
        if !check() {
            return Err(cancelled());
        }
        if directory {
            return discover(&dir.child(name)?, out, check);
        }
        let path = dir.path().join(name);
        if path.extension().is_some_and(|e| path_name_is(e, "jsonl"))
            && !is_antigravity_log(&path, "transcript_full.jsonl")
        {
            out.push(path);
        }
        Ok(())
    })
}

fn transcript_path(relative: &str) -> Result<&Path> {
    let path = Path::new(relative);
    if relative.is_empty()
        || path.components().any(|part| {
            !matches!(part, std::path::Component::Normal(name)
            if !cfg!(windows) || !name.as_encoded_bytes().contains(&b':'))
        })
    {
        return Err(error("Invalid relative source path."));
    }
    Ok(path)
}

fn open_transcript(directory: &Directory, relative: &str) -> Result<fs::File> {
    Ok(directory.read_exclusive_file(transcript_path(relative)?)?)
}

struct Record {
    bytes: Vec<u8>,
    length: i64,
    complete: bool,
}
fn read_line(
    reader: &mut impl BufRead,
    hash: &mut Sha256,
    check: &mut impl FnMut() -> bool,
) -> Result<Option<Record>> {
    let mut bytes = Vec::new();
    let mut length = 0i64;
    loop {
        if !check() {
            return Err(cancelled());
        }
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return Ok((length > 0).then_some(Record {
                bytes,
                length,
                complete: false,
            }));
        }
        let end = buf.iter().position(|&b| b == b'\n').map(|at| at + 1);
        let n = end.unwrap_or(buf.len());
        hash.update(&buf[..n]);
        let take = n.min(1_048_577usize.saturating_sub(bytes.len()));
        bytes.extend_from_slice(&buf[..take]);
        length += n as i64;
        reader.consume(n);
        if end.is_some() {
            return Ok(Some(Record {
                bytes,
                length,
                complete: true,
            }));
        }
    }
}
fn text_parts(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return s.into();
    }
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|c| match c["type"].as_str() {
                    Some("input_text" | "output_text" | "text") => c["text"].as_str(),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}
// A prompt the owner typed while Claude Code was working, stored as a `queued_command` attachment
// with origin `human` (absent in older versions). Task notifications and subagent hand-backs share
// the shape with other origins and modes.
// Queued prompts in sidechain (subagent) records are left out: those are not the owner's.
fn claude_queued_prompt(record: &Value) -> Option<&str> {
    let attachment = &record["attachment"];
    let owner = record["type"] == "attachment"
        && record["sessionId"].is_string()
        && record["isSidechain"] != true
        && attachment["type"] == "queued_command"
        && attachment["commandMode"] == "prompt"
        && (attachment.get("origin").is_none_or(Value::is_null)
            || attachment["origin"]["kind"] == "human");
    owner
        .then(|| attachment["prompt"].as_str())
        .flatten()
        .filter(|prompt| !prompt.trim().is_empty())
}
fn claude_identity(record: &Value) -> Option<Identity> {
    (record["sessionId"].is_string()
        && (record["message"].is_object()
            && matches!(record["type"].as_str(), Some("user" | "assistant"))
            || claude_queued_prompt(record).is_some()))
    .then(|| Identity {
        parent_session: None,
        harness: "Claude Code".into(),
        record: record["uuid"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(CLAUDE_IDENTITY_CHARS)
            .collect(),
        parent: record["parentUuid"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(CLAUDE_IDENTITY_CHARS)
            .collect(),
        branch: record["gitBranch"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(CLAUDE_IDENTITY_CHARS)
            .collect(),
        sidechain: record["isSidechain"].as_bool().unwrap_or(false),
    })
}
fn claude_text(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.into();
    }
    content
        .as_array()
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| match part["type"].as_str() {
                    Some("text") => part["text"].as_str().map(str::to_owned),
                    Some("tool_result") => Some(claude_text(&part["content"])),
                    _ => None,
                })
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}
// Owner and assistant text for generation: text parts only, without tool results, thinking, meta,
// compaction summaries, API error notices or harness control blocks (a command's arguments stay).
fn claude_generation_text(record: &Value) -> Option<String> {
    if record["isSidechain"] == true {
        return None;
    }
    claude_turn_text(record)
}

fn claude_turn_text(record: &Value) -> Option<String> {
    if claude_identity(record).is_none()
        || record["isMeta"] == true
        || record["isCompactSummary"] == true
        || record["isApiErrorMessage"] == true
        || record["message"]["model"] == "<synthetic>"
    {
        return None;
    }
    let queued = claude_queued_prompt(record);
    let text = queued.map_or_else(|| text_parts(&record["message"]["content"]), str::to_owned);
    let arguments = text
        .split_once("<command-args>")
        .and_then(|(_, rest)| rest.split_once("</command-args>"))
        .is_some_and(|(arguments, _)| !arguments.trim().is_empty());
    let owner = record["type"] == "user" || queued.is_some();
    (!text.trim().is_empty() && (!owner || arguments || catalog::is_prompt(&text))).then_some(text)
}
fn unsupported_claude_content(record: &Value) -> bool {
    if claude_queued_prompt(record).is_some() {
        return false;
    }
    fn unknown(content: &Value) -> bool {
        if content.is_string() {
            return false;
        }
        content.as_array().is_none_or(|parts| {
            parts.iter().any(|part| match part["type"].as_str() {
                Some("text") => !part["text"].is_string(),
                Some("thinking" | "redacted_thinking" | "image" | "tool_use") => false,
                Some("tool_result") => unknown(&part["content"]),
                _ => true,
            })
        })
    }
    unknown(&record["message"]["content"])
}
fn pi_identity(record: &Value) -> Option<Identity> {
    let id = record["id"].as_str()?;
    let parent = if record["parentId"].is_null() && record.get("parentId").is_some() {
        ""
    } else {
        record["parentId"].as_str()?
    };
    (!id.is_empty() && id.len() <= 256 && parent.len() <= 256).then(|| Identity {
        parent_session: None,
        harness: "Pi".into(),
        record: id.into(),
        parent: parent.into(),
        branch: String::new(),
        sidechain: false,
    })
}
fn unsupported_pi_content(record: &Value) -> bool {
    let content = if record["type"] == "custom_message" {
        &record["content"]
    } else {
        &record["message"]["content"]
    };
    if content.is_string() {
        return false;
    }
    content.as_array().is_none_or(|parts| {
        parts.iter().any(|part| match part["type"].as_str() {
            Some("text") => !part["text"].is_string(),
            Some("image" | "thinking" | "toolCall") => false,
            _ => true,
        })
    })
}
#[derive(Debug, Clone, Default, Serialize)]
pub(super) struct AntigravityMeta {
    pub title: Option<String>,
    pub workspace_label: Option<String>,
    pub internal: bool,
}

fn antigravity_metadata_digest(meta: &AntigravityMeta) -> Result<String> {
    Ok(digest(&serde_json::to_vec(&meta).map_err(error)?))
}

fn path_name_is(name: &OsStr, expected: &str) -> bool {
    name == expected || (cfg!(windows) && name.eq_ignore_ascii_case(expected))
}

fn extraction_folder(project: &str) -> bool {
    let folded;
    let project = if cfg!(windows) {
        folded = project.to_ascii_lowercase();
        &folded
    } else {
        project
    };
    project.contains(crate::runner_process::SCRATCH_PREFIX)
        || project.contains(crate::legacy::SCRATCH_PREFIX)
}

fn is_antigravity_log(path: &Path, filename: &str) -> bool {
    path.file_name().is_some_and(|n| path_name_is(n, filename))
        && path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|n| path_name_is(n, "logs"))
        && path
            .parent()
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .is_some_and(|n| path_name_is(n, ".system_generated"))
}

fn is_antigravity_record(record: &Value) -> bool {
    matches!(
        record["type"].as_str(),
        Some("USER_INPUT" | "PLANNER_RESPONSE" | "SYSTEM_MESSAGE" | "GENERIC")
    ) && record["step_index"].is_u64()
        && (record["status"].is_null() || record["status"].is_string())
}

fn antigravity_timestamp(record: &Value) -> Option<&str> {
    ["created_at", "timestamp"]
        .into_iter()
        .filter_map(|field| record[field].as_str())
        .find(|value| chrono::DateTime::parse_from_rfc3339(value).is_ok())
}

fn antigravity_session_id(root: &Path, relative: &str) -> Option<String> {
    let relative = Path::new(relative);
    let absolute = root.join(relative);
    let name = absolute
        .ancestors()
        .find(|path| {
            path.file_name()
                .is_some_and(|name| path_name_is(name, ".system_generated"))
        })
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .or_else(|| relative.parent().and_then(Path::file_name))
        .or_else(|| relative.file_stem())?;
    Some(name.to_string_lossy().into_owned())
}

fn antigravity_meta_key(id: &str) -> std::borrow::Cow<'_, str> {
    if cfg!(windows) {
        id.to_ascii_lowercase().into()
    } else {
        id.into()
    }
}

fn antigravity_meta_for<'a>(
    metadata: &'a HashMap<String, AntigravityMeta>,
    id: &str,
) -> Option<&'a AntigravityMeta> {
    metadata.get(antigravity_meta_key(id).as_ref())
}

fn antigravity_identity(record: &Value) -> Option<Identity> {
    let step = record["step_index"].as_u64()?;
    Some(Identity {
        parent_session: None,
        harness: "Antigravity".into(),
        record: format!("step-{step}"),
        parent: String::new(),
        branch: String::new(),
        sidechain: false,
    })
}

fn decode_workspace_label(uri: &str) -> Option<String> {
    let uri = uri.trim();
    let decoded = if uri
        .get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file://"))
    {
        let rest = &uri[7..];
        let (authority, path) = rest.split_once('/')?;
        if (!authority.is_empty() && !authority.eq_ignore_ascii_case("localhost"))
            || path.contains(['?', '#'])
        {
            return None;
        }
        percent_encoding::percent_decode_str(&rest[authority.len()..])
            .decode_utf8()
            .ok()?
    } else {
        uri.into()
    };
    let drive_path = |path: &str| matches!(path.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic());
    let path = decoded
        .strip_prefix('/')
        .filter(|path| drive_path(path))
        .unwrap_or(&decoded);
    let absolute = drive_path(path)
        || path
            .strip_prefix('/')
            .is_some_and(|rest| !rest.starts_with(['/', '\\']));
    // Keep a usable project label without clipping a possible credential.
    (absolute
        && !path.split(['/', '\\']).any(|part| part.trim_end() == "..")
        && !path.chars().any(char::is_control)
        && path.chars().nth(1024).is_none())
    .then(|| path.to_owned())
}

fn companion_parent<'a>(root: &'a Path, container: &str) -> Option<&'a Path> {
    root.ancestors()
        .find(|path| {
            path.file_name()
                .is_some_and(|name| path_name_is(name, container))
        })?
        .parent()
}

fn bound_companion_parent(directory: &Directory, container: &str) -> Option<Directory> {
    let parent_path = companion_parent(directory.path(), container)?;
    let parent = Directory::open(parent_path).ok()?;
    let relative = directory.path().strip_prefix(parent_path).ok()?;
    let selected = parent.try_clone().ok()?.descend(relative).ok()?;
    (selected.identity().ok()? == directory.identity().ok()?).then_some(parent)
}

fn antigravity_parent_changed() -> Error {
    error("The Antigravity metadata parent changed or needs approval. Choose it again by selecting the session source folder.")
}

// Antigravity keeps conversation metadata (titles, workspace URIs, internal flags) in
// `<app_data_dir>/cache/conversation_metadata.json` beside its `brain` folder.
fn read_antigravity_metadata(parent: &Directory) -> Option<HashMap<String, AntigravityMeta>> {
    let file = parent
        .read_file(Path::new("cache/conversation_metadata.json"))
        .ok()?;
    let mut bytes = Vec::new();
    const LIMIT: usize = 4 * 1024 * 1024;
    file.take(LIMIT as u64 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > LIMIT {
        return None;
    }
    let value = serde_json::from_slice::<Value>(&bytes).ok()?;
    let conversations = value["conversations"].as_object()?;
    let mut out = HashMap::new();
    for (id, entry) in conversations {
        let summary = &entry["summary"];
        if entry.get("summary").is_some_and(|value| !value.is_object())
            || entry
                .get("is_internal")
                .is_some_and(|value| !value.is_boolean())
            || summary
                .get("Internal")
                .is_some_and(|value| !value.is_boolean())
            || (entry.get("is_internal").is_none() && !summary.is_object())
        {
            continue;
        }
        let title = summary["Title"]
            .as_str()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
        let workspace_label = summary["WorkspaceURIs"].as_array().and_then(|uris| {
            uris.iter()
                .filter_map(Value::as_str)
                .find_map(decode_workspace_label)
        });
        let internal = entry["is_internal"].as_bool() == Some(true)
            || summary["Internal"].as_bool() == Some(true);
        if out
            .insert(
                antigravity_meta_key(id).into_owned(),
                AntigravityMeta {
                    title,
                    workspace_label,
                    internal,
                },
            )
            .is_some()
        {
            return None;
        }
    }
    Some(out)
}

fn known_nontext(record: &Value, pi: bool, antigravity: bool) -> bool {
    if antigravity {
        return is_antigravity_record(record);
    }
    if pi {
        if record["type"] == "session" {
            return record["version"] == 3;
        }
        if pi_identity(record).is_none() {
            return false;
        }
        return match record["type"].as_str() {
            Some("message") => {
                matches!(
                    record["message"]["role"].as_str(),
                    Some("user" | "assistant" | "toolResult" | "system")
                ) && !unsupported_pi_content(record)
            }
            Some("custom_message") => !unsupported_pi_content(record),
            Some(
                "model_change"
                | "thinking_level_change"
                | "usage"
                | "compaction"
                | "context_edit"
                | "branch_summary"
                | "custom"
                | "label"
                | "session_info",
            ) => true,
            _ => false,
        };
    }
    if claude_identity(record).is_some() {
        return !unsupported_claude_content(record);
    }

    match record["type"].as_str() {
        Some(
            "attachment"
            | "atis-latch"
            | "custom-title"
            | "last-prompt"
            | "agent-name"
            | "bridge-session"
            | "queue-operation"
            | "file-history-delta"
            | "file-history-snapshot"
            | "progress"
            | "summary"
            | "system"
            | "event_msg"
            | "compacted"
            | "world_state"
            | "inter_agent_communication_metadata"
            | "token_usage_record",
        ) => true,
        Some("response_item") => matches!(
            record["payload"]["type"].as_str(),
            Some(
                "reasoning"
                    | "function_call"
                    | "custom_tool_call"
                    | "tool_search_call"
                    | "tool_search_output"
            )
        ),
        _ => false,
    }
}
fn message(record: &Value, pi: bool, antigravity: bool) -> Option<(String, String)> {
    if antigravity {
        if !is_antigravity_record(record) {
            return None;
        }
        if record["status"].as_str().is_some_and(|s| s != "DONE") {
            return None;
        }
        let role = match record["type"].as_str()? {
            "USER_INPUT" => "user",
            "PLANNER_RESPONSE" => "assistant",
            _ => return None,
        };
        let text = record["content"].as_str()?.to_owned();
        return (!text.trim().is_empty()).then_some((role.into(), text));
    }
    if pi {
        pi_identity(record)?;
        let (role, content) = match record["type"].as_str()? {
            "message" => {
                let role = match record["message"]["role"].as_str()? {
                    "user" => "user",
                    "assistant" => "assistant",
                    "toolResult" => "tool",
                    "system" => "system",
                    _ => return None,
                };
                (role, &record["message"]["content"])
            }
            "custom_message" => ("custom", &record["content"]),
            _ => return None,
        };
        let text = text_parts(content);
        return (!text.is_empty()).then(|| (role.into(), text));
    }
    if let Some(prompt) = claude_queued_prompt(record) {
        return Some(("user".into(), prompt.into()));
    }
    if claude_identity(record).is_some() {
        let content = &record["message"]["content"];
        let tool = content
            .as_array()
            .is_some_and(|parts| parts.iter().all(|p| p["type"] == "tool_result"));
        let role = if tool {
            "tool"
        } else {
            record["message"]["role"].as_str().unwrap_or("unknown")
        };
        let text = claude_text(content);
        return (!text.is_empty()).then(|| (role.into(), text));
    }
    if record["type"] != "response_item" {
        return None;
    }
    let p = &record["payload"];
    let kind = p["type"].as_str()?;
    let (role, text) = match kind {
        "message" => (
            p["role"].as_str().unwrap_or("unknown").into(),
            text_parts(&p["content"]),
        ),
        "agent_message" => (
            p["author"].as_str().unwrap_or("assistant").into(),
            text_parts(&p["content"]),
        ),
        "function_call_output" | "custom_tool_call_output" => {
            ("tool".into(), text_parts(&p["output"]))
        }
        _ => return None,
    };
    (!text.is_empty()).then_some((role, text))
}
fn chunks(text: &str) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut chars = text.chars();
    loop {
        let chunk: String = chars.by_ref().take(CHUNK_CHARS).collect();
        if chunk.is_empty() {
            break;
        }
        chunks.push(chunk);
    }
    chunks
}

// `(sessions folder, date)` when `root` is a Codex day folder `.../sessions/YYYY/MM/DD`.
fn codex_day(root: &Path) -> Option<(PathBuf, (u32, u32, u32))> {
    let part = |path: &Path, width: usize| digits(path.file_name()?.to_str()?, width);
    let month = root.parent()?;
    let year = month.parent()?;
    let sessions = year.parent()?;
    if !sessions.file_name()?.eq_ignore_ascii_case("sessions") {
        return None;
    }
    Some((
        sessions.to_path_buf(),
        (part(year, 4)?, part(month, 2)?, part(root, 2)?),
    ))
}

// Subfolders of `folder` named by `width` digits, with their numbers.
fn numbered(folder: &Directory, width: usize) -> Vec<(u32, Directory)> {
    let mut found = Vec::new();
    let _ = folder.visit_entries(|name, directory| {
        if directory {
            if let (Some(number), Ok(child)) = (
                name.to_str().and_then(|s| digits(s, width)),
                folder.child(name),
            ) {
                found.push((number, child));
            }
        }
        Ok(())
    });
    found
}

// A folder name of exactly `width` digits, as a number.
fn digits(name: &str, width: usize) -> Option<u32> {
    (name.len() == width && name.bytes().all(|b| b.is_ascii_digit()))
        .then(|| name.parse().ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn query_plan(db: &Connection, sql: &str, args: impl rusqlite::Params) -> String {
        db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map(args, |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
            .join("\n")
    }

    #[test]
    fn evidence_reads_only_the_selected_files_rowids_in_record_order() {
        let data = tempfile::tempdir().unwrap();
        let archive = Sessions::new(data.path().into()).unwrap();
        let db = archive.index().unwrap();
        let args = params!["source", "a", 42, "digest"];
        let plan = query_plan(&db, EVIDENCE_CHUNKS, args);
        assert!(
            plan.contains("source_paths (source=? AND path=?)"),
            "{plan}"
        );
        assert!(
            plan.lines()
                .any(|line| line.contains("VIRTUAL TABLE INDEX") && line.ends_with(":=")),
            "{plan}"
        );

        db.execute_batch("INSERT INTO chunks(rowid,text,source,path,offset,digest) VALUES
            (2,'second','source','a',42,'digest'), (1,'first','source','a',42,'digest'),
            (3,'other offset','source','a',10,'digest'), (4,'other digest','source','a',42,'old'),
            (5,'other path','source','b',42,'digest'), (6,'other source','sibling','a',42,'digest');
            INSERT INTO locations SELECT CAST(rowid AS TEXT),rowid,source,path FROM chunks ORDER BY rowid DESC;").unwrap();
        let texts = db
            .prepare(EVIDENCE_CHUNKS)
            .unwrap()
            .query_map(args, |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(texts, ["first", "second"]);
    }

    #[test]
    fn open_transcript_rejects_traversal_and_windows_path_prefixes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("source");
        fs::create_dir(&root).unwrap();
        fs::write(dir.path().join("outside.jsonl"), "{}\n").unwrap();
        let root = root.canonicalize().unwrap();
        let directory = Directory::open(&root).unwrap();
        assert_eq!(
            open_transcript(&directory, "../outside.jsonl")
                .unwrap_err()
                .message,
            "Invalid relative source path."
        );
        if cfg!(windows) {
            fs::create_dir(root.join("logs")).unwrap();
            for path in [
                "C:/outside.jsonl",
                "logs/C:/outside.jsonl",
                "logs/file.jsonl:stream",
            ] {
                assert_eq!(
                    open_transcript(&directory, path).unwrap_err().message,
                    "Invalid relative source path."
                );
            }
        }
    }

    #[test]
    fn open_transcript_refuses_a_hard_link_to_a_file_outside_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("source");
        fs::create_dir(&root).unwrap();
        let outside = dir.path().join("outside.jsonl");
        fs::write(&outside, "{}\n").unwrap();
        fs::hard_link(&outside, root.join("linked.jsonl")).unwrap();
        fs::write(root.join("own.jsonl"), "{}\n").unwrap();
        let directory = Directory::open(&root.canonicalize().unwrap()).unwrap();
        assert!(open_transcript(&directory, "linked.jsonl")
            .unwrap_err()
            .message
            .contains("hard link"));
        assert!(open_transcript(&directory, "own.jsonl").is_ok());
    }

    #[test]
    fn a_new_file_needs_no_write_lock_before_reading_records() {
        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("new.jsonl"),
            include_bytes!("../tests/fixtures/codex.jsonl"),
        )
        .unwrap();
        let archive = Sessions::new(data.path().into()).unwrap();
        let source = archive.enable(root.path()).unwrap();
        let mut db = archive.index().unwrap();
        db.busy_timeout(Duration::ZERO).unwrap();
        let mut other = archive.index().unwrap();
        let mut writer = Some(
            other
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .unwrap(),
        );
        let agy_meta = std::collections::HashMap::new();
        let mut report = ScanReport::default();
        let opened = archive
            .open_source(&archive.state().unwrap(), &source)
            .unwrap();
        let file = open_transcript(&opened.directory, "new.jsonl").unwrap();
        Sessions::scan_file(
            &mut db,
            &source,
            "new.jsonl",
            &file,
            &agy_meta,
            &mut report,
            &mut |_| {
                drop(writer.take());
                true
            },
        )
        .unwrap();
        assert_eq!(report.indexed, 4);
    }

    #[test]
    fn purges_preserve_sibling_files_and_other_sources_with_the_same_path() {
        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let archive = Sessions::new(data.path().into()).unwrap();
        let source = archive.enable(root.path()).unwrap();
        let sibling = archive.enable(other.path()).unwrap();
        for path in [
            root.path().join("a.jsonl"),
            root.path().join("b.jsonl"),
            other.path().join("a.jsonl"),
        ] {
            fs::write(path, include_bytes!("../tests/fixtures/codex.jsonl")).unwrap();
        }
        assert_eq!(archive.scan(|_| true).unwrap().indexed, 12);
        let plan = query_plan(
            &archive.index().unwrap(),
            &format!("DELETE FROM locations WHERE {PURGE_FILE_KEY}"),
            params![source.id, "a.jsonl"],
        );
        assert!(
            plan.contains("source_paths (source=? AND path=?)"),
            "{plan}"
        );
        // A real checkpoint with an invalid digest must purge even at offset zero.
        archive
            .index()
            .unwrap()
            .execute(
                "UPDATE files SET offset=0,digest='' WHERE source=?1 AND path='a.jsonl'",
                [&source.id],
            )
            .unwrap();
        fs::write(root.path().join("a.jsonl"), b"").unwrap();
        assert_eq!(archive.scan(|_| true).unwrap().failed, 0);
        let hits = archive.search("archives").unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits
            .iter()
            .any(|hit| hit.source == source.id && hit.path == "b.jsonl"));
        assert!(hits
            .iter()
            .any(|hit| hit.source == sibling.id && hit.path == "a.jsonl"));
        archive.remove(&source.id).unwrap();
        let hits = archive.search("archives").unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].source, sibling.id);
        assert!(!archive.open(&hits[0]).unwrap().stale);
    }

    #[test]
    fn failures_stay_ahead_of_coverage_notes() {
        let mut report = ScanReport::default();
        for n in 0..100 {
            report.diagnose(format!("note {n}"));
        }
        report.fail("one.jsonl: broken".into());
        report.fail("two.jsonl: broken".into());
        assert_eq!(report.failed, 2);
        assert_eq!(report.diagnostics.len(), 100);
        assert_eq!(
            report.diagnostics[..2],
            ["one.jsonl: broken", "two.jsonl: broken"]
        );
        assert_eq!(report.diagnostics[2], "note 0");
    }

    #[test]
    fn a_corrupt_index_is_named_plainly() {
        let corrupt = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
            Some("database disk image is malformed".into()),
        );
        assert_eq!(Error::from(corrupt).message, INDEX_DAMAGED);
    }
}
