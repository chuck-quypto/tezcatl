use std::{fs, path::Path, process::Command};
use tezcatl_lib::legacy::{migrate, IDENTIFIER, MIGRATED};

fn projects(data: &Path, fixture: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_tezcatl-cli"))
        .env("XDG_DATA_HOME", fixture)
        .env("LOCALAPPDATA", fixture)
        .env("HOME", fixture)
        .arg("--data")
        .arg(data)
        .arg("projects")
        .output()
        .unwrap()
}

#[test]
fn migration_leaves_unrelated_staging_names_and_the_destination_intact() {
    let fixture = tempfile::tempdir().unwrap();
    let old = fixture.path().join(IDENTIFIER);
    fs::create_dir(&old).unwrap();
    fs::write(old.join("plan"), b"legacy plan").unwrap();
    let ordinary = fixture.path().join("net.chuckdudley.tezcatl");
    let unrelated = ordinary.with_extension("migrating");
    fs::create_dir(&unrelated).unwrap();
    fs::write(unrelated.join("unrelated"), b"keep me").unwrap();
    assert_eq!(migrate(&ordinary).unwrap(), Some(old.clone()));
    assert_eq!(fs::read(unrelated.join("unrelated")).unwrap(), b"keep me");

    let relocated = fixture.path().join("relocated.migrating");
    fs::create_dir(&relocated).unwrap();
    fs::write(relocated.join("keep"), b"destination data").unwrap();
    assert_eq!(migrate(&relocated).unwrap(), Some(old));
    assert_eq!(
        fs::read(relocated.join("keep")).unwrap(),
        b"destination data"
    );
    assert_eq!(fs::read(relocated.join("plan")).unwrap(), b"legacy plan");
}

fn link_directory(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    assert!(Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "New-Item -ItemType Junction -Path '{}' -Target '{}' | Out-Null",
                link.display(),
                target.display()
            ),
        ])
        .status()
        .unwrap()
        .success());
}

#[test]
fn a_relocated_cli_cannot_write_before_the_installed_path_decides() {
    let fixture = tempfile::tempdir().unwrap();
    let physical = fixture.path().join("physical-data");
    let base = if cfg!(target_os = "macos") {
        fixture.path().join("Library/Application Support")
    } else {
        fixture.path().to_owned()
    };
    fs::create_dir_all(&base).unwrap();
    let installed = base.join("net.chuckdudley.tezcatl");
    fs::create_dir(&physical).unwrap();
    link_directory(&physical, &installed);
    let old = base.join(IDENTIFIER);
    fs::create_dir(&old).unwrap();
    fs::write(old.join("plan"), b"legacy plan").unwrap();

    assert!(!projects(&physical, fixture.path()).status.success());
    assert!(!physical.join("projects.sqlite").exists());
    assert_eq!(migrate(&installed).unwrap(), Some(old));
    assert!(projects(&physical, fixture.path()).status.success());
    assert_eq!(fs::read(physical.join("plan")).unwrap(), b"legacy plan");
}

#[test]
fn a_custom_directory_claim_survives_a_later_installation_alias() {
    let fixture = tempfile::tempdir().unwrap();
    let physical = fixture.path().join("physical-data");
    fs::create_dir(&physical).unwrap();
    assert!(projects(&physical, fixture.path()).status.success());
    let db = physical.join("projects.sqlite");
    let before = fs::read(&db).unwrap();
    let installed = fixture.path().join("net.chuckdudley.tezcatl");
    let old = fixture.path().join(IDENTIFIER);
    fs::create_dir(&old).unwrap();
    fs::copy(&db, old.join("projects.sqlite")).unwrap();
    let legacy = rusqlite::Connection::open(old.join("projects.sqlite")).unwrap();
    legacy
        .execute_batch("CREATE TABLE legacy_only(id INTEGER)")
        .unwrap();
    drop(legacy);
    link_directory(&physical, &installed);
    assert!(migrate(&installed).is_err());
    assert_eq!(fs::read(db).unwrap(), before);
    assert!(projects(&physical, fixture.path()).status.success());
}

#[test]
fn installation_cannot_use_the_live_legacy_folder_as_its_destination() {
    let fixture = tempfile::tempdir().unwrap();
    let old = fixture.path().join(IDENTIFIER);
    let installed = fixture.path().join("net.chuckdudley.tezcatl");
    fs::create_dir(&old).unwrap();
    let db = rusqlite::Connection::open(old.join("notes.sqlite")).unwrap();
    db.execute_batch(
        "PRAGMA journal_mode=WAL; CREATE TABLE notes(id); INSERT INTO notes VALUES(1);",
    )
    .unwrap();
    let before = fs::read(old.join("notes.sqlite-wal")).unwrap();
    link_directory(&old, &installed);
    assert!(migrate(&installed).is_err());
    assert_eq!(fs::read(old.join("notes.sqlite-wal")).unwrap(), before);
    assert!(!old.join(MIGRATED).exists());
    assert_eq!(
        db.query_row("SELECT count(*) FROM notes", [], |row| row.get::<_, u32>(0))
            .unwrap(),
        1
    );
}

#[test]
fn a_physical_path_with_unfinished_migration_state_cannot_open_the_database() {
    let fixture = tempfile::tempdir().unwrap();
    let data = fixture.path().join("physical-data");
    fs::create_dir(&data).unwrap();
    let refuses = || {
        let out = projects(&data, fixture.path());
        assert!(!out.status.success(), "{out:?}");
        assert!(!data.join("projects.sqlite").exists());
        assert!(!data.join(MIGRATED).exists());
    };
    let lock = data.with_extension("migration.lock");
    fs::write(&lock, "").unwrap();
    refuses();
    fs::remove_file(lock).unwrap();
    fs::create_dir(data.with_extension("migrating")).unwrap();
    refuses();
}

#[cfg(any(unix, windows))]
#[test]
fn an_interrupted_migration_can_resume_via_its_physical_path() {
    let fixture = tempfile::tempdir().unwrap();
    let installed = fixture.path().join("net.chuckdudley.tezcatl");
    let physical = fixture.path().join("storage/physical-data");
    let old = fixture.path().join(IDENTIFIER);
    fs::create_dir_all(&physical).unwrap();
    fs::create_dir(&old).unwrap();
    link_directory(&physical, &installed);

    let old_db = old.join("notes.sqlite");
    fs::write(
        &old_db,
        "Synthetic invalid database forces an interrupted copy",
    )
    .unwrap();
    assert!(migrate(&installed).is_err());
    let record: serde_json::Value = serde_json::from_slice(
        &fs::read(physical.with_extension("migration-source.json")).unwrap(),
    )
    .unwrap();
    let staging = physical
        .parent()
        .unwrap()
        .join(record["staging"]["name"].as_str().unwrap());
    assert!(staging.is_dir());
    assert_ne!(staging, physical.with_extension("migrating"));
    assert!(!physical.join(MIGRATED).exists());
    fs::remove_file(&old_db).unwrap();
    fs::write(old.join("plan.txt"), "Legacy data for this destination").unwrap();

    let out = projects(&physical, fixture.path());
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        fs::read(physical.join("plan.txt")).unwrap(),
        b"Legacy data for this destination"
    );
    assert!(physical.join(MIGRATED).is_file());
    assert!(physical.join("projects.sqlite").is_file());
    assert!(!staging.exists());
    assert!(!physical.with_extension("migrating").exists());
}
