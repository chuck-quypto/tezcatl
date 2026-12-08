use std::fs;
use tempfile::tempdir;
use tezcatl_lib::vault::Workspace;

#[cfg(target_os = "linux")]
#[test]
fn a_reviewed_move_renames_the_inode_in_one_step_and_refuses_hard_linked_notes() {
    use std::{
        ffi::CString,
        io::Read,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::fs::MetadataExt,
        },
    };
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    let mut app = Workspace::new(data.path().into());
    app.select_vault(vault.path()).unwrap();
    let note = app.create_note("plan.md").unwrap();
    let source = vault.path().join("plan.md");
    let alias = vault.path().join("alias.md");
    fs::hard_link(&source, &alias).unwrap();
    let inode = fs::metadata(&alias).unwrap().ino();
    assert!(app
        .move_note("plan.md", "alias.md", &note.revision)
        .is_err());
    // A hard link's other name may be outside the vault, so its text is never read.
    let refused = app
        .preview_move("plan.md", "moved.md", &note.revision)
        .unwrap_err();
    assert!(refused.message.contains("hard link"), "{}", refused.message);
    fs::remove_file(&alias).unwrap();

    // A hard-link/unlink pair leaves the same final inode but never emits IN_MOVE_SELF.
    let path = CString::new(source.as_os_str().as_encoded_bytes()).unwrap();
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
    assert!(fd >= 0);
    let mut watcher = unsafe { fs::File::from_raw_fd(fd) };
    assert!(
        unsafe { libc::inotify_add_watch(watcher.as_raw_fd(), path.as_ptr(), libc::IN_MOVE_SELF) }
            >= 0
    );
    let plan = app
        .preview_move("plan.md", "moved.md", &note.revision)
        .unwrap();
    app.apply_move(&plan).unwrap();
    assert!(
        watcher.read(&mut [0; 256]).is_ok_and(|n| n > 0),
        "expected an inode rename"
    );
    assert!(!source.exists());
    assert_eq!(
        fs::metadata(vault.path().join("moved.md")).unwrap().ino(),
        inode
    );
}

#[test]
fn create_a_folder_and_note_then_edit_and_reopen_without_touching_other_files() {
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    fs::write(vault.path().join("photo.bin"), [0, 255, 3]).unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    app.create_folder("Ideas").unwrap();
    let note = app.create_note("Ideas/旅行.MD").unwrap();
    assert_eq!(note.path, "Ideas/旅行.MD");
    assert!(!note.missing);
    assert_eq!(note.text, "");
    app.save_note(&note.path, "# café 🌒\n", &note.revision)
        .unwrap();
    assert_eq!(app.open_note(&note.path).unwrap().text, "# café 🌒\n");
    assert_eq!(app.refresh().unwrap().tree[0].children[0].path, note.path);
    assert_eq!(
        fs::read(vault.path().join("photo.bin")).unwrap(),
        [0, 255, 3]
    );
}

#[test]
fn unsaved_drafts_and_external_changes_block_organization_and_refresh_observes_external_notes() {
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    fs::create_dir(vault.path().join(".git")).unwrap();
    fs::write(vault.path().join(".git/hidden.md"), "Git internal").unwrap();
    fs::write(vault.path().join("photo.bin"), [2, 4, 6]).unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    let note = app.create_note("note.md").unwrap();
    app.put_draft("note.md", "Unsaved", &note).unwrap();
    assert!(app.move_note("note.md", "new.md", &note.revision).is_err());
    assert!(app.remove_note("note.md", &note.revision).is_err());
    assert_eq!(
        app.open_note("note.md").unwrap().draft.unwrap().text,
        "Unsaved"
    );
    app.save_note("note.md", "Saved", &note.revision).unwrap();
    let note = app.open_note("note.md").unwrap();
    fs::write(vault.path().join("note.md"), "External edit").unwrap();
    assert_eq!(
        app.remove_note("note.md", &note.revision).unwrap_err().kind,
        "conflict"
    );
    assert_eq!(
        app.move_note("note.md", "new.md", &note.revision)
            .unwrap_err()
            .kind,
        "conflict"
    );
    fs::write(vault.path().join("external.MD"), "External new note").unwrap();
    assert_eq!(
        app.refresh()
            .unwrap()
            .tree
            .iter()
            .map(|entry| entry.path.as_str())
            .collect::<Vec<_>>(),
        ["external.MD", "note.md"]
    );
    fs::remove_file(vault.path().join("external.MD")).unwrap();
    assert_eq!(app.refresh().unwrap().tree.len(), 1);
    assert_eq!(
        fs::read_to_string(vault.path().join("note.md")).unwrap(),
        "External edit"
    );
    assert_eq!(
        fs::read_to_string(vault.path().join(".git/hidden.md")).unwrap(),
        "Git internal"
    );
    assert_eq!(fs::read(vault.path().join("photo.bin")).unwrap(), [2, 4, 6]);
}

