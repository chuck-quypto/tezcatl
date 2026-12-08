use serde_json::json;
use std::fs;
use std::sync::atomic::AtomicBool;
use tezcatl_lib::{
    extraction::{Extraction, Invocation, Runner},
    sessions::Sessions,
    vault::Error,
};

fn message(role: &str, text: &str, at: &str) -> String {
    format!(
        "{}\n",
        json!({"type":"response_item","timestamp":at,"payload":{"type":"message","role":role,"phase":if role == "assistant" {Some("final_answer")} else {None},"content":[{"type":"text","text":text}]}})
    )
}

fn log() -> String {
    let mut text = format!(
        "{}\n",
        json!({"type":"session_meta","timestamp":"2026-10-07T10:00:00Z","payload":{"id":"main-fixture","source":"cli","cwd":"C:/fixture/project"}})
    );
    text.push_str(&message(
        "user",
        "Build the old plan.",
        "2026-10-07T10:00:01Z",
    ));
    text.push_str(&message(
        "assistant",
        &format!(
            "{}\nThe old plan is only proposed.",
            "Earlier context. ".repeat(3000)
        ),
        "2026-10-07T10:00:02Z",
    ));
    text.push_str(&message(
        "user",
        "Correction: keep the existing editor. Only draft a handoff.",
        "2026-10-07T10:00:03Z",
    ));
    text.push_str(&format!("{}\n", json!({"type":"response_item","payload":{"type":"function_call_output","output":"TOOL_BODY_MUST_NOT_BE_SENT"}})));
    text
}

#[test]
fn old_saved_input_deserializes_with_its_original_version_and_no_invented_primary() {
    let saved =
        json!({"id":"old-input","sources":[],"prompt":"original v1 prompt","requestBytes":18});
    let input: tezcatl_lib::handoff_generation::GenerationPreview =
        serde_json::from_value(saved).unwrap();
    assert_eq!(input.version, "handoff-v1");
    assert!(input.primary_id.is_none());
    assert_eq!(input.prompt, "original v1 prompt");
}

#[test]
fn the_primary_chat_survives_source_sorting_and_restart_and_changes_the_frozen_request() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::write(source.path().join("current.jsonl"), log()).unwrap();
    fs::write(
        source.path().join("earlier.jsonl"),
        log()
            .replace("main-fixture", "earlier-fixture")
            .replace("2026-10-07", "2026-10-06"),
    )
    .unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let rows = sessions.catalog().unwrap().sessions;
    let current = rows
        .iter()
        .find(|row| row.path == "current.jsonl")
        .unwrap()
        .id
        .clone();
    let earlier = rows
        .iter()
        .find(|row| row.path == "earlier.jsonl")
        .unwrap()
        .id
        .clone();
    let extraction = Extraction::new(data.path().into(), sessions.clone()).unwrap();
    let preview = extraction
        .preview_handoff_generation(&[current.clone(), earlier.clone()])
        .unwrap();
    assert_eq!(preview.sources[0].session, "earlier-fixture");
    assert_eq!(preview.primary_id.as_deref(), Some(current.as_str()));
    assert_eq!(preview.version, "handoff-v2");
    let input: serde_json::Value =
        serde_json::from_str(preview.prompt.lines().last().unwrap()).unwrap();
    assert_eq!(input["primary"], current);
    assert_eq!(input["sources"][0]["purpose"], "background");
    assert_eq!(input["sources"][1]["purpose"], "primary");
    let changed = extraction
        .preview_handoff_generation(&[earlier, current.clone()])
        .unwrap();
    assert_ne!(preview.id, changed.id);
    let restarted = Extraction::new(data.path().into(), sessions).unwrap();
    assert_eq!(
        restarted
            .handoff_input(&preview.id)
            .unwrap()
            .primary_id
            .as_deref(),
        Some(current.as_str())
    );
    let draft = restarted
        .generate_handoff(
            &preview.id,
            "fixture-model",
            &DraftingRunner,
            &AtomicBool::new(false),
        )
        .unwrap();
    // Generated drafts cite many passages; their quotes are opt-in, their references stay.
    assert!(draft.included.is_empty());
    assert!(!draft.excerpts.is_empty());
    assert_eq!(draft.generation.unwrap().version, "handoff-v2");
}

