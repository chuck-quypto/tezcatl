// Tezcatl was called Blackglass before its open source release. Builds from then left data and
// markers under the old name; these are still recognised so an upgrade loses nothing.

use crate::vault::{Directory, DirectoryApproval};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const IDENTIFIER: &str = "app.blackglass.desktop";
const DESTINATION: &str = "net.chuckdudley.tezcatl";
pub const TRASH: &str = ".blackglass-trash";
pub const ADOPTION_MARKER: &str = "blackglass-adoption";
pub const EXTRACTION_SOURCE: &str = "blackglass-extraction";
pub const SCRATCH_PREFIX: &str = "blackglass-generation-";
pub const LINK_SCHEME: &str = "blackglass://";
pub const SCHEDULE_NAME: &str = "Blackglass dispatch";
pub const LAUNCHD_LABEL: &str = "app.blackglass.dispatch";
pub const SYSTEMD_UNIT: &str = "blackglass-dispatch";

// Written into the new data folder once the copy is complete.
pub const MIGRATED: &str = "migrated-from-blackglass.txt";
const CUSTOM: &str = ".tezcatl-custom-data";
const INITIALIZATION_LOCK: &str = ".tezcatl-initialize.lock";
const STAGE_PREFIX: &str = ".tezcatl-migrating-";

// The Blackglass data folder that sits beside `data`, Tezcatl's own.
pub fn data_beside(data: &Path) -> Option<PathBuf> {
    data.parent().map(|parent| parent.join(IDENTIFIER))
}

// Copies the Blackglass data folder into `data` until one copy has completed, replacing whatever a
// start without it left there. The old folder is left as it was, as a backup. Returns the folder
// copied from, if any.
pub fn migrate(data: &Path) -> std::io::Result<Option<PathBuf>> {
    migrate_with_lock(data, fs::File::lock)
}

// A scheduler can open the installed data through an explicit path with its own environment.
pub(crate) fn prepare(data: &Path, create: bool) -> crate::vault::Result<PathBuf> {
    let destination = destination_path(data)?;
    let installed = |path: &Path| {
        path.file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(DESTINATION))
    };
    let old = if installed(data) {
        data_beside(&std::path::absolute(data)?)
    } else if installed(&destination) {
        data_beside(&destination)
    } else {
        None
    };
    let relocated = old.is_none()
        && crate::cli::default_data()
            .ok()
            .and_then(|path| destination_path(&path).ok())
            .is_some_and(|path| {
                path == destination
                    || (path.is_dir()
                        && destination.is_dir()
                        && Directory::open(&path)
                            .and_then(|dir| dir.identity())
                            .ok()
                            .is_some_and(|id| {
                                Directory::open(&destination)
                                    .and_then(|dir| dir.identity())
                                    .is_ok_and(|other| id == other)
                            }))
            });
    let installed = old.is_some() || relocated;
    match migrate_directory(
        &destination,
        old,
        fs::File::lock,
        create || destination.is_dir(),
        !installed,
    ) {
        Ok(Some(old)) => eprintln!("Copied your Blackglass data from {}.", old.display()),
        Ok(None) => (),
        Err(e) => {
            return Err(crate::extraction::error(format!(
                "Could not initialize Tezcatl data: {e}"
            )))
        }
    }
    if installed
        && !destination.join(MIGRATED).try_exists()?
        && !destination.join(CUSTOM).try_exists()?
    {
        return Err(crate::extraction::error(format!(
            "No Tezcatl data at {}. Open Tezcatl once to initialize it.",
            destination.display()
        )));
    }
    Ok(destination)
}

fn destination_path(path: &Path) -> std::io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    match absolute.canonicalize() {
        Ok(path) => Ok(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name()) {
                Ok(destination_path(parent)?.join(name))
            } else {
                Ok(absolute)
            }
        }
        Err(e) => Err(e),
    }
}

fn migrate_with_lock(
    data: &Path,
    lock: impl FnOnce(&fs::File) -> std::io::Result<()>,
) -> std::io::Result<Option<PathBuf>> {
    let old = data_beside(&std::path::absolute(data)?);
    migrate_directory(&destination_path(data)?, old, lock, false, false)
}