#[cfg(windows)]
#[test]
fn organization_and_trash_reject_windows_junctions_without_touching_the_outside_directory() {
    use std::{os::windows::process::CommandExt, process::Command};
    let vault = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let data = tempdir().unwrap();
    fs::write(vault.path().join("note.md"), "Inside").unwrap();
    fs::write(outside.path().join("outside.md"), "Outside").unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    for name in ["linked", ".tezcatl-trash"] {
        let script = format!(
            "New-Item -ItemType Junction -Path '{}' -Target '{}' | Out-Null",
            vault.path().join(name).display(),
            outside.path().display()
        );
        assert!(Command::new("powershell.exe")
            .creation_flags(0x08000000)
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .status()
            .unwrap()
            .success());
    }
    assert_eq!(app.create_note("linked/new.md").unwrap_err().kind, "path");
    assert_eq!(app.create_folder("linked/new").unwrap_err().kind, "path");
    let note = app.open_note("note.md").unwrap();
    assert_eq!(
        app.move_note("note.md", "linked/new.md", &note.revision)
            .unwrap_err()
            .kind,
        "path"
    );
    assert_eq!(
        app.remove_note("note.md", &note.revision).unwrap_err().kind,
        "path"
    );
    assert!(app.removed_notes().is_err());
    assert!(app.restore_removed("../outside", "restored.md").is_err());
    assert_eq!(
        fs::read_to_string(vault.path().join("note.md")).unwrap(),
        "Inside"
    );
    assert_eq!(
        fs::read_to_string(outside.path().join("outside.md")).unwrap(),
        "Outside"
    );
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 1);
}

#[cfg(windows)]
#[test]
fn failed_windows_moves_and_removals_keep_the_note_and_allow_retry() {
    use std::os::windows::fs::OpenOptionsExt;
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    fs::write(vault.path().join("note.md"), "Locked original").unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    let note = app.open_note("note.md").unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(vault.path().join("note.md"))
        .unwrap();
    assert_eq!(
        app.move_note("note.md", "moved.md", &note.revision)
            .unwrap_err()
            .kind,
        "io"
    );
    assert_eq!(
        app.remove_note("note.md", &note.revision).unwrap_err().kind,
        "io"
    );
    assert_eq!(app.open_note("note.md").unwrap().text, "Locked original");
    assert!(!vault.path().join("moved.md").exists());
    assert!(app.removed_notes().unwrap().is_empty());
    drop(lock);
    let removed = app.remove_note("note.md", &note.revision).unwrap();
    let trash_file = vault
        .path()
        .join(".tezcatl-trash")
        .join(&removed.id)
        .join("note.md");
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&trash_file)
        .unwrap();
    assert_eq!(
        app.restore_removed(&removed.id, "restored.md")
            .unwrap_err()
            .kind,
        "io"
    );
    assert!(app.open_note("restored.md").unwrap().missing);
    assert_eq!(app.removed_notes().unwrap().len(), 1);
    drop(lock);
    assert_eq!(
        app.restore_removed(&removed.id, "restored.md")
            .unwrap()
            .text,
        "Locked original"
    );
}