#[test]
fn a_single_session_packet_preserves_full_messages_and_later_corrections() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let original = log();
    fs::write(source.path().join("main.jsonl"), &original).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let row = sessions.catalog().unwrap().sessions.remove(0);
    let extraction = Extraction::new(data.path().into(), sessions).unwrap();
    let preview = extraction.preview_handoff_generation(&[row.id]).unwrap();
    assert_eq!(preview.sources.len(), 1);
    assert_eq!(preview.sources[0].messages.len(), 3);
    assert!(preview.sources[0].messages[1]
        .evidence
        .text
        .ends_with("The old plan is only proposed."));
    assert_eq!(
        preview.sources[0].messages[2].evidence.text,
        "Correction: keep the existing editor. Only draft a handoff."
    );
    assert!(!preview.prompt.contains("TOOL_BODY_MUST_NOT_BE_SENT"));
    assert!(
        preview.prompt.find("Build the old plan.").unwrap()
            < preview.prompt.find("Correction:").unwrap()
    );
    assert_eq!(
        fs::read_to_string(source.path().join("main.jsonl")).unwrap(),
        original
    );
    assert!(extraction.handoffs().unwrap().is_empty());
}

struct DraftingRunner;
impl Runner for DraftingRunner {
    fn run(&self, input: &Invocation, _: &AtomicBool) -> Result<String, Error> {
        assert!(input.prompt.contains("The old plan is only proposed."));
        let correction = &input.preview.excerpts[2].id;
        let earlier = &input.preview.excerpts[1].id;
        Ok(json!({"title":"Continue the handoff work","sections":[
            {"key":"objective","text":"Draft a handoff while preserving the editor.","assessment":"supported","explanation":"The owner corrected the original request.","evidence":[{"id":correction,"quote":"keep the existing editor. Only draft a handoff."}]},
            {"key":"state","text":"Implementation of the old plan is not established.","assessment":"inferred","explanation":"The assistant described it only as proposed.","evidence":[{"id":earlier,"quote":"The old plan is only proposed."}]},
            {"key":"decisions","text":"","assessment":"not_established","explanation":"No further decision is recorded.","evidence":[]},
            {"key":"constraints","text":"Preserve the existing editor.","assessment":"supported","explanation":"Explicit owner constraint.","evidence":[{"id":correction,"quote":"keep the existing editor."}]},
            {"key":"open","text":"","assessment":"not_established","explanation":"No specific unresolved defect is recorded.","evidence":[]},
            {"key":"next","text":"Draft the continuation handoff.","assessment":"supported","explanation":"The latest owner request supplies the next action.","evidence":[{"id":correction,"quote":"Only draft a handoff."}]}
        ]}).to_string())
    }
}

#[test]
fn generated_sections_and_late_message_evidence_survive_restart_and_prepare_for_copy() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let original = log();
    fs::write(source.path().join("main.jsonl"), &original).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let row = sessions.catalog().unwrap().sessions.remove(0);
    let extraction = Extraction::new(data.path().into(), sessions.clone()).unwrap();
    let preview = extraction.preview_handoff_generation(&[row.id]).unwrap();
    let draft = extraction
        .generate_handoff(
            &preview.id,
            "fixture-model",
            &DraftingRunner,
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(
        draft.sections[0].text,
        "Draft a handoff while preserving the editor."
    );
    assert_eq!(draft.generation.as_ref().unwrap().input_id, preview.id);
    assert!(extraction.pending().unwrap().is_empty());
    let reopened = Extraction::new(data.path().into(), sessions).unwrap();
    let saved = reopened.handoff(&draft.id).unwrap();
    assert_eq!(
        saved.generation.as_ref().unwrap().sections[1].assessment,
        "inferred"
    );
    let index = saved
        .excerpts
        .iter()
        .position(|hit| hit.text.contains("The old plan is only proposed."))
        .unwrap();
    let evidence = reopened.open_handoff_evidence(&saved.id, index).unwrap();
    assert!(!evidence.stale);
    assert!(evidence
        .messages
        .iter()
        .any(|hit| hit.text.contains("The old plan is only proposed.")));
    let prepared = reopened.prepare_handoff(&saved.id, saved.revision).unwrap();
    let markdown = prepared.markdown.unwrap();
    assert!(markdown.contains("AI-assisted"));
    assert!(markdown.contains("Draft the continuation handoff."));
    assert!(markdown.contains("Inferred"));
    assert_eq!(prepared.proposal.unwrap().model, "fixture-model");
    assert_eq!(
        fs::read_to_string(source.path().join("main.jsonl")).unwrap(),
        original
    );
}

