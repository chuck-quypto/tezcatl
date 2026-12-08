use serde_json::json;
use std::fs;
use tezcatl_lib::sessions::Sessions;

#[test]
fn unavailable_antigravity_classification_cannot_authorize_handoff() {
    let fixture = tempfile::tempdir().unwrap();
    let data = fixture.path().join("data");
    let parent = fixture.path().join("antigravity");
    let brain = parent.join("brain");
    for id in ["main", "worker"] {
        let logs = brain.join(id).join(".system_generated/logs");
        fs::create_dir_all(&logs).unwrap();
        fs::write(logs.join("transcript.jsonl"), format!("{}\n", json!({
            "type": "USER_INPUT", "status": "DONE", "source": "USER_EXPLICIT",
            "step_index": 0, "created_at": "2026-11-24T10:00:00Z", "content": "Review this synthetic note"
        }))).unwrap();
    }
    fs::create_dir(parent.join("cache")).unwrap();
    let metadata = parent.join("cache/conversation_metadata.json");
    let sessions = Sessions::new(data.clone()).unwrap();
    sessions.enable(&brain).unwrap();
    sessions.scan(|_| true).unwrap();
    let row = |sessions: &Sessions, id| {
        sessions
            .catalog()
            .unwrap()
            .sessions
            .into_iter()
            .find(|r| r.session == id)
            .unwrap()
    };
    let unverified = row(&sessions, "worker");
    assert_eq!(unverified.kind, "unknown");
    assert!(sessions.handoff_source(&unverified.id).is_err());

    fs::write(
        &metadata,
        json!({"conversations": {
            "main": {"is_internal": false}, "worker": {"is_internal": true}
        }})
        .to_string(),
    )
    .unwrap();
    let main = row(&sessions, "main");
    let worker = row(&sessions, "worker");
    assert_eq!(main.kind, "main");
    assert_eq!(worker.kind, "worker");
    let snapshot = sessions.handoff_source(&main.id).unwrap();
    drop(sessions);

    let sessions = Sessions::new(data).unwrap();
    for unavailable in [
        "{".to_owned(),
        " ".repeat(4 * 1024 * 1024 + 1),
        json!({"conversations": {"worker": {"is_internal": "unknown"}}}).to_string(),
    ] {
        fs::write(&metadata, unavailable).unwrap();
        sessions.refresh(|_| true).unwrap();
        assert_eq!(row(&sessions, "worker").kind, "worker");
        assert_eq!(row(&sessions, "main").kind, "unknown");
        assert!(sessions.handoff_source(&worker.id).is_err());
        assert!(sessions.activity(&main.id).is_err());
        assert!(sessions.verify_handoff_source(&snapshot).is_err());
    }
}

#[test]
fn a_retained_antigravity_brain_does_not_authorize_a_different_metadata_parent() {
    let fixture = tempfile::tempdir().unwrap();
    let data = fixture.path().join("data");
    let parent = fixture.path().join("antigravity");
    let brain = parent.join("brain");
    for (id, content) in [
        ("main-chat", "Review this synthetic change"),
        ("internal-chat", "Synthetic internal worker task"),
    ] {
        let logs = brain.join(id).join(".system_generated/logs");
        fs::create_dir_all(&logs).unwrap();
        fs::write(
            logs.join("transcript.jsonl"),
            format!(
                "{}\n",
                json!({
                    "type": "USER_INPUT", "status": "DONE", "source": "USER_EXPLICIT",
                    "step_index": 0, "created_at": "2026-11-24T10:00:00Z", "content": content
                })
            ),
        )
        .unwrap();
    }
    fs::create_dir(parent.join("cache")).unwrap();
    let metadata = parent.join("cache/conversation_metadata.json");
    let mut approved = json!({"conversations": {
        "main-chat": {"summary": {"Title": "Selected project chat"}},
        "internal-chat": {"is_internal": true, "summary": {"Title": "Selected worker chat"}}
    }});
    fs::write(&metadata, approved.to_string()).unwrap();
    let sessions = Sessions::new(data.clone()).unwrap();
    sessions.enable(&brain).unwrap();
    assert_eq!(sessions.scan(|_| true).unwrap().indexed, 2);
    let catalog = sessions.catalog().unwrap();
    let main = catalog
        .sessions
        .iter()
        .find(|row| row.session == "main-chat")
        .unwrap();
    let worker = catalog
        .sessions
        .iter()
        .find(|row| row.session == "internal-chat")
        .unwrap();
    assert_eq!(worker.kind, "worker");
    assert!(sessions.handoff_source(&worker.id).is_err());
    assert!(sessions.activity(&worker.id).is_err());
    let snapshot = sessions.handoff_source(&main.id).unwrap();
    assert!(sessions.activity(&main.id).is_ok());
    assert_eq!(
        sessions
            .activity_totals(std::slice::from_ref(&main.id), None, None)
            .len(),
        1
    );
    drop(sessions);

    let original = fixture.path().join("selected-antigravity");
    fs::rename(&parent, &original).unwrap();
    fs::create_dir_all(parent.join("cache")).unwrap();
    fs::rename(original.join("brain"), &brain).unwrap();
    approved["conversations"]["internal-chat"] = json!({"summary": {
        "Title": "Replacement project chat", "WorkspaceURIs": ["file:///C:/fixture/replacement"]
    }});
    fs::write(&metadata, approved.to_string()).unwrap();

    let reopened = Sessions::new(data).unwrap();
    let report = reopened.refresh(|_| true).unwrap();
    assert_eq!(report.failed, 1);
    let catalog = reopened.catalog().unwrap();
    assert!(catalog
        .warnings
        .iter()
        .any(|warning| warning.contains("Choose it again")));
    let row = catalog
        .sessions
        .iter()
        .find(|row| row.id == worker.id)
        .unwrap();
    assert_ne!(row.kind, "main");
    assert_ne!(row.title, "Replacement project chat");
    assert!(reopened.activity(&worker.id).is_err());
    assert!(reopened
        .activity_totals(std::slice::from_ref(&main.id), None, None)
        .is_empty());
    assert!(reopened.handoff_source(&worker.id).is_err());
    assert!(reopened.verify_handoff_source(&snapshot).is_err());

    reopened.enable(&brain).unwrap();
    assert_eq!(reopened.refresh(|_| true).unwrap().failed, 0);
    assert!(reopened.handoff_source(&worker.id).is_ok());
}

#[cfg(unix)]
#[test]
fn a_persisted_weak_source_approval_requires_reselection() {
    let fixture = tempfile::tempdir().unwrap();
    let data = fixture.path().join("data");
    let source = fixture.path().join("source");
    fs::create_dir(&source).unwrap();
    fs::write(
        source.join("chat.jsonl"),
        include_str!("fixtures/codex.jsonl"),
    )
    .unwrap();
    let sessions = Sessions::new(data.clone()).unwrap();
    let approved = sessions.enable(&source).unwrap();
    drop(sessions);
    let db = rusqlite::Connection::open(data.join("session-sources.sqlite")).unwrap();
    db.execute(
        "UPDATE source_directories SET identity=json_set(identity,'$.root.created',NULL,'$.root.generation',NULL) WHERE id=?1",
        [&approved.id],
    ).unwrap();
    drop(db);

    let sessions = Sessions::new(data).unwrap();
    assert_eq!(sessions.sources().unwrap()[0].id, approved.id);
    let refused = sessions.scan(|_| true).unwrap();
    assert_eq!(refused.failed, 1);
    assert_eq!(refused.indexed, 0);
    sessions.enable(&source).unwrap();
    assert!(sessions.scan(|_| true).unwrap().indexed > 0);
}
