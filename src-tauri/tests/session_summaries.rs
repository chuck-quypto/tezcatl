use serde_json::json;
use std::{fs, sync::atomic::AtomicBool};
use tezcatl_lib::{
    extraction::{Extraction, Invocation, Runner},
    sessions::Sessions,
    vault::Error,
};

// Answers with the given sections, quoting the first owner message.
struct Summarizing(Vec<(&'static str, &'static str)>);
impl Runner for Summarizing {
    fn run(&self, input: &Invocation, _: &AtomicBool) -> Result<String, Error> {
        assert!(input.prompt.contains("one coding-agent session"));
        let hit = input
            .preview
            .excerpts
            .iter()
            .find(|hit| hit.role == "user")
            .unwrap();
        let sections = self
            .0
            .iter()
            .map(|(key, text)| json!({"key":key,"text":text}))
            .collect::<Vec<_>>();
        Ok(json!({"summary":"Parser work is half done.","items":[{"title":"Parser work","sections":sections,"evidence":[{"id":hit.id,"quote":"Build the parser"}]}]}).to_string())
    }
}

fn log(id: &str, text: &str) -> String {
    [
        json!({"type":"session_meta","timestamp":"2026-10-09T10:00:00Z","payload":{"id":id,"source":"vscode","cwd":"C:/fixture/project"}}),
        json!({"type":"response_item","timestamp":"2026-10-09T10:00:01Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":text}]}}),
        json!({"type":"response_item","timestamp":"2026-10-09T10:05:00Z","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"The tokenizer is done; the grammar is next."}]}}),
    ]
    .map(|value| format!("{value}\n"))
    .concat()
}

fn fixture() -> (
    tempfile::TempDir,
    tempfile::TempDir,
    Extraction,
    Vec<String>,
) {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::write(
        source.path().join("a.jsonl"),
        log("a", "Build the parser for the config files."),
    )
    .unwrap();
    fs::write(
        source.path().join("b.jsonl"),
        log("b", "Build the parser tests."),
    )
    .unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let mut ids = sessions
        .catalog()
        .unwrap()
        .sessions
        .into_iter()
        .map(|row| row.id)
        .collect::<Vec<_>>();
    ids.sort();
    let extraction = Extraction::new(data.path().into(), sessions).unwrap();
    (source, data, extraction, ids)
}

const GOOD: [(&str, &str); 3] = [
    ("did", "Started the config parser; the tokenizer is done."),
    ("state", "The grammar is not written yet."),
    ("next", "Write the grammar."),
];

#[test]
fn a_summary_covers_one_chat_with_three_quoted_sections_and_is_listed_for_today() {
    let (_source, _data, extraction, ids) = fixture();
    assert!(extraction.preview_summary(&ids[0]).is_ok());
    let preview = extraction.preview_summary(&ids[0]).unwrap();
    assert_eq!(preview.purpose, "summary");
    assert_eq!(preview.primary_id, ids[0]);
    assert_eq!(preview.sources.len(), 1);
    let result = extraction
        .generate_work(
            &preview.id,
            "fixture-model",
            &Summarizing(GOOD.to_vec()),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(result.purpose, "summary");
    assert_eq!(result.items.len(), 1);
    assert_eq!(result.items[0].sections.len(), 3);
    let summaries = extraction.session_summaries(&ids).unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].catalog_id, ids[0]);
    assert_eq!(summaries[0].result_id, result.id);
    assert_eq!(summaries[0].through, "2026-10-09T10:05:00Z");
    assert_eq!(summaries[0].sections[2].text, "Write the grammar.");
    // Rejected summaries are not shown.
    extraction
        .review_work_item(&result.id, result.revision, 0, "rejected")
        .unwrap();
    assert!(extraction.session_summaries(&ids).unwrap().is_empty());
}

#[test]
fn a_summary_must_have_exactly_the_three_sections() {
    let (_source, _data, extraction, ids) = fixture();
    let preview = extraction.preview_summary(&ids[0]).unwrap();
    let error = extraction
        .generate_work(
            &preview.id,
            "fixture-model",
            &Summarizing(GOOD[..2].to_vec()),
            &AtomicBool::new(false),
        )
        .unwrap_err()
        .message;
    assert!(error.contains("sections"), "{error}");
    assert!(extraction.session_summaries(&ids).unwrap().is_empty());
}

#[test]
fn legacy_summaries_use_the_frozen_chat_and_stay_hidden_after_a_newer_rejection() {
    let (_source, data, extraction, ids) = fixture();
    let preview = extraction.preview_summary(&ids[0]).unwrap();
    let generate = || {
        extraction
            .generate_work(
                &preview.id,
                "fixture-model",
                &Summarizing(GOOD.to_vec()),
                &AtomicBool::new(false),
            )
            .unwrap()
    };
    let older = generate();
    let db = rusqlite::Connection::open(data.path().join("insight-review.sqlite")).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE work_results SET value=json_remove(value,'$.subject','$.through') WHERE id=?1",
            [&older.id],
        )
        .unwrap(),
        1
    );
    let summaries = extraction.session_summaries(&ids).unwrap();
    let [legacy] = summaries.as_slice() else {
        panic!("expected the legacy summary")
    };
    assert_eq!(legacy.result_id, older.id);
    assert_eq!(legacy.catalog_id, ids[0]);
    assert_eq!(legacy.through, "2026-10-09T10:05:00Z");

    let newer = generate();
    extraction
        .review_work_item(&newer.id, newer.revision, 0, "rejected")
        .unwrap();
    assert!(extraction.session_summaries(&ids).unwrap().is_empty());
    assert_eq!(
        extraction.work_result(&older.id).unwrap().items[0].state,
        "pending"
    );
}
