use serde_json::{json, Value};
use std::{fs, io::Write, sync::atomic::AtomicBool};
use tezcatl_lib::{
    extraction::{Extraction, Invocation, Runner},
    sessions::Sessions,
    vault::Error,
};

// Shapes follow an owner-approved schema-only scan of installed Claude Code 2.1.x transcripts.
fn record(kind: &str, uuid: &str, parent: Option<&str>, time: &str, content: Value) -> String {
    format!(
        "{}\n",
        json!({"type":kind,"uuid":uuid,"parentUuid":parent,"sessionId":"claude-main","cwd":"C:/fixture/project","gitBranch":"main","isSidechain":false,"timestamp":time,"version":"2.1.289",
            "message":{"role":kind,"content":content}})
    )
}
fn text(value: &str) -> Value {
    json!([{"type":"text","text":value}])
}

// A rewind after the first reply abandons the tool work and continues from the plan.
fn log() -> String {
    let mut log = String::new();
    log += &record(
        "user",
        "u1",
        None,
        "2026-10-09T10:00:00Z",
        json!("Start the parser with plan A."),
    );
    log += &record(
        "assistant",
        "a1",
        Some("u1"),
        "2026-10-09T10:00:05Z",
        json!([{"type":"thinking","thinking":"hidden"},{"type":"text","text":"Plan A is ready."}]),
    );
    log += &record(
        "user",
        "u2",
        Some("a1"),
        "2026-10-09T10:00:10Z",
        json!([{"type":"tool_result","tool_use_id":"t1","content":"TOOL_BODY_MUST_NOT_BE_SENT"}]),
    );
    log += &record(
        "assistant",
        "a2",
        Some("u2"),
        "2026-10-09T10:00:15Z",
        text("Abandoned work finished."),
    );
    log += &record(
        "user",
        "u3",
        Some("a1"),
        "2026-10-09T10:01:00Z",
        text("Actually use plan B and keep the editor."),
    );
    log += &record(
        "assistant",
        "a3",
        Some("u3"),
        "2026-10-09T10:01:05Z",
        text("Plan B started."),
    );
    let mut side: Value = serde_json::from_str(
        record(
            "assistant",
            "s1",
            Some("u3"),
            "2026-10-09T10:01:06Z",
            text("SIDECHAIN_MUST_NOT_BE_SENT"),
        )
        .trim(),
    )
    .unwrap();
    side["isSidechain"] = json!(true);
    log += &format!("{side}\n");
    let mut meta: Value = serde_json::from_str(
        record(
            "user",
            "m1",
            Some("a3"),
            "2026-10-09T10:01:07Z",
            json!("META_MUST_NOT_BE_SENT"),
        )
        .trim(),
    )
    .unwrap();
    meta["isMeta"] = json!(true);
    log += &format!("{meta}\n");
    log += &format!(
        "{}\n",
        json!({"type":"custom-title","sessionId":"claude-main","customTitle":"Parser plan"})
    );
    log
}