struct ChangedAnswer(&'static str);
impl Runner for ChangedAnswer {
    fn run(&self, input: &Invocation, cancel: &AtomicBool) -> Result<String, Error> {
        let mut value: serde_json::Value =
            serde_json::from_str(&DraftingRunner.run(input, cancel)?).unwrap();
        match self.0 {
            "id" => value["sections"][0]["evidence"][0]["id"] = json!("invented"),
            "quote" => value["sections"][0]["evidence"][0]["quote"] = json!("Invented approval"),
            "field" => value["sections"][0]["key"] = json!("invented"),
            "unknown" => value["sections"][0]["extra"] = json!(true),
            "cancel" => cancel.store(true, std::sync::atomic::Ordering::SeqCst),
            "json" => return Ok("invalid JSON".into()),
            _ => panic!("unexpected fixture"),
        }
        Ok(value.to_string())
    }
}

#[test]
fn rejected_generation_keeps_existing_drafts_and_owner_edits() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::write(source.path().join("main.jsonl"), log()).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let id = sessions.catalog().unwrap().sessions[0].id.clone();
    let extraction = Extraction::new(data.path().into(), sessions).unwrap();
    let preview = extraction.preview_handoff_generation(&[id]).unwrap();
    let draft = extraction
        .generate_handoff(
            &preview.id,
            "fixture-model",
            &DraftingRunner,
            &AtomicBool::new(false),
        )
        .unwrap();
    let mut sections = draft.sections.clone();
    sections[0].text = "Owner correction".into();
    let edited = extraction
        .save_handoff(
            &draft.id,
            draft.revision,
            tezcatl_lib::handoff::Input {
                title: draft.title,
                sections,
                included: draft.included,
            },
        )
        .unwrap();
    assert_eq!(
        edited.generation.as_ref().unwrap().sections[0].assessment,
        "owner_edited"
    );
    for mode in ["id", "quote", "field", "unknown", "cancel", "json"] {
        assert!(
            extraction
                .generate_handoff(
                    &preview.id,
                    "fixture-model",
                    &ChangedAnswer(mode),
                    &AtomicBool::new(false)
                )
                .is_err(),
            "{mode}"
        );
    }
    assert_eq!(extraction.handoffs().unwrap().len(), 1);
    assert_eq!(
        extraction.handoff(&draft.id).unwrap().sections[0].text,
        "Owner correction"
    );
    fs::remove_file(source.path().join("main.jsonl")).unwrap();
    let context = extraction.open_handoff_evidence(&draft.id, 0).unwrap();
    assert!(context.stale);
    assert!(!context.messages[0].text.is_empty());
    assert!(extraction
        .generate_handoff(
            &preview.id,
            "fixture-model",
            &DraftingRunner,
            &AtomicBool::new(false)
        )
        .is_err());
}

