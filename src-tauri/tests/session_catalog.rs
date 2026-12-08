use serde_json::json;
use std::fs;
use tezcatl_lib::sessions::Sessions;

fn log(
    id: &str,
    shared: &str,
    source: serde_json::Value,
    parent: Option<&str>,
    at: &str,
    text: &str,
) -> String {
    [
        json!({"type":"session_meta","timestamp":at,"payload":{"id":id,"session_id":shared,"parent_thread_id":parent,"source":source,"timestamp":at,"cwd":"C:/work/tezcatl"}}),
        json!({"type":"response_item","timestamp":at,"payload":{"type":"message","role":"user","content":[{"type":"input_text","text":text}]}}),
        json!({"type":"response_item","timestamp":at,"payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"The catalog is ready for review."}]}}),
    ].into_iter().map(|row| format!("{row}\n")).collect()
}

#[test]
fn catalog_index_upgrade_preserves_valid_rows_and_regenerates_malformed_ones() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    for path in ["keep.jsonl", "rebuild.jsonl"] {
        fs::write(
            source.path().join(path),
            include_bytes!("fixtures/codex.jsonl"),
        )
        .unwrap();
    }
    let archive = Sessions::new(data.path().into()).unwrap();
    archive.enable(source.path()).unwrap();
    archive.scan(|_| true).unwrap();
    archive.catalog().unwrap();

    let db = rusqlite::Connection::open(data.path().join("session-index.sqlite")).unwrap();
    let indexed_values = || {
        db.prepare("SELECT value FROM session_catalog INDEXED BY session_catalog_id ORDER BY path")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    let original = indexed_values();
    assert_eq!(original.len(), 2);
    db.execute_batch(
        "DROP INDEX session_catalog_id;
         UPDATE session_catalog SET value='{' WHERE path='rebuild.jsonl';",
    )
    .unwrap();

    let reopened = Sessions::new(data.path().into()).unwrap();
    assert_eq!(indexed_values(), original[..1]);
    assert_eq!(reopened.catalog().unwrap().sessions.len(), 2);
    assert_eq!(indexed_values(), original);
}

#[test]
fn failed_catalog_index_creation_rolls_back_cache_cleanup() {
    let data = tempfile::tempdir().unwrap();
    Sessions::new(data.path().into()).unwrap();
    let db = rusqlite::Connection::open(data.path().join("session-index.sqlite")).unwrap();
    db.execute_batch(
        "DROP INDEX session_catalog_id;
         INSERT INTO session_catalog VALUES('source','rebuild.jsonl','fingerprint','{');
         CREATE TABLE session_catalog_id(name_conflict TEXT);",
    )
    .unwrap();

    let error = Sessions::new(data.path().into()).err().unwrap();
    assert!(error.message.contains("session_catalog_id"), "{error:?}");
    let value: String = db
        .query_row("SELECT value FROM session_catalog", [], |row| row.get(0))
        .unwrap();
    assert_eq!(value, "{");
}

#[test]
fn browse_main_chats_separately_from_workers_and_approvals_without_changing_evidence() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let day = source.path().join("sessions/2026/10/06");
    fs::create_dir_all(&day).unwrap();
    fs::write(
        source.path().join("session_index.jsonl"),
        "{\"id\":\"main\",\"thread_name\":\"Build a session browser\"}\n",
    )
    .unwrap();
    let originals = [
        (
            "z-main.jsonl",
            log(
                "main",
                "main",
                json!("vscode"),
                None,
                "2026-10-07T00:00:00Z",
                "Make yesterday's chats easy to browse.",
            ),
        ),
        (
            "a-worker.jsonl",
            log(
                "worker",
                "main",
                json!({"subagent":{"thread_spawn":{"parent_thread_id":"main"}}}),
                Some("main"),
                "2026-10-07T01:00:00Z",
                "Review the catalog implementation.",
            ),
        ),
        (
            "b-approval.jsonl",
            log(
                "approval",
                "main",
                json!({"subagent":{"other":"guardian"}}),
                Some("main"),
                "2026-10-07T02:18:20Z",
                "Assess a requested command.",
            ),
        ),
    ];
    for (name, bytes) in &originals {
        fs::write(day.join(name), bytes).unwrap();
    }
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    archive.enable(&day).unwrap();
    archive.scan(|_| true).unwrap();
    let evidence = archive.search("yesterday").unwrap().remove(0);
    let catalog = archive.catalog().unwrap();
    assert_eq!(catalog.sessions.len(), 3);
    let main = catalog
        .sessions
        .iter()
        .find(|row| row.kind == "main")
        .unwrap();
    assert_eq!(main.session, "main");
    assert_eq!(main.title, "Build a session browser");
    assert_eq!(main.title_origin, "Codex title");
    assert_eq!(main.description, "Make yesterday's chats easy to browse.");
    assert_eq!(main.started, "2026-10-07T00:00:00Z");
    for (kind, id) in [("worker", "worker"), ("approval", "approval")] {
        let related = catalog
            .sessions
            .iter()
            .find(|row| row.kind == kind)
            .unwrap();
        assert_eq!(related.session, id);
        assert_eq!(related.parent_session.as_deref(), Some("main"));
    }
    let restarted = Sessions::new(data.path().to_owned()).unwrap();
    assert_eq!(restarted.catalog().unwrap().sessions.len(), 3);
    assert_eq!(restarted.search("yesterday").unwrap()[0].id, evidence.id);
    assert!(!restarted.open(&evidence).unwrap().stale);
    for (name, bytes) in originals {
        assert_eq!(fs::read_to_string(day.join(name)).unwrap(), bytes);
    }
}

#[test]
fn catalog_refreshes_appended_work_and_pages_only_the_selected_conversation() {
    use std::io::Write;
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    let enabled = archive.enable(source.path()).unwrap();
    let path = source.path().join("main.jsonl");
    let mut bytes = log(
        "main",
        "main",
        json!("cli"),
        None,
        "2026-10-06T20:00:00-04:00",
        "# AGENTS.md instructions\n<INSTRUCTIONS>Bootstrap only</INSTRUCTIONS>",
    );
    for index in 0..55 {
        bytes.push_str(&format!("{}\n", json!({"type":"response_item","timestamp":"2026-10-07T00:05:00Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":format!("Continue the catalog, request {index}.")}]}})));
    }
    fs::write(&path, &bytes).unwrap();
    fs::write(
        source.path().join("worker.jsonl"),
        log(
            "child",
            "main",
            json!({"subagent":{"other":"guardian"}}),
            Some("main"),
            "2026-10-07T01:00:00Z",
            "Unrelated approval transcript",
        ),
    )
    .unwrap();
    archive.scan(|_| true).unwrap();
    let catalog = archive.catalog().unwrap();
    let main = catalog
        .sessions
        .iter()
        .find(|row| row.kind == "main")
        .unwrap();
    assert_eq!(main.title, "Continue the catalog, request 0.");
    let page = archive.conversation(&main.id, 0).unwrap();
    assert_eq!(page.messages.len(), 50);
    assert!(page.messages.iter().all(|hit| hit.path == "main.jsonl"));
    let next = archive.conversation(&main.id, page.next.unwrap()).unwrap();
    assert_eq!(next.messages.len(), 7);
    assert!(next.next.is_none());
    assert!(next
        .messages
        .iter()
        .all(|hit| !page.messages.iter().any(|old| old.id == hit.id)));
    let appended = format!(
        "{}\n",
        json!({"type":"response_item","timestamp":"2026-10-07T12:00:00Z","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"The browser now shows the main chats."}]}})
    );
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(appended.as_bytes())
        .unwrap();
    archive.scan(|_| true).unwrap();
    let updated = archive.catalog().unwrap();
    let main = updated
        .sessions
        .iter()
        .find(|row| row.kind == "main")
        .unwrap();
    assert_eq!(main.latest_message, "The browser now shows the main chats.");
    assert_eq!(main.last_active, "2026-10-07T12:00:00Z");
    archive.remove(&enabled.id).unwrap();
    assert!(archive.catalog().unwrap().sessions.is_empty());
    assert!(archive.conversation(&main.id, 0).is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), bytes + &appended);
}

