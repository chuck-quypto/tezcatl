use rusqlite::Connection;
use serde_json::{json, Value};
use std::{fs, sync::atomic::AtomicBool};
use tempfile::tempdir;
use tezcatl_lib::{
    cli,
    extraction::{Extraction, Invocation, Runner},
    sessions::Sessions,
    suggestions,
    vault::Error,
};

fn write_antigravity_fixture(root: &std::path::Path) {
    let brain = root.join("brain");
    let main_logs = brain
        .join("conv-main-001")
        .join(".system_generated")
        .join("logs");
    let worker_logs = brain
        .join("conv-worker-002")
        .join(".system_generated")
        .join("logs");
    let cache = root.join("cache");
    fs::create_dir_all(&main_logs).unwrap();
    fs::create_dir_all(&worker_logs).unwrap();
    fs::create_dir_all(&cache).unwrap();

    let lines = [
        json!({
            "type": "USER_INPUT",
            "status": "DONE",
            "step_index": 0,
            "source": "USER_EXPLICIT",
            "created_at": "2026-11-24T10:00:00Z",
            "content": "Add synthetic Antigravity indexing to Tezcatl."
        }),
        json!({
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "step_index": 1,
            "source": "MODEL",
            "created_at": "2026-11-24T10:00:05Z",
            "model": "gemini-4-neon-high",
            "input_tokens": 1200,
            "output_tokens": 150,
            "cache_read_tokens": 800,
            "content": null,
            "tool_calls": [
                {"name": "read_file", "args": {"Path": "src/lib.rs"}},
                {"name": "run_command", "args": {"CommandLine": "cargo test"}}
            ]
        }),
        json!({
            "type": "GENERIC",
            "status": "DONE",
            "step_index": 2,
            "source": "MODEL",
            "created_at": "2026-11-24T10:00:07Z",
            "content": "tool result payload"
        }),
        json!({
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "step_index": 3,
            "source": "MODEL",
            "created_at": "2026-11-24T10:00:12Z",
            "model": "gemini-4-neon-high",
            "input_tokens": 1600,
            "output_tokens": 250,
            "cache_read_tokens": 1100,
            "content": "Antigravity indexing and activity projection are ready.",
            "tool_calls": []
        }),
    ];
    let body = lines
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(main_logs.join("transcript.jsonl"), &body).unwrap();
    // Duplicate full transcript must be skipped by discovery.
    fs::write(main_logs.join("transcript_full.jsonl"), &body).unwrap();

    let worker_body = format!(
        "{}\n",
        json!({
            "type": "USER_INPUT",
            "status": "DONE",
            "step_index": 0,
            "created_at": "2026-11-24T11:00:00Z",
            "content": "Background internal summary task"
        })
    );
    fs::write(worker_logs.join("transcript.jsonl"), worker_body).unwrap();

    let metadata = json!({
        "conversations": {
            "conv-main-001": {
                "is_internal": false,
                "summary": {
                    "ID": "conv-main-001",
                    "Title": "Antigravity indexing plan",
                    "WorkspaceURIs": ["file:///C:/Users/dev/my%20repo"],
                    "Internal": false
                }
            },
            "conv-worker-002": {
                "is_internal": true,
                "summary": {
                    "ID": "conv-worker-002",
                    "Title": "Internal worker",
                    "WorkspaceURIs": ["file:///C:/Users/dev/my%20repo"],
                    "Internal": true
                }
            }
        }
    });
    fs::write(
        cache.join("conversation_metadata.json"),
        serde_json::to_string_pretty(&metadata).unwrap(),
    )
    .unwrap();
}

