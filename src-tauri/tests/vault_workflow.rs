use std::fs;
use tempfile::tempdir;
use tezcatl_lib::vault::Workspace;

#[cfg(unix)]
#[test]
fn reopening_requires_the_directory_selected_in_the_picker() {
    let fixture = tempdir().unwrap();
    let root = fixture.path().join("notes");
    let original = fixture.path().join("original");
    let other = fixture.path().join("other");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&other).unwrap();
    let data = fixture.path().join("data");
    let mut app = Workspace::new(data.clone());
    let approved = app.select_vault(&root).unwrap().root;
    fs::rename(&root, &original).unwrap();
    std::os::unix::fs::symlink(&other, &root).unwrap();
    let mut restarted = Workspace::new(data);
    assert!(restarted.reopen_vault(0).is_err());
    assert_eq!(restarted.recent_vaults().unwrap(), [approved]);
    fs::remove_file(&root).unwrap();
    fs::create_dir(&root).unwrap();
    assert!(restarted.reopen_vault(0).is_err());
    assert!(app.create_note("new.md").is_err());
    restarted.select_vault(&root).unwrap();
    assert!(restarted.create_note("new.md").is_ok());
}

#[test]
fn older_path_only_vaults_reopen_and_record_their_identity() {
    let root = tempdir().unwrap();
    let data = tempdir().unwrap();
    let path = root
        .path()
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    fs::write(
        data.path().join("recent.json"),
        serde_json::to_vec(&[&path]).unwrap(),
    )
    .unwrap();
    let mut app = Workspace::new(data.path().into());
    assert_eq!(app.recent_vaults().unwrap(), [path.as_str()]);
    assert_eq!(app.reopen_vault(0).unwrap().root, path);
    let recorded: serde_json::Value =
        serde_json::from_slice(&fs::read(data.path().join("recent.json")).unwrap()).unwrap();
    assert_eq!(recorded[0]["path"], path.as_str());
    assert!(recorded[0]["identity"].is_object());
    assert_eq!(
        Workspace::new(data.path().into())
            .reopen_vault(0)
            .unwrap()
            .root,
        path
    );
}

#[test]
fn older_path_only_vaults_that_are_missing_or_not_folders_need_the_picker() {
    let fixture = tempdir().unwrap();
    let data = tempdir().unwrap();
    let base = fixture.path().canonicalize().unwrap();
    let missing = base.join("gone").to_string_lossy().into_owned();
    let file = base.join("note.md");
    fs::write(&file, "Synthetic note").unwrap();
    let indirect = file.to_string_lossy().into_owned();
    fs::write(
        data.path().join("recent.json"),
        serde_json::to_vec(&[&missing, &indirect]).unwrap(),
    )
    .unwrap();
    let mut app = Workspace::new(data.path().into());
    for index in 0..2 {
        let error = app.reopen_vault(index).err().unwrap();
        assert!(error.message.contains("Choose the notes folder again"));
    }
}

#[cfg(unix)]
#[test]
fn reopening_a_persisted_weak_vault_approval_requires_the_picker() {
    let fixture = tempdir().unwrap();
    let vault = fixture.path().join("vault");
    let data = fixture.path().join("data");
    fs::create_dir(&vault).unwrap();
    fs::write(vault.join("note.md"), "Synthetic note").unwrap();
    Workspace::new(data.clone()).select_vault(&vault).unwrap();

    let recent_file = data.join("recent.json");
    let mut recent: serde_json::Value =
        serde_json::from_slice(&fs::read(&recent_file).unwrap()).unwrap();
    recent[0]["identity"]["created"] = serde_json::Value::Null;
    recent[0]["identity"]["generation"] = serde_json::Value::Null;
    fs::write(recent_file, serde_json::to_vec(&recent).unwrap()).unwrap();

    let mut reopened = Workspace::new(data);
    assert_eq!(reopened.recent_vaults().unwrap().len(), 1);
    assert!(reopened.reopen_vault(0).is_err());
    assert!(reopened.open_note("note.md").is_err());
    reopened.select_vault(&vault).unwrap();
    assert_eq!(
        reopened.open_note("note.md").unwrap().text,
        "Synthetic note"
    );
}

