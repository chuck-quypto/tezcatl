use std::fs;
use tezcatl_lib::sessions::Sessions;

#[test]
fn enable_claude_then_search_and_open_text_and_tool_evidence_with_its_actual_identity() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let bytes = include_bytes!("fixtures/claude.jsonl");
    fs::write(source.path().join("claude.jsonl"), bytes).unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    assert!(archive.search("violet").unwrap().is_empty());
    archive.enable(source.path()).unwrap();
    let report = archive.scan(|_| true).unwrap();
    assert_eq!(report.indexed, 4);
    assert_eq!(report.unsupported, 0);
    let hits = archive.search("violet").unwrap();
    assert_eq!(hits.len(), 3);
    assert!(hits.iter().any(|h| h.role == "tool"));
    assert_eq!(archive.search("indigo").unwrap()[0].role, "tool");
    assert!(hits.iter().all(|h| h.session == "sanitized-claude"
        && h.project == "C:/sanitized/claude-project"
        && h.timestamp.starts_with("2026-10-05T12:")));
    let selected = hits.iter().find(|h| h.line == 2).unwrap();
    let json = serde_json::to_value(selected).unwrap();
    assert_eq!(json["identity"]["harness"], "Claude Code");
    assert_eq!(json["identity"]["record"], "answer");
    assert_eq!(json["identity"]["parent"], "question");
    assert_eq!(json["identity"]["branch"], "main");
    let context = archive.open(selected).unwrap();
    assert!(!context.stale);
    assert!(context.messages.iter().all(|h| !h.text.contains("amber")));
    assert!(archive.search("hidden reasoning").unwrap().is_empty());
    assert_eq!(fs::read(source.path().join("claude.jsonl")).unwrap(), bytes);
    assert_eq!(
        Sessions::new(data.path().to_owned())
            .unwrap()
            .search("violet")
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn claude_unknown_partial_and_replaced_records_remain_visible_and_read_only() {
    use std::io::Write;
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let path = source.path().join("claude.jsonl");
    let bytes = include_bytes!("fixtures/claude.jsonl");
    fs::write(&path, bytes).unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    let enabled = archive.enable(source.path()).unwrap();
    let cancelled = archive.scan(|r| r.indexed < 1).unwrap();
    assert!(cancelled.cancelled);
    let restarted = Sessions::new(data.path().to_owned()).unwrap();
    assert_eq!(restarted.scan(|_| true).unwrap().indexed, 3);
    assert_eq!(restarted.scan(|_| true).unwrap().bytes, 0);
    let append = concat!(
        "invalid JSON\n",
        "{\"type\":\"assistant\",\"sessionId\":\"sanitized-claude\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":7}]}}\n",
        "{\"type\":\"user\",\"sessionId\":\"sanitized-claude\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"future_content\"},{\"type\":\"text\",\"text\":\"violet retained\"}]}}\n",
        "{\"type\":\"future_claude\",\"version\":\"99\"}\n",
        "{\"type\":\"user\",\"uuid\":\"later\",\"sessionId\":\"sanitized-claude\",\"message\":{\"role\":\"user\",\"content\":\"turquoise append\"}}"
    );
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(append.as_bytes())
        .unwrap();
    let report = restarted.scan(|_| true).unwrap();
    assert_eq!(report.malformed, 1);
    assert_eq!(report.partial, 1);
    assert_eq!(report.unsupported, 3);
    assert_eq!(report.diagnostics.len(), 3);
    assert!(restarted.search("turquoise").unwrap().is_empty());
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    restarted.scan(|_| true).unwrap();
    let retained = restarted.search("turquoise").unwrap().remove(0);
    let before = fs::read(&path).unwrap();
    assert!(!restarted.open(&retained).unwrap().stale);
    assert_eq!(fs::read(&path).unwrap(), before);
    fs::write(&path, bytes).unwrap();
    assert!(restarted.open(&retained).unwrap().stale);
    restarted.scan(|_| true).unwrap();
    assert!(restarted.search("turquoise").unwrap().is_empty());
    restarted.rebuild().unwrap();
    restarted.scan(|_| true).unwrap();
    assert_eq!(restarted.search("violet").unwrap().len(), 3);
    fs::remove_file(&path).unwrap();
    restarted.scan(|_| true).unwrap();
    assert!(restarted.search("violet").unwrap().is_empty());
    restarted.remove(&enabled.id).unwrap();
    assert!(restarted.sources().unwrap().is_empty());
    assert!(restarted.open(&retained).unwrap().stale);
}