#[test]
fn pi_archive_entries_preserve_lineage_and_explain_alternate_branches() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::write(
        source.path().join("pi.jsonl"),
        include_bytes!("fixtures/pi.jsonl"),
    )
    .unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    archive.enable(source.path()).unwrap();
    archive.scan(|_| true).unwrap();
    let row = archive.catalog().unwrap().sessions.remove(0);
    let page = archive.conversation(&row.id, 0).unwrap();
    assert!(page.warning.contains("alternate branches"));
    assert!(page.messages.iter().all(|hit| hit
        .identity
        .as_ref()
        .is_some_and(|id| !id.record.is_empty())));
    assert!(page
        .messages
        .iter()
        .any(|hit| hit.identity.as_ref().unwrap().parent == "right"));
}

#[test]
fn unavailable_header_notice_remains_visible_and_recovers_without_a_rescan() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let path = source.path().join("chat.jsonl");
    let bytes = log(
        "main",
        "main",
        json!("cli"),
        None,
        "2026-10-07T12:00:00Z",
        "A useful chat.",
    );
    fs::write(&path, &bytes).unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    archive.enable(source.path()).unwrap();
    archive.scan(|_| true).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(archive.catalog().unwrap().warnings.len(), 1);
    assert_eq!(archive.catalog().unwrap().warnings.len(), 1);
    fs::write(&path, &bytes).unwrap();
    let recovered = archive.catalog().unwrap();
    assert!(recovered.warnings.is_empty());
    assert_eq!(recovered.sessions[0].kind, "main");
}

