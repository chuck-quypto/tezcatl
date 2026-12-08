use serde_json::json;
use std::fs;
use tezcatl_lib::{extraction::Extraction, sessions::Sessions};

const DAY: i64 = 86_400;
// 2026-10-20T00:00:00Z
const NOW: i64 = 1_792_454_400;

fn log(id: &str, day: &str, project: &str, turns: &[(&str, &str)]) -> String {
    let day = if day.contains('-') {
        day.to_owned()
    } else {
        format!("2026-10-{day}")
    };
    let mut lines = vec![
        json!({"type":"session_meta","timestamp":format!("{day}T10:00:00Z"),"payload":{"id":id,"source":"cli","cwd":project}}),
    ];
    for (at, (role, text)) in turns.iter().enumerate() {
        let kind = if *role == "user" {
            "input_text"
        } else {
            "output_text"
        };
        lines.push(json!({"type":"response_item","timestamp":format!("{day}T10:{:02}:00Z", at + 1),"payload":{"type":"message","role":role,"content":[{"type":kind,"text":text}]}}));
    }
    lines.iter().map(|value| format!("{value}\n")).collect()
}

fn fixture(logs: &[(&str, String)]) -> (tempfile::TempDir, tempfile::TempDir, Extraction) {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    for (name, text) in logs {
        fs::write(source.path().join(name), text).unwrap();
    }
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let extraction = Extraction::new(data.path().into(), sessions).unwrap();
    (source, data, extraction)
}

fn roadblocks() -> Vec<(&'static str, String)> {
    vec![
        ("a.jsonl", log("a", "10", "C:/work/alpha", &[
            ("user", "Ship the release notes."),
            ("assistant", "You'll need to approve the permission prompt in the other thread, then type allow."),
            ("user", "Are you still waiting on me?"),
        ])),
        ("b.jsonl", log("b", "14", "C:/work/beta", &[
            ("user", "Merge the fix."),
            ("assistant", "Please run this one-liner in PowerShell to grant access."),
        ])),
        ("c.jsonl", log("c", "15", "C:/work/beta", &[
            ("user", "Use the existing dialog."),
            ("user", "No, that's the wrong branch."),
        ])),
    ]
}

#[test]
fn recurring_corrections_become_a_ranked_pattern_with_evidence_and_a_root_cause_prompt() {
    let (_source, _data, extraction) = fixture(&roadblocks());
    let patterns = extraction.lesson_patterns(NOW).unwrap();
    let first = &patterns[0];
    assert_eq!(first.topic, "handoffs");
    assert_eq!(first.count, 3);
    assert_eq!(first.sessions, 2);
    assert_eq!(first.projects, ["alpha", "beta"]);
    assert_eq!(first.waits, 3);
    assert!(first.signals.iter().any(|s| s.quote.contains("one-liner")));
    assert_eq!(first.suggested_fix, "session");
    assert!(first.prompt.contains("root cause"));
    assert!(first.prompt.contains("one-liner"));
    // A correction seen once, in one chat on one day, is not a pattern yet.
    assert!(patterns.iter().all(|p| p.topic != "git"));
    // Ordinary requests are not corrections.
    assert!(patterns
        .iter()
        .flat_map(|p| &p.signals)
        .all(|s| !s.quote.contains("Ship the release")));
}

