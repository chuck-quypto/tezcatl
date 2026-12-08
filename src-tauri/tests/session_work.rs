use serde_json::json;
use std::fs;
use std::sync::atomic::AtomicBool;
use tezcatl_lib::{extraction::Extraction, sessions::Sessions};
use tezcatl_lib::{
    extraction::{Invocation, Runner},
    vault::Error,
};

struct DevelopmentRunner;
impl Runner for DevelopmentRunner {
    fn run(&self, input: &Invocation, _: &AtomicBool) -> Result<String, Error> {
        let hit = input
            .preview
            .excerpts
            .iter()
            .find(|hit| hit.text == "Keep this change scoped to the review screen.")
            .unwrap();
        Ok(json!({"summary":"One package prepared.","items":[{"title":"Build reviewed lessons","sections":[
            {"key":"outcome","text":"Review recurring corrections."},
            {"key":"scope","text":"Keep the existing editor."},
            {"key":"context","text":"Prior completion is assistant-reported."},
            {"key":"prompt","text":"Implement the reviewed lessons screen."},
            {"key":"model","text":"Use the configured model."},
            {"key":"acceptance","text":"Approve and copy one candidate."},
            {"key":"open","text":"Owner usefulness remains unassessed."}
        ],"evidence":[{"id":hit.id,"quote":hit.text}]}]}).to_string())
    }
}

