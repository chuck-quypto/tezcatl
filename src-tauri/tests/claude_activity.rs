use serde_json::{json, Value};
use std::fs;
use tezcatl_lib::sessions::Sessions;

// Shapes follow an owner-approved schema-only scan of installed Claude Code 2.1.x transcripts.
fn line(value: Value) -> String {
    format!("{value}\n")
}
fn base(kind: &str, uuid: &str, time: &str) -> Value {
    json!({"type":kind,"uuid":uuid,"parentUuid":null,"sessionId":"claude-main","cwd":"C:/fixture/project","gitBranch":"main","isSidechain":false,"timestamp":time,"version":"2.1.289"})
}
fn user(uuid: &str, time: &str, content: Value) -> String {
    let mut record = base("user", uuid, time);
    record["message"] = json!({"role":"user","content":content});
    line(record)
}
fn assistant(
    uuid: &str,
    time: &str,
    id: &str,
    model: &str,
    content: Value,
    stop: Value,
    output: u64,
) -> String {
    let mut record = base("assistant", uuid, time);
    record["requestId"] = json!(format!("req-{id}"));
    record["message"] = json!({"id":id,"type":"message","role":"assistant","model":model,"content":content,"stop_reason":stop,
        "usage":{"input_tokens":3,"cache_creation_input_tokens":100,"cache_read_input_tokens":50,"output_tokens":output,"service_tier":"standard"}});
    line(record)
}

fn log() -> String {
    let mut text = String::new();
    text += &user("u1", "2026-10-09T10:00:00Z", json!("Run the tests."));
    // One response split into two records; the later record carries the larger output count.
    text += &assistant(
        "a1",
        "2026-10-09T10:00:02Z",
        "msg-1",
        "claude-fixture",
        json!([{"type":"thinking","thinking":"plan"}]),
        Value::Null,
        5,
    );
    text += &assistant(
        "a2",
        "2026-10-09T10:00:03Z",
        "msg-1",
        "claude-fixture",
        json!([{"type":"tool_use","id":"tool-1","name":"Bash","input":{"command":"cargo test"}}]),
        json!("tool_use"),
        12,
    );
    text += &user(
        "r1",
        "2026-10-09T10:00:07Z",
        json!([{"type":"tool_result","tool_use_id":"tool-1","content":"ok","is_error":false}]),
    );
    text += &assistant(
        "a3",
        "2026-10-09T10:00:09Z",
        "msg-2",
        "claude-fixture",
        json!([{"type":"text","text":"Tests pass."}]),
        json!("end_turn"),
        20,
    );
    // Control and meta records are not turns.
    text += &user(
        "c1",
        "2026-10-09T10:01:00Z",
        json!("<command-name>/model</command-name>\n<command-args></command-args>"),
    );
    let mut meta = base("user", "m1", "2026-10-09T10:01:01Z");
    meta["isMeta"] = json!(true);
    meta["message"] = json!({"role":"user","content":"Caveat: internal"});
    text += &line(meta);
    text += &user(
        "u2",
        "2026-10-09T10:02:00Z",
        json!([{"type":"text","text":"Now read the README."}]),
    );
    text += &assistant(
        "a4",
        "2026-10-09T10:02:02Z",
        "msg-3",
        "claude-fixture-2",
        json!([{"type":"tool_use","id":"tool-2","name":"Read","input":{"file_path":"README.md"}}]),
        json!("tool_use"),
        8,
    );
    // A subagent's record inside the main file, and an API error stub, are excluded.
    let mut side = base("assistant", "s1", "2026-10-09T10:02:03Z");
    side["isSidechain"] = json!(true);
    side["message"] = json!({"id":"msg-side","role":"assistant","model":"claude-fixture","content":[{"type":"text","text":"side"}],"stop_reason":"end_turn","usage":{"input_tokens":9000,"output_tokens":9000}});
    text += &line(side);
    text += &assistant(
        "e1",
        "2026-10-09T10:02:04Z",
        "msg-error",
        "<synthetic>",
        json!([{"type":"text","text":"API Error"}]),
        json!("stop_sequence"),
        0,
    );
    text += &user(
        "i1",
        "2026-10-09T10:02:05Z",
        json!([{"type":"text","text":"[Request interrupted by user for tool use]"}]),
    );
    text
}