#[test]
fn select_edit_save_and_reopen_a_real_markdown_note() {
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    fs::create_dir(vault.path().join("ideas")).unwrap();
    fs::write(
        vault.path().join("ideas/旅行.MD"),
        "---\r\nunknown: keep\r\n---\r\n# café 🌒\r\n",
    )
    .unwrap();
    fs::write(vault.path().join("photo.bin"), [0, 255, 3]).unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    let opened = app.select_vault(vault.path()).unwrap();
    assert_eq!(opened.tree[0].children[0].path, "ideas/旅行.MD");
    let note = app.open_note("ideas/旅行.MD").unwrap();
    app.save_note(
        "ideas/旅行.MD",
        "---\nunknown: keep\n---\n# café 🌒\nMore 日本語\n",
        &note.revision,
    )
    .unwrap();
    assert_eq!(
        app.open_note("ideas/旅行.MD").unwrap().text,
        "---\nunknown: keep\n---\n# café 🌒\nMore 日本語\n"
    );
    assert_eq!(
        fs::read_to_string(vault.path().join("ideas/旅行.MD")).unwrap(),
        "---\r\nunknown: keep\r\n---\r\n# café 🌒\r\nMore 日本語\r\n"
    );
    assert_eq!(
        fs::read(vault.path().join("photo.bin")).unwrap(),
        [0, 255, 3]
    );
    let mut restarted = Workspace::new(data.path().to_owned());
    assert_eq!(restarted.recent_vaults().unwrap().len(), 1);
    restarted.reopen_vault(0).unwrap();
    assert!(restarted
        .open_note("ideas/旅行.MD")
        .unwrap()
        .text
        .contains("More 日本語"));
}

#[test]
fn recovery_drafts_for_the_same_note_path_stay_with_their_vault_after_restart() {
    let data = tempdir().unwrap();
    let first = tempdir().unwrap();
    let second = tempdir().unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    for (vault, original, draft) in [
        (&first, "First original", "First draft"),
        (&second, "Second original", "Second draft"),
    ] {
        fs::write(vault.path().join("notes.md"), original).unwrap();
        assert!(app.select_vault(vault.path()).unwrap().drafts.is_empty());
        let note = app.open_note("notes.md").unwrap();
        assert!(note.draft.is_none());
        app.put_draft("notes.md", draft, &note).unwrap();
    }

    let mut reopened = Workspace::new(data.path().to_owned());
    let vault = reopened.reopen_vault(1).unwrap();
    let note = reopened.open_note("notes.md").unwrap();
    assert_eq!(note.text, "First original");
    let draft = note.draft.unwrap();
    assert_eq!(draft.text, "First draft");
    let checked = reopened
        .discard_draft(
            &vault.root,
            "notes.md",
            &note.revision,
            draft.fingerprint.as_deref(),
        )
        .unwrap();
    assert_eq!(checked.text, "First original");
    assert!(checked.draft.is_none());
    assert!(reopened.refresh().unwrap().drafts.is_empty());
    reopened.select_vault(second.path()).unwrap();
    let other = reopened.open_note("notes.md").unwrap();
    assert_eq!(other.text, "Second original");
    assert_eq!(other.draft.unwrap().text, "Second draft");
}

