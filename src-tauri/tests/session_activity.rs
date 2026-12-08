use serde_json::{json, Value};
use std::{fs, io::Write};
use tezcatl_lib::sessions::Sessions;

fn record(kind: &str, time: &str, payload: Value) -> String {
    format!(
        "{}\n",
        json!({"type":kind,"timestamp":time,"payload":payload})
    )
}
fn usage(input: u64, cached: u64, output: u64, reasoning: u64) -> Value {
    json!({"input_tokens":input,"cached_input_tokens":cached,"output_tokens":output,"reasoning_output_tokens":reasoning,"total_tokens":input+output})
}
fn header() -> String {
    record(
        "session_meta",
        "2026-10-07T10:00:00Z",
        json!({"id":"main","source":"cli","cwd":"C:/fixture"}),
    )
}
fn response(id: &str, turn: &str, tokens: Value) -> String {
    record(
        "token_usage_record",
        "2026-10-07T10:00:01Z",
        json!({"thread_id":"main","turn_id":turn,"response_id":id,"usage":tokens}),
    )
}

#[test]
fn activity_counts_unique_response_usage_and_retains_the_indexed_snapshot_until_refresh() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let path = source.path().join("main.jsonl");
    let mut text = header();
    text += &record(
        "event_msg",
        "2026-10-07T10:00:00Z",
        json!({"type":"task_started","turn_id":"t1","started_at":1791367200}),
    );
    text += &record(
        "turn_context",
        "2026-10-07T10:00:00Z",
        json!({"turn_id":"t1","model":"fixture-model"}),
    );
    text += &response("r1", "t1", usage(100, 40, 20, 5));
    text += &response("r1", "t1", usage(100, 40, 20, 5));
    text += &record(
        "event_msg",
        "2026-10-07T10:00:01Z",
        json!({"type":"token_count","info":{"total_token_usage":usage(100,40,20,5)}}),
    );
    text += &response("r2", "t1", usage(200, 150, 30, 10));
    text += &record(
        "event_msg",
        "2026-10-07T10:00:10Z",
        json!({"type":"task_complete","turn_id":"t1","started_at":1791367200,"completed_at":1791367210,"duration_ms":10000,"time_to_first_token_ms":500}),
    );
    text += &record(
        "event_msg",
        "2026-10-07T10:01:00Z",
        json!({"type":"task_started","turn_id":"t2"}),
    );
    text += &record(
        "token_usage_record",
        "2026-10-07T10:01:01Z",
        json!({"thread_id":"worker","turn_id":"t2","response_id":"foreign","usage":usage(999,0,999,0)}),
    );
    fs::write(&path, &text).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.refresh(|_| true).unwrap();
    let id = sessions.catalog().unwrap().sessions[0].id.clone();
    let activity = sessions.activity(&id).unwrap();
    let total = activity.usage.as_ref().unwrap();
    assert_eq!(total.input, Some(300));
    assert_eq!(total.cached, Some(190));
    assert_eq!(total.output, Some(50));
    assert_eq!(total.reasoning, Some(15));
    assert_eq!(total.total, Some(350));
    assert_eq!(activity.turns.len(), 2);
    assert_eq!(activity.turns[0].elapsed_ms, Some(10000.0));
    assert_eq!(activity.turns[0].ttft_ms, Some(500.0));
    assert_eq!(activity.turns[0].models, vec!["fixture-model"]);
    assert_eq!(activity.turns[0].usage_source, "response records");
    assert!(activity.turns[1].usage.is_none());
    assert_eq!(activity.turns[1].state, "in progress");
    let append = response("r3", "t2", usage(20, 0, 10, 0));
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(append.as_bytes())
        .unwrap();
    assert_eq!(
        sessions.activity(&id).unwrap().usage.unwrap().total,
        Some(350)
    );
    sessions.refresh(|_| true).unwrap();
    assert_eq!(
        sessions.activity(&id).unwrap().usage.unwrap().total,
        Some(380)
    );
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        format!("{text}{append}")
    );
    fs::write(
        &path,
        format!("{}{append}", text.replace("fixture-model", "changed-model")),
    )
    .unwrap();
    assert!(sessions
        .activity(&id)
        .unwrap_err()
        .message
        .contains("Refresh"));
}