fn log(id: &str, day: &str, correction: &str) -> String {
    [
        json!({"type":"session_meta","timestamp":format!("2026-10-{day}T10:00:00Z"),"payload":{"id":id,"source":"cli","cwd":"C:/fixture/project"}}),
        json!({"type":"response_item","timestamp":format!("2026-10-{day}T10:00:01Z"),"payload":{"type":"message","role":"user","content":[{"type":"input_text","text":correction}]}}),
        json!({"type":"response_item","timestamp":format!("2026-10-{day}T10:00:02Z"),"payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"I report that the previous slice is complete."}]}}),
        json!({"type":"response_item","payload":{"type":"function_call_output","output":"PRIVATE_TOOL_BODY"}}),
    ].map(|value| format!("{value}\n")).concat()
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
        source.path().join("current.jsonl"),
        log(
            "current",
            "07",
            "Keep this change scoped to the review screen.",
        ),
    )
    .unwrap();
    fs::write(
        source.path().join("earlier.jsonl"),
        log("earlier", "06", "Correction: preserve the existing editor."),
    )
    .unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let catalog = sessions.catalog().unwrap();
    let ids = ["current.jsonl", "earlier.jsonl"]
        .map(|path| {
            catalog
                .sessions
                .iter()
                .find(|row| row.path == path)
                .unwrap()
                .id
                .clone()
        })
        .to_vec();
    let extraction = Extraction::new(data.path().into(), sessions).unwrap();
    (source, data, extraction, ids)
}

#[test]
fn development_preview_freezes_the_agreed_plan_primary_and_messages_across_restart() {
    let (source, data, extraction, ids) = fixture();
    let original = fs::read(source.path().join("current.jsonl")).unwrap();
    let preview = extraction
        .preview_development(
            &ids,
            "Build the reviewed lessons screen.",
            "Use the configured model.",
        )
        .unwrap();
    assert_eq!(preview.primary_id, ids[0]);
    assert_eq!(preview.brief, "Build the reviewed lessons screen.");
    assert_eq!(preview.sources.len(), 2);
    assert!(!preview.prompt.contains("PRIVATE_TOOL_BODY"));
    assert!(preview
        .prompt
        .contains("Keep this change scoped to the review screen."));
    let changed = extraction
        .preview_development(
            &ids,
            "Only plan the lessons screen.",
            "Use the configured model.",
        )
        .unwrap();
    assert_ne!(preview.id, changed.id);
    let restarted = Extraction::new(
        data.path().into(),
        Sessions::new(data.path().into()).unwrap(),
    )
    .unwrap();
    assert_eq!(
        restarted.work_input(&preview.id).unwrap().brief,
        "Build the reviewed lessons screen."
    );
    assert_eq!(
        fs::read(source.path().join("current.jsonl")).unwrap(),
        original
    );
    assert!(extraction.preview_development(&ids, "  ", "").is_err());
    assert!(extraction
        .preview_development(&[ids[0].clone(), ids[0].clone()], "Plan", "")
        .is_err());
}

#[test]
fn development_package_requires_current_approval_and_retains_original_after_edit_and_restart() {
    let (_source, data, extraction, ids) = fixture();
    let input = extraction
        .preview_development(&ids, "Build the reviewed lessons screen.", "")
        .unwrap();
    let generated = extraction
        .generate_work(
            &input.id,
            "fixture",
            &DevelopmentRunner,
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(generated.items[0].state, "pending");
    assert!(extraction
        .work_markdown(&generated.id, generated.revision, 0)
        .is_err());
    let approved = extraction
        .review_work_item(&generated.id, generated.revision, 0, "approved")
        .unwrap();
    let markdown = extraction
        .work_markdown(&approved.id, approved.revision, 0)
        .unwrap();
    assert!(markdown.contains("Build the reviewed lessons screen."));
    assert!(markdown.contains("Implement the reviewed lessons screen."));
    assert!(markdown.contains("current.jsonl:2"));
    let mut content = approved.items[0].original.clone();
    content.title = "Owner's revised package".into();
    content.sections[0].text = "Show only project-scoped candidates.".into();
    let edited = extraction
        .save_work_item(&approved.id, approved.revision, 0, content.clone())
        .unwrap();
    assert!(edited.items[0].owner_edited);
    assert_eq!(edited.items[0].state, "pending");
    assert_eq!(edited.items[0].original.title, "Build reviewed lessons");
    assert!(extraction
        .work_markdown(&approved.id, approved.revision, 0)
        .is_err());
    assert!(extraction
        .save_work_item(&approved.id, approved.revision, 0, content)
        .is_err());
    let restarted = Extraction::new(
        data.path().into(),
        Sessions::new(data.path().into()).unwrap(),
    )
    .unwrap();
    assert_eq!(
        restarted.work_result(&edited.id).unwrap().items[0].title,
        "Owner's revised package"
    );
    assert_eq!(restarted.work_results("development").unwrap().len(), 1);
    let rejected = restarted
        .review_work_item(&edited.id, edited.revision, 0, "rejected")
        .unwrap();
    assert!(restarted
        .work_markdown(&rejected.id, rejected.revision, 0)
        .is_err());
}

#[test]
fn lessons_preview_requires_distinct_chats_from_one_known_project() {
    let (source, _data, extraction, ids) = fixture();
    let preview = extraction
        .preview_lessons(&ids, "Find repeated owner corrections.")
        .unwrap();
    assert_eq!(preview.purpose, "lessons");
    assert_eq!(preview.sources.len(), 2);
    assert!(preview
        .prompt
        .contains("Correction: preserve the existing editor."));
    assert!(extraction.preview_lessons(&ids[..1], "").is_err());
    fs::write(
        source.path().join("elsewhere.jsonl"),
        log("elsewhere", "05", "Keep the scope small.")
            .replace("C:/fixture/project", "C:/different/project"),
    )
    .unwrap();
    let sessions = Sessions::new(_data.path().into()).unwrap();
    sessions.scan(|_| true).unwrap();
    let foreign = sessions
        .catalog()
        .unwrap()
        .sessions
        .into_iter()
        .find(|s| s.path == "elsewhere.jsonl")
        .unwrap();
    assert!(extraction
        .preview_lessons(&[ids[0].clone(), foreign.id], "")
        .unwrap_err()
        .message
        .contains("same project"));
}

struct LessonsRunner;
impl Runner for LessonsRunner {
    fn run(&self, input: &Invocation, _: &AtomicBool) -> Result<String, Error> {
        let owner = input
            .preview
            .excerpts
            .iter()
            .filter(|hit| hit.role == "user")
            .collect::<Vec<_>>();
        let evidence = owner
            .iter()
            .map(|hit| json!({"id":hit.id,"quote":hit.text}))
            .collect::<Vec<_>>();
        Ok(json!({"summary":"Two reviewable candidates.","items":[
            {"title":"Preserve existing scope","sections":[
                {"key":"pattern","text":"The owner repeatedly limits changes."},
                {"key":"scope","text":"This Tezcatl project only."},
                {"key":"wording","text":"Keep changes scoped and preserve the editor."},
                {"key":"destination","text":"Project guidance, if adopted."},
                {"key":"conflicts","text":"Broader redesign requires a separate owner decision."}
            ],"evidence":evidence},
            {"title":"Review before broadening","sections":[
                {"key":"pattern","text":"Owner interventions constrain scope."},
                {"key":"scope","text":"Review workflow changes."},
                {"key":"wording","text":"Discuss scope before expanding a slice."},
                {"key":"destination","text":"Project guidance, if adopted."},
                {"key":"conflicts","text":"Interpretation remains open to owner review."}
            ],"evidence":evidence}
        ]})
        .to_string())
    }
}

#[test]
fn recurring_lessons_keep_conflicts_and_independent_review_across_restart() {
    let (_source, data, extraction, ids) = fixture();
    let input = extraction
        .preview_lessons(&ids, "Scope corrections")
        .unwrap();
    let result = extraction
        .generate_work(
            &input.id,
            "fixture",
            &LessonsRunner,
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(result.items.len(), 2);
    let approved = extraction
        .review_work_item(&result.id, result.revision, 0, "approved")
        .unwrap();
    let rejected = extraction
        .review_work_item(&result.id, approved.revision, 1, "rejected")
        .unwrap();
    let markdown = extraction
        .work_markdown(&result.id, rejected.revision, 0)
        .unwrap();
    assert!(markdown.contains("Keep changes scoped and preserve the editor."));
    assert!(markdown.contains("Broader redesign requires a separate owner decision."));
    assert!(markdown.contains("earlier.jsonl:2"));
    assert!(markdown.contains("current.jsonl:2"));
    assert!(extraction
        .work_markdown(&result.id, rejected.revision, 1)
        .is_err());
    let restarted = Extraction::new(
        data.path().into(),
        Sessions::new(data.path().into()).unwrap(),
    )
    .unwrap();
    let saved = restarted.work_results("lessons").unwrap().remove(0);
    assert_eq!(saved.items[0].state, "approved");
    assert_eq!(saved.items[1].state, "rejected");
    let mut changed = saved.items[0].original.clone();
    changed.sections[2].text = "Owner-revised guidance.".into();
    let edited = restarted
        .save_work_item(&saved.id, saved.revision, 0, changed)
        .unwrap();
    assert_eq!(edited.items[0].state, "pending");
    assert_eq!(edited.items[1].state, "rejected");
    assert_eq!(
        edited.items[0].original.sections[2].text,
        "Keep changes scoped and preserve the editor."
    );
}

struct UnsupportedLesson(&'static str);
impl Runner for UnsupportedLesson {
    fn run(&self, input: &Invocation, cancel: &AtomicBool) -> Result<String, Error> {
        let mut answer: serde_json::Value =
            serde_json::from_str(&LessonsRunner.run(input, cancel)?).unwrap();
        for item in answer["items"].as_array_mut().unwrap() {
            match self.0 {
                "assistant" => {
                    let hit = input
                        .preview
                        .excerpts
                        .iter()
                        .find(|h| h.role == "assistant")
                        .unwrap();
                    item["evidence"][0] = json!({"id":hit.id,"quote":hit.text});
                }
                "one-chat" => item["evidence"][1] = item["evidence"][0].clone(),
                "invented" => item["evidence"][0]["id"] = json!("not-in-the-input"),
                "nonliteral" => item["evidence"][0]["quote"] = json!("Never stated by this owner."),
                _ => unreachable!(),
            }
        }
        Ok(answer.to_string())
    }
}

#[test]
fn lessons_refuse_assistant_invented_or_repeated_support_without_saving_a_result() {
    let (source, data, extraction, ids) = fixture();
    let input = extraction.preview_lessons(&ids, "").unwrap();
    for kind in ["assistant", "one-chat", "invented", "nonliteral"] {
        assert!(
            extraction
                .generate_work(
                    &input.id,
                    "fixture",
                    &UnsupportedLesson(kind),
                    &AtomicBool::new(false)
                )
                .is_err(),
            "accepted {kind}"
        );
        assert!(extraction.work_results("lessons").unwrap().is_empty());
    }
    fs::write(
        source.path().join("earlier.jsonl"),
        log(
            "earlier",
            "06",
            " KEEP   this change scoped to the REVIEW screen. ",
        ),
    )
    .unwrap();
    Sessions::new(data.path().into())
        .unwrap()
        .scan(|_| true)
        .unwrap();
    let copied = extraction.preview_lessons(&ids, "").unwrap();
    assert!(extraction
        .generate_work(
            &copied.id,
            "fixture",
            &LessonsRunner,
            &AtomicBool::new(false)
        )
        .is_err());
    assert!(extraction.work_results("lessons").unwrap().is_empty());
}

struct NoFindings;
impl Runner for NoFindings {
    fn run(&self, _: &Invocation, _: &AtomicBool) -> Result<String, Error> {
        Ok(r#"{"summary":"No recurring owner correction was established in these chats.","items":[]}"#.into())
    }
}

struct CroppedCopy;
impl Runner for CroppedCopy {
    fn run(&self, input: &Invocation, cancel: &AtomicBool) -> Result<String, Error> {
        let mut answer: serde_json::Value =
            serde_json::from_str(&LessonsRunner.run(input, cancel)?).unwrap();
        for item in answer["items"].as_array_mut().unwrap() {
            for reference in item["evidence"].as_array_mut().unwrap() {
                let quoted = reference["quote"].as_str().unwrap();
                reference["quote"] = json!(if quoted.contains("preserve existing evidence") {
                    if quoted.starts_with("Earlier guidance") {
                        "small and preserve existing evidence"
                    } else {
                        "Keep edits small and preserve"
                    }
                } else if quoted.starts_with("Earlier guidance") {
                    "Keep edits small"
                } else {
                    "Keep edits small."
                });
            }
        }
        Ok(answer.to_string())
    }
}

#[test]
fn cropped_copies_with_different_wrappers_do_not_establish_recurrence() {
    let (source, data, extraction, ids) = fixture();
    fs::write(
        source.path().join("current.jsonl"),
        log("current", "07", "Keep edits small. Also run tests."),
    )
    .unwrap();
    fs::write(
        source.path().join("earlier.jsonl"),
        log("earlier", "06", "Earlier guidance: Keep edits small."),
    )
    .unwrap();
    Sessions::new(data.path().into())
        .unwrap()
        .scan(|_| true)
        .unwrap();
    let input = extraction.preview_lessons(&ids, "").unwrap();
    assert!(extraction
        .generate_work(&input.id, "fixture", &CroppedCopy, &AtomicBool::new(false))
        .is_err());
    assert!(extraction.work_results("lessons").unwrap().is_empty());
    fs::write(
        source.path().join("current.jsonl"),
        log(
            "current",
            "07",
            "Keep edits small and preserve existing evidence. Also run tests.",
        ),
    )
    .unwrap();
    fs::write(
        source.path().join("earlier.jsonl"),
        log(
            "earlier",
            "06",
            "Earlier guidance: Keep edits small and preserve existing evidence.",
        ),
    )
    .unwrap();
    Sessions::new(data.path().into())
        .unwrap()
        .scan(|_| true)
        .unwrap();
    let overlapping = extraction.preview_lessons(&ids, "").unwrap();
    assert!(extraction
        .generate_work(
            &overlapping.id,
            "fixture",
            &CroppedCopy,
            &AtomicBool::new(false)
        )
        .is_err());
    assert!(extraction.work_results("lessons").unwrap().is_empty());
}

#[test]
fn no_findings_are_saved_and_changed_or_cancelled_input_creates_no_result() {
    let (source, data, extraction, ids) = fixture();
    let input = extraction.preview_lessons(&ids, "").unwrap();
    let result = extraction
        .generate_work(&input.id, "fixture", &NoFindings, &AtomicBool::new(false))
        .unwrap();
    assert!(result.items.is_empty());
    let restarted = Extraction::new(
        data.path().into(),
        Sessions::new(data.path().into()).unwrap(),
    )
    .unwrap();
    assert_eq!(
        restarted.work_results("lessons").unwrap()[0].summary,
        "No recurring owner correction was established in these chats."
    );
    assert!(restarted
        .generate_work(&input.id, "fixture", &NoFindings, &AtomicBool::new(true))
        .is_err());
    fs::write(
        source.path().join("current.jsonl"),
        log("current", "07", "An edited historical owner message."),
    )
    .unwrap();
    assert!(restarted
        .generate_work(&input.id, "fixture", &NoFindings, &AtomicBool::new(false))
        .is_err());
    assert_eq!(restarted.work_results("lessons").unwrap().len(), 1);
    assert!(restarted
        .work_markdown(&result.id, result.revision, 0)
        .is_err());
}

#[test]
fn decisions_needed_carry_owner_answers_and_tell_the_agent_to_ask_about_the_rest() {
    let (_source, _data, extraction, ids) = fixture();
    let input = extraction
        .preview_development(&ids, "Build the reviewed lessons screen.", "")
        .unwrap();
    assert!(input.prompt.contains("recommended answer"));
    let generated = extraction
        .generate_work(
            &input.id,
            "fixture",
            &DevelopmentRunner,
            &AtomicBool::new(false),
        )
        .unwrap();
    let approved = extraction
        .review_work_item(&generated.id, generated.revision, 0, "approved")
        .unwrap();
    let unanswered = extraction
        .work_markdown(&approved.id, approved.revision, 0)
        .unwrap();
    assert!(
        unanswered.contains("\n## Decisions needed\n"),
        "{unanswered}"
    );
    assert!(unanswered.contains("ask the owner"), "{unanswered}");
    assert!(!unanswered.contains("Owner's answers"));
    // Answering changes the package, so it needs approval again.
    let answered = extraction
        .save_work_answers(&approved.id, approved.revision, 0, "1. Yes, keep SQLite.")
        .unwrap();
    assert_eq!(answered.items[0].state, "pending");
    assert_eq!(answered.items[0].answers, "1. Yes, keep SQLite.");
    let approved = extraction
        .review_work_item(&answered.id, answered.revision, 0, "approved")
        .unwrap();
    let markdown = extraction
        .work_markdown(&approved.id, approved.revision, 0)
        .unwrap();
    assert!(
        markdown.contains("### Owner's answers\n\n1. Yes, keep SQLite.\n"),
        "{markdown}"
    );
    assert!(markdown.find("Owner's answers").unwrap() < markdown.find("## Provenance").unwrap());
    assert!(extraction
        .save_work_answers(&approved.id, approved.revision, 0, &"x".repeat(12_001))
        .is_err());
    // With nothing undecided and no answers, there is nothing to ask about.
    let mut content = approved.items[0].original.clone();
    content.sections.last_mut().unwrap().text = "None.".into();
    let none = extraction
        .save_work_answers(&approved.id, approved.revision, 0, "")
        .unwrap();
    let none = extraction
        .save_work_item(&none.id, none.revision, 0, content)
        .unwrap();
    let none = extraction
        .review_work_item(&none.id, none.revision, 0, "approved")
        .unwrap();
    let markdown = extraction
        .work_markdown(&none.id, none.revision, 0)
        .unwrap();
    assert!(!markdown.contains("ask the owner"), "{markdown}");
}
