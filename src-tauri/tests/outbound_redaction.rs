use serde_json::json;
use std::{cell::RefCell, fs, sync::atomic::AtomicBool};
use tezcatl_lib::{
    extraction::{Extraction, Invocation, Runner},
    sessions::{Hit, Sessions},
    vault::Error,
};

const MASK: &str = "[REDACTED:github-token]";

// Assembled at runtime so no literal token sits in the repository.
fn secret() -> String {
    format!("gh{}_{}", 'p', "c".repeat(36))
}

fn log(id: &str) -> String {
    let mut text = format!(
        "{}\n",
        json!({"type":"session_meta","timestamp":"2026-10-09T10:00:00Z","payload":{"id":id,"source":"cli","cwd":"C:/fixture/project"}})
    );
    for (role, body, at) in [
        (
            "user",
            format!("Deploy with token {} and keep the editor.", secret()),
            "2026-10-09T10:00:01Z",
        ),
        (
            "assistant",
            "Understood; the editor stays.".to_owned(),
            "2026-10-09T10:00:02Z",
        ),
    ] {
        text.push_str(&format!(
            "{}\n",
            json!({"type":"response_item","timestamp":at,"payload":{"type":"message","role":role,"phase":if role == "assistant" {Some("final_answer")} else {None},"content":[{"type":"text","text":body}]}})
        ));
    }
    text
}

struct Fixture {
    _source: tempfile::TempDir,
    data: tempfile::TempDir,
    sessions: Sessions,
    extraction: Extraction,
    chat: String,
}
fn fixture() -> Fixture {
    fixture_with_log(&log("masked-fixture"))
}

fn fixture_with_log(log: &str) -> Fixture {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::write(source.path().join("main.jsonl"), log).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let chat = sessions.catalog().unwrap().sessions.remove(0).id;
    let extraction = Extraction::new(data.path().into(), sessions.clone()).unwrap();
    Fixture {
        _source: source,
        data,
        sessions,
        extraction,
        chat,
    }
}
impl Fixture {
    fn tamper(&self, table: &str, id: &str, change: &str) {
        let db =
            rusqlite::Connection::open(self.data.path().join("insight-review.sqlite")).unwrap();
        let changed = db
            .execute(
                &format!("UPDATE {table} SET value={change} WHERE id=?1"),
                [id],
            )
            .unwrap();
        assert_eq!(changed, 1);
    }
}

// Records every request and answers by quoting the first excerpt containing a mask.
#[derive(Default)]
struct Recording {
    prompts: RefCell<Vec<String>>,
    quote_secret: bool,
}
impl Runner for Recording {
    fn run(&self, input: &Invocation, _: &AtomicBool) -> Result<String, Error> {
        self.prompts.borrow_mut().push(input.prompt.clone());
        let hit = input
            .preview
            .excerpts
            .iter()
            .find(|hit| hit.text.contains(MASK))
            .expect("an excerpt carries the mask");
        let quote = if self.quote_secret {
            hit.text.replace(MASK, &secret())
        } else {
            hit.text.clone()
        };
        let evidence = json!([{"id":hit.id,"quote":quote}]);
        let handoff = ["objective", "state", "decisions", "constraints", "open", "next"]
            .iter()
            .map(|key| if *key == "objective" {
                json!({"key":key,"text":"Keep the editor.","assessment":"supported","explanation":"Owner request.","evidence":evidence})
            } else {
                json!({"key":key,"text":"","assessment":"not_established","explanation":"Not recorded.","evidence":[]})
            })
            .collect::<Vec<_>>();
        let development = [
            "outcome",
            "scope",
            "context",
            "prompt",
            "model",
            "acceptance",
            "open",
        ]
        .iter()
        .map(|key| json!({"key":key,"text":"Keep the editor."}))
        .collect::<Vec<_>>();
        Ok(match input.contract {
            tezcatl_lib::extraction::OutputContract::Insights => json!({"proposals":[{"category":"observation","title":"Editor stays","body":"The owner keeps the editor.","evidence":evidence}]}),
            tezcatl_lib::extraction::OutputContract::Handoff => json!({"title":"Keep the editor","sections":handoff}),
            _ => json!({"summary":"One package prepared.","items":[{"title":"Keep the editor","sections":development,"evidence":evidence}]}),
        }
        .to_string())
    }
}
impl Recording {
    fn assert_sent_no_secret(&self) {
        let prompts = self.prompts.borrow();
        assert!(!prompts.is_empty());
        for prompt in prompts.iter() {
            assert!(!prompt.contains(&secret()));
            assert!(prompt.contains(MASK));
        }
    }
}
struct MustNotRun;
impl Runner for MustNotRun {
    fn run(&self, _: &Invocation, _: &AtomicBool) -> Result<String, Error> {
        panic!("this request must never be sent")
    }
}