#[test]
fn antigravity_transcripts_index_with_metadata_activity_and_handoff_packet() {
    let dir = tempdir().unwrap();
    let agy_root = dir.path().join("antigravity-cli");
    write_antigravity_fixture(&agy_root);

    let sessions = Sessions::new(dir.path().join("data")).unwrap();
    sessions.enable(&agy_root.join("brain")).unwrap();
    let report = sessions.scan(|_| true).unwrap();
    assert_eq!(report.failed, 0);
    assert_eq!(report.malformed, 0);
    assert_eq!(report.unsupported, 0);
    // Main transcript (2 messages) + worker transcript (1 message), without transcript_full.jsonl.
    assert_eq!(report.indexed, 3);

    let catalog = sessions.catalog().unwrap();
    assert_eq!(catalog.sessions.len(), 2);

    let main = catalog
        .sessions
        .iter()
        .find(|s| s.session == "conv-main-001")
        .expect("main Antigravity session");
    assert_eq!(main.harness, "Antigravity");
    assert_eq!(main.kind, "main");
    assert_eq!(main.title, "Antigravity indexing plan");
    assert_eq!(main.title_origin, "Antigravity title");
    assert_eq!(main.project, "C:/Users/dev/my repo");
    assert_eq!(
        main.latest_message,
        "Antigravity indexing and activity projection are ready."
    );

    let worker = catalog
        .sessions
        .iter()
        .find(|s| s.session == "conv-worker-002")
        .expect("internal Antigravity worker");
    assert_eq!(worker.harness, "Antigravity");
    assert_eq!(worker.kind, "worker");

    let activity = sessions.activity(&main.id).unwrap();
    assert_eq!(activity.turns.len(), 1);
    assert_eq!(activity.turns[0].state, "completed");
    assert_eq!(activity.turns[0].tool_calls, 2);
    assert_eq!(activity.models, vec!["gemini-4-neon-high"]);
    let usage = activity.usage.expect("aggregated usage");
    assert_eq!(usage.input, Some(2800));
    assert_eq!(usage.output, Some(400));
    assert_eq!(usage.cached, Some(1900));
    assert_eq!(usage.total, Some(3200));
    assert_eq!(activity.calls.len(), 2);
    assert_eq!(activity.calls[0].category, "Context");
    assert_eq!(activity.calls[1].category, "Terminal");

    let packet = sessions.handoff_source(&main.id).unwrap();
    assert_eq!(packet.coverage_gaps, 0);
    assert_eq!(packet.messages.len(), 2);
    assert_eq!(packet.messages[0].evidence.role, "user");
    assert_eq!(packet.messages[1].evidence.role, "assistant");
}

#[test]
fn antigravity_scan_recovers_after_a_damaged_prefix_and_retries_a_partial_tail() {
    let dir = tempdir().unwrap();
    let agy_root = dir.path().join("antigravity-cli");
    write_antigravity_fixture(&agy_root);
    let log = agy_root.join("brain/conv-main-001/.system_generated/logs/transcript.jsonl");
    let original = fs::read_to_string(&log).unwrap();
    let (complete, tail) = original.trim_end_matches('\n').rsplit_once('\n').unwrap();
    let oversized = json!({"type": "x".repeat(1_048_576)});
    let unsupported = json!({"type": "PLANNER_RESPONSE", "status": 42, "step_index": 5,
        "content": "Unexpected synthetic reply", "output_tokens": 999});
    fs::write(
        &log,
        format!("{{broken JSON}}\n{oversized}\n{complete}\n{unsupported}\n{tail}"),
    )
    .unwrap();

    let sessions = Sessions::new(dir.path().join("data")).unwrap();
    sessions.enable(&agy_root.join("brain")).unwrap();
    let report = sessions.refresh(|_| true).unwrap();
    assert_eq!(report.failed, 0);
    assert_eq!(report.malformed, 1);
    assert_eq!(report.partial, 1);
    assert_eq!(report.unsupported, 1);
    assert!(report.diagnostics.iter().any(|note| note.contains("1 MiB")));
    let opening = sessions.search("synthetic").unwrap().remove(0);
    assert_eq!(opening.line, 3);
    assert!(sessions.search("projection").unwrap().is_empty());
    assert!(sessions.search("Unexpected").unwrap().is_empty());
    let main = sessions
        .catalog()
        .unwrap()
        .sessions
        .into_iter()
        .find(|row| row.session == "conv-main-001")
        .unwrap();
    assert_eq!(main.harness, "Antigravity");
    assert_eq!(main.title, "Antigravity indexing plan");
    let activity = sessions.activity(&main.id).unwrap();
    assert_eq!(activity.turns[0].state, "in progress");
    assert_eq!(activity.usage.unwrap().output, Some(150));
    let packet = sessions.handoff_source(&main.id).unwrap();
    assert_eq!(packet.messages.len(), 1);
    assert_eq!(packet.coverage_gaps, 3);
    assert!(packet
        .notices
        .iter()
        .any(|note| note.contains("1 oversized records")));
    assert!(packet
        .notices
        .iter()
        .any(|note| note.contains("incomplete data")));

    use std::io::Write;
    fs::OpenOptions::new()
        .append(true)
        .open(&log)
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    let report = sessions.refresh(|_| true).unwrap();
    assert_eq!(report.partial, 0);
    assert_eq!(report.malformed, 1);
    assert_eq!(sessions.search("synthetic").unwrap().len(), 1);
    assert_eq!(sessions.search("projection").unwrap().len(), 1);
    let packet = sessions.handoff_source(&main.id).unwrap();
    assert_eq!(packet.messages.len(), 2);
    assert_eq!(packet.coverage_gaps, 3);
}