#[test]
fn legacy_counters_use_deltas_without_adding_canonical_usage_and_flag_resets() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let mut text = header();
    for (turn, counters, canonical) in [
        (
            "t1",
            vec![
                usage(0, 0, 0, 0),
                usage(100, 40, 20, 5),
                usage(100, 40, 20, 5),
            ],
            None,
        ),
        (
            "t2",
            vec![usage(200, 80, 40, 10)],
            Some(usage(100, 40, 20, 5)),
        ),
        (
            "t3",
            vec![usage(300, 100, 70, 20), usage(10, 0, 2, 0)],
            None,
        ),
        ("t4", vec![usage(30, 0, 7, 1)], None),
    ] {
        text += &record(
            "event_msg",
            "2026-10-07T10:00:00Z",
            json!({"type":"task_started","turn_id":turn}),
        );
        if let Some(tokens) = canonical {
            text += &response("canonical", turn, tokens);
        }
        for tokens in counters {
            text += &record(
                "event_msg",
                "2026-10-07T10:00:01Z",
                json!({"type":"token_count","info":{"total_token_usage":tokens}}),
            );
        }
    }
    fs::write(source.path().join("legacy.jsonl"), text).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.refresh(|_| true).unwrap();
    let id = sessions.catalog().unwrap().sessions[0].id.clone();
    let activity = sessions.activity(&id).unwrap();
    assert_eq!(activity.usage.unwrap().total, Some(265));
    assert_eq!(activity.turns[0].usage.as_ref().unwrap().total, Some(120));
    assert_eq!(activity.turns[0].usage_source, "cumulative deltas");
    assert_eq!(activity.turns[1].usage_source, "response records");
    assert!(activity.turns[2].usage.is_none());
    assert_eq!(activity.turns[3].usage.as_ref().unwrap().total, Some(25));
    assert!(activity.notices.iter().any(|n| n.contains("reset")));
}

#[test]
fn a_turn_opens_only_its_own_bounded_conversation_and_rejects_a_different_snapshot() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let mut text = header();
    for (id, body) in [("t1", "First turn request"), ("t2", "Second turn request")] {
        text += &record(
            "event_msg",
            "2026-10-07T10:00:00Z",
            json!({"type":"task_started","turn_id":id}),
        );
        text += &record(
            "response_item",
            "2026-10-07T10:00:01Z",
            json!({"type":"message","role":"user","content":[{"type":"input_text","text":body}]}),
        );
        text += &record(
            "event_msg",
            "2026-10-07T10:00:10Z",
            json!({"type":"task_complete","turn_id":id,"duration_ms":10000}),
        );
    }
    fs::write(source.path().join("main.jsonl"), text).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.refresh(|_| true).unwrap();
    let id = sessions.catalog().unwrap().sessions[0].id.clone();
    let activity = sessions.activity(&id).unwrap();
    let context = sessions
        .activity_context(&id, &activity.fingerprint, "t2")
        .unwrap();
    assert_eq!(context.messages.len(), 1);
    assert_eq!(context.messages[0].text, "Second turn request");
    assert!(!context.stale);
    assert!(sessions
        .activity_context(&id, "old-snapshot", "t2")
        .is_err());
    assert!(sessions
        .activity_context(&id, &activity.fingerprint, "invented")
        .is_err());
}

#[test]
fn tools_pair_by_identity_count_once_and_keep_pending_and_overlapping_calls_distinct() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let mut text = header();
    text += &record(
        "event_msg",
        "2026-10-07T10:00:00Z",
        json!({"type":"task_started","turn_id":"t1"}),
    );
    let call = record(
        "response_item",
        "2026-10-07T10:00:01Z",
        json!({"type":"custom_tool_call","call_id":"c1","namespace":"functions","name":"exec","input":"await tools.web__run({}); await tools.exec_command({});"}),
    );
    text += &call;
    text += &call;
    text += &record(
        "response_item",
        "2026-10-07T10:00:02Z",
        json!({"type":"function_call","call_id":"c2","namespace":"collaboration","name":"spawn_agent","arguments":"{}"}),
    );
    text += &record(
        "response_item",
        "2026-10-07T10:00:03Z",
        json!({"type":"function_call","call_id":"pending","name":"unknown_tool","arguments":"{}"}),
    );
    text += &record(
        "response_item",
        "2026-10-07T10:00:05Z",
        json!({"type":"function_call_output","call_id":"c2","output":"worker ready"}),
    );
    let result = record(
        "response_item",
        "2026-10-07T10:00:06Z",
        json!({"type":"custom_tool_call_output","call_id":"c1","output":"A bounded tool result"}),
    );
    text += &result;
    text += &result;
    text += &record(
        "event_msg",
        "2026-10-07T10:00:07Z",
        json!({"type":"task_complete","turn_id":"t1","duration_ms":7000}),
    );
    fs::write(source.path().join("tools.jsonl"), &text).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.refresh(|_| true).unwrap();
    let id = sessions.catalog().unwrap().sessions[0].id.clone();
    let activity = sessions.activity(&id).unwrap();
    assert_eq!(activity.calls.len(), 3);
    assert_eq!(activity.turns[0].tool_calls, 3);
    assert_eq!(activity.calls[0].name, "functions.exec");
    assert_eq!(activity.calls[0].category, "Orchestration");
    assert_eq!(activity.calls[0].elapsed_ms, Some(5000.0));
    assert_eq!(activity.calls[1].elapsed_ms, Some(3000.0));
    assert!(activity.calls[2].completed.is_none());
    assert!(activity.calls[2].elapsed_ms.is_none());
    assert_eq!(activity.turns[0].elapsed_ms, Some(7000.0));
    let context = sessions
        .activity_call_context(&id, &activity.fingerprint, "c1")
        .unwrap();
    assert!(context.call.contains("await tools.web__run"));
    assert!(context.result.unwrap().contains("A bounded tool result"));
    assert!(sessions
        .activity_call_context(&id, "changed", "c1")
        .is_err());
    assert_eq!(
        fs::read_to_string(source.path().join("tools.jsonl")).unwrap(),
        text
    );
}