#[test]
fn discarding_rechecks_the_vault_note_revision_and_draft_bytes() {
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    let path = "note.md";
    let file = vault.path().join(path);
    fs::write(&file, "Reviewed disk").unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    let selected = app.select_vault(vault.path()).unwrap();
    let disk = app.open_note(path).unwrap();
    app.put_draft(path, "Reviewed recovery draft", &disk)
        .unwrap();
    let reviewed = app.open_note(path).unwrap();
    let fingerprint = reviewed
        .draft
        .as_ref()
        .unwrap()
        .fingerprint
        .as_deref()
        .unwrap();
    let discard = |root| app.discard_draft(root, path, &reviewed.revision, Some(fingerprint));

    assert_eq!(discard("unselected-vault").unwrap_err().kind, "conflict");
    assert_eq!(
        app.open_note(path).unwrap().draft.unwrap().text,
        "Reviewed recovery draft"
    );

    fs::write(&file, "New disk revision").unwrap();
    assert_eq!(discard(&selected.root).unwrap_err().kind, "conflict");
    assert_eq!(
        app.open_note(path).unwrap().draft.unwrap().text,
        "Reviewed recovery draft"
    );

    fs::write(&file, &reviewed.text).unwrap();
    app.put_draft(path, "New recovery draft", &reviewed)
        .unwrap();
    assert_eq!(discard(&selected.root).unwrap_err().kind, "conflict");
    assert_eq!(
        app.open_note(path).unwrap().draft.unwrap().text,
        "New recovery draft"
    );
}

#[test]
fn recovery_drafts_follow_case_distinct_note_names() {
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    fs::write(vault.path().join("Plan.md"), "same base").unwrap();
    let distinct = !vault.path().join("plan.md").exists();
    fs::write(vault.path().join("plan.md"), "same base").unwrap();
    let mut app = Workspace::new(data.path().into());
    let root = app.select_vault(vault.path()).unwrap().root;
    let base = app.open_note("Plan.md").unwrap();
    app.put_draft("Plan.md", "Upper draft", &base).unwrap();
    let upper = app.open_note("Plan.md").unwrap().draft.unwrap();
    let lower = app.open_note("plan.md").unwrap();
    if distinct {
        assert!(lower.draft.is_none());
        assert!(app
            .discard_draft(
                &root,
                "plan.md",
                &base.revision,
                upper.fingerprint.as_deref()
            )
            .is_err());
        app.put_draft("plan.md", "Lower draft", &lower).unwrap();
        let lower = app.open_note("plan.md").unwrap().draft.unwrap();
        app.discard_draft(
            &root,
            "plan.md",
            &base.revision,
            lower.fingerprint.as_deref(),
        )
        .unwrap();
        assert_eq!(
            app.open_note("Plan.md").unwrap().draft.unwrap().text,
            "Upper draft"
        );
    } else {
        assert_eq!(lower.draft.unwrap().fingerprint, upper.fingerprint);
    }
}

#[test]
fn a_legacy_draft_moves_only_for_its_embedded_owner() {
    use sha2::{Digest, Sha256};
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    let mut app = Workspace::new(data.path().into());
    let root = app.select_vault(vault.path()).unwrap().root;
    let folder = data
        .path()
        .join("drafts")
        .join(format!("{:x}", Sha256::digest(root.as_bytes())));
    fs::create_dir_all(&folder).unwrap();
    let legacy = folder.join(format!("{:x}.json", Sha256::digest(b"plan.md")));
    let bytes = br#"{"path":"Plan.md","text":"Kept across upgrade","revision":"base","crlf":false,"bom":false}"#;
    fs::write(&legacy, bytes).unwrap();
    assert!(app.open_note("plan.md").unwrap().draft.is_none());
    assert_eq!(fs::read(&legacy).unwrap(), bytes);
    assert_eq!(app.refresh().unwrap().drafts, ["Plan.md"]);
    assert_eq!(
        app.open_note("Plan.md").unwrap().draft.unwrap().text,
        "Kept across upgrade"
    );
    assert!(!legacy.exists());
    assert_eq!(app.refresh().unwrap().drafts, ["Plan.md"]);
}

