use std::{fs, io::Write};
use tezcatl_lib::sessions::Sessions;

#[test]
fn refresh_finds_old_folder_appends_and_new_logs_without_rereading_unchanged_files() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let older = source.path().join("2026/10/06");
    fs::create_dir_all(&older).unwrap();
    let log = older.join("earlier.jsonl");
    let original = include_bytes!("fixtures/codex.jsonl");
    fs::write(&log, original).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    let first = sessions.refresh(|_| true).unwrap();
    assert_eq!(first.refreshed, 1);
    assert!(first.last_success.is_some());
    // A clean poll records its own time, so later comparisons use it, not the first refresh's.
    let clean = sessions.refresh(|_| true).unwrap();
    assert_eq!(clean.refreshed, 0);

    let append = b"{\"timestamp\":\"2026-10-07T20:00:00Z\",\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"Older folder gained a fresh violet request.\"}]}}";
    fs::OpenOptions::new()
        .append(true)
        .open(&log)
        .unwrap()
        .write_all(append)
        .unwrap();
    assert_eq!(sessions.refresh(|_| true).unwrap().partial, 1);
    let unchanged_partial = sessions.refresh(|_| true).unwrap();
    assert_eq!(unchanged_partial.refreshed, 0);
    assert_eq!(
        unchanged_partial.partial, 1,
        "The unresolved tail must remain visible on subsequent polls"
    );
    assert_eq!(unchanged_partial.last_success, clean.last_success);
    assert!(sessions.search("violet").unwrap().is_empty());
    fs::OpenOptions::new()
        .append(true)
        .open(&log)
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    fs::write(older.join("new-chat.jsonl"), original).unwrap();
    let changed = sessions.refresh(|_| true).unwrap();
    assert_eq!(changed.refreshed, 2);
    let hit = sessions.search("violet").unwrap().remove(0);
    assert_eq!(hit.path, "2026/10/06/earlier.jsonl");
    assert!(!sessions.open(&hit).unwrap().stale);
    let restarted = Sessions::new(data.path().into()).unwrap();
    assert_eq!(restarted.refresh(|_| true).unwrap().refreshed, 0);
    assert_eq!(restarted.search("violet").unwrap().len(), 1);
    assert_eq!(
        fs::read(&log).unwrap(),
        [original.as_slice(), append, b"\n"].concat()
    );
}

#[test]
fn unavailable_source_and_cancellation_retain_the_last_success_and_old_evidence() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let folder = source.path().join("enabled");
    fs::create_dir(&folder).unwrap();
    fs::write(
        folder.join("chat.jsonl"),
        include_bytes!("fixtures/codex.jsonl"),
    )
    .unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(&folder).unwrap();
    let first = sessions.refresh(|_| true).unwrap();
    let stopped = sessions.refresh(|_| false).unwrap();
    assert!(stopped.cancelled);
    assert_eq!(stopped.last_success, first.last_success);
    fs::rename(&folder, source.path().join("unavailable")).unwrap();
    let failed = sessions.refresh(|_| true).unwrap();
    assert_eq!(failed.failed, 1);
    assert_eq!(failed.last_success, first.last_success);
    assert_eq!(failed.total, first.total);
    assert!(!failed.diagnostics.is_empty());
    assert_eq!(
        Sessions::new(data.path().into())
            .unwrap()
            .last_scan()
            .unwrap()
            .unwrap()
            .failed,
        1
    );
}

#[test]
fn coverage_gaps_remain_through_appends_and_clear_when_the_prefix_is_repaired() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let path = source.path().join("chat.jsonl");
    let original = include_bytes!("fixtures/codex.jsonl");
    fs::write(
        &path,
        [
            original.as_slice(),
            b"{broken}\n{\"type\":\"future_record\"}\n",
        ]
        .concat(),
    )
    .unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    let first = sessions.refresh(|_| true).unwrap();
    assert_eq!((first.malformed, first.unsupported), (1, 1));
    assert!(first.last_success.is_none());
    let skipped = sessions.refresh(|_| true).unwrap();
    assert_eq!((skipped.malformed, skipped.unsupported), (1, 1));
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_complete\"}}\n")
        .unwrap();
    let appended = sessions.refresh(|_| true).unwrap();
    assert_eq!((appended.malformed, appended.unsupported), (1, 1));
    fs::write(&path, original).unwrap();
    let repaired = sessions.refresh(|_| true).unwrap();
    assert_eq!((repaired.malformed, repaired.unsupported), (0, 0));
    assert!(repaired.last_success.is_some());
}

#[test]
fn cancellation_keeps_coverage_for_the_committed_prefix_across_restart() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let original = include_bytes!("fixtures/codex.jsonl");
    fs::write(
        source.path().join("chat.jsonl"),
        [
            original.as_slice(),
            b"{broken}\n{\"type\":\"future_record\"}\n",
        ]
        .concat(),
    )
    .unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    let stopped = sessions.refresh(|report| report.unsupported == 0).unwrap();
    assert!(stopped.cancelled);
    assert_eq!((stopped.malformed, stopped.unsupported), (1, 1));
    assert!(stopped.total > 0);
    drop(sessions);

    let restarted = Sessions::new(data.path().into()).unwrap();
    let resumed = restarted.refresh(|_| true).unwrap();
    assert_eq!(resumed.indexed, 0);
    assert_eq!((resumed.malformed, resumed.unsupported), (1, 1));
    assert!(resumed.last_success.is_none());
    let unchanged = restarted.refresh(|_| true).unwrap();
    assert_eq!(unchanged.refreshed, 0);
    assert_eq!((unchanged.malformed, unchanged.unsupported), (1, 1));
}

#[test]
fn concurrent_openers_repair_an_interrupted_locations_migration() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::write(
        source.path().join("chat.jsonl"),
        include_bytes!("fixtures/codex.jsonl"),
    )
    .unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.refresh(|_| true).unwrap();
    let hit = sessions.search("moon").unwrap().remove(0);
    let expected = sessions.evidence(&hit.id).unwrap().text;

    // The old migration could stop after creating its table and index, before copying the rows.
    let db = rusqlite::Connection::open(data.path().join("session-index.sqlite")).unwrap();
    db.execute_batch(
        "DROP TABLE IF EXISTS index_migrations;
         DELETE FROM locations;",
    )
    .unwrap();
    drop(db);
    std::thread::scope(|scope| {
        let first = scope.spawn(|| Sessions::new(data.path().into()).unwrap());
        let second = Sessions::new(data.path().into()).unwrap();
        for reopened in [first.join().unwrap(), second] {
            assert_eq!(reopened.evidence(&hit.id).unwrap().text, expected);
        }
    });
}
