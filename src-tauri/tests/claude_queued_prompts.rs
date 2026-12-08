// Prompts the owner types while Claude Code is working are stored as `queued_command`
// attachments. Shapes follow an owner-approved schema-only scan of Claude Code 2.1.x transcripts:
// owner prompts have `commandMode: "prompt"` and an origin of `human` (absent in older versions);
// task notifications and subagent hand-backs arrive the same way with other origins.
use rusqlite::Connection;
use serde_json::{json, Value};
use std::fs;
use tezcatl_lib::{extraction::Extraction, sessions::Sessions};

fn message(kind: &str, uuid: &str, parent: &str, time: &str, text: &str) -> Value {
    json!({"type":kind,"uuid":uuid,"parentUuid":parent,"sessionId":"claude-main","cwd":"C:/fixture/project","isSidechain":false,"timestamp":time,
        "message":{"role":kind,"content":[{"type":"text","text":text}]}})
}
fn queued(uuid: &str, parent: &str, time: &str, prompt: &str, origin: Value) -> Value {
    let mut attachment = json!({"type":"queued_command","prompt":prompt,"commandMode":"prompt","timestamp":time,"humanTurn":true});
    if !origin.is_null() {
        attachment["origin"] = origin;
    }
    json!({"type":"attachment","uuid":uuid,"parentUuid":parent,"sessionId":"claude-main","cwd":"C:/fixture/project","isSidechain":false,"timestamp":time,
        "attachment":attachment,"rendered":[{"content":"rendered reminder"}],"renderedRole":"system"})
}
fn log() -> String {
    let mut task = queued(
        "n1",
        "q2",
        "2026-10-09T10:00:40Z",
        "<task-notification>TASK_MUST_NOT_BE_INDEXED</task-notification>",
        json!({"kind":"task-notification","producer":"session-task"}),
    );
    task["attachment"]["commandMode"] = json!("task-notification");
    [
        message(
            "user",
            "u1",
            "",
            "2026-10-09T10:00:00Z",
            "Start the parser.",
        ),
        message(
            "assistant",
            "a1",
            "u1",
            "2026-10-09T10:00:10Z",
            "Working on the tokenizer.",
        ),
        queued(
            "q1",
            "a1",
            "2026-10-09T10:00:20Z",
            "Also keep the old grammar file.",
            json!({"kind":"human"}),
        ),
        queued(
            "q2",
            "q1",
            "2026-10-09T10:00:30Z",
            "And name it lexer.",
            Value::Null,
        ),
        task,
        queued(
            "p1",
            "n1",
            "2026-10-09T10:00:50Z",
            "[Subagent hand-back] PEER_MUST_NOT_BE_INDEXED",
            json!({"kind":"peer","from":"agent"}),
        ),
        message(
            "assistant",
            "a2",
            "p1",
            "2026-10-09T10:01:00Z",
            "Kept the grammar; the lexer is named.",
        ),
    ]
    .iter()
    .map(|record| format!("{record}\n"))
    .collect()
}
fn fixture() -> (tempfile::TempDir, tempfile::TempDir, Sessions) {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let project = source.path().join("C--fixture-project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("claude-main.jsonl"), log()).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    (source, data, sessions)
}

#[test]
fn owner_prompts_typed_while_claude_worked_are_indexed_as_owner_messages() {
    let (_source, _data, sessions) = fixture();
    let report = sessions.scan(|_| true).unwrap();
    assert_eq!(report.unsupported, 0, "{:?}", report.diagnostics);
    let hits = sessions.search("grammar").unwrap();
    let owner = hits
        .iter()
        .find(|h| h.text == "Also keep the old grammar file.")
        .unwrap();
    assert_eq!(owner.role, "user");
    assert_eq!(owner.session, "claude-main");
    assert_eq!(
        sessions
            .search("lexer")
            .unwrap()
            .iter()
            .filter(|h| h.role == "user")
            .count(),
        1
    );
    assert!(sessions
        .search("TASK_MUST_NOT_BE_INDEXED")
        .unwrap()
        .is_empty());
    assert!(sessions
        .search("PEER_MUST_NOT_BE_INDEXED")
        .unwrap()
        .is_empty());
}

#[test]
fn queued_owner_prompts_are_generation_input_on_the_current_branch() {
    let (_source, data, sessions) = fixture();
    sessions.scan(|_| true).unwrap();
    let chat = sessions.catalog().unwrap().sessions[0].id.clone();
    let source = Extraction::new(data.path().into(), sessions.clone())
        .unwrap()
        .preview_handoff_generation(&[chat])
        .unwrap()
        .sources
        .remove(0);
    let messages = source
        .messages
        .iter()
        .map(|m| (m.evidence.role.as_str(), m.evidence.text.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        messages,
        [
            ("user", "Start the parser."),
            ("assistant", "Working on the tokenizer."),
            ("user", "Also keep the old grammar file."),
            ("user", "And name it lexer."),
            ("assistant", "Kept the grammar; the lexer is named."),
        ]
    );
}

#[test]
fn an_index_from_before_queued_prompts_rereads_claude_transcripts_once() {
    let (_source, data, sessions) = fixture();
    sessions.scan(|_| true).unwrap();
    // Make the index look like one written before queued prompts were indexed.
    let db = Connection::open(data.path().join("session-index.sqlite")).unwrap();
    db.execute_batch("DELETE FROM chunks WHERE text LIKE 'Also keep%'; PRAGMA user_version=0;")
        .unwrap();
    drop(db);
    assert!(sessions.search("old grammar").unwrap().is_empty());
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.refresh(|_| true).unwrap();
    assert_eq!(sessions.search("old grammar").unwrap().len(), 1);
    // Once migrated, an unchanged transcript is not read again.
    let report = sessions.refresh(|_| true).unwrap();
    assert_eq!(report.indexed, 0);
}