#[test]
fn an_adopted_fix_is_watched_and_escalated_when_the_pattern_comes_back() {
    let mut logs = roadblocks();
    let (source, data, extraction) = fixture(&logs);
    let adopted = NOW - 3 * DAY;
    extraction
        .set_lesson_pattern(
            "handoffs",
            "watching",
            "rule",
            "Rule in AGENTS.md",
            None,
            adopted,
        )
        .unwrap();
    let watched = extraction.lesson_patterns(NOW).unwrap();
    let pattern = watched.iter().find(|p| p.topic == "handoffs").unwrap();
    assert_eq!(pattern.state.state, "watching");
    assert_eq!(pattern.verdict.as_deref(), Some("tooEarly"));
    assert_eq!(pattern.suggested_fix, "rule");

    // Three weeks on, the hand-offs kept coming at the same rate.
    let later = adopted + 21 * DAY;
    for (at, day) in ["19", "22", "25", "28", "31"].iter().enumerate() {
        logs.push((
            Box::leak(format!("late{at}.jsonl").into_boxed_str()),
            log(
                &format!("late{at}"),
                day,
                "C:/work/alpha",
                &[(
                    "assistant",
                    "You'll need to paste the token into the terminal.",
                )],
            ),
        ));
    }
    for (name, text) in &logs {
        fs::write(source.path().join(name), text).unwrap();
    }
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.scan(|_| true).unwrap();
    let extraction = Extraction::new(data.path().into(), sessions).unwrap();
    let pattern = extraction
        .lesson_patterns(later)
        .unwrap()
        .into_iter()
        .find(|p| p.topic == "handoffs")
        .unwrap();
    assert_eq!(pattern.verdict.as_deref(), Some("notWorking"));
    assert_eq!(pattern.suggested_fix, "session");

    // Moving to a root-cause session keeps the rule and its verdict in the history.
    let next = extraction
        .set_lesson_pattern("handoffs", "watching", "session", "", None, later)
        .unwrap();
    assert_eq!(next.history.len(), 1);
    assert_eq!(next.history[0].fix, "rule");
    assert_eq!(next.history[0].verdict, "notWorking");
    let pattern = extraction
        .lesson_patterns(later)
        .unwrap()
        .into_iter()
        .find(|p| p.topic == "handoffs")
        .unwrap();
    assert!(pattern.prompt.contains("Already tried: a written rule"));
}

#[test]
fn snoozed_patterns_stay_hidden_until_their_time_and_wont_fix_sinks_to_the_end() {
    let (_source, _data, extraction) = fixture(&roadblocks());
    extraction
        .set_lesson_pattern("handoffs", "snoozed", "", "", Some(NOW + 7 * DAY), NOW)
        .unwrap();
    assert!(extraction
        .lesson_patterns(NOW)
        .unwrap()
        .iter()
        .all(|p| p.topic != "handoffs"));
    assert!(extraction
        .lesson_patterns(NOW + 8 * DAY)
        .unwrap()
        .iter()
        .any(|p| p.topic == "handoffs"));
    extraction
        .set_lesson_pattern("handoffs", "wontfix", "", "Needed for signing", None, NOW)
        .unwrap();
    let patterns = extraction.lesson_patterns(NOW).unwrap();
    assert_eq!(patterns.last().unwrap().topic, "handoffs");
    assert!(extraction
        .set_lesson_pattern("handoffs", "watching", "", "", None, NOW)
        .is_err());
    assert!(extraction
        .set_lesson_pattern("nope", "open", "", "", None, NOW)
        .is_err());
}

#[test]
fn a_long_watched_fix_keeps_the_baseline_it_was_adopted_against() {
    let mut logs = roadblocks();
    let (source, data, extraction) = fixture(&logs);
    let state = extraction
        .set_lesson_pattern("handoffs", "watching", "rule", "", None, NOW)
        .unwrap();
    assert_eq!(state.baseline, Some(3));
    // Seventy days on, the pre-adoption signals are outside the 60-day window, and the
    // pattern came back once.
    logs.push((
        "late.jsonl",
        log(
            "late",
            "2026-12-20",
            "C:/work/alpha",
            &[(
                "assistant",
                "You'll need to paste the token into the terminal.",
            )],
        ),
    ));
    for (name, text) in &logs {
        fs::write(source.path().join(name), text).unwrap();
    }
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.scan(|_| true).unwrap();
    let extraction = Extraction::new(data.path().into(), sessions).unwrap();
    let pattern = extraction
        .lesson_patterns(NOW + 70 * DAY)
        .unwrap()
        .into_iter()
        .find(|p| p.topic == "handoffs")
        .expect("a watched pattern stays listed");
    assert_eq!(pattern.before, 3);
    assert_eq!(pattern.after, 1);
    assert_eq!(pattern.verdict.as_deref(), Some("working"));
}