#[test]
fn a_current_draft_with_a_different_embedded_owner_cannot_be_used_or_removed() {
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    let mut app = Workspace::new(data.path().into());
    let selected = app.select_vault(vault.path()).unwrap();
    let base = app.create_note("a.md").unwrap();
    app.put_draft("a.md", "unsaved", &base).unwrap();
    let reviewed = app.open_note("a.md").unwrap().draft.unwrap();
    let folder = fs::read_dir(data.path().join("drafts"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let file = fs::read_dir(folder)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut stored: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    stored["path"] = "b.md".into();
    let bytes = serde_json::to_vec(&stored).unwrap();
    fs::write(&file, &bytes).unwrap();
    assert!(app.open_note("a.md").is_err());
    assert!(app
        .discard_draft(
            &selected.root,
            "a.md",
            &base.revision,
            reviewed.fingerprint.as_deref()
        )
        .is_err());
    assert!(app.put_draft("a.md", "replacement", &base).is_err());
    assert_eq!(fs::read(file).unwrap(), bytes);
}

#[test]
fn an_external_edit_preserves_both_versions_and_recovers_the_draft_after_restart() {
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    fs::write(vault.path().join("note.md"), "Original\n").unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    let note = app.open_note("note.md").unwrap();
    app.put_draft("note.md", "My unsaved café\n", &note)
        .unwrap();
    fs::write(vault.path().join("note.md"), "External edit\n").unwrap();
    assert_eq!(
        app.save_note("note.md", "My unsaved café\n", &note.revision)
            .unwrap_err()
            .kind,
        "conflict"
    );
    let mut restarted = Workspace::new(data.path().to_owned());
    restarted.reopen_vault(0).unwrap();
    let recovered = restarted.open_note("note.md").unwrap();
    assert_eq!(recovered.text, "External edit\n");
    assert_eq!(recovered.draft.unwrap().text, "My unsaved café\n");
    let disk = restarted.open_note("note.md").unwrap();
    restarted
        .save_note("note.md", "Reviewed merged version\n", &disk.revision)
        .unwrap();
    assert_eq!(
        restarted.open_note("note.md").unwrap().text,
        "Reviewed merged version\n"
    );
    assert!(restarted.open_note("note.md").unwrap().draft.is_none());
}

#[cfg(unix)]
#[test]
fn an_open_editor_can_finish_writing_to_the_previous_version_after_save() {
    use std::io::Write;

    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    let folder = vault.path().join("sub");
    fs::create_dir(&folder).unwrap();
    let path = folder.join("note.md");
    fs::write(&path, "Original\n").unwrap();
    let mut writer = fs::OpenOptions::new().append(true).open(&path).unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    let note = app.open_note("sub/note.md").unwrap();

    let saved = app
        .save_note(&note.path, "Saved by Tezcatl\n", &note.revision)
        .unwrap();
    writer.write_all(b"Finished by editor\n").unwrap();
    writer.sync_all().unwrap();
    drop(writer);
    assert_eq!(fs::read(&path).unwrap(), b"Saved by Tezcatl\n");
    assert!(saved.draft.is_none());

    let previous = fs::read_dir(&folder)
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.unwrap();
            entry
                .file_type()
                .unwrap()
                .is_dir()
                .then(|| entry.path().join("note.md"))
        })
        .collect::<Vec<_>>();
    assert_eq!(previous.len(), 1);
    assert_eq!(
        fs::read(&previous[0]).unwrap(),
        b"Original\nFinished by editor\n"
    );
    assert_eq!(app.refresh().unwrap().tree[0].children.len(), 1);
}

