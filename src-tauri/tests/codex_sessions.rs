use std::fs;
use tezcatl_lib::sessions::Sessions;

#[test]
fn a_scan_uses_the_open_source_and_a_later_open_requires_the_same_directory() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("selected");
    let moved = fixture.path().join("retained");
    let transcript = include_bytes!("fixtures/codex.jsonl");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("log.jsonl"), transcript).unwrap();
    let archive = Sessions::new(fixture.path().join("data")).unwrap();
    archive.enable(&root).unwrap();

    let mut callbacks = 0;
    let report = archive
        .scan(|_| {
            callbacks += 1;
            if callbacks == 2 {
                std::fs::rename(&root, &moved).unwrap();
            }
            true
        })
        .unwrap();
    assert_eq!(report.failed, 0);
    assert_eq!(report.indexed, 4);
    assert!(moved.join("log.jsonl").is_file());

    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("log.jsonl"), transcript).unwrap();
    let hit = archive.search("lunar").unwrap().remove(0);
    assert!(archive.open(&hit).unwrap().stale);
}

#[test]
fn explicitly_enable_a_read_only_codex_root_then_find_and_open_bounded_source_context() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let log = source.path().join("rollout.jsonl");
    let bytes = include_bytes!("fixtures/codex.jsonl");
    fs::write(&log, bytes).unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    assert!(archive.search("moon").unwrap().is_empty());
    archive.enable(source.path()).unwrap();
    let report = archive.scan(|_| true).unwrap();
    assert_eq!(report.indexed, 4);
    let results = archive.search("moon").unwrap();
    assert_eq!(results.len(), 3);
    assert_eq!(results[0].line, 4); // Stable newest-indexed source position first.
    assert!(results.iter().any(|hit| hit.role == "user"));
    assert!(results.iter().any(|hit| hit.role == "assistant"));
    assert!(results.iter().all(|hit| hit.session == "sanitized-session"));
    assert!(results
        .iter()
        .all(|hit| hit.project == "C:/sanitized/project"));
    assert!(results
        .iter()
        .all(|hit| hit.path == "rollout.jsonl" && hit.line > 1));
    let view = archive.open(&results[0]).unwrap();
    assert!(!view.stale);
    assert!(view
        .messages
        .iter()
        .any(|message| message.text.contains("moon")));
    assert!(view.messages.len() <= 9);
    assert_eq!(fs::read(&log).unwrap(), bytes);
    let restarted = Sessions::new(data.path().to_owned()).unwrap();
    assert_eq!(restarted.search("moon").unwrap().len(), 3);
}

#[test]
fn appended_partial_and_replaced_sources_refresh_incrementally_and_old_evidence_becomes_stale() {
    use std::io::Write;
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let log = source.path().join("rollout.jsonl");
    fs::write(&log, include_bytes!("fixtures/codex.jsonl")).unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    let enabled = archive.enable(source.path()).unwrap();
    archive.scan(|_| true).unwrap();
    assert_eq!(archive.scan(|_| true).unwrap().bytes, 0);
    let append = r#"{"timestamp":"2026-10-05T11:00:00Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Incremental violet moon evidence."}]}}"#;
    fs::OpenOptions::new()
        .append(true)
        .open(&log)
        .unwrap()
        .write_all(append.as_bytes())
        .unwrap();
    assert_eq!(archive.scan(|_| true).unwrap().partial, 1);
    assert!(archive.search("violet").unwrap().is_empty());
    fs::OpenOptions::new()
        .append(true)
        .open(&log)
        .unwrap()
        .write_all(b"\ninvalid JSON\n")
        .unwrap();
    let report = archive.scan(|_| true).unwrap();
    assert_eq!(report.bytes, append.len() as u64 + 14);
    assert_eq!(report.malformed, 1);
    let retained = archive.search("violet").unwrap().remove(0);
    assert_eq!(archive.search("moon").unwrap()[0].id, retained.id);
    fs::write(&log, include_bytes!("fixtures/codex.jsonl")).unwrap();
    assert!(archive.open(&retained).unwrap().stale);
    archive.scan(|_| true).unwrap();
    assert!(archive.search("violet").unwrap().is_empty());
    fs::remove_file(&log).unwrap();
    archive.scan(|_| true).unwrap();
    assert!(archive.search("moon").unwrap().is_empty());
    archive.remove(&enabled.id).unwrap();
    assert!(archive.open(&retained).unwrap().stale);
    assert!(Sessions::new(data.path().to_owned())
        .unwrap()
        .sources()
        .unwrap()
        .is_empty());
}