#[test]
fn generation_only_sends_validated_transcript_metadata() {
    let value = "fixture-metadata-42";
    let overlong = format!("{} {}", "a".repeat(250), secret());
    for id in [format!("password={value}"), overlong] {
        let log = log(&id)
            .replace("2026-10-09T10:00:01Z", &format!("password={value}"))
            .replace(
                "final_answer",
                &format!("https://fixture.invalid/?sig={value}"),
            );
        let fixture = fixture_with_log(&log);
        let selected = std::slice::from_ref(&fixture.chat);
        let handoff = fixture
            .extraction
            .preview_handoff_generation(selected)
            .unwrap();
        let work = fixture
            .extraction
            .preview_development(selected, "Keep the editor.", "")
            .unwrap();
        for (prompt, source) in [
            (&handoff.prompt, &handoff.sources[0]),
            (&work.prompt, &work.sources[0]),
        ] {
            assert!(!prompt.contains(value));
            assert!(!prompt.contains("ghp_c"));
            assert!(source.messages[0].evidence.timestamp.is_empty());
            assert_eq!(
                source.messages[1].evidence.timestamp,
                "2026-10-09T10:00:02Z"
            );
            assert!(source.messages[1].phase.is_empty());
        }
        let runner = Recording::default();
        let cancel = AtomicBool::new(false);
        fixture
            .extraction
            .generate_handoff(&handoff.id, "fixture-model", &runner, &cancel)
            .unwrap();
        fixture
            .extraction
            .generate_work(&work.id, "fixture-model", &runner, &cancel)
            .unwrap();
        runner.assert_sent_no_secret();
        assert_eq!(
            runner.prompts.borrow().as_slice(),
            [handoff.prompt, work.prompt]
        );
    }
}

#[test]
fn saved_requests_with_a_secret_assignment_or_signed_query_are_refused() {
    let fixture = fixture();
    let selected = std::slice::from_ref(&fixture.chat);
    let handoff = fixture
        .extraction
        .preview_handoff_generation(selected)
        .unwrap();
    let work = fixture
        .extraction
        .preview_development(selected, "Keep the editor.", "")
        .unwrap();
    let cancel = AtomicBool::new(false);
    for text in [
        "prefix\npassword=fixture-password-42",
        "https://fixture.invalid/?sig=fixture-signature-42",
    ] {
        let replacement = format!("json_set(value,'$.prompt','{}')", json!({ "note": text }));
        fixture.tamper("handoff_inputs", &handoff.id, &replacement);
        fixture.tamper("work_inputs", &work.id, &replacement);
        let handoff_error = fixture
            .extraction
            .generate_handoff(&handoff.id, "fixture-model", &MustNotRun, &cancel)
            .unwrap_err();
        let work_error = fixture
            .extraction
            .generate_work(&work.id, "fixture-model", &MustNotRun, &cancel)
            .unwrap_err();
        for error in [handoff_error, work_error] {
            assert!(error.message.contains("secret value"), "{}", error.message);
            assert!(
                error.message.contains("nothing was sent"),
                "{}",
                error.message
            );
        }
    }
}