#[test]
fn antigravity_refresh_applies_workspace_metadata_changes_without_a_transcript_edit() {
    let dir = tempdir().unwrap();
    let agy_root = dir.path().join("antigravity-cli");
    write_antigravity_fixture(&agy_root);
    let metadata = agy_root.join("cache/conversation_metadata.json");
    let sessions = Sessions::new(dir.path().join("data")).unwrap();
    sessions.enable(&agy_root.join("brain")).unwrap();
    sessions.refresh(|_| true).unwrap();
    let opening = sessions.search("synthetic").unwrap().remove(0);
    assert_eq!(opening.project, "C:/Users/dev/my repo");

    fs::write(&metadata, "{invalid JSON").unwrap();
    let report = sessions.refresh(|_| true).unwrap();
    assert_eq!(report.failed, 0);
    let updated = sessions.search("synthetic").unwrap().remove(0);
    assert_eq!(updated.id, opening.id);
    assert!(updated.project.is_empty());
    let main = sessions
        .catalog()
        .unwrap()
        .sessions
        .into_iter()
        .find(|row| row.session == "conv-main-001")
        .unwrap();
    assert_eq!(main.title_origin, "Opening request");
    assert!(main.project.is_empty());

    let replacement = json!({"conversations": {
        "conv-main-001": {"is_internal": true, "summary": {
            "Title": 123,
            "WorkspaceURIs": [
                null,
                "file:///C:/fixture/%2e%2e/other-root",
                "file://localhost.invalid/C:/fixture/other-root",
                "file:///C:/fixture/%00invalid",
                "FILE://LOCALHOST/c:/fixture/Updated%20Workspace"
            ]
        }},
        "conv-worker-002": {"summary": ["invalid shape"]}
    }});
    fs::write(&metadata, replacement.to_string()).unwrap();
    assert!(sessions.activity(&main.id).is_err());
    sessions.refresh(|_| true).unwrap();
    assert_eq!(
        sessions.search("synthetic").unwrap()[0].project,
        "c:/fixture/Updated Workspace"
    );
    let rows = sessions.catalog().unwrap().sessions;
    let main = rows.iter().find(|row| row.id == main.id).unwrap();
    assert_eq!(main.kind, "worker");
    assert_eq!(main.title_origin, "Opening request");
    assert_eq!(main.project, "c:/fixture/Updated Workspace");
    assert!(sessions.handoff_source(&main.id).is_err());

    let scratch = if cfg!(windows) {
        "file:///C:/fixture/TEZCATL-GENERATION-fixture"
    } else {
        "file:///tmp/tezcatl-generation-fixture"
    };
    let mut scratch_metadata = replacement.clone();
    scratch_metadata["conversations"]["conv-main-001"]["summary"]["WorkspaceURIs"] =
        json!([scratch]);
    fs::write(&metadata, scratch_metadata.to_string()).unwrap();
    sessions.refresh(|_| true).unwrap();
    assert!(sessions.search("synthetic").unwrap().is_empty());

    // A metadata document beyond the limit is ignored even with valid JSON at its start.
    let oversized = replacement.to_string() + &" ".repeat(4 * 1024 * 1024);
    fs::write(&metadata, oversized).unwrap();
    sessions.refresh(|_| true).unwrap();
    assert!(sessions.search("synthetic").unwrap()[0].project.is_empty());
}