struct Fixture {
    source: tempfile::TempDir,
    _data: tempfile::TempDir,
    sessions: Sessions,
    extraction: Extraction,
    chat: String,
}
fn fixture(text: &str) -> Fixture {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let project = source.path().join("C--fixture-project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("claude-main.jsonl"), text).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let chat = sessions
        .catalog()
        .unwrap()
        .sessions
        .into_iter()
        .find(|row| row.harness == "Claude Code" && row.kind == "main")
        .unwrap()
        .id;
    let extraction = Extraction::new(data.path().into(), sessions.clone()).unwrap();
    Fixture {
        source,
        _data: data,
        sessions,
        extraction,
        chat,
    }
}

struct Quoting(&'static str);
impl Runner for Quoting {
    fn run(&self, input: &Invocation, _: &AtomicBool) -> Result<String, Error> {
        assert!(!input.prompt.contains("TOOL_BODY_MUST_NOT_BE_SENT"));
        assert!(!input.prompt.contains("SIDECHAIN_MUST_NOT_BE_SENT"));
        assert!(!input.prompt.contains("META_MUST_NOT_BE_SENT"));
        assert!(!input.prompt.contains("Abandoned work finished."));
        let hit = input
            .preview
            .excerpts
            .iter()
            .find(|hit| hit.text.contains(self.0))
            .unwrap_or(&input.preview.excerpts[0]);
        let sections = ["objective", "state", "decisions", "constraints", "open", "next"].iter().map(|key| if *key == "objective" {
            json!({"key":key,"text":"Use plan B.","assessment":"supported","explanation":"Owner correction.","evidence":[{"id":hit.id,"quote":self.0}]})
        } else {
            json!({"key":key,"text":"","assessment":"not_established","explanation":"Not recorded.","evidence":[]})
        }).collect::<Vec<_>>();
        Ok(json!({"title":"Continue the parser","sections":sections}).to_string())
    }
}

#[test]
fn a_claude_chat_supplies_its_current_branch_text_only() {
    let fixture = fixture(&log());
    let source = fixture
        .extraction
        .preview_handoff_generation(std::slice::from_ref(&fixture.chat))
        .unwrap()
        .sources
        .remove(0);
    let texts = source
        .messages
        .iter()
        .map(|m| m.evidence.text.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        texts,
        [
            "Start the parser with plan A.",
            "Plan A is ready.",
            "Actually use plan B and keep the editor.",
            "Plan B started."
        ]
    );
    assert_eq!(source.coverage_gaps, 0);
    assert!(
        source.notices.iter().any(|n| n.contains("other branch")),
        "{:?}",
        source.notices
    );
}

#[test]
fn a_claude_handoff_generates_from_the_branch_and_rejects_abandoned_quotes() {
    let fixture = fixture(&log());
    let preview = fixture
        .extraction
        .preview_handoff_generation(std::slice::from_ref(&fixture.chat))
        .unwrap();
    let draft = fixture
        .extraction
        .generate_handoff(
            &preview.id,
            "fixture-model",
            &Quoting("use plan B"),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert!(draft
        .excerpts
        .iter()
        .any(|hit| hit.text.contains("use plan B")));
    let opened = fixture
        .extraction
        .open_handoff_evidence(&draft.id, 0)
        .unwrap();
    assert!(!opened.stale, "{}", opened.warning);
    assert!(fixture
        .extraction
        .generate_handoff(
            &preview.id,
            "fixture-model",
            &Quoting("Abandoned work finished."),
            &AtomicBool::new(false)
        )
        .unwrap_err()
        .message
        .contains("absent"));
}

#[test]
fn a_frozen_claude_input_survives_new_records_and_development_accepts_claude_chats() {
    let fixture = fixture(&log());
    let preview = fixture
        .extraction
        .preview_development(std::slice::from_ref(&fixture.chat), "Continue plan B.", "")
        .unwrap();
    let path = fixture
        .source
        .path()
        .join("C--fixture-project")
        .join("claude-main.jsonl");
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(
            record(
                "user",
                "u4",
                Some("a3"),
                "2026-10-09T10:02:00Z",
                text("Later request."),
            )
            .as_bytes(),
        )
        .unwrap();
    fixture.sessions.scan(|_| true).unwrap();
    assert!(fixture
        .sessions
        .verify_handoff_source(&preview.sources[0])
        .unwrap());
}

#[test]
fn a_compacted_claude_chat_keeps_its_earlier_branch_and_a_broken_line_blocks_generation() {
    let mut log = String::new();
    log += &record(
        "user",
        "u1",
        None,
        "2026-10-09T10:00:00Z",
        json!("Before compaction."),
    );
    log += &record(
        "assistant",
        "a1",
        Some("u1"),
        "2026-10-09T10:00:05Z",
        text("Earlier reply."),
    );
    log += &format!(
        "{}\n",
        json!({"type":"system","subtype":"compact_boundary","uuid":"c1","parentUuid":null,"logicalParentUuid":"a1","sessionId":"claude-main","isSidechain":false,"timestamp":"2026-10-09T11:00:00Z"})
    );
    let mut summary: Value = serde_json::from_str(
        record(
            "user",
            "s1",
            Some("c1"),
            "2026-10-09T11:00:01Z",
            json!("SUMMARY_MUST_NOT_BE_SENT"),
        )
        .trim(),
    )
    .unwrap();
    summary["isCompactSummary"] = json!(true);
    log += &format!("{summary}\n");
    log += &record(
        "user",
        "u2",
        Some("s1"),
        "2026-10-09T11:01:00Z",
        text("After compaction."),
    );
    log += &record(
        "assistant",
        "a2",
        Some("u2"),
        "2026-10-09T11:01:05Z",
        text("Later reply."),
    );
    let compacted = fixture(&log);
    let source = compacted
        .extraction
        .preview_handoff_generation(std::slice::from_ref(&compacted.chat))
        .unwrap()
        .sources
        .remove(0);
    let texts = source
        .messages
        .iter()
        .map(|m| m.evidence.text.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        texts,
        [
            "Before compaction.",
            "Earlier reply.",
            "After compaction.",
            "Later reply."
        ]
    );
    assert_eq!(source.coverage_gaps, 0);

    let broken = fixture(&format!(
        "{log}{{\"type\":\"assistant\",\"broken\n{}",
        record(
            "user",
            "u3",
            Some("a2"),
            "2026-10-09T11:02:00Z",
            text("After the break.")
        )
    ));
    let source = broken
        .extraction
        .preview_handoff_generation(std::slice::from_ref(&broken.chat))
        .unwrap()
        .sources
        .remove(0);
    assert_eq!(source.coverage_gaps, 1);
}

fn with(kind: &str, uuid: &str, parent: &str, time: &str, content: Value, extra: Value) -> String {
    let mut value: Value =
        serde_json::from_str(record(kind, uuid, Some(parent), time, content).trim()).unwrap();
    for (key, field) in extra.as_object().unwrap() {
        if key == "message" {
            for (name, part) in field.as_object().unwrap() {
                value["message"][name] = part.clone();
            }
        } else {
            value[key] = field.clone();
        }
    }
    format!("{value}\n")
}

fn branch_texts(log: &str) -> (Vec<String>, usize) {
    let fixture = fixture(log);
    let source = fixture
        .extraction
        .preview_handoff_generation(std::slice::from_ref(&fixture.chat))
        .unwrap()
        .sources
        .remove(0);
    (
        source
            .messages
            .iter()
            .map(|m| m.evidence.text.clone())
            .collect(),
        source.coverage_gaps,
    )
}

#[test]
fn records_of_one_response_count_together_and_stubs_and_huge_tool_output_are_left_out() {
    let mut log = record(
        "user",
        "u1",
        None,
        "2026-10-09T10:00:00Z",
        json!("Read the large file."),
    );
    // Two records of one response that happen to share a parent.
    log += &with(
        "assistant",
        "a1",
        "u1",
        "2026-10-09T10:00:01Z",
        json!([{"type":"tool_use","id":"t1","name":"Read","input":{}}]),
        json!({"message":{"id":"msg-1"}}),
    );
    log += &with(
        "assistant",
        "a2",
        "u1",
        "2026-10-09T10:00:02Z",
        text("Reading it now."),
        json!({"message":{"id":"msg-1"}}),
    );
    log += &with(
        "user",
        "r1",
        "a1",
        "2026-10-09T10:00:03Z",
        json!([{"type":"tool_result","tool_use_id":"t1","content":"x".repeat(1_200_000)}]),
        json!({}),
    );
    log += &with(
        "assistant",
        "e1",
        "r1",
        "2026-10-09T10:00:04Z",
        text("API Error: 529 overloaded"),
        json!({"isApiErrorMessage":true,"message":{"model":"<synthetic>"}}),
    );
    let (texts, gaps) = branch_texts(&log);
    assert_eq!(texts, ["Read the large file.", "Reading it now."]);
    assert_eq!(gaps, 0);
}

#[test]
fn command_arguments_are_owner_text_but_unknown_or_oversized_text_blocks_generation() {
    let mut log = record("user", "u1", None, "2026-10-09T10:00:00Z", json!("<command-message>tdd</command-message>\n<command-name>/tdd</command-name>\n<command-args>Build the parser with plan B</command-args>"));
    log += &record(
        "assistant",
        "a1",
        Some("u1"),
        "2026-10-09T10:00:01Z",
        text("Starting with a failing test."),
    );
    let (texts, gaps) = branch_texts(&log);
    assert!(
        texts[0].contains("Build the parser with plan B"),
        "{texts:?}"
    );
    assert_eq!(gaps, 0);

    let unknown = log.clone()
        + &record(
            "user",
            "u2",
            Some("a1"),
            "2026-10-09T10:01:00Z",
            json!([{"type":"text","text":"See the attached spec."},{"type":"document","source":{"type":"base64","data":"cGRm"}}]),
        );
    assert_eq!(branch_texts(&unknown).1, 1);
    let huge = log
        + &record(
            "user",
            "u2",
            Some("a1"),
            "2026-10-09T10:01:00Z",
            json!("y".repeat(1_200_000)),
        );
    assert_eq!(branch_texts(&huge).1, 1);
}

#[test]
fn lessons_and_development_accept_claude_chats_mixed_with_codex_chats() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    for name in ["first", "second"] {
        let project = source.path().join(format!("C--fixture-project-{name}"));
        fs::create_dir_all(&project).unwrap();
        fs::write(
            project.join(format!("{name}.jsonl")),
            log().replace("claude-main", &format!("claude-{name}")),
        )
        .unwrap();
    }
    fs::write(
        source.path().join("codex.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"type":"session_meta","timestamp":"2026-10-09T09:00:00Z","payload":{"id":"codex-chat","source":"cli","cwd":"C:/fixture/project"}}),
            json!({"type":"response_item","timestamp":"2026-10-09T09:00:01Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Keep the editor."}]}})
        ),
    )
    .unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let ids = sessions
        .catalog()
        .unwrap()
        .sessions
        .into_iter()
        .filter(|row| row.kind == "main")
        .map(|row| row.id)
        .collect::<Vec<_>>();
    assert_eq!(ids.len(), 3);
    let extraction = Extraction::new(data.path().into(), sessions).unwrap();
    let lessons = extraction.preview_lessons(&ids, "").unwrap();
    assert_eq!(lessons.sources.len(), 3);
    let development = extraction
        .preview_development(&ids, "Continue plan B.", "")
        .unwrap();
    assert_eq!(development.sources.len(), 3);
}

