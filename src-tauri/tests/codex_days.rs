use std::{fs, path::Path};
use tezcatl_lib::sessions::Sessions;

fn day(sessions: &Path, date: &str, id: &str) {
    let folder = sessions.join(date.replace('-', "/"));
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join(format!("rollout-{id}.jsonl")),
        format!("{{\"type\":\"session_meta\",\"timestamp\":\"{date}T10:00:00Z\",\"payload\":{{\"id\":\"{id}\",\"source\":\"vscode\",\"cwd\":\"C:/work/app\"}}}}\n{{\"type\":\"response_item\",\"timestamp\":\"{date}T10:00:01Z\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"Work on {id}.\"}}]}}}}\n"),
    )
    .unwrap();
}

// Codex writes each day's chats to sessions/YYYY/MM/DD. When the owner enabled a day folder,
// later day folders under the same sessions folder are followed automatically; earlier ones are not.
#[test]
fn newer_codex_day_folders_are_followed_but_older_ones_are_not() {
    let codex = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let sessions = codex.path().join("sessions");
    day(&sessions, "2026-10-05", "older");
    day(&sessions, "2026-10-06", "chosen");
    day(&sessions, "2026-10-07", "next");
    let archive = Sessions::new(data.path().into()).unwrap();
    archive.enable(&sessions.join("2026/10/06")).unwrap();
    archive.scan(|_| true).unwrap();
    let roots = |archive: &Sessions| {
        let mut roots = archive
            .sources()
            .unwrap()
            .into_iter()
            .map(|s| {
                s.root
                    .replace('\\', "/")
                    .rsplit('/')
                    .take(3)
                    .collect::<Vec<_>>()
                    .join("-")
            })
            .collect::<Vec<_>>();
        roots.sort();
        roots
    };
    assert_eq!(roots(&archive), ["06-10-2026", "07-10-2026"]);
    let titles = |archive: &Sessions| {
        archive
            .catalog()
            .unwrap()
            .sessions
            .into_iter()
            .map(|row| row.session)
            .collect::<Vec<_>>()
    };
    assert!(titles(&archive).contains(&"next".to_string()));
    assert!(!titles(&archive).contains(&"older".to_string()));
    // A new month appears later; the next refresh follows it.
    day(&sessions, "2026-11-01", "november");
    archive.refresh(|_| true).unwrap();
    assert_eq!(roots(&archive), ["01-11-2026", "06-10-2026", "07-10-2026"]);
    assert!(titles(&archive).contains(&"november".to_string()));
}

// Other sources (a whole sessions folder, Claude projects) are left as they are.
#[test]
fn sources_that_are_not_codex_day_folders_are_not_followed() {
    let codex = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let sessions = codex.path().join("sessions");
    day(&sessions, "2026-10-06", "a");
    day(&sessions, "2026-10-07", "b");
    let archive = Sessions::new(data.path().into()).unwrap();
    archive.enable(&sessions).unwrap();
    archive.scan(|_| true).unwrap();
    assert_eq!(archive.sources().unwrap().len(), 1);
}