#[test]
fn a_deleted_note_can_be_recovered_only_by_explicit_restore_without_overwriting_a_replacement() {
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    fs::write(vault.path().join("note.md"), "Original\n").unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    let note = app.open_note("note.md").unwrap();
    app.put_draft("note.md", "Recovered 日本語\n", &note)
        .unwrap();
    fs::remove_file(vault.path().join("note.md")).unwrap();
    assert_eq!(
        app.save_note("note.md", "Recovered 日本語\n", &note.revision)
            .unwrap_err()
            .kind,
        "conflict"
    );
    let mut restarted = Workspace::new(data.path().to_owned());
    let opened = restarted.reopen_vault(0).unwrap();
    assert_eq!(opened.drafts, ["note.md"]);
    let recovered = restarted.open_note("note.md").unwrap();
    assert!(recovered.missing);
    assert_eq!(recovered.draft.unwrap().text, "Recovered 日本語\n");
    fs::write(vault.path().join("note.md"), "Replacement\n").unwrap();
    assert!(restarted
        .restore_deleted("note.md", "Recovered 日本語\n")
        .is_err());
    assert_eq!(
        fs::read_to_string(vault.path().join("note.md")).unwrap(),
        "Replacement\n"
    );
    fs::remove_file(vault.path().join("note.md")).unwrap();
    restarted
        .restore_deleted("note.md", "Recovered 日本語\n")
        .unwrap();
    assert_eq!(
        restarted.open_note("note.md").unwrap().text,
        "Recovered 日本語\n"
    );
}

#[cfg(windows)]
#[test]
fn a_windows_sharing_violation_keeps_disk_bytes_and_a_restartable_draft() {
    use std::os::windows::fs::OpenOptionsExt;
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    fs::write(vault.path().join("note.md"), "Original\n").unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    let note = app.open_note("note.md").unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(vault.path().join("note.md"))
        .unwrap();
    assert_eq!(
        app.save_note("note.md", "My edits\n", &note.revision)
            .unwrap_err()
            .kind,
        "io"
    );
    assert_eq!(
        fs::read_to_string(vault.path().join("note.md")).unwrap(),
        "Original\n"
    );
    let mut restarted = Workspace::new(data.path().to_owned());
    restarted.reopen_vault(0).unwrap();
    assert_eq!(
        restarted.open_note("note.md").unwrap().draft.unwrap().text,
        "My edits\n"
    );
    drop(lock);
    restarted
        .save_note("note.md", "My edits\n", &note.revision)
        .unwrap();
    assert_eq!(restarted.open_note("note.md").unwrap().text, "My edits\n");
}

#[test]
fn vault_commands_reject_traversal_excluded_paths_and_app_data_inside_the_vault() {
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    fs::create_dir(vault.path().join(".git")).unwrap();
    fs::write(vault.path().join(".git/hidden.md"), "Untouched").unwrap();
    fs::write(vault.path().join("note.md"), "Untouched").unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    let selected = app.select_vault(vault.path()).unwrap();
    assert_eq!(selected.tree.len(), 1);
    for path in [
        "../outside.md",
        ".git/hidden.md",
        "note.md:stream.md",
        "C:/outside.md",
        "folder/../note.md",
    ] {
        assert_eq!(app.open_note(path).unwrap_err().kind, "path", "{path}");
    }
    let mut overlapping = Workspace::new(vault.path().join("app-data"));
    assert!(overlapping.select_vault(vault.path()).is_err());
    assert_eq!(
        fs::read_to_string(vault.path().join(".git/hidden.md")).unwrap(),
        "Untouched"
    );
}

#[cfg(windows)]
#[test]
fn windows_junctions_cannot_escape_the_vault_or_introduce_a_tree_cycle() {
    use std::process::Command;
    let vault = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let data = tempdir().unwrap();
    fs::write(outside.path().join("secret.md"), "Outside").unwrap();
    for (name, destination) in [("escape", outside.path()), ("cycle", vault.path())] {
        let script = format!(
            "New-Item -ItemType Junction -Path '{}' -Target '{}' | Out-Null",
            vault.path().join(name).display(),
            destination.display()
        );
        assert!(Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .status()
            .unwrap()
            .success());
    }
    let mut app = Workspace::new(data.path().to_owned());
    assert!(app.select_vault(vault.path()).unwrap().tree.is_empty());
    assert_eq!(app.open_note("escape/secret.md").unwrap_err().kind, "path");
    assert_eq!(app.open_note("cycle/anything.md").unwrap_err().kind, "path");
    assert_eq!(
        fs::read_to_string(outside.path().join("secret.md")).unwrap(),
        "Outside"
    );
}