#[test]
fn claude_catalog_uses_indexed_identity_and_project_and_native_title_after_control_records() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let path = source.path().join("claude.jsonl");
    let bytes = format!(
        "{{\"type\":\"queue-operation\",\"operation\":\"dequeue\"}}\n{}",
        include_str!("fixtures/claude.jsonl")
    );
    fs::write(&path, &bytes).unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    archive.enable(source.path()).unwrap();
    archive.scan(|_| true).unwrap();
    let row = archive.catalog().unwrap().sessions.remove(0);
    assert_eq!(row.harness, "Claude Code");
    assert_eq!(row.project, "C:/sanitized/claude-project");
    assert_eq!(row.session, "sanitized-claude");
    assert_eq!(row.title, "Sanitized archive");
    assert_eq!(row.title_origin, "Claude title");
    assert_eq!(row.kind, "main");
    assert_eq!(
        archive.catalog().unwrap().sessions[0].title,
        "Sanitized archive"
    );
    assert_eq!(fs::read_to_string(path).unwrap(), bytes);
}

#[test]
fn native_titles_are_masked_before_the_catalogs_character_limit() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let folder = source.path().join("sessions");
    fs::create_dir(&folder).unwrap();
    let title = format!("ghp_{} reviewed", "c".repeat(180));
    let project = format!("C:/fixture/ghp_{}", "d".repeat(36));
    fs::write(
        folder.join("codex.jsonl"),
        include_str!("fixtures/codex.jsonl").replace("C:/sanitized/project", &project),
    )
    .unwrap();
    fs::write(
        source.path().join("session_index.jsonl"),
        json!({"id":"sanitized-session", "thread_name":title}).to_string(),
    )
    .unwrap();
    fs::write(
        folder.join("claude.jsonl"),
        include_str!("fixtures/claude.jsonl").replace("Sanitized archive", &title),
    )
    .unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(&folder).unwrap();
    sessions.scan(|_| true).unwrap();
    let rows = sessions.catalog().unwrap().sessions;
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(
            row.title, "[REDACTED:github-token] reviewed",
            "{}",
            row.harness
        );
        assert_eq!(row.title_masked["github-token"], 1);
        if row.harness == "Codex" {
            assert_eq!(row.project, project);
            let packet = sessions.handoff_source(&row.id).unwrap();
            assert_eq!(packet.project, "C:/fixture/[REDACTED:github-token]");
        }
    }
}