#[test]
fn antigravity_handoff_masks_metadata_before_applying_display_limits() {
    let dir = tempdir().unwrap();
    let agy_root = dir.path().join("antigravity-cli");
    write_antigravity_fixture(&agy_root);
    let token = format!("ghp_{}", "f".repeat(36));
    let old_dir = agy_root.join("brain/conv-main-001");
    let new_dir = agy_root.join("brain").join(&token);
    fs::rename(old_dir, &new_dir).unwrap();
    let log = new_dir.join(".system_generated/logs/transcript.jsonl");
    let transcript = fs::read_to_string(&log).unwrap();
    let (first, rest) = transcript.split_once('\n').unwrap();
    let mut opening: Value = serde_json::from_str(first).unwrap();
    opening["content"] = json!(format!("Synthetic request glpat-{}", "g".repeat(24)));
    let mut bytes = format!("{opening}\n{rest}");
    let text = json!({
        "type": "PLANNER_RESPONSE",
        "step_index": 4,
        "status": "DONE",
        "created_at": token,
        "content": format!("Mask this synthetic credential {token}"),
        "payload": {"phase": token}
    });
    bytes.push_str(&format!("{text}\n"));
    fs::write(&log, bytes).unwrap();
    let prefix = "a".repeat(136);
    let metadata = json!({"conversations": {
        (&token): {"summary": {
            "Title": format!("{prefix} {token}"),
            "WorkspaceURIs": [
                format!("file:///C:/fixture/{}/{token}", "a".repeat(995)),
                format!("file:///C:/fixture/{token}")
            ]
        }}
    }});
    fs::write(
        agy_root.join("cache/conversation_metadata.json"),
        metadata.to_string(),
    )
    .unwrap();
    let data = dir.path().join("data");
    let sessions = Sessions::new(data.clone()).unwrap();
    sessions.enable(&agy_root.join("brain")).unwrap();
    sessions.scan(|_| true).unwrap();
    let main = sessions
        .catalog()
        .unwrap()
        .sessions
        .into_iter()
        .find(|row| row.session == token)
        .unwrap();
    assert_eq!(main.title, format!("{prefix} [REDACTED:github-token]"));
    assert_eq!(main.title_masked["github-token"], 1);
    assert!(!main.title_masked.contains_key("gitlab-token"));
    assert_eq!(main.project, format!("C:/fixture/{token}"));

    let preview = Extraction::new(data, sessions)
        .unwrap()
        .preview_handoff_generation(&[main.id])
        .unwrap();
    assert_eq!(
        preview.sources[0].project,
        "C:/fixture/[REDACTED:github-token]"
    );
    assert_eq!(preview.sources[0].masked["github-token"], 4);
    assert_eq!(preview.sources[0].masked["gitlab-token"], 1);
    assert!(preview.sources[0].messages[2].evidence.timestamp.is_empty());
    assert!(preview.sources[0].messages[2].phase.is_empty());
    assert!(!preview.prompt.contains("ghp_"));
}

