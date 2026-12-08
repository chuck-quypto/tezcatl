use std::fs;
use tezcatl_lib::sessions::Sessions;

const CLAUDE: &str = include_str!("fixtures/claude.jsonl");

#[test]
fn a_recreated_source_uses_only_retained_catalog_data() {
    let fixture = tempfile::tempdir().unwrap();
    let source = fixture.path().join("source");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("chat.jsonl"), CLAUDE).unwrap();
    let sessions = Sessions::new(fixture.path().join("data")).unwrap();
    sessions.enable(&source).unwrap();
    sessions.scan(|_| true).unwrap();

    fs::rename(&source, fixture.path().join("original")).unwrap();
    fs::create_dir(&source).unwrap();
    fs::write(source.join("chat.jsonl"), CLAUDE).unwrap();
    let catalog = sessions.catalog().unwrap();
    assert_eq!(catalog.sessions.len(), 1);
    assert_eq!(catalog.sessions[0].session, "sanitized-claude");
    assert!(!catalog.sessions[0].description.is_empty());
    assert_eq!(catalog.sessions[0].title_origin, "Opening request");
    assert!(catalog.warnings[0].contains("Choose it again"));

    sessions.enable(&source).unwrap();
    assert_eq!(
        sessions.catalog().unwrap().sessions[0].title,
        "Sanitized archive"
    );
}

#[test]
fn catalog_metadata_uses_only_the_indexed_transcript_prefix() {
    let fixture = tempfile::tempdir().unwrap();
    let source = fixture.path().join("source");
    fs::create_dir(&source).unwrap();
    let chat = source.join("chat.jsonl");
    fs::write(&chat, CLAUDE).unwrap();
    let sessions = Sessions::new(fixture.path().join("data")).unwrap();
    sessions.enable(&source).unwrap();
    sessions.scan(|_| true).unwrap();

    let changed = CLAUDE
        .replace("Sanitized archive", "Different archive")
        .replace("C:/sanitized/claude-project", "C:/different/claude-project");
    fs::write(&chat, changed).unwrap();
    let catalog = sessions.catalog().unwrap();
    assert_eq!(catalog.sessions[0].title_origin, "Opening request");
    assert_eq!(catalog.sessions[0].project, "C:/sanitized/claude-project");
    assert!(!catalog.warnings.is_empty());

    let later_title = r#"{"type":"custom-title","sessionId":"sanitized-claude","customTitle":"Later indexed title"}"#;
    fs::write(&chat, format!("{CLAUDE}{later_title}\n")).unwrap();
    assert_eq!(
        sessions.catalog().unwrap().sessions[0].title,
        "Sanitized archive"
    );
    sessions.refresh(|_| true).unwrap();
    assert_eq!(
        sessions.catalog().unwrap().sessions[0].title,
        "Later indexed title"
    );
}

#[test]
fn codex_companion_titles_remain_bound_to_the_selected_parent() {
    let fixture = tempfile::tempdir().unwrap();
    let archive = fixture.path().join("codex");
    let source = archive.join("sessions");
    fs::create_dir_all(&source).unwrap();
    fs::write(
        source.join("chat.jsonl"),
        include_str!("fixtures/codex.jsonl"),
    )
    .unwrap();
    let sessions = Sessions::new(fixture.path().join("data")).unwrap();
    sessions.enable(&source).unwrap();
    sessions.scan(|_| true).unwrap();
    let id = sessions.catalog().unwrap().sessions[0].session.clone();
    let title = format!(
        "{}\n",
        serde_json::json!({"id": id, "thread_name": "Fixture title"})
    );
    fs::write(archive.join("session_index.jsonl"), &title).unwrap();
    assert_eq!(
        sessions.catalog().unwrap().sessions[0].title,
        "Fixture title"
    );

    let original = fixture.path().join("original");
    fs::rename(&archive, &original).unwrap();
    fs::create_dir(&archive).unwrap();
    fs::rename(original.join("sessions"), &source).unwrap();
    fs::write(archive.join("session_index.jsonl"), title).unwrap();
    assert_eq!(sessions.refresh(|_| true).unwrap().failed, 0);
    assert_eq!(
        sessions.catalog().unwrap().sessions[0].title_origin,
        "Opening request"
    );
    sessions.enable(&source).unwrap();
    assert_eq!(
        sessions.catalog().unwrap().sessions[0].title,
        "Fixture title"
    );
}