#[test]
fn the_handoff_contract_uses_the_restricted_process_and_rejects_tool_events() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    fs::write(source.path().join("main.jsonl"), log()).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let id = sessions.catalog().unwrap().sessions[0].id.clone();
    let extraction = Extraction::new(data.path().into(), sessions).unwrap();
    let preview = extraction.preview_handoff_generation(&[id]).unwrap();
    let process = tezcatl_lib::codex::Codex::new(
        (if cfg!(windows) {
            "python.exe"
        } else {
            "python3"
        })
        .into(),
        vec![format!(
            "{}/tests/fixtures/codex-process.py",
            env!("CARGO_MANIFEST_DIR")
        )],
        data.path().into(),
        home.path().into(),
    );
    assert!(extraction
        .generate_handoff(
            &preview.id,
            "fixture-model",
            &process,
            &AtomicBool::new(false)
        )
        .is_ok());
    fs::write(home.path().join("fixture-mode"), "tool").unwrap();
    assert!(extraction
        .generate_handoff(
            &preview.id,
            "fixture-model",
            &process,
            &AtomicBool::new(false)
        )
        .unwrap_err()
        .message
        .contains("tool action"));
    assert_eq!(extraction.handoffs().unwrap().len(), 1);
}

#[test]
fn copies_of_one_chat_in_two_source_folders_cannot_be_combined_into_a_handoff() {
    let root = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    for name in ["first", "second"] {
        let folder = root.path().join(name);
        fs::create_dir(&folder).unwrap();
        fs::write(
            folder.join("chat.jsonl"),
            include_bytes!("fixtures/codex.jsonl"),
        )
        .unwrap();
        sessions.enable(&folder).unwrap();
    }
    sessions.scan(|_| true).unwrap();
    let ids: Vec<_> = sessions
        .catalog()
        .unwrap()
        .sessions
        .into_iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    let extraction = Extraction::new(data.path().into(), sessions).unwrap();
    for id in &ids {
        let single = extraction
            .preview_handoff_generation(std::slice::from_ref(id))
            .unwrap();
        assert_eq!(single.sources[0].session, "sanitized-session");
    }
    let error = extraction.preview_handoff_generation(&ids).unwrap_err();
    assert!(error
        .message
        .contains("same chat is selected from more than one source folder"));
    assert!(extraction.handoffs().unwrap().is_empty());
}

#[test]
fn related_sessions_freeze_explicit_cutoffs_and_reject_duplicates_or_changed_prefixes() {
    use sha2::{Digest, Sha256};
    use tezcatl_lib::sessions::HandoffCutoff;
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let original = log();
    fs::write(
        source.path().join("current.jsonl"),
        format!(
            "{original}{}",
            message(
                "user",
                "LATER_APPEND_MUST_BE_EXCLUDED",
                "2026-10-07T11:00:00Z"
            )
        ),
    )
    .unwrap();
    fs::write(
        source.path().join("earlier.jsonl"),
        log()
            .replace("main-fixture", "earlier-fixture")
            .replace("2026-10-07", "2026-10-06"),
    )
    .unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let rows = sessions.catalog().unwrap().sessions;
    let current = rows
        .iter()
        .find(|r| r.path == "current.jsonl")
        .unwrap()
        .id
        .clone();
    let earlier = rows
        .iter()
        .find(|r| r.path == "earlier.jsonl")
        .unwrap()
        .id
        .clone();
    let extraction = Extraction::new(data.path().into(), sessions).unwrap();
    let cutoff = HandoffCutoff {
        bytes: original.len() as u64,
        line: original.lines().count() as u64,
        hash: format!("{:x}", Sha256::digest(original.as_bytes())),
    };
    let preview = extraction
        .preview_handoff_at(&[(current.clone(), Some(cutoff)), (earlier, None)])
        .unwrap();
    assert_eq!(preview.sources.len(), 2);
    assert_eq!(preview.sources[0].session, "earlier-fixture");
    assert!(!preview.prompt.contains("LATER_APPEND_MUST_BE_EXCLUDED"));
    assert!(extraction
        .preview_handoff_generation(&[current.clone(), current])
        .is_err());
    let draft = extraction
        .generate_handoff(
            &preview.id,
            "fixture-model",
            &DraftingRunner,
            &AtomicBool::new(false),
        )
        .unwrap();
    assert!(draft
        .generation
        .unwrap()
        .notices
        .iter()
        .any(|s| s.contains("newer data")));
    fs::write(
        source.path().join("current.jsonl"),
        original.replace("Build the old plan.", "Alter the old plan."),
    )
    .unwrap();
    assert!(extraction
        .generate_handoff(
            &preview.id,
            "fixture-model",
            &DraftingRunner,
            &AtomicBool::new(false)
        )
        .is_err());
}