// A Claude Code run that fails must not be reported as a Codex failure.
struct ClaudeReply(Option<&'static str>);
impl Runner for ClaudeReply {
    fn run(&self, input: &Invocation, cancel: &AtomicBool) -> Result<String, Error> {
        match self.0 {
            Some(quote) => Quoting(quote).run(input, cancel),
            None => Ok("not json".into()),
        }
    }
    fn label(&self) -> &'static str {
        "Claude Code"
    }
}

#[test]
fn generation_failures_name_the_runner_that_ran() {
    let fixture = fixture(&log());
    let preview = fixture
        .extraction
        .preview_handoff_generation(std::slice::from_ref(&fixture.chat))
        .unwrap();
    let absent = fixture
        .extraction
        .generate_handoff(
            &preview.id,
            "fixture-model",
            &ClaudeReply(Some("Abandoned work finished.")),
            &AtomicBool::new(false),
        )
        .unwrap_err()
        .message;
    assert!(
        absent.starts_with("Claude Code returned a quote absent"),
        "{absent}"
    );
    let invalid = fixture
        .extraction
        .generate_handoff(
            &preview.id,
            "fixture-model",
            &ClaudeReply(None),
            &AtomicBool::new(false),
        )
        .unwrap_err()
        .message;
    assert!(
        invalid.starts_with("Claude Code returned invalid"),
        "{invalid}"
    );
    let work = fixture
        .extraction
        .preview_development(std::slice::from_ref(&fixture.chat), "Continue plan B.", "")
        .unwrap();
    let invalid = fixture
        .extraction
        .generate_work(
            &work.id,
            "fixture-model",
            &ClaudeReply(None),
            &AtomicBool::new(false),
        )
        .unwrap_err()
        .message;
    assert!(
        invalid.starts_with("Claude Code returned invalid"),
        "{invalid}"
    );
}