#[test]
fn antigravity_title_credentials_are_masked_in_the_generation_runner_prompt() {
    struct CheckPrompt<'a> {
        secret: &'a str,
        title: &'a str,
    }
    impl Runner for CheckPrompt<'_> {
        fn run(&self, input: &Invocation, _: &AtomicBool) -> Result<String, Error> {
            assert!(!input.prompt.contains(self.secret));
            assert!(input
                .prompt
                .contains(&serde_json::to_string(self.title).unwrap()));
            let sections = ["objective", "state", "decisions", "constraints", "open", "next"]
                .map(|key| json!({"key":key,"text":"","assessment":"not_established","explanation":"Synthetic response.","evidence":[]}));
            Ok(json!({"title":"Fixture handoff","sections":sections}).to_string())
        }
    }

    let dir = tempdir().unwrap();
    let agy_root = dir.path().join("antigravity-cli");
    write_antigravity_fixture(&agy_root);
    let data = dir.path().join("data");
    let sessions = Sessions::new(data.clone()).unwrap();
    sessions.enable(&agy_root.join("brain")).unwrap();
    sessions.scan(|_| true).unwrap();
    let id = sessions
        .catalog()
        .unwrap()
        .sessions
        .into_iter()
        .find(|row| row.session == "conv-main-001")
        .unwrap()
        .id;
    let extraction = Extraction::new(data, sessions).unwrap();
    for (title, secret, masked) in [
        (
            "Check HTTPS://alice:x@fixture.invalid/",
            ":x@",
            "Check HTTPS://alice:[REDACTED:url-password]@fixture.invalid/",
        ),
        (
            "Check ssh://bob:yz@fixture.invalid/",
            ":yz@",
            "Check ssh://bob:[REDACTED:url-password]@fixture.invalid/",
        ),
        (
            r#"Check {"Authorization":"Basic eDp5"}"#,
            "eDp5",
            r#"Check {"Authorization":"Basic [REDACTED:bearer-token]"}"#,
        ),
        (
            r#"Check {\"authorization\": \"bAsIc dXNlcjpodW50ZXIy\"}"#,
            "dXNlcjpodW50ZXIy",
            r#"Check {\"authorization\": \"bAsIc [REDACTED:bearer-token]\"}"#,
        ),
    ] {
        fs::write(
            agy_root.join("cache/conversation_metadata.json"),
            json!({"conversations":{"conv-main-001":{"summary":{"Title":title}}}}).to_string(),
        )
        .unwrap();
        let preview = extraction
            .preview_handoff_generation(std::slice::from_ref(&id))
            .unwrap();
        let draft = extraction
            .generate_handoff(
                &preview.id,
                "fixture-model",
                &CheckPrompt {
                    secret,
                    title: masked,
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(draft.title, "Fixture handoff");
    }
}

#[test]
fn a_native_title_edit_invalidates_frozen_generation_even_beyond_the_display_limit() {
    let dir = tempdir().unwrap();
    let agy_root = dir.path().join("antigravity-cli");
    write_antigravity_fixture(&agy_root);
    let metadata = agy_root.join("cache/conversation_metadata.json");
    let write_title = |suffix| {
        fs::write(
            &metadata,
            json!({"conversations": {"conv-main-001": {"summary": {
                "Title": format!("{} {suffix}", "a".repeat(160))
            }}}})
            .to_string(),
        )
        .unwrap();
    };
    write_title("original");
    let data = dir.path().join("data");
    let sessions = Sessions::new(data.clone()).unwrap();
    sessions.enable(&agy_root.join("brain")).unwrap();
    sessions.scan(|_| true).unwrap();
    let id = sessions
        .catalog()
        .unwrap()
        .sessions
        .into_iter()
        .find(|row| row.session == "conv-main-001")
        .unwrap()
        .id;
    let extraction = Extraction::new(data, sessions.clone()).unwrap();
    let before = extraction
        .preview_handoff_generation(std::slice::from_ref(&id))
        .unwrap();
    assert!(!sessions.verify_handoff_source(&before.sources[0]).unwrap());

    write_title("edited");
    let after = extraction.preview_handoff_generation(&[id]).unwrap();
    assert_eq!(before.prompt, after.prompt);
    assert!(sessions.verify_handoff_source(&before.sources[0]).is_err());
    assert_ne!(before.id, after.id);
    assert!(!sessions.verify_handoff_source(&after.sources[0]).unwrap());
}

#[cfg(windows)]
#[test]
fn antigravity_finds_case_insensitive_metadata_and_excludes_full_transcript_for_nested_sources() {
    let dir = tempdir().unwrap();
    let app = dir.path().join("antigravity-cli");
    let logs = app.join("BRAIN/Conv-Main-001/.SYSTEM_GENERATED/LOGS");
    fs::create_dir_all(&logs).unwrap();
    fs::create_dir_all(app.join("CACHE")).unwrap();
    fs::write(
        app.join("CACHE/CONVERSATION_METADATA.JSON"),
        json!({"conversations": {"conv-main-001": {"summary": {"Title": "Mixed-case session"}}}})
            .to_string(),
    )
    .unwrap();
    fs::write(
        logs.join("TRANSCRIPT.JSONL"),
        "{\"type\":\"USER_INPUT\",\"step_index\":0,\"content\":\"Visible fixture message\"}\n",
    )
    .unwrap();
    fs::write(
        logs.join("TRANSCRIPT_FULL.JSONL"),
        "{\"type\":\"USER_INPUT\",\"step_index\":0,\"content\":\"Excluded fixture message\"}\n",
    )
    .unwrap();
    let sessions = Sessions::new(dir.path().join("data")).unwrap();
    sessions.enable(&logs).unwrap();
    let report = sessions.scan(|_| true).unwrap();
    assert_eq!(report.indexed, 1);
    assert!(sessions.search("Excluded").unwrap().is_empty());
    let rows = sessions.catalog().unwrap().sessions;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].session, "Conv-Main-001");
    assert_eq!(rows[0].title, "Mixed-case session");
}