#[cfg(windows)]
#[test]
fn a_readonly_note_fails_without_leaking_a_staged_file_and_can_be_retried() {
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    let path = vault.path().join("note.md");
    fs::write(&path, [0xef, 0xbb, 0xbf, b'A', b'\r', b'\n']).unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    let note = app.open_note("note.md").unwrap();
    let original_permissions = fs::metadata(&path).unwrap().permissions();
    let mut readonly = original_permissions.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&path, readonly).unwrap();
    let failed = app.save_note("note.md", "B\n", &note.revision);
    fs::set_permissions(&path, original_permissions).unwrap();
    assert!(failed.is_err());
    assert_eq!(fs::read_dir(vault.path()).unwrap().count(), 1);
    assert_eq!(app.open_note("note.md").unwrap().text, "A\n");
    assert_eq!(app.open_note("note.md").unwrap().draft.unwrap().text, "B\n");
    app.save_note("note.md", "B\n", &note.revision).unwrap();
    assert_eq!(
        fs::read(path).unwrap(),
        [0xef, 0xbb, 0xbf, b'B', b'\r', b'\n']
    );
}

#[test]
fn a_failed_vault_switch_keeps_the_previous_vault_authority() {
    let first = tempdir().unwrap();
    let second = tempdir().unwrap();
    let data = tempdir().unwrap();
    fs::write(first.path().join("note.md"), "First vault").unwrap();
    fs::write(second.path().join("note.md"), "Second vault").unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(second.path()).unwrap();
    let note = app.open_note("note.md").unwrap();
    app.put_draft("note.md", "Second draft", &note).unwrap();
    let folder = fs::read_dir(data.path().join("drafts"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let draft = fs::read_dir(folder)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    app.select_vault(first.path()).unwrap();
    fs::write(draft, "broken draft storage").unwrap();
    assert!(app.select_vault(second.path()).is_err());
    assert_eq!(app.open_note("note.md").unwrap().text, "First vault");
}

#[cfg(unix)]
#[test]
fn an_already_open_writer_finishes_on_the_displaced_file_after_save() {
    use std::io::Write;
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    let note_path = vault.path().join("note.md");
    fs::write(&note_path, "Original body.\n").unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    let opened = app.open_note("note.md").unwrap();
    let mut external = fs::OpenOptions::new()
        .append(true)
        .open(&note_path)
        .unwrap();

    let mut current = app
        .save_note("note.md", "Editor save 0.\n", &opened.revision)
        .unwrap();
    external.write_all(b"Late external edit.\n").unwrap();
    external.flush().unwrap();
    drop(external);

    assert_eq!(current.text, "Editor save 0.\n");
    assert_eq!(fs::read_to_string(&note_path).unwrap(), "Editor save 0.\n");
    for n in 1..=5 {
        current = app
            .save_note("note.md", &format!("Editor save {n}.\n"), &current.revision)
            .unwrap();
    }

    let late_backups: Vec<String> = fs::read_dir(vault.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".tezcatl-recovery-")
        })
        .filter_map(|e| fs::read_to_string(e.path().join("note.md")).ok())
        .collect();
    assert!(
        late_backups
            .iter()
            .any(|text| text == "Original body.\nLate external edit.\n"),
        "expected displaced late write to be preserved across saves, got {late_backups:?}"
    );
}