#[test]
fn a_handoff_request_and_its_evidence_carry_masks_not_secrets() {
    let fixture = fixture();
    let preview = fixture
        .extraction
        .preview_handoff_generation(std::slice::from_ref(&fixture.chat))
        .unwrap();
    let source = &preview.sources[0];
    assert!(!preview.prompt.contains(&secret()));
    assert!(!source.title.contains(&secret()));
    assert!(source.messages[0].evidence.text.contains(MASK));
    assert_eq!(source.messages[1].phase, "final_answer");
    assert!(source
        .masked
        .get("github-token")
        .is_some_and(|count| *count >= 1));
    assert!(preview
        .masking
        .as_deref()
        .is_some_and(|notice| notice.starts_with("Masked before sending: GitHub token")));
    assert!(
        source
            .notices
            .iter()
            .any(|notice| notice.starts_with("Masked before sending: GitHub token")),
        "{:?}",
        source.notices
    );
    let runner = Recording::default();
    let draft = fixture
        .extraction
        .generate_handoff(
            &preview.id,
            "fixture-model",
            &runner,
            &AtomicBool::new(false),
        )
        .unwrap();
    runner.assert_sent_no_secret();
    assert!(draft.excerpts.iter().any(|hit| hit.text.contains(MASK)));
    // Opening retained evidence shows the local source, not a stale snapshot.
    let opened = fixture
        .extraction
        .open_handoff_evidence(&draft.id, 0)
        .unwrap();
    assert!(!opened.stale, "{}", opened.warning);
    let leaking = Recording {
        quote_secret: true,
        ..Default::default()
    };
    let failure = fixture
        .extraction
        .generate_handoff(
            &preview.id,
            "fixture-model",
            &leaking,
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert!(failure.message.contains("absent"), "{}", failure.message);
}

#[test]
fn a_development_request_masks_the_owner_plan_and_preferences() {
    let fixture = fixture();
    let preview = fixture
        .extraction
        .preview_development(
            std::slice::from_ref(&fixture.chat),
            "Ship it. API_KEY=abc123def456", // gitleaks:allow (synthetic fixture)
            &format!("Prefer the model behind {}", secret()),
        )
        .unwrap();
    assert_eq!(preview.brief, "Ship it. API_KEY=[REDACTED:secret-value]");
    assert_eq!(
        preview.model_preferences,
        format!("Prefer the model behind {MASK}")
    );
    assert_eq!(
        preview.masking.as_deref(),
        // Preferences, the chat's message and its title each held the token.
        Some("Masked before sending: GitHub token ×3, secret value ×1.")
    );
    assert!(!preview.prompt.contains("abc123def456"));
    let runner = Recording::default();
    fixture
        .extraction
        .generate_work(
            &preview.id,
            "fixture-model",
            &runner,
            &AtomicBool::new(false),
        )
        .unwrap();
    runner.assert_sent_no_secret();
}

#[test]
fn insight_extraction_sends_and_checks_quotes_against_masked_excerpts() {
    let fixture = fixture();
    let hit = fixture
        .sessions
        .search("Deploy")
        .unwrap()
        .into_iter()
        .find(|hit| hit.role == "user")
        .unwrap();
    let preview = fixture.extraction.preview(&[hit.id]).unwrap();
    assert!(preview.excerpts[0].text.contains(MASK));
    assert_eq!(
        preview.masking.as_deref(),
        Some("Masked before sending: GitHub token ×1.")
    );
    let runner = Recording::default();
    let proposals = fixture
        .extraction
        .extract(&preview, "fixture-model", &runner, &AtomicBool::new(false))
        .unwrap();
    runner.assert_sent_no_secret();
    assert!(proposals[0].evidence[0].quote.contains(MASK));
    let opened = fixture
        .extraction
        .open_evidence(&proposals[0].id, 0)
        .unwrap();
    assert!(!opened.stale, "{}", opened.warning);
    let leaking = Recording {
        quote_secret: true,
        ..Default::default()
    };
    assert!(fixture
        .extraction
        .extract(&preview, "fixture-model", &leaking, &AtomicBool::new(false))
        .unwrap_err()
        .message
        .contains("absent"));
}

#[test]
fn inputs_frozen_before_redaction_are_refused_without_sending() {
    let fixture = fixture();
    let handoff = fixture
        .extraction
        .preview_handoff_generation(std::slice::from_ref(&fixture.chat))
        .unwrap();
    fixture.tamper(
        "handoff_inputs",
        &handoff.id,
        "json_remove(value,'$.redaction')",
    );
    let failure = fixture
        .extraction
        .generate_handoff(
            &handoff.id,
            "fixture-model",
            &MustNotRun,
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert!(
        failure.message.contains("Review the input again"),
        "{}",
        failure.message
    );
    let work = fixture
        .extraction
        .preview_development(std::slice::from_ref(&fixture.chat), "Ship it.", "")
        .unwrap();
    fixture.tamper("work_inputs", &work.id, "json_remove(value,'$.redaction')");
    let failure = fixture
        .extraction
        .generate_work(
            &work.id,
            "fixture-model",
            &MustNotRun,
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert!(
        failure.message.contains("Review the input again"),
        "{}",
        failure.message
    );
}

#[test]
fn an_unmasked_token_in_a_saved_request_is_never_sent() {
    let fixture = fixture();
    let preview = fixture
        .extraction
        .preview_handoff_generation(std::slice::from_ref(&fixture.chat))
        .unwrap();
    fixture.tamper(
        "handoff_inputs",
        &preview.id,
        &format!("json_set(value,'$.prompt','leak {}')", secret()),
    );
    let failure = fixture
        .extraction
        .generate_handoff(
            &preview.id,
            "fixture-model",
            &MustNotRun,
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert!(
        failure.message.contains("GitHub token"),
        "{}",
        failure.message
    );
    assert!(
        failure.message.contains("nothing was sent"),
        "{}",
        failure.message
    );
}

#[test]
fn reviewing_again_upgrades_an_identical_input_frozen_before_redaction() {
    let fixture = fixture();
    let handoff = fixture
        .extraction
        .preview_handoff_generation(std::slice::from_ref(&fixture.chat))
        .unwrap();
    fixture.tamper(
        "handoff_inputs",
        &handoff.id,
        "json_remove(value,'$.redaction')",
    );
    let again = fixture
        .extraction
        .preview_handoff_generation(std::slice::from_ref(&fixture.chat))
        .unwrap();
    assert_eq!(again.id, handoff.id);
    fixture
        .extraction
        .generate_handoff(
            &again.id,
            "fixture-model",
            &Recording::default(),
            &AtomicBool::new(false),
        )
        .unwrap();
    let work = fixture
        .extraction
        .preview_development(std::slice::from_ref(&fixture.chat), "Ship it.", "")
        .unwrap();
    fixture.tamper("work_inputs", &work.id, "json_remove(value,'$.redaction')");
    let again = fixture
        .extraction
        .preview_development(std::slice::from_ref(&fixture.chat), "Ship it.", "")
        .unwrap();
    fixture
        .extraction
        .generate_work(
            &again.id,
            "fixture-model",
            &Recording::default(),
            &AtomicBool::new(false),
        )
        .unwrap();
}

#[test]
fn a_preview_frozen_with_old_masking_rules_requires_a_fresh_review() {
    let fixture = fixture();
    let ids = std::slice::from_ref(&fixture.chat);
    let old = fixture.extraction.preview_handoff_generation(ids).unwrap();
    for version in [
        "redaction-v1",
        "redaction-v2",
        "redaction-v4",
        "redaction-v5",
    ] {
        fixture.tamper(
            "handoff_inputs",
            &old.id,
            &format!("json_set(value,'$.redaction','{version}')"),
        );
        let result = fixture.extraction.generate_handoff(
            &old.id,
            "fixture-model",
            &MustNotRun,
            &AtomicBool::new(false),
        );
        assert!(result
            .unwrap_err()
            .message
            .contains("Review the input again"));
    }
    let reviewed = fixture.extraction.preview_handoff_generation(ids).unwrap();
    assert_eq!(old.id, reviewed.id);
    fixture
        .extraction
        .generate_handoff(
            &reviewed.id,
            "fixture-model",
            &Recording::default(),
            &AtomicBool::new(false),
        )
        .unwrap();
}

#[test]
fn insight_requests_mask_path_and_identity_without_losing_the_local_evidence() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let nested = source.path().join("token=path-fixture42");
    fs::create_dir(&nested).unwrap();
    let parent = format!("{} {}", "a".repeat(249), secret());
    let log = json!({
        "type":"user", "sessionId":"fixture-claude", "cwd":"C:/fixture/project",
        "uuid":"token=record-fixture42", "parentUuid":parent, "gitBranch":"token=branch-fixture42", // gitleaks:allow (synthetic fixture)
        "message":{"role":"user","content":format!("Keep the editor. Token {}", secret())}
    });
    fs::write(nested.join("chat.jsonl"), format!("{log}\n")).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let local = sessions.search("Keep the editor").unwrap().remove(0);
    assert!(local.path.contains("path-fixture42"));
    assert!(local.identity.as_ref().unwrap().parent.contains("ghp_cc"));
    let extraction = Extraction::new(data.path().into(), sessions).unwrap();
    let preview = extraction.preview(std::slice::from_ref(&local.id)).unwrap();
    let runner = Recording::default();
    let proposals = extraction
        .extract(&preview, "fixture-model", &runner, &AtomicBool::new(false))
        .unwrap();
    let prompts = runner.prompts.borrow();
    let excerpts: Vec<Hit> = serde_json::from_str(prompts[0].split_once('\n').unwrap().1).unwrap();
    let outgoing = &excerpts[0];
    assert!(outgoing.path.contains("token=[REDACTED:secret-value]"));
    let identity = outgoing.identity.as_ref().unwrap();
    assert_eq!(identity.record, "token=[REDACTED:secret-value]");
    assert_eq!(identity.branch, "token=[REDACTED:secret-value]");
    assert!(!identity.parent.contains("ghp_cc"));
    let opened = extraction.open_evidence(&proposals[0].id, 0).unwrap();
    assert!(!opened.stale, "{}", opened.warning);
    assert_eq!(opened.messages[0].path, local.path);
}

#[test]
fn a_token_cut_by_the_excerpt_limit_is_masked_before_the_cut() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let long = format!("{} {} straddle", "x".repeat(4080), secret());
    fs::write(
        source.path().join("main.jsonl"),
        log("cut-fixture").replace(
            &format!("Deploy with token {} and keep the editor.", secret()),
            &long,
        ),
    )
    .unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let extraction = Extraction::new(data.path().into(), sessions.clone()).unwrap();
    let hit = sessions
        .search("straddle")
        .unwrap()
        .into_iter()
        .find(|hit| hit.role == "user")
        .unwrap();
    let preview = extraction.preview(&[hit.id]).unwrap();
    let text = &preview.excerpts[0].text;
    assert_eq!(text.chars().count(), 4096);
    assert!(!text.contains("ghp_"), "{}", &text[4070..]);
    assert!(!text.contains("cccc"));
}

#[test]
fn a_selected_provider_chunk_masks_a_token_that_starts_in_the_previous_chunk() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    // The earlier assignment changes the masked length before the selected chunk.
    let earlier = "DB_PASSWORD=fixture42 ";
    let body = format!(
        "{earlier}{} {} resumehere",
        "界".repeat(32_757 - earlier.len()),
        secret()
    );
    let log = log("chunk-fixture").replace(
        &format!("Deploy with token {} and keep the editor.", secret()),
        &body,
    );
    fs::write(source.path().join("main.jsonl"), &log).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    let selected = sessions.search("resumehere").unwrap().remove(0);
    let extraction = Extraction::new(data.path().into(), sessions.clone()).unwrap();
    let preview = extraction
        .preview(std::slice::from_ref(&selected.id))
        .unwrap();
    let hit = &preview.excerpts[0];
    assert_eq!(hit.text, format!("{MASK} resumehere"));
    assert_eq!(
        preview.masking.as_deref(),
        Some("Masked before sending: GitHub token ×1.")
    );
    assert_eq!(hit.id, selected.id);
    assert_eq!(hit.line, 2);
    assert_eq!(hit.offset as usize, log.find('\n').unwrap() + 1);
    assert_eq!(hit.length as usize, log.lines().nth(1).unwrap().len() + 1);
    assert!(!sessions.open(hit).unwrap().stale);
    let runner = Recording::default();
    extraction
        .extract(&preview, "fixture-model", &runner, &AtomicBool::new(false))
        .unwrap();
    assert!(!runner.prompts.borrow()[0].contains("cccc"));
}