#[test]
fn a_legacy_sessions_folder_is_adopted_once_and_keeps_reading() {
    let fixture = tempfile::tempdir().unwrap();
    let data = fixture.path().join("data");
    let sessions = fixture.path().join("sessions");
    day(&sessions, "2026-10-06", "IndexedCanary");
    let archive = Sessions::new(data.clone()).unwrap();
    archive.enable(&sessions).unwrap();
    archive.scan(|_| true).unwrap();
    drop(archive);
    rusqlite::Connection::open(data.join("session-sources.sqlite"))
        .unwrap()
        .execute_batch("DROP TABLE source_directories; DROP TABLE IF EXISTS source_adoption;")
        .unwrap();
    day(&sessions, "2026-10-07", "NewCanary");

    let archive = Sessions::new(data.clone()).unwrap();
    assert_eq!(archive.refresh(|_| true).unwrap().failed, 0);
    assert_eq!(archive.search("IndexedCanary").unwrap().len(), 1);
    assert_eq!(archive.search("NewCanary").unwrap().len(), 1);
    let recorded: i64 = rusqlite::Connection::open(data.join("session-sources.sqlite"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM source_directories", [], |r| r.get(0))
        .unwrap();
    assert_eq!(recorded, 1);
}

// An earlier build adopted older sources only while none had an identity, so a source chosen
// after the upgrade left every older one unread.
#[test]
fn older_sources_are_adopted_even_when_a_newer_source_has_an_identity() {
    let fixture = tempfile::tempdir().unwrap();
    let data = fixture.path().join("data");
    let older = fixture.path().join("older");
    let newer = fixture.path().join("newer");
    day(&older, "2026-10-06", "OlderCanary");
    day(&newer, "2026-10-06", "NewerCanary");
    let archive = Sessions::new(data.clone()).unwrap();
    let source = archive.enable(&older).unwrap();
    archive.enable(&newer).unwrap();
    archive.scan(|_| true).unwrap();
    drop(archive);
    rusqlite::Connection::open(data.join("session-sources.sqlite"))
        .unwrap()
        .execute_batch(&format!(
            "DELETE FROM source_directories WHERE id='{}'; DROP TABLE IF EXISTS source_adoption;",
            source.id
        ))
        .unwrap();
    day(&older, "2026-10-07", "LaterOlderCanary");

    let archive = Sessions::new(data.clone()).unwrap();
    assert_eq!(archive.refresh(|_| true).unwrap().failed, 0);
    assert_eq!(archive.search("LaterOlderCanary").unwrap().len(), 1);
    let recorded: i64 = rusqlite::Connection::open(data.join("session-sources.sqlite"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM source_directories", [], |r| r.get(0))
        .unwrap();
    assert_eq!(recorded, 2);
}

#[test]
fn a_moved_legacy_sessions_folder_keeps_its_index_until_selected_again() {
    let fixture = tempfile::tempdir().unwrap();
    let data = fixture.path().join("data");
    let sessions = fixture.path().join("sessions");
    let moved = fixture.path().join("moved");
    day(&sessions, "2026-10-06", "IndexedCanary");
    let archive = Sessions::new(data.clone()).unwrap();
    let source = archive.enable(&sessions).unwrap();
    archive.scan(|_| true).unwrap();
    drop(archive);
    rusqlite::Connection::open(data.join("session-sources.sqlite"))
        .unwrap()
        .execute_batch("DROP TABLE source_directories; DROP TABLE IF EXISTS source_adoption;")
        .unwrap();
    std::fs::rename(&sessions, &moved).unwrap();

    let archive = Sessions::new(data).unwrap();
    let report = archive.refresh(|_| true).unwrap();
    assert_eq!(report.failed, 1);
    assert!(report.diagnostics[0].contains("Choose"));
    let retained = archive.search("IndexedCanary").unwrap();
    assert_eq!(retained.len(), 1);
    assert!(archive.open(&retained[0]).unwrap().stale);
    std::fs::rename(&moved, &sessions).unwrap();
    assert_eq!(archive.enable(&sessions).unwrap().id, source.id);
    assert_eq!(archive.refresh(|_| true).unwrap().failed, 0);
}

#[test]
fn a_followed_day_cannot_reauthorize_an_existing_legacy_day() {
    let fixture = tempfile::tempdir().unwrap();
    let data = fixture.path().join("data");
    let sessions = fixture.path().join("sessions");
    day(&sessions, "2026-10-06", "SelectedCanary");
    day(&sessions, "2026-10-07", "FollowedCanary");
    let archive = Sessions::new(data.clone()).unwrap();
    archive.enable(&sessions.join("2026/10/06")).unwrap();
    archive.refresh(|_| true).unwrap();
    let followed = archive.sources().unwrap().pop().unwrap();
    assert!(followed.root.ends_with("07"));
    rusqlite::Connection::open(data.join("session-sources.sqlite"))
        .unwrap()
        .execute("DELETE FROM source_directories WHERE id=?1", [&followed.id])
        .unwrap();

    assert_eq!(archive.refresh(|_| true).unwrap().failed, 1);
    let retained = archive.search("FollowedCanary").unwrap();
    assert_eq!(retained.len(), 1);
    assert!(archive.open(&retained[0]).unwrap().stale);
    archive.enable(&sessions.join("2026/10/07")).unwrap();
    assert!(!archive.open(&retained[0]).unwrap().stale);
}

// Removing a followed day keeps it out: following never re-adds a folder the owner removed,
// though choosing it again by hand does.
#[test]
fn a_removed_day_folder_stays_removed() {
    let codex = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let sessions = codex.path().join("sessions");
    day(&sessions, "2026-10-06", "chosen");
    day(&sessions, "2026-10-07", "next");
    let archive = Sessions::new(data.path().into()).unwrap();
    archive.enable(&sessions.join("2026/10/06")).unwrap();
    archive.scan(|_| true).unwrap();
    let followed = archive
        .sources()
        .unwrap()
        .into_iter()
        .find(|s| s.root.ends_with("07"))
        .unwrap();
    archive.remove(&followed.id).unwrap();
    archive.refresh(|_| true).unwrap();
    assert_eq!(archive.sources().unwrap().len(), 1);
    archive.enable(&sessions.join("2026/10/07")).unwrap();
    archive
        .remove(
            &archive
                .sources()
                .unwrap()
                .into_iter()
                .find(|s| s.root.ends_with("06"))
                .unwrap()
                .id,
        )
        .unwrap();
    archive.refresh(|_| true).unwrap();
    assert_eq!(archive.sources().unwrap().len(), 1);
    assert!(archive.sources().unwrap()[0].root.ends_with("07"));
}

#[test]
fn a_redirected_sessions_root_cannot_authorize_days_in_another_archive() {
    let fixture = tempfile::tempdir().unwrap();
    let sessions = fixture.path().join("sessions");
    let outside = fixture.path().join("separate-archive");
    day(&sessions, "2026-10-06", "chosen");
    day(&outside, "2026-10-07", "OutsideCanary");
    let archive = Sessions::new(fixture.path().join("data")).unwrap();
    let chosen = archive.enable(&sessions.join("2026/10/06")).unwrap();
    archive.scan(|_| true).unwrap();

    fs::rename(&sessions, fixture.path().join("retained")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &sessions).unwrap();
    #[cfg(windows)]
    assert!(std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "New-Item -ItemType Junction -Path '{}' -Target '{}' | Out-Null",
                sessions.display(),
                outside.display()
            )
        ])
        .status()
        .unwrap()
        .success());

    archive.refresh(|_| true).unwrap();
    let sources = archive.sources().unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].id, chosen.id);
    assert!(archive.search("OutsideCanary").unwrap().is_empty());
}

#[test]
fn following_days_requires_a_new_selection_after_an_archive_is_replaced() {
    let fixture = tempfile::tempdir().unwrap();
    let sessions = fixture.path().join("sessions");
    let data = fixture.path().join("data");
    day(&sessions, "2026-10-06", "chosen");
    let archive = Sessions::new(data.clone()).unwrap();
    let chosen = archive.enable(&sessions.join("2026/10/06")).unwrap();
    drop(archive);
    fs::rename(&sessions, fixture.path().join("previous")).unwrap();
    day(&sessions, "2026-10-07", "replacement");
    day(&sessions, "2026-10-08", "later");

    let archive = Sessions::new(data).unwrap();
    archive.refresh(|_| true).unwrap();
    assert_eq!(archive.sources().unwrap()[0].id, chosen.id);
    assert_eq!(archive.sources().unwrap().len(), 1);

    archive.enable(&sessions.join("2026/10/07")).unwrap();
    archive.refresh(|_| true).unwrap();
    let roots = archive.sources().unwrap();
    assert_eq!(roots.len(), 3);
    assert!(roots.iter().any(|source| source.root.ends_with("08")));
}