#[test]
fn relay_credentials_are_masked_before_catalog_and_handoff_titles_are_shortened() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    // The closing quote and note tag sit beyond both the preview and index chunk limits.
    let relay = format!(
        "<relay><note>Rotate &quot;db_password&quot;: &quot;fixture-fragment {}&quot; before rollout.</note></relay>",
        "p".repeat(33_000)
    );
    let assistant = "<relay><note>Rotated &quot;db_password&quot;: &quot;fixture reply value&quot;.</note></relay>";
    fs::write(
        source.path().join("chat.jsonl"),
        log(
            "main",
            "main",
            json!("cli"),
            None,
            "2026-10-08T09:00:00Z",
            &relay,
        )
        .replace("The catalog is ready for review.", assistant),
    )
    .unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let row = sessions.catalog().unwrap().sessions.remove(0);
    let expected = "Rotate \"db_password\": [REDACTED:secret-value] before rollout.";
    assert_eq!(row.description, expected);
    assert_eq!(row.title, expected);
    assert_eq!(row.title_masked["secret-value"], 1);
    assert_eq!(
        row.latest_message,
        "Rotated \"db_password\": [REDACTED:secret-value]."
    );
    let packet = sessions.handoff_source(&row.id).unwrap();
    assert_eq!(packet.title, expected);
}

#[test]
fn claude_titles_skip_local_command_and_continuation_records() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let user = |id: &str, text: &str| {
        json!({"type":"user","uuid":id,"parentUuid":null,"sessionId":"sanitized-claude","cwd":"C:/sanitized/project","isSidechain":false,"timestamp":"2026-10-08T09:00:00Z","message":{"role":"user","content":text}}).to_string()
    };
    let lines = [
        user("caveat", "Caveat: The messages below were generated by the user while running local commands. DO NOT respond to these messages or otherwise consider them in your response unless the user explicitly asks you to."),
        user("command", "<command-name>/model</command-name>\n<command-message>model</command-message>\n<command-args></command-args>"),
        user("stdout", "<local-command-stdout>Set model to sanitized</local-command-stdout>"),
        user("wrapped", "<local-command-caveat>Caveat: generated by local commands.</local-command-caveat>\n<command-name>/clear</command-name>"),
        user("continued", "This session is being continued from a previous conversation that ran out of context. The summary below covers the earlier portion."),
        user("request", &format!("<system-reminder>{}</system-reminder>\n<ide_opened_file>The user opened C:/sanitized/a.rs in the IDE.</ide_opened_file>\nAdd a harness filter to the session browser.", "Sanitized long reminder. ".repeat(120))),
    ];
    fs::write(
        source.path().join("claude.jsonl"),
        lines.map(|line| format!("{line}\n")).concat(),
    )
    .unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    archive.enable(source.path()).unwrap();
    archive.scan(|_| true).unwrap();
    let row = archive.catalog().unwrap().sessions.remove(0);
    assert_eq!(row.harness, "Claude Code");
    assert_eq!(row.title, "Add a harness filter to the session browser.");
    assert_eq!(
        row.description,
        "Add a harness filter to the session browser."
    );
    assert_eq!(row.title_origin, "Opening request");
}

#[test]
fn the_catalog_stays_readable_while_a_scan_holds_the_index() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::write(
        source.path().join("main.jsonl"),
        log(
            "main",
            "main",
            json!("vscode"),
            None,
            "2026-10-08T00:00:00Z",
            "Browse sessions during a long scan.",
        ),
    )
    .unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    archive.enable(source.path()).unwrap();
    archive.scan(|_| true).unwrap();
    // A running scan holds write transactions on the derived index.
    let scan = rusqlite::Connection::open(data.path().join("session-index.sqlite")).unwrap();
    scan.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = std::time::Instant::now();
    let during = archive.catalog_during_scan().unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    assert_eq!(
        during.sessions[0].title,
        "Browse sessions during a long scan."
    );
    assert!(during.warnings[0].contains("scan is running"));
    // Rows shown during the scan are not cached yet, but still open.
    let page = archive.conversation(&during.sessions[0].id, 0).unwrap();
    assert_eq!(page.messages[0].text, "Browse sessions during a long scan.");
    scan.execute_batch("ROLLBACK").unwrap();
    assert!(archive.catalog().unwrap().warnings.is_empty());
}