#[test]
fn remove_is_recoverable_after_restart_and_restore_refuses_an_occupied_destination() {
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    let bytes = b"\xef\xbb\xbf# recoverable\r\n";
    fs::write(vault.path().join("note.md"), bytes).unwrap();
    fs::write(vault.path().join("photo.bin"), [7, 8, 9]).unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    let note = app.open_note("note.md").unwrap();
    let removed = app.remove_note(&note.path, &note.revision).unwrap();
    assert!(app.open_note("note.md").unwrap().missing);
    assert!(app.refresh().unwrap().tree.is_empty());
    let mut restarted = Workspace::new(data.path().to_owned());
    restarted.reopen_vault(0).unwrap();
    assert_eq!(restarted.removed_notes().unwrap()[0].id, removed.id);
    fs::write(vault.path().join("note.md"), "Replacement").unwrap();
    assert_eq!(
        restarted
            .restore_removed(&removed.id, "note.md")
            .unwrap_err()
            .kind,
        "collision"
    );
    assert_eq!(restarted.removed_notes().unwrap().len(), 1);
    let restored = restarted
        .restore_removed(&removed.id, "recovered.md")
        .unwrap();
    assert_eq!(restored.text, "# recoverable\n");
    assert_eq!(fs::read(vault.path().join("recovered.md")).unwrap(), bytes);
    assert_eq!(
        fs::read_to_string(vault.path().join("note.md")).unwrap(),
        "Replacement"
    );
    assert_eq!(fs::read(vault.path().join("photo.bin")).unwrap(), [7, 8, 9]);
    assert!(restarted.removed_notes().unwrap().is_empty());
}

#[test]
fn move_preserves_exact_note_bytes_and_checks_source_revision_and_destination_collisions() {
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    let bytes = b"\xef\xbb\xbf# original\r\nunknown: keep\r\n";
    fs::write(vault.path().join("original.md"), bytes).unwrap();
    fs::write(vault.path().join("occupied.md"), "Unrelated").unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    app.create_folder("Ideas").unwrap();
    let note = app.open_note("original.md").unwrap();
    assert_eq!(
        app.move_note(&note.path, "occupied.md", &note.revision)
            .unwrap_err()
            .kind,
        "collision"
    );
    assert_eq!(
        app.move_note(&note.path, "Ideas/new.md", "stale")
            .unwrap_err()
            .kind,
        "conflict"
    );
    assert!(vault.path().join("original.md").exists());
    assert!(!vault.path().join("Ideas/new.md").exists());
    let moved = app
        .move_note(&note.path, "Ideas/new.md", &note.revision)
        .unwrap();
    assert_eq!(moved.path, "Ideas/new.md");
    assert_eq!(moved.revision, note.revision);
    assert!(app.open_note("original.md").unwrap().missing);
    assert_eq!(fs::read(vault.path().join("Ideas/new.md")).unwrap(), bytes);
    assert_eq!(
        fs::read_to_string(vault.path().join("occupied.md")).unwrap(),
        "Unrelated"
    );
}

#[test]
fn invalid_windows_names_and_collisions_leave_existing_bytes_and_drafts_untouched() {
    let vault = tempdir().unwrap();
    let data = tempdir().unwrap();
    fs::write(vault.path().join("existing.md"), "Keep this note").unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    for path in [
        "../escape.md",
        "C:/outside.md",
        "note.md:stream",
        "CON.md",
        "CON .md",
        "COM¹.md",
        "LPT².md",
        "bad./note.md",
        ".git/new.md",
        "photo.bin",
    ] {
        assert_eq!(app.create_note(path).unwrap_err().kind, "path", "{path}");
    }
    for path in ["../escape", "NUL", "bad ", "node_modules"] {
        assert_eq!(app.create_folder(path).unwrap_err().kind, "path", "{path}");
    }
    assert_eq!(
        app.create_note("existing.md").unwrap_err().kind,
        "collision"
    );
    assert_eq!(
        app.create_folder("existing.md").unwrap_err().kind,
        "collision"
    );
    let note = app.open_note("recovery.md").unwrap();
    app.put_draft("recovery.md", "Recover me", &note).unwrap();
    assert!(app.create_note("recovery.md").is_err());
    assert_eq!(
        app.open_note("recovery.md").unwrap().draft.unwrap().text,
        "Recover me"
    );
    assert_eq!(
        fs::read_to_string(vault.path().join("existing.md")).unwrap(),
        "Keep this note"
    );
    assert_eq!(fs::read_dir(vault.path()).unwrap().count(), 1);
}
