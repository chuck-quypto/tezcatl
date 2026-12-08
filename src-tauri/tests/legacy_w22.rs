use std::{fs, process::Command};
use tezcatl_lib::legacy::{IDENTIFIER, MIGRATED};

#[test]
fn explicit_installed_data_runs_migration_with_a_different_app_data_environment() {
    let fixture = tempfile::tempdir().unwrap();
    let desktop = fixture.path().join("desktop");
    let scheduler = fixture.path().join("scheduler");
    let data = desktop.join("net.chuckdudley.tezcatl");
    let partial = data.with_extension("migrating");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir(&partial).unwrap();
    fs::create_dir(&scheduler).unwrap();
    let run = |home: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_tezcatl-cli"))
            .env("XDG_DATA_HOME", home)
            .env("LOCALAPPDATA", home)
            .env("HOME", home)
            .arg("--data")
            .arg(&data)
            .arg("projects")
            .output()
            .unwrap()
    };

    let refused = run(&scheduler);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("interrupted migration"));
    assert!(!data.join("projects.sqlite").exists());

    let old = desktop.join(IDENTIFIER);
    fs::create_dir(&old).unwrap();
    fs::write(old.join("plan.txt"), "Synthetic saved plan").unwrap();
    let accepted = run(&scheduler);
    assert!(accepted.status.success(), "{accepted:?}");
    assert!(data.with_extension("migration.lock").is_file());
    assert!(data.join(MIGRATED).is_file());
    assert!(!partial.exists());

    fs::write(old.join("plan.txt"), "Later revision in the old folder").unwrap();
    let reopened = run(&desktop);
    assert!(reopened.status.success(), "{reopened:?}");
    assert_eq!(
        fs::read(data.join("plan.txt")).unwrap(),
        b"Synthetic saved plan"
    );
    assert!(data.join("projects.sqlite").is_file());
}

#[test]
fn single_component_relative_installed_data_path_initializes_without_parent_error() {
    let fixture = tempfile::tempdir().unwrap();
    let desktop = fixture.path().join("desktop");
    fs::create_dir_all(&desktop).unwrap();
    let old = desktop.join(IDENTIFIER);
    fs::create_dir(&old).unwrap();
    fs::write(old.join("plan.txt"), "Relative path plan").unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_tezcatl-cli"))
        .current_dir(&desktop)
        .env("XDG_DATA_HOME", fixture.path().join("scheduler"))
        .env("LOCALAPPDATA", fixture.path().join("scheduler"))
        .env("HOME", fixture.path().join("scheduler"))
        .arg("--data")
        .arg("net.chuckdudley.tezcatl")
        .arg("projects")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let migrated = desktop.join("net.chuckdudley.tezcatl");
    assert!(migrated.join(MIGRATED).is_file());
    assert_eq!(
        fs::read(migrated.join("plan.txt")).unwrap(),
        b"Relative path plan"
    );
}