pub(crate) fn initialize(data: &Path) -> io::Result<Option<PathBuf>> {
    let old = data_beside(&std::path::absolute(data)?);
    migrate_directory(&destination_path(data)?, old, fs::File::lock, true, false)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct MigrationStage {
    name: String,
    approval: DirectoryApproval,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct MigrationSource {
    destination: PathBuf,
    old: PathBuf,
    #[serde(default)]
    staging: Option<MigrationStage>,
}

fn refuse_overlap(left: &Path, right: &Path) -> io::Result<()> {
    let overlaps = || {
        io::Error::other(
            "The Blackglass source, Tezcatl destination and staging folder must be separate trees.",
        )
    };
    if left.starts_with(right) || right.starts_with(left) {
        return Err(overlaps());
    }
    for (root, other) in [(left, right), (right, left)] {
        if root.is_dir() {
            let id = Directory::open(root)?.identity()?;
            for ancestor in other.ancestors().filter(|path| path.is_dir()) {
                if Directory::open(ancestor)?.identity()? == id {
                    return Err(overlaps());
                }
            }
        }
    }
    Ok(())
}

fn migrate_directory(
    destination: &Path,
    candidate: Option<PathBuf>,
    lock: impl FnOnce(&fs::File) -> io::Result<()>,
    initialize: bool,
    custom: bool,
) -> io::Result<Option<PathBuf>> {
    let lock_path = destination.with_extension("migration.lock");
    let source_path = destination.with_extension("migration-source.json");
    let legacy_partial = destination.with_extension("migrating");
    let has_legacy_partial = legacy_partial != destination && legacy_partial.try_exists()?;
    let was_locked = lock_path.try_exists()?;
    let legacy_exists = candidate.as_deref().map_or(Ok(false), Path::try_exists)?;
    if legacy_exists {
        refuse_overlap(
            &destination_path(candidate.as_deref().unwrap())?,
            destination,
        )?;
    }
    if !initialize
        && !was_locked
        && !has_legacy_partial
        && !source_path.try_exists()?
        && !legacy_exists
        && !destination.join(MIGRATED).try_exists()?
    {
        return Ok(None);
    }
    let parent_path = destination
        .parent()
        .ok_or_else(|| io::Error::other("The data directory needs a parent."))?;
    fs::create_dir_all(destination)?;
    // Every spelling of the data directory reaches this lock before deciding how to initialize.
    let guard = open_lock(&destination.join(INITIALIZATION_LOCK))?;
    lock(&guard)?;
    if destination.join(MIGRATED).try_exists()? {
        #[cfg(unix)]
        sync_directory(destination)?;
        return Ok(None);
    }
    // Older versions coordinate through the sibling lock during a copy.
    let _legacy_guard =
        if legacy_exists || was_locked || has_legacy_partial || source_path.try_exists()? {
            let file = open_lock(&lock_path)?;
            file.lock()?;
            Some(file)
        } else {
            None
        };
    if destination.join(CUSTOM).try_exists()? {
        if legacy_exists {
            return Err(io::Error::other("The destination was initialized as a custom data directory. Choose a separate Tezcatl location for the Blackglass migration."));
        }
        #[cfg(unix)]
        sync_directory(destination)?;
        return Ok(None);
    }
    // Associate the legacy folder with the canonical destination before staging any files.
    let recorded = match fs::read(&source_path) {
        Ok(bytes) => Some(serde_json::from_slice::<MigrationSource>(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let old = match &recorded {
        Some(source) if source.destination == destination => source.old.clone(),
        Some(_) => {
            return Err(io::Error::other(
                "The migration record belongs to another data directory.",
            ))
        }
        None => match candidate {
            Some(old) => old,
            None if custom && !was_locked && !has_legacy_partial && initialize => {
                persist_marker(&destination.join(CUSTOM), b"Initialized as a custom data directory.\n", false)?;
                #[cfg(unix)]
                sync_directory(parent_path)?;
                return Ok(None);
            }
            None => return Err(io::Error::other(
                "Open Tezcatl through its installed data path to initialize it or finish the interrupted migration.",
            )),
        }
    };
    if !old.is_dir() {
        if old.try_exists()? {
            return Err(std::io::Error::other(
                "The Blackglass data path is not a directory.",
            ));
        }
        if has_legacy_partial || recorded.is_some() {
            return Err(io::Error::other(
                "Restore the Blackglass folder to finish the interrupted migration.",
            ));
        }
        if initialize && recorded.is_none() {
            mark_initialized(destination, "Started without earlier Blackglass data.\n")?;
        }
        return Ok(None);
    }
    let source = old.canonicalize()?;
    refuse_overlap(&source, destination)?;
    if recorded.is_none()
        && destination.is_dir()
        && destination
            .file_name()
            .is_some_and(|name| !name.eq_ignore_ascii_case(DESTINATION))
    {
        for entry in fs::read_dir(destination)? {
            if Path::new(&entry?.file_name())
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("sqlite"))
            {
                return Err(io::Error::other("The relocated destination already contains a database. Choose a separate Tezcatl data directory."));
            }
        }
    }
    let parent = Directory::open(parent_path)?;
    if let Some(staging) = recorded.as_ref().and_then(|record| record.staging.as_ref()) {
        if !staging.name.starts_with(STAGE_PREFIX) || !crate::vault::valid_component(&staging.name)
        {
            return Err(io::Error::other(
                "The recorded migration staging name is invalid.",
            ));
        }
        if let Ok(prior) = parent.child(staging.name.as_ref()) {
            refuse_overlap(prior.path(), &source)?;
            refuse_overlap(prior.path(), destination)?;
            if staging.approval.matches(&prior)? {
                parent.remove_tree(&prior)?;
            }
        }
    }
    let staging = parent.unique_child(STAGE_PREFIX)?;
    refuse_overlap(staging.path(), &source)?;
    refuse_overlap(staging.path(), destination)?;
    let record = MigrationSource {
        destination: destination.into(),
        old: old.clone(),
        staging: Some(MigrationStage {
            name: staging
                .path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            approval: staging.approve()?,
        }),
    };
    persist_marker(
        &source_path,
        &serde_json::to_vec(&record)?,
        recorded.is_some(),
    )?;
    copy_tree(&source, staging.path())?;
    let current_staging = parent.child(staging.path().file_name().unwrap())?;
    if current_staging.identity()? != staging.identity()? {
        return Err(io::Error::other(
            "The migration staging directory changed during copy.",
        ));
    }
    refuse_overlap(&old.canonicalize()?, &destination_path(destination)?)?;
    publish_tree(staging.path(), destination)?;
    parent.remove_tree(&staging)?;
    mark_initialized(
        destination,
        &format!(
            "Copied from {} after the rename to Tezcatl. That folder was left unchanged; delete it once Tezcatl works.\n",
            old.display()
        ),
    )?;
    if has_legacy_partial
        && was_locked
        && destination
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(DESTINATION))
    {
        // Older releases used an empty sentinel here. Never traverse a legacy staging name.
        if let Ok(partial) = parent.child(legacy_partial.file_name().unwrap()) {
            let _ = parent.remove_child_directory(&partial);
        }
    }
    Ok(Some(old))
}

fn open_lock(path: &Path) -> io::Result<fs::File> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.is_file() || crate::vault::linked(&metadata) => {
            return Err(io::Error::other(
                "The data initialization lock must be a regular file.",
            ));
        }
        Ok(_) => (),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

fn publish_tree(staging: &Path, destination: &Path) -> io::Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(staging)? {
        let entry = entry?;
        // Only this run may publish the completion marker, after installing every file.
        if [MIGRATED, CUSTOM, INITIALIZATION_LOCK]
            .iter()
            .any(|name| entry.file_name().eq_ignore_ascii_case(name))
        {
            continue;
        }
        let target = destination.join(entry.file_name());
        let is_directory = entry.file_type()?.is_dir();
        match fs::symlink_metadata(&target) {
            Ok(metadata) if crate::vault::linked(&metadata) => {
                return Err(io::Error::other(
                    "A migration target is a link or junction.",
                ));
            }
            Ok(metadata) if metadata.is_dir() != is_directory => {
                return Err(io::Error::other(
                    "A migration file and directory have the same name.",
                ));
            }
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        if is_directory {
            publish_tree(&entry.path(), &target)?;
            continue;
        }
        // A database's journal files left from an earlier start belong to the database being
        // replaced; SQLite would replay them over the copy.
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".sqlite") {
            for suffix in ["-wal", "-shm", "-journal"] {
                let journal = destination.join(format!("{name}{suffix}"));
                if journal.exists() {
                    fs::remove_file(journal)?;
                }
            }
        }
        fs::rename(entry.path(), target)?;
    }
    #[cfg(unix)]
    sync_directory(destination)?;
    Ok(())
}

fn mark_initialized(data: &Path, message: &str) -> std::io::Result<()> {
    persist_marker(&data.join(MIGRATED), message.as_bytes(), false)?;
    #[cfg(unix)]
    sync_directory(data.parent().unwrap())?;
    Ok(())
}

fn persist_marker(path: &Path, bytes: &[u8], replace: bool) -> io::Result<()> {
    let parent = path.parent().unwrap();
    let mut marker = tempfile::NamedTempFile::new_in(parent)?;
    marker.write_all(bytes)?;
    marker.as_file().sync_all()?;
    if replace {
        marker.persist(path)
    } else {
        marker.persist_noclobber(path)
    }
    .map_err(|e| e.error)?;
    #[cfg(unix)]
    sync_directory(parent)?;
    Ok(())
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> io::Result<()> {
    Directory::open(&path.canonicalize()?)?.sync()
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let name = entry.file_name();
        let target = to.join(&name);
        let text = name.to_string_lossy();
        if crate::vault::linked(&entry.metadata()?) {
            // Symbolic links and junctions stay behind.
        } else if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if !kind.is_file() {
            // Symbolic links stay behind; Tezcatl never writes them.
        } else if text.ends_with(".sqlite") {
            snapshot(&entry.path(), &target)?;
        } else if [".sqlite-wal", ".sqlite-shm", ".sqlite-journal"]
            .iter()
            .any(|suffix| text.ends_with(suffix))
        {
            // The snapshot above already holds what these carried.
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

// A consistent copy of a database another process (an agent's MCP server) may have open.
fn snapshot(from: &Path, to: &Path) -> std::io::Result<()> {
    let db =
        rusqlite::Connection::open_with_flags(from, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(std::io::Error::other)?;
    db.busy_timeout(std::time::Duration::from_secs(10))
        .map_err(std::io::Error::other)?;
    db.execute("VACUUM INTO ?1", [to.to_string_lossy()])
        .map_err(std::io::Error::other)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_the_old_folder_once_and_leaves_it_in_place() {
        let base = tempfile::tempdir().unwrap();
        let old = base.path().join(IDENTIFIER);
        fs::create_dir_all(old.join("sources")).unwrap();
        fs::write(old.join("routing.toml"), "default_harness = \"codex\"\n").unwrap();
        fs::write(old.join("sources/a.json"), "{}").unwrap();
        let db = rusqlite::Connection::open(old.join("session-index.sqlite")).unwrap();
        db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE t(x); INSERT INTO t VALUES (7);")
            .unwrap();
        let new = base.path().join("net.chuckdudley.tezcatl");

        assert_eq!(migrate(&new).unwrap(), Some(old.clone()));
        drop(db);
        assert_eq!(
            fs::read_to_string(new.join("routing.toml")).unwrap(),
            "default_harness = \"codex\"\n"
        );
        assert!(new.join("sources/a.json").is_file());
        assert!(new.join(MIGRATED).is_file());
        assert!(!new.join("session-index.sqlite-wal").exists());
        let copy = rusqlite::Connection::open(new.join("session-index.sqlite")).unwrap();
        let x: i64 = copy.query_row("SELECT x FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(x, 7);
        assert!(old.join("routing.toml").is_file());

        fs::write(old.join("routing.toml"), "changed").unwrap();
        assert_eq!(migrate(&new).unwrap(), None);
        assert_ne!(
            fs::read_to_string(new.join("routing.toml")).unwrap(),
            "changed"
        );
    }

    #[test]
    fn replaces_what_a_start_without_the_copy_left() {
        let base = tempfile::tempdir().unwrap();
        let old = base.path().join(IDENTIFIER);
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("routing.toml"), "old").unwrap();
        let new = base.path().join("net.chuckdudley.tezcatl");
        fs::create_dir_all(new.join("EBWebView")).unwrap();
        fs::write(new.join("routing.toml"), "empty").unwrap();

        assert_eq!(migrate(&new).unwrap(), Some(old));
        assert_eq!(fs::read_to_string(new.join("routing.toml")).unwrap(), "old");
        assert!(new.join("EBWebView").is_dir());
        assert!(!new.with_extension("migrating").exists());
    }

    #[test]
    fn does_nothing_without_an_old_folder() {
        let base = tempfile::tempdir().unwrap();
        let new = base.path().join("net.chuckdudley.tezcatl");
        assert_eq!(migrate(&new).unwrap(), None);
        assert!(!new.exists());
    }

    #[test]
    fn a_recent_interrupted_copy_is_recovered_before_opening_the_destination() {
        let base = tempfile::tempdir().unwrap();
        let old = base.path().join(IDENTIFIER);
        let data = base.path().join("net.chuckdudley.tezcatl");
        fs::create_dir(&old).unwrap();
        fs::write(old.join("plan"), "complete").unwrap();
        let destination = destination_path(&data).unwrap();
        let parent = Directory::open(destination.parent().unwrap()).unwrap();
        let dir = parent.unique_child(STAGE_PREFIX).unwrap();
        let staging = dir.path().to_owned();
        fs::write(staging.join("plan"), "partial").unwrap();
        let record = MigrationSource {
            destination: destination.clone(),
            old: old.clone(),
            staging: Some(MigrationStage {
                name: staging.file_name().unwrap().to_str().unwrap().into(),
                approval: dir.approve().unwrap(),
            }),
        };
        persist_marker(
            &destination.with_extension("migration-source.json"),
            &serde_json::to_vec(&record).unwrap(),
            false,
        )
        .unwrap();
        drop(dir);
        assert_eq!(migrate(&data).unwrap(), Some(old));
        assert_eq!(fs::read(data.join("plan")).unwrap(), b"complete");
        assert!(!staging.exists());
    }

    #[test]
    fn concurrent_startups_open_the_copied_database_after_the_publisher_releases_its_lock() {
        let base = tempfile::tempdir().unwrap();
        let old = base.path().join(IDENTIFIER);
        let data = base.path().join("net.chuckdudley.tezcatl");
        fs::create_dir(&old).unwrap();
        rusqlite::Connection::open(old.join("notes.sqlite"))
            .unwrap()
            .execute_batch("CREATE TABLE notes(id INTEGER); INSERT INTO notes VALUES(1);")
            .unwrap();
        let (locked, has_lock) = std::sync::mpsc::sync_channel(0);
        let (competing, has_waiter) = std::sync::mpsc::sync_channel(0);
        std::thread::scope(|scope| {
            let data = &data;
            let publisher = scope.spawn(move || {
                migrate_with_lock(data, |file| {
                    file.lock()?;
                    locked.send(()).unwrap();
                    has_waiter.recv().unwrap();
                    Ok(())
                })
            });
            has_lock.recv().unwrap();
            let second = migrate_with_lock(data, move |file| {
                assert!(matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock)));
                competing.send(()).unwrap();
                file.lock()
            })
            .unwrap();
            assert_eq!(second, None);
            let db = rusqlite::Connection::open(data.join("notes.sqlite")).unwrap();
            db.execute("INSERT INTO notes VALUES(2)", []).unwrap();
            assert_eq!(publisher.join().unwrap().unwrap(), Some(old));
        });
        assert_eq!(migrate(&data).unwrap(), None);
        let db = rusqlite::Connection::open(data.join("notes.sqlite")).unwrap();
        assert_eq!(
            db.query_row("SELECT sum(id) FROM notes", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            3
        );
    }
}