#[test]
fn an_output_recorded_before_its_call_keeps_its_first_source_location() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let mut text = header();
    for (time, payload) in [
        (
            "2026-10-07T10:00:01Z",
            json!({"type":"function_call_output","turn_id":"receipt","call_id":"c","output":"first result"}),
        ),
        (
            "2026-10-07T10:00:03Z",
            json!({"type":"function_call","turn_id":"caller","call_id":"c","namespace":"history","name":"read"}),
        ),
        (
            "2026-10-07T10:00:04Z",
            json!({"type":"function_call_output","turn_id":"receipt","call_id":"c","output":"duplicate result"}),
        ),
    ] {
        text.push_str(&record("response_item", time, payload));
    }
    fs::write(source.path().join("tools.jsonl"), text).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.refresh(|_| true).unwrap();
    let id = &sessions.catalog().unwrap().sessions[0].id;
    let activity = sessions.activity(id).unwrap();
    let [call] = activity.calls.as_slice() else {
        panic!("expected a single paired call")
    };
    assert_eq!(
        (call.turn_id.as_str(), call.category.as_str()),
        ("caller", "Context")
    );
    assert_eq!(call.elapsed_ms, None);
    assert_eq!(activity.turns[0].tool_calls, 0);
    assert_eq!(activity.turns[1].tool_calls, 1);
    let context = sessions
        .activity_call_context(id, &activity.fingerprint, "c")
        .unwrap();
    assert_eq!((context.call_line, context.result_line), (3, Some(2)));
    let result: Value = serde_json::from_str(context.result.as_deref().unwrap()).unwrap();
    assert_eq!(result["payload"]["output"], "first result");
}

#[test]
fn a_missing_intervening_counter_does_not_charge_canonical_usage_again_to_a_later_turn() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let mut text = header();
    for (turn, counters, canonical) in [
        ("a", vec![usage(0, 0, 0, 0), usage(80, 0, 20, 0)], None),
        ("b", vec![], Some(usage(30, 0, 10, 0))),
        ("c", vec![usage(160, 0, 40, 0)], None),
    ] {
        text += &record(
            "event_msg",
            "2026-10-07T10:00:00Z",
            json!({"type":"task_started","turn_id":turn}),
        );
        if let Some(tokens) = canonical {
            text += &response("middle", turn, tokens);
        }
        for tokens in counters {
            text += &record(
                "event_msg",
                "2026-10-07T10:00:01Z",
                json!({"type":"token_count","info":{"total_token_usage":tokens}}),
            );
        }
    }
    fs::write(source.path().join("gap.jsonl"), text).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.refresh(|_| true).unwrap();
    let id = sessions.catalog().unwrap().sessions[0].id.clone();
    let activity = sessions.activity(&id).unwrap();
    assert_eq!(activity.usage.unwrap().total, Some(140));
    assert!(activity.turns[2].usage.is_none());
    assert!(activity.notices.iter().any(|n| n.contains("crosses turns")));
}

#[test]
fn canonical_usage_after_a_counter_is_not_added_again_by_the_adjacent_turn() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let mut text = header();
    text += &record(
        "event_msg",
        "2026-10-07T10:00:00Z",
        json!({"type":"task_started","turn_id":"a"}),
    );
    text += &record(
        "event_msg",
        "2026-10-07T10:00:01Z",
        json!({"type":"token_count","info":{"total_token_usage":usage(0,0,0,0)}}),
    );
    text += &response("late-canonical", "a", usage(30, 0, 10, 0));
    text += &record(
        "event_msg",
        "2026-10-07T10:00:02Z",
        json!({"type":"task_started","turn_id":"b"}),
    );
    text += &record(
        "event_msg",
        "2026-10-07T10:00:03Z",
        json!({"type":"token_count","info":{"total_token_usage":usage(80,0,20,0)}}),
    );
    fs::write(source.path().join("adjacent.jsonl"), text).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.refresh(|_| true).unwrap();
    let id = sessions.catalog().unwrap().sessions[0].id.clone();
    let activity = sessions.activity(&id).unwrap();
    assert_eq!(activity.usage.unwrap().total, Some(40));
    assert!(activity.turns[1].usage.is_none());
    assert!(activity.notices.iter().any(|n| n.contains("crosses turns")));
}