#[test]
fn significant_coverage_gaps_and_oversized_requests_cannot_generate() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::write(
        source.path().join("main.jsonl"),
        format!("{}{{bad JSON}}\n", log()),
    )
    .unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let id = sessions.catalog().unwrap().sessions[0].id.clone();
    let extraction = Extraction::new(data.path().into(), sessions.clone()).unwrap();
    let preview = extraction.preview_handoff_generation(&[id]).unwrap();
    assert!(preview.sources[0]
        .notices
        .iter()
        .any(|n| n.contains("malformed")));
    assert!(extraction
        .generate_handoff(
            &preview.id,
            "fixture-model",
            &DraftingRunner,
            &AtomicBool::new(false)
        )
        .unwrap_err()
        .message
        .contains("coverage"));
    fs::write(
        source.path().join("main.jsonl"),
        format!(
            "{}{}",
            log(),
            message("user", &"🦀".repeat(100_000), "2026-10-07T12:00:00Z")
        ),
    )
    .unwrap();
    sessions.scan(|_| true).unwrap();
    let id = sessions.catalog().unwrap().sessions[0].id.clone();
    assert!(extraction
        .preview_handoff_generation(&[id])
        .unwrap_err()
        .message
        .contains("384 KiB"));
}

#[test]
fn packet_uses_current_titles_and_excludes_named_worker_communications() {
    let root = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let source = root.path().join("sessions");
    fs::create_dir(&source).unwrap();
    fs::write(
        root.path().join("session_index.jsonl"),
        format!(
            "{}\n",
            json!({"id":"main-fixture","thread_name":"Current chat title"})
        ),
    )
    .unwrap();
    fs::write(source.join("main.jsonl"),format!("{}{}\n",log(),json!({"type":"response_item","payload":{"type":"agent_message","author":"/root/worker","content":[{"type":"input_text","text":"WORKER_MESSAGE_EXCLUDED"}]}}))).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(&source).unwrap();
    sessions.scan(|_| true).unwrap();
    let id = sessions.catalog().unwrap().sessions[0].id.clone();
    let extraction = Extraction::new(data.path().into(), sessions).unwrap();
    let packet = extraction.preview_handoff_generation(&[id]).unwrap();
    assert_eq!(packet.sources[0].title, "Current chat title");
    assert_eq!(packet.sources[0].coverage_gaps, 0);
    assert!(!packet.prompt.contains("WORKER_MESSAGE_EXCLUDED"));
}

struct CrossingQuote;
impl Runner for CrossingQuote {
    fn run(&self, input: &Invocation, cancel: &AtomicBool) -> Result<String, Error> {
        let mut answer: serde_json::Value =
            serde_json::from_str(&DraftingRunner.run(input, cancel)?).unwrap();
        answer["sections"][1]["evidence"][0]["quote"] =
            json!("A literal quote across the chunk boundary.");
        Ok(answer.to_string())
    }
}
#[test]
fn a_literal_quote_spanning_index_chunks_stays_valid_evidence() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let original = log().replace(
        &"Earlier context. ".repeat(3000),
        &format!(
            "{}A literal quote across the chunk boundary.",
            "x".repeat(32760)
        ),
    );
    fs::write(source.path().join("main.jsonl"), original).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let id = sessions.catalog().unwrap().sessions[0].id.clone();
    let extraction = Extraction::new(data.path().into(), sessions).unwrap();
    let packet = extraction.preview_handoff_generation(&[id]).unwrap();
    let draft = extraction
        .generate_handoff(
            &packet.id,
            "fixture-model",
            &CrossingQuote,
            &AtomicBool::new(false),
        )
        .unwrap();
    let index = draft
        .excerpts
        .iter()
        .position(|h| h.text.contains("across the chunk boundary"))
        .unwrap();
    let context = extraction.open_handoff_evidence(&draft.id, index).unwrap();
    assert!(!context.stale);
    assert!(context.messages.iter().any(|h| h
        .text
        .contains("A literal quote across the chunk boundary.")));
}