// `codex exec` runs are headless automation (plugins, scripts, scheduled tasks), not the owner's
// chats; Today and Sessions count them with workers instead of listing them.
#[test]
fn headless_codex_exec_runs_are_worker_logs() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::write(
        source.path().join("chat.jsonl"),
        log(
            "chat",
            "chat",
            json!("vscode"),
            None,
            "2026-10-09T10:00:00Z",
            "Plan the release.",
        ),
    )
    .unwrap();
    fs::write(
        source.path().join("exec.jsonl"),
        log(
            "exec",
            "exec",
            json!("exec"),
            None,
            "2026-10-09T10:05:00Z",
            "<recommended_plugins> Here is a list of plugins",
        ),
    )
    .unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    archive.enable(source.path()).unwrap();
    archive.scan(|_| true).unwrap();
    let catalog = archive.catalog().unwrap();
    let kind = |session: &str| {
        catalog
            .sessions
            .iter()
            .find(|row| row.session == session)
            .unwrap()
            .kind
            .clone()
    };
    assert_eq!(kind("chat"), "main");
    assert_eq!(kind("exec"), "worker");
}

// `claude -p` runs (scripts, extractors, probes) mark their prompts `turnOrigin: "sdk"`; chats
// typed by the owner say "human". Headless runs are worker logs, like `codex exec`.
#[test]
fn headless_claude_runs_are_worker_logs() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    // `marker` is the field on the first prompt: turnOrigin for Claude Code, entrypoint for
    // Agent SDK apps (which set no turnOrigin).
    let claude = |session: &str, marker: (&str, &str), text: &str| -> String {
        [
            json!({"type":"queue-operation","operation":"enqueue","timestamp":"2026-10-09T10:00:00Z","sessionId":session}),
            json!({"type":"user","sessionId":session,"uuid":format!("{session}-u"),"parentUuid":null,"timestamp":"2026-10-09T10:00:01Z","cwd":"C:/work/app","isSidechain":false,"userType":"external",marker.0:marker.1,"message":{"role":"user","content":text}}),
            json!({"type":"assistant","sessionId":session,"uuid":format!("{session}-a"),"parentUuid":format!("{session}-u"),"timestamp":"2026-10-09T10:00:05Z","cwd":"C:/work/app","isSidechain":false,"message":{"id":format!("{session}-m"),"role":"assistant","model":"claude-opus-5-5","content":[{"type":"text","text":"OK"}],"stop_reason":"end_turn","usage":{"input_tokens":10,"output_tokens":1}}}),
        ]
        .map(|row| format!("{row}\n"))
        .concat()
    };
    fs::write(
        source.path().join("chat.jsonl"),
        claude("chat", ("turnOrigin", "human"), "Plan the release."),
    )
    .unwrap();
    fs::write(
        source.path().join("probe.jsonl"),
        claude("probe", ("turnOrigin", "sdk"), "Reply with OK."),
    )
    .unwrap();
    fs::write(
        source.path().join("app.jsonl"),
        claude("app", ("entrypoint", "sdk-ts"), "Index this workspace."),
    )
    .unwrap();
    fs::write(
        source.path().join("terminal.jsonl"),
        claude("terminal", ("entrypoint", "cli"), "Fix the build."),
    )
    .unwrap();
    let archive = Sessions::new(data.path().to_owned()).unwrap();
    archive.enable(source.path()).unwrap();
    archive.scan(|_| true).unwrap();
    let catalog = archive.catalog().unwrap();
    let kind = |session: &str| {
        catalog
            .sessions
            .iter()
            .find(|row| row.session == session)
            .unwrap()
            .kind
            .clone()
    };
    assert_eq!(kind("chat"), "main");
    assert_eq!(kind("probe"), "worker");
    assert_eq!(kind("app"), "worker");
    assert_eq!(kind("terminal"), "main");
}