fn activity(text: &str) -> tezcatl_lib::sessions::Activity {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let project = source.path().join("C--fixture-project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("claude-main.jsonl"), text).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let row = sessions
        .catalog()
        .unwrap()
        .sessions
        .into_iter()
        .find(|row| row.harness == "Claude Code" && row.kind == "main")
        .expect("a Claude Code main chat");
    sessions.activity(&row.id).unwrap()
}

#[test]
fn claude_turns_start_at_owner_prompts_and_count_each_response_once() {
    let activity = activity(&log());
    assert_eq!(activity.turns.len(), 2);
    let (first, second) = (&activity.turns[0], &activity.turns[1]);
    assert_eq!(first.state, "completed");
    assert_eq!(first.elapsed_ms, Some(9000.0));
    assert_eq!(first.models, ["claude-fixture"]);
    // msg-1 counts once with its larger output, plus msg-2; input includes cache reads and writes.
    let usage = first.usage.as_ref().unwrap();
    assert_eq!(
        (usage.input, usage.cached, usage.output),
        (Some(306), Some(100), Some(32))
    );
    assert_eq!(usage.total, Some(338));
    assert_eq!(second.state, "interrupted");
    assert_eq!(second.models, ["claude-fixture-2"]);
    assert_eq!(activity.models, ["claude-fixture", "claude-fixture-2"]);
    assert_eq!(activity.usage.as_ref().unwrap().total, Some(338 + 161));
    assert_eq!(activity.usage_turns, 2);
    assert!(
        activity.notices.iter().any(|n| n.contains("Subagent")),
        "{:?}",
        activity.notices
    );
}

#[test]
fn claude_tool_calls_pair_with_their_results() {
    let activity = activity(&log());
    assert_eq!(activity.calls.len(), 2);
    let bash = &activity.calls[0];
    assert_eq!(
        (bash.name.as_str(), bash.category.as_str()),
        ("Bash", "Terminal")
    );
    assert_eq!(bash.elapsed_ms, Some(4000.0));
    assert!(bash.result.is_some());
    let read = &activity.calls[1];
    assert_eq!(
        (read.name.as_str(), read.category.as_str()),
        ("Read", "Context")
    );
    assert!(read.result.is_none());
    assert_eq!(activity.turns[0].tool_calls, 1);
    assert_eq!(activity.turns[1].tool_calls, 1);
}

#[test]
fn totals_give_tokens_and_tool_calls_per_chat_and_skip_what_has_no_activity() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let project = source.path().join("C--fixture-project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("claude-main.jsonl"), log()).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let id = sessions.catalog().unwrap().sessions[0].id.clone();
    let totals = sessions.activity_totals(&[id.clone(), "missing".into()], None, None);
    assert_eq!(totals.len(), 1);
    assert_eq!(totals[0].id, id);
    assert_eq!(totals[0].tokens, Some(338 + 161));
    assert_eq!(totals[0].tool_calls, 2);
    // A period counts only turns and calls that started in it.
    let at = |time: &str| {
        chrono::DateTime::parse_from_rfc3339(time)
            .unwrap()
            .timestamp_millis()
    };
    let later = sessions.activity_totals(
        std::slice::from_ref(&id),
        Some(at("2026-10-09T10:01:30Z")),
        Some(at("2026-10-09T11:00:00Z")),
    );
    assert_eq!((later[0].tokens, later[0].tool_calls), (Some(161), 1));
}

#[test]
fn a_turn_ending_in_an_api_error_reads_failed_and_unidentified_usage_is_noted() {
    let mut text = user("u1", "2026-10-09T10:00:00Z", json!("Try once."));
    text += &assistant(
        "e1",
        "2026-10-09T10:00:01Z",
        "msg-error",
        "<synthetic>",
        json!([{"type":"text","text":"API Error"}]),
        json!("stop_sequence"),
        0,
    );
    let mut nameless = base("assistant", "a1", "2026-10-09T10:00:02Z");
    nameless["message"] = json!({"role":"assistant","model":"claude-fixture","content":[],"usage":{"input_tokens":5,"output_tokens":5}});
    text += &line(nameless);
    let activity = activity(&text);
    assert_eq!(activity.turns[0].state, "failed");
    assert!(
        activity
            .notices
            .iter()
            .any(|n| n.contains("response identity")),
        "{:?}",
        activity.notices
    );
}

#[test]
fn only_the_answered_prompt_receives_usage_when_a_log_starts_mid_conversation() {
    let text = [
        assistant(
            "a0",
            "2026-10-09T10:00:00Z",
            "orphan",
            "orphan-model",
            json!([{"type":"tool_use","id":"unowned","name":"Read"}]),
            Value::Null,
            999,
        ),
        user("u1", "2026-10-09T10:00:01Z", json!("Start the draft.")),
        user("u2", "2026-10-09T10:00:03Z", json!("Review the draft.")),
        assistant(
            "a1",
            "2026-10-09T10:00:02Z",
            "reply",
            "fixture-model",
            json!([{"type":"text","text":"Reviewed."}]),
            json!("stop_sequence"),
            4,
        ),
    ]
    .concat();
    let activity = activity(&text);
    let [first, second] = activity.turns.as_slice() else {
        panic!("expected two owner turns")
    };
    assert_eq!(
        (first.id.as_str(), first.state.as_str()),
        ("u1", "status unavailable")
    );
    assert!(first.usage.is_none());
    assert_eq!(
        (second.id.as_str(), second.state.as_str()),
        ("u2", "completed")
    );
    assert!(second.completed.is_some());
    assert_eq!(second.elapsed_ms, None);
    assert_eq!(second.usage.as_ref().unwrap().output, Some(4));
    assert_eq!(activity.models, ["fixture-model"]);
    assert!(activity.calls.is_empty());
    assert!(activity
        .notices
        .iter()
        .any(|n| n.contains("before the first owner prompt")));
}

#[test]
fn period_totals_count_a_turn_and_its_calls_by_when_the_turn_started() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let project = source.path().join("C--fixture-project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("claude-main.jsonl"), log()).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let id = sessions.catalog().unwrap().sessions[0].id.clone();
    let at = |time: &str| {
        chrono::DateTime::parse_from_rfc3339(time)
            .unwrap()
            .timestamp_millis()
    };
    // The window opens after turn 1 started but before its Bash call: neither counts.
    let totals = sessions.activity_totals(
        std::slice::from_ref(&id),
        Some(at("2026-10-09T10:00:02Z")),
        Some(at("2026-10-09T11:00:00Z")),
    );
    assert_eq!((totals[0].tokens, totals[0].tool_calls), (Some(161), 1));
    // A second request reuses the cached projection and agrees.
    let again = sessions.activity_totals(std::slice::from_ref(&id), None, None);
    assert_eq!((again[0].tokens, again[0].tool_calls), (Some(338 + 161), 2));
}