#[test]
fn cancellation_checkpoints_restart_and_rebuild_preserve_read_only_logs_and_separate_review_storage(
) {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let log = source.path().join("rollout.jsonl");
    let bytes = include_bytes!("fixtures/codex.jsonl");
    fs::write(&log, bytes).unwrap();
    let mut permissions = fs::metadata(&log).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&log, permissions).unwrap();
    let reviews = data.path().join("review.sqlite");
    let review_db = rusqlite::Connection::open(&reviews).unwrap();
    review_db.execute_batch("CREATE TABLE reviews(id TEXT,state TEXT); INSERT INTO reviews VALUES('owner-review','rejected');").unwrap();
    drop(review_db);
    let retained_review = fs::read(&reviews).unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    archive.enable(source.path()).unwrap();
    let cancelled = archive.scan(|report| report.indexed < 1).unwrap();
    assert!(cancelled.cancelled);
    assert_eq!(cancelled.total, 1);
    assert_eq!(archive.search("moon").unwrap().len(), 1);
    let restart = Sessions::new(data.path().to_owned()).unwrap();
    let resumed = restart.scan(|_| true).unwrap();
    assert_eq!(resumed.indexed, 3);
    assert_eq!(resumed.total, 4);
    assert_eq!(resumed.bytes + cancelled.bytes, bytes.len() as u64);
    let hit = restart.search("moon").unwrap().remove(0);
    restart.rebuild().unwrap();
    assert!(restart.search("moon").unwrap().is_empty());
    assert!(restart.last_scan().unwrap().is_none());
    restart.scan(|_| true).unwrap();
    assert!(!restart.open(&hit).unwrap().stale);
    assert_eq!(fs::read(&reviews).unwrap(), retained_review);
    assert_eq!(fs::read(&log).unwrap(), bytes);
}

#[test]
fn malformed_oversized_and_unknown_records_have_visible_coverage_without_hiding_later_evidence() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let mut bytes = include_bytes!("fixtures/codex.jsonl").to_vec();
    bytes.extend_from_slice(b"{bad JSON}\n{\"type\":\"future_record\",\"payload\":{}}\n");
    bytes.extend(std::iter::repeat_n(b'x', 1_048_600));
    bytes.push(b'\n');
    bytes.extend_from_slice(b"{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Late unicorn evidence.\"}]}}\n");
    fs::write(source.path().join("rollout.jsonl"), &bytes).unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    archive.enable(source.path()).unwrap();
    let report = archive.scan(|_| true).unwrap();
    assert_eq!(report.malformed, 1);
    assert_eq!(report.unsupported, 1);
    assert!(report.diagnostics.iter().any(|d| d.contains("1 MiB")));
    assert_eq!(archive.search("unicorn").unwrap().len(), 1);
    assert!(archive
        .search("SANITIZED_NOT_SEARCHABLE")
        .unwrap()
        .is_empty());
    assert!(archive.search("moon OR archives").unwrap().is_empty());
}

#[test]
fn opening_a_late_match_in_a_long_message_shows_that_chunk_and_checks_adjacent_evidence() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let long = serde_json::json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":format!("{} lateunique evidence.","padding ".repeat(20000))}]}});
    let log = source.path().join("rollout.jsonl");
    let bytes = format!("{}{}\n", include_str!("fixtures/codex.jsonl"), long);
    fs::write(&log, &bytes).unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    archive.enable(source.path()).unwrap();
    archive.scan(|_| true).unwrap();
    let late = archive.search("lateunique").unwrap().remove(0);
    assert!(late.text.chars().count() <= 240);
    let context = archive.open(&late).unwrap();
    assert!(context
        .messages
        .iter()
        .any(|h| h.text.contains("lateunique evidence.")));
    assert!(
        context
            .messages
            .iter()
            .map(|h| h.text.chars().count())
            .sum::<usize>()
            <= 9 * 4096
    );
    let moon = archive.search("moon").unwrap().remove(0);
    fs::write(
        &log,
        bytes.replace("Research the moon", "Research the mars"),
    )
    .unwrap();
    assert!(archive.open(&moon).unwrap().stale);
}

#[test]
fn atypical_metadata_and_repeated_diagnostics_stay_bounded_for_the_renderer() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let metadata = serde_json::json!({"type":"session_meta","payload":{"id":"s".repeat(100_000),"cwd":"p".repeat(100_000)}});
    let message = serde_json::json!({"timestamp":"t".repeat(100_000),"type":"response_item","payload":{"type":"message","role":"r".repeat(100_000),"content":[{"type":"input_text","text":"bounded evidence"}]}});
    let mut bytes = format!("{metadata}\n{message}\n");
    for _ in 0..110 {
        bytes.push_str("{\"type\":\"future_record\",\"payload\":{}}\n");
    }
    bytes.push_str(&"x".repeat(1_048_600));
    bytes.push('\n');
    fs::write(source.path().join("rollout.jsonl"), bytes).unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    archive.enable(source.path()).unwrap();
    let report = archive.scan(|_| true).unwrap();
    assert_eq!(report.unsupported, 110);
    assert!(report.diagnostics.len() <= 100);
    let hit = archive.search("bounded").unwrap().remove(0);
    assert!(hit.session.len() <= 256);
    assert!(hit.project.len() <= 1024);
    assert!(hit.timestamp.len() <= 128);
    assert!(hit.role.len() <= 128);
    assert!(!archive.open(&hit).unwrap().stale);
}
