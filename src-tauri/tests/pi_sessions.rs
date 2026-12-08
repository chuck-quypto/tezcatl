use std::fs;
use tezcatl_lib::sessions::Sessions;

#[test]
fn pi_search_opens_the_selected_parent_chain_through_nontext_entries_without_joining_the_fork() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let path = source.path().join("pi.jsonl");
    let bytes = include_bytes!("fixtures/pi.jsonl");
    fs::write(&path, bytes).unwrap();
    let linear = include_bytes!("fixtures/pi-linear.jsonl");
    fs::write(source.path().join("linear.jsonl"), linear).unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    archive.enable(source.path()).unwrap();
    let report = archive.scan(|_| true).unwrap();
    assert_eq!(report.indexed, 7);
    assert_eq!(report.unsupported, 0);
    let right = archive.search("alternate").unwrap().remove(0);
    assert_eq!(right.session, "sanitized-pi");
    assert_eq!(right.project, "C:/sanitized/pi-project");
    assert_eq!(right.identity.as_ref().unwrap().harness, "Pi");
    assert_eq!(right.identity.as_ref().unwrap().parent, "right");
    assert_eq!(
        serde_json::to_value(&right).unwrap()["identity"]["parentSession"],
        "C:/sanitized/parent.jsonl"
    );
    let view = archive.open(&right).unwrap();
    assert!(!view.stale);
    assert_eq!(
        view.messages
            .iter()
            .map(|h| h.identity.as_ref().unwrap().record.as_str())
            .collect::<Vec<_>>(),
        ["root", "right", "right-answer"]
    );
    assert!(view.messages.iter().all(|h| !h.text.contains("left")));
    let tool = archive.search("left tool").unwrap().remove(0);
    assert_eq!(tool.role, "tool");
    let left = archive.open(&tool).unwrap();
    assert_eq!(
        left.messages
            .iter()
            .map(|h| h.identity.as_ref().unwrap().record.as_str())
            .collect::<Vec<_>>(),
        ["root", "left", "tool"]
    );
    assert!(archive.search("reasoning").unwrap().is_empty());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    let restart = Sessions::new(data.path().to_owned()).unwrap();
    assert_eq!(restart.open(&right).unwrap().messages.len(), 3);
    let linear_hit = restart.search("lilac answer").unwrap().remove(0);
    assert_eq!(linear_hit.session, "sanitized-pi-linear");
    assert_eq!(restart.open(&linear_hit).unwrap().messages.len(), 2);
    assert_eq!(
        fs::read(source.path().join("linear.jsonl")).unwrap(),
        linear
    );
    let header_changed = String::from_utf8(bytes.to_vec())
        .unwrap()
        .replace("C:/sanitized/pi-project", "D:/sanitized/pi-project");
    fs::write(&path, header_changed).unwrap();
    assert!(restart.open(&right).unwrap().stale);
}

#[test]
fn pi_incremental_linear_records_and_stale_lineage_reuse_read_only_scan_lifecycle() {
    use std::io::Write;
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let path = source.path().join("pi.jsonl");
    let bytes = include_bytes!("fixtures/pi.jsonl");
    fs::write(&path, bytes).unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    let enabled = archive.enable(source.path()).unwrap();
    assert!(archive.scan(|r| r.indexed < 1).unwrap().cancelled);
    let restart = Sessions::new(data.path().to_owned()).unwrap();
    assert_eq!(restart.scan(|_| true).unwrap().indexed, 4);
    assert_eq!(restart.scan(|_| true).unwrap().bytes, 0);
    let partial = r#"{"type":"message","id":"last","parentId":"right-answer","timestamp":"2026-10-05T13:00:08Z","message":{"role":"user","content":"turquoise linear continuation"}}"#;
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(partial.as_bytes())
        .unwrap();
    assert_eq!(restart.scan(|_| true).unwrap().partial, 1);
    assert!(restart.search("turquoise").unwrap().is_empty());
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(
            b"\ninvalid JSON\n{\"type\":\"future_pi\",\"id\":\"future\",\"parentId\":\"last\"}\n",
        )
        .unwrap();
    let report = restart.scan(|_| true).unwrap();
    assert_eq!(report.indexed, 1);
    assert_eq!(report.malformed, 1);
    assert_eq!(report.unsupported, 1);
    let hit = restart.search("turquoise").unwrap().remove(0);
    let context = restart.open(&hit).unwrap();
    assert_eq!(context.messages.len(), 4);
    assert!(context.messages.iter().all(|h| !h.text.contains("left")));
    let before = fs::read(&path).unwrap();
    restart.rebuild().unwrap();
    restart.scan(|_| true).unwrap();
    assert_eq!(restart.open(&hit).unwrap().messages.len(), 4);
    assert_eq!(fs::read(&path).unwrap(), before);
    // Change only a non-text ancestor; its fingerprint still invalidates context.
    let changed = String::from_utf8(before)
        .unwrap()
        .replace("\"thinkingLevel\":\"high\"", "\"thinkingLevel\":\"low\"");
    fs::write(&path, changed).unwrap();
    assert!(restart.open(&hit).unwrap().stale);
    restart.scan(|_| true).unwrap();
    let fresh = restart.search("turquoise").unwrap().remove(0);
    assert!(!restart.open(&fresh).unwrap().stale);
    fs::write(&path, bytes).unwrap();
    restart.scan(|_| true).unwrap();
    assert!(restart.search("turquoise").unwrap().is_empty());
    fs::remove_file(&path).unwrap();
    restart.scan(|_| true).unwrap();
    assert!(restart.search("bronze").unwrap().is_empty());
    restart.remove(&enabled.id).unwrap();
    assert!(restart.sources().unwrap().is_empty());
    assert!(restart.open(&fresh).unwrap().stale);
}

#[test]
fn unknown_pi_versions_and_ambiguous_parent_ids_do_not_invent_conversations() {
    use std::io::Write;
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let path = source.path().join("pi.jsonl");
    let bytes = include_bytes!("fixtures/pi.jsonl");
    fs::write(&path, bytes).unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    archive.enable(source.path()).unwrap();
    archive.scan(|_| true).unwrap();
    let duplicate = b"{\"type\":\"message\",\"id\":\"right\",\"parentId\":\"left\",\"message\":{\"role\":\"user\",\"content\":\"duplicate id\"}}\n";
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(duplicate)
        .unwrap();
    archive.scan(|_| true).unwrap();
    let view = archive
        .open(&archive.search("alternate").unwrap()[0])
        .unwrap();
    assert_eq!(view.messages.len(), 1);
    assert!(view.warning.contains("ambiguous parent"));
    let unknown = String::from_utf8(bytes.to_vec())
        .unwrap()
        .replace("\"version\":3", "\"version\":99");
    fs::write(&path, unknown.as_bytes()).unwrap();
    let report = archive.scan(|_| true).unwrap();
    assert_eq!(report.indexed, 0);
    assert!(report.unsupported > 0);
    assert!(archive.search("bronze").unwrap().is_empty());
    assert_eq!(fs::read(&path).unwrap(), unknown.as_bytes());
}