#[test]
fn normal_saves_keep_recovery_directories_clean_and_bounded() {
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    let note_path = vault.path().join("note.md");
    fs::write(&note_path, "v0\n").unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    let mut rev = app.open_note("note.md").unwrap().revision;
    for i in 1..=6 {
        rev = app
            .save_note("note.md", &format!("v{i}\n"), &rev)
            .unwrap()
            .revision;
    }
    let recovery_count = fs::read_dir(vault.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".tezcatl-recovery-")
        })
        .count();
    if cfg!(windows) {
        assert_eq!(recovery_count, 0);
        assert_eq!(fs::read_dir(vault.path()).unwrap().count(), 1);
    } else {
        assert!(
            recovery_count <= 5,
            "expected bounded recovery dirs on Unix, got {recovery_count}"
        );
    }
}

#[cfg(unix)]
#[test]
fn archived_recovery_bytes_are_counted_and_saves_stop_at_the_folder_budget() {
    let fixture = tempdir().unwrap();
    let root = fixture.path().join("vault");
    fs::create_dir(&root).unwrap();
    let path = root.join("note.md");
    fs::write(&path, "v0").unwrap();
    let mut app = Workspace::new(fixture.path().join("data"));
    app.select_vault(&root).unwrap();
    let mut note = app.open_note("note.md").unwrap();
    for n in 1..=6 {
        note = app
            .save_note("note.md", &format!("v{n}"), &note.revision)
            .unwrap();
    }
    let storage = note.recovery_storage.as_ref().unwrap();
    assert_eq!((storage.revisions, storage.bytes), (6, 12));
    let archive = root.join(".tezcatl-recovery-archive");
    let older = fs::read_dir(archive)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("note.md");
    fs::OpenOptions::new()
        .write(true)
        .open(older)
        .unwrap()
        .set_len(storage.limit_bytes)
        .unwrap();
    let result = app
        .save_note("note.md", "Latest edits", &note.revision)
        .unwrap_err();
    assert_eq!(result.kind, "recovery_full");
    assert_eq!(fs::read(path).unwrap(), b"v6");
    let retained = app.open_note("note.md").unwrap();
    assert_eq!(retained.draft.unwrap().text, "Latest edits");
    assert_eq!(retained.recovery_storage.unwrap().revisions, 6);
}

#[cfg(target_os = "linux")]
#[test]
fn explicit_disposal_preserves_an_inode_with_an_open_writer_and_then_its_late_write() {
    use std::{io::Write, os::unix::fs::MetadataExt};
    let fixture = tempdir().unwrap();
    let root = fixture.path().join("vault");
    fs::create_dir(&root).unwrap();
    let path = root.join("note.md");
    fs::write(&path, "Original").unwrap();
    let mut writer = fs::OpenOptions::new().append(true).open(&path).unwrap();
    let mut app = Workspace::new(fixture.path().join("data"));
    let selected = app.select_vault(&root).unwrap();
    let mut note = app.open_note("note.md").unwrap();
    for text in ["Version 1", "Version 2"] {
        note = app.save_note("note.md", text, &note.revision).unwrap();
    }
    assert_eq!(note.recovery_storage.unwrap().revisions, 2);
    let remaining = app.discard_recovery(&selected.root, "note.md").unwrap();
    assert_eq!((remaining.revisions, remaining.bytes), (1, 8));
    assert_eq!(writer.metadata().unwrap().nlink(), 1);
    writer.write_all(b" plus late edits").unwrap();
    writer.sync_all().unwrap();
    drop(writer);
    let remaining = app.discard_recovery(&selected.root, "note.md").unwrap();
    assert_eq!((remaining.revisions, remaining.bytes), (1, 24));
    assert_eq!(fs::read(path).unwrap(), b"Version 2");
    assert!(fs::read_dir(root).unwrap().any(|entry| {
        fs::read(entry.unwrap().path().join("note.md"))
            .is_ok_and(|bytes| bytes == b"Original plus late edits")
    }));
}