#[test]
fn antigravity_empty_and_corrupt_transcripts_have_no_conversation_to_generate_from() {
    let dir = tempdir().unwrap();
    let agy_root = dir.path().join("antigravity-cli");
    write_antigravity_fixture(&agy_root);
    let brain = agy_root.join("brain");
    fs::write(
        brain.join("conv-main-001/.system_generated/logs/transcript.jsonl"),
        "",
    )
    .unwrap();
    fs::write(
        brain.join("conv-worker-002/.system_generated/logs/transcript.jsonl"),
        "{bad JSON}\n{\"type\":",
    )
    .unwrap();
    let sessions = Sessions::new(dir.path().join("data")).unwrap();
    sessions.enable(&brain).unwrap();
    let report = sessions.scan(|_| true).unwrap();
    assert_eq!(report.indexed, 0);
    assert_eq!(report.malformed, 1);
    assert_eq!(report.partial, 1);
    let rows = sessions.catalog().unwrap().sessions;
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row.harness, "Antigravity");
        assert_ne!(row.kind, "main");
        assert_eq!(row.passages, 0);
        let page = sessions.conversation(&row.id, 0).unwrap();
        assert!(page.messages.is_empty());
        assert_eq!(page.next, None);
        assert!(sessions.handoff_source(&row.id).is_err());
    }
}

#[test]
fn mdash_headroom_reads_antigravity_provider() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().canonicalize().unwrap().join("usage.sqlite");
    let db = Connection::open(&db_path).unwrap();
    db.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE latest(account_id TEXT PRIMARY KEY, observed_at INTEGER NOT NULL, snapshot TEXT NOT NULL);",
    ).unwrap();
    let now = 1_760_000_000u64;
    let snapshot = json!({
        "provider": "antigravity",
        "accountId": "antigravity:dev@example.com",
        "observedAt": now,
        "windows": [
            {"id": "gemini-5h", "label": "Gemini", "remainingPercent": 82.0, "resetsAt": now + 3600, "blocked": false},
            {"id": "gemini-weekly", "label": "Gemini", "remainingPercent": 94.0, "resetsAt": now + 86400, "blocked": false},
            {"id": "3p-5h", "label": "Claude & GPT", "remainingPercent": 45.0, "resetsAt": now + 3600, "blocked": false}
        ]
    });
    db.execute(
        "INSERT INTO latest VALUES(?1, ?2, ?3)",
        rusqlite::params![
            "antigravity:dev@example.com",
            now as i64,
            snapshot.to_string()
        ],
    )
    .unwrap();

    let headroom = suggestions::read_mdash(&db_path, now + 60);
    assert_eq!(headroom.len(), 1);
    assert_eq!(headroom[0].harness, "Antigravity");
    assert!((headroom[0].remaining_percent - 45.0).abs() < 1e-6);
    assert_eq!(headroom[0].window, "Claude & GPT");
    assert!(!headroom[0].stale);
    assert!(!serde_json::to_string(&headroom)
        .unwrap()
        .contains("dev@example.com"));
}

#[test]
fn antigravity_hooks_return_valid_json() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let sessions = Sessions::new(data.clone()).unwrap();
    drop(sessions);

    let empty = cli::hook(
        &data,
        "antigravity-session-start",
        r#"{"workspacePaths":["C:/Users/dev/no-handoff"]}"#,
    );
    let parsed: Value = serde_json::from_str(&empty).unwrap();
    assert_eq!(parsed, json!({}));

    let stop = cli::hook(&data, "antigravity-stop", "{}");
    let parsed_stop: Value = serde_json::from_str(&stop).unwrap();
    assert_eq!(parsed_stop, json!({}));
}