#[cfg(unix)]
#[test]
fn a_writer_can_finish_even_after_newer_saves_rotate_recovery() {
    use std::{
        io::Write,
        os::unix::fs::MetadataExt,
        time::{Duration, SystemTime},
    };
    let fixture = tempdir().unwrap();
    let vault = fixture.path().join("vault");
    fs::create_dir(&vault).unwrap();
    let note = vault.join("note.md");
    fs::write(&note, "Original\n").unwrap();
    let mut writer = fs::OpenOptions::new().append(true).open(&note).unwrap();
    let mut app = Workspace::new(fixture.path().join("data"));
    app.select_vault(&vault).unwrap();
    let opened = app.open_note("note.md").unwrap();
    let mut current = app
        .save_note("note.md", "Workspace revision 1\n", &opened.revision)
        .unwrap();
    let recovery = fs::read_dir(&vault)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.is_dir())
        .unwrap();
    fs::File::open(recovery)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
        .unwrap();
    for n in 2..=8 {
        current = app
            .save_note(
                "note.md",
                &format!("Workspace revision {n}\n"),
                &current.revision,
            )
            .unwrap();
    }
    assert!(writer.metadata().unwrap().nlink() > 0);
    writer.write_all(b"Late editor revision\n").unwrap();
    writer.sync_all().unwrap();
    fn contains_late_revision(path: &std::path::Path) -> bool {
        fs::read_dir(path).unwrap().any(|entry| {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                contains_late_revision(&entry.path())
            } else {
                fs::read(entry.path()).unwrap() == b"Original\nLate editor revision\n"
            }
        })
    }
    drop(writer);
    assert!(contains_late_revision(&vault));
    assert_eq!(
        app.open_note("note.md").unwrap().text,
        "Workspace revision 8\n"
    );
    assert!(app
        .refresh()
        .unwrap()
        .tree
        .iter()
        .all(|e| e.name == "note.md"));
}

#[cfg(target_os = "linux")]
#[test]
fn explicit_disposal_removes_orphaned_unchanged_revisions_after_note_removal() {
    let fixture = tempdir().unwrap();
    let root = fixture.path().join("vault");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("gone.md"), "Original").unwrap();
    fs::write(root.join("stay.md"), "Stay").unwrap();
    let mut app = Workspace::new(fixture.path().join("data"));
    let selected = app.select_vault(&root).unwrap();
    let note = app.open_note("gone.md").unwrap();
    let saved = app.save_note("gone.md", "Updated", &note.revision).unwrap();
    app.remove_note("gone.md", &saved.revision).unwrap();
    assert_eq!(
        app.open_note("stay.md")
            .unwrap()
            .recovery_storage
            .unwrap()
            .revisions,
        1
    );
    let remaining = app.discard_recovery(&selected.root, "stay.md").unwrap();
    assert_eq!((remaining.revisions, remaining.bytes), (0, 0));
}

#[test]
fn a_hard_linked_or_oversized_note_is_refused_before_its_text_is_read() {
    let fixture = tempdir().unwrap();
    let root = fixture.path().join("vault");
    fs::create_dir(&root).unwrap();
    let outside = fixture.path().join("outside.md");
    fs::write(&outside, "synthetic text from outside the vault").unwrap();
    fs::hard_link(&outside, root.join("linked.md")).unwrap();
    let mut big = vec![b'a'; 16 * 1024 * 1024];
    big.push(b'\n');
    fs::write(root.join("big.md"), &big).unwrap();
    fs::write(root.join("plain.md"), "plain").unwrap();
    let mut app = Workspace::new(fixture.path().join("data"));
    app.select_vault(&root).unwrap();

    let linked = app.open_note("linked.md").unwrap_err();
    assert!(linked.message.contains("hard link"), "{}", linked.message);
    let oversized = app.open_note("big.md").unwrap_err();
    assert!(
        oversized.message.contains("16 MiB"),
        "{}",
        oversized.message
    );
    assert_eq!(app.open_note("plain.md").unwrap().text, "plain");

    let index = tezcatl_lib::search::NoteSearch::scan(&app).unwrap();
    assert_eq!(index.count(), 1);
    assert_eq!(index.diagnostics.len(), 2, "{:?}", index.diagnostics);
}
