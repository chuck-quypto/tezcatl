use std::{
    fs,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use tezcatl_lib::{
    claude::Claude,
    extraction::{Extraction, Invocation, OutputContract, Preview, Runner},
    sessions::Sessions,
};

struct Fixture {
    _source: tempfile::TempDir,
    data: tempfile::TempDir,
    config: tempfile::TempDir,
    extraction: Extraction,
    preview: Preview,
}
impl Fixture {
    fn new() -> Self {
        let source = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let config = tempfile::tempdir().unwrap();
        fs::write(
            source.path().join("log.jsonl"),
            include_bytes!("fixtures/codex.jsonl"),
        )
        .unwrap();
        let sessions = Sessions::new(data.path().into()).unwrap();
        sessions.enable(source.path()).unwrap();
        sessions.scan(|_| true).unwrap();
        let extraction = Extraction::new(data.path().into(), sessions.clone()).unwrap();
        let preview = extraction
            .preview(&[sessions.search("moon").unwrap()[0].id.clone()])
            .unwrap();
        Self {
            _source: source,
            data,
            config,
            extraction,
            preview,
        }
    }
    fn mode(&self, mode: &str) {
        fs::write(self.config.path().join("fixture-mode"), mode).unwrap();
    }
    fn claude(&self) -> Claude {
        Claude::new(
            (if cfg!(windows) {
                "python.exe"
            } else {
                "python3"
            })
            .into(),
            vec![format!(
                "{}/tests/fixtures/claude-process.py",
                env!("CARGO_MANIFEST_DIR")
            )],
            self.data.path().into(),
            Some(self.config.path().into()),
        )
    }
    fn extract(&self) -> Result<usize, tezcatl_lib::vault::Error> {
        self.extraction
            .extract(
                &self.preview,
                "opus",
                &self.claude(),
                &AtomicBool::new(false),
            )
            .map(|proposals| proposals.len())
    }
}

#[test]
fn a_subscription_signed_in_claude_reports_its_version_and_suggests_opus() {
    let fixture = Fixture::new();
    let status = fixture.claude().status().unwrap();
    assert_eq!(status.version, "2.1.289 (Claude Code)");
    assert_eq!(status.model, "opus");
    assert!(status.notices.is_empty());
}

#[test]
fn restricted_claude_extraction_returns_grounded_proposals() {
    let fixture = Fixture::new();
    assert_eq!(fixture.extract().unwrap(), 1);
    // The native Windows build can exit oddly after a completed turn; the result event decides.
    fixture.mode("odd-exit");
    assert_eq!(fixture.extract().unwrap(), 1);
    fixture.mode("newer");
    assert_eq!(fixture.extract().unwrap(), 1);
}

#[test]
fn claude_failures_save_nothing_and_say_why() {
    let fixture = Fixture::new();
    for (mode, message, retained) in [
        ("logged-out", "Sign in to Claude Code", false),
        ("api-key", "subscription", false),
        ("missing-option", "--safe-mode", false),
        ("empty-version", "no version", false),
        ("bad-model", "not available", true),
        ("rate-limit", "usage limit", true),
        ("auth-error", "authentication failed", true),
        ("tool", "tool action", true),
        ("init-tools", "did not allow", true),
        ("no-result", "no result", true),
        ("invalid", "structured", true),
        ("wrapped-option", "--safe-mode", false),
        ("third-party", "subscription", false),
        ("no-init", "did not report", true),
        ("user-plugin", "did not allow", true),
        ("api-key-source", "subscription sign-in", true),
        ("missing-hook-events", "--include-hook-events", false),
        ("hook", "ran a hook", true),
        ("hook-renamed", "ran a hook", true),
    ] {
        fixture.mode(mode);
        let failure = fixture.extract().unwrap_err();
        assert!(
            failure.message.contains(message),
            "{mode}: {}",
            failure.message
        );
        assert_eq!(
            failure.message.contains("Diagnostic files retained at"),
            retained,
            "{mode}: {}",
            failure.message
        );
        assert!(fixture.extraction.pending().unwrap().is_empty(), "{mode}");
    }
}

#[test]
fn an_older_or_unreadable_claude_needs_acceptance_of_that_exact_version() {
    let fixture = Fixture::new();
    fixture.mode("version");
    assert_eq!(
        fixture.claude().status().unwrap_err().kind,
        "untested-runner"
    );
    fixture.mode("older");
    let seen = fixture.claude().status().unwrap_err();
    assert_eq!(seen.kind, "untested-runner");
    assert!(seen.message.contains("2.1.289"), "{}", seen.message);
    assert!(fixture.extract().is_err());
    let accepted = fixture.claude().accept_version(&seen.message).unwrap();
    assert!(
        accepted.notices.iter().any(|n| n.contains("2.1.200")),
        "{:?}",
        accepted.notices
    );
    assert_eq!(fixture.extract().unwrap(), 1);
    fixture.mode("missing-option");
    assert!(fixture.claude().accept_version(&seen.message).is_err());
}

#[test]
fn cancelling_a_claude_run_stops_it_promptly() {
    let fixture = Fixture::new();
    let cancel = AtomicBool::new(false);
    let started = Instant::now();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(500));
            cancel.store(true, Ordering::SeqCst);
        });
        let waiting = Invocation {
            contract: OutputContract::Insights,
            preview: fixture.preview.clone(),
            model: "opus".into(),
            prompt: "PROCESS_WAIT_FOR_CANCEL".into(),
        };
        assert!(fixture
            .claude()
            .run(&waiting, &cancel)
            .unwrap_err()
            .message
            .contains("cancelled"));
    });
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn claude_generation_transcripts_are_never_ingested() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let project = source
        .path()
        .join("C--Users-fixture-AppData-Local-tezcatl-tezcatl-generation-a1B2c3");
    fs::create_dir_all(&project).unwrap();
    let bytes = b"{\"type\":\"user\",\"uuid\":\"own\",\"parentUuid\":null,\"sessionId\":\"own\",\"cwd\":\"C:/fixture/tezcatl-generation-a1B2c3\",\"isSidechain\":false,\"timestamp\":\"2026-10-09T12:00:00Z\",\"message\":{\"role\":\"user\",\"content\":\"Feedback loop moon\"}}\n";
    fs::write(project.join("own.jsonl"), bytes).unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    assert!(sessions.search("moon").unwrap().is_empty());
    assert_eq!(fs::read(project.join("own.jsonl")).unwrap(), bytes);
}

#[test]
fn generation_runs_on_a_named_runner_only() {
    let data = tempfile::tempdir().unwrap();
    let failure = tezcatl_lib::runners::installed(Some("gemini"), data.path().into())
        .err()
        .unwrap();
    assert!(
        failure
            .message
            .contains("Codex, Claude Code or Antigravity"),
        "{}",
        failure.message
    );
}

#[test]
fn saved_results_name_the_runner_and_older_ones_read_as_codex() {
    let fixture = Fixture::new();
    let proposals = fixture
        .extraction
        .extract(
            &fixture.preview,
            "opus",
            &fixture.claude(),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(proposals[0].runner, "Claude Code");
    let old: tezcatl_lib::extraction::Proposal = serde_json::from_value(serde_json::json!({
        "id": "p", "category": "fact", "title": "t", "body": "b", "evidence": [], "state": "pending",
        "run": "r", "model": "m", "created": "c"
    }))
    .unwrap();
    assert_eq!(old.runner, "Codex");
    let generation: tezcatl_lib::handoff_generation::Generation =
        serde_json::from_value(serde_json::json!({
            "input_id": "i", "model": "m", "version": "v", "elapsed_ms": 1, "source_count": 1,
            "message_count": 1, "sections": [], "notices": []
        }))
        .unwrap();
    assert_eq!(generation.runner, "Codex");
    let work: tezcatl_lib::session_work::WorkResult = serde_json::from_value(serde_json::json!({
        "id": "w", "revision": 1, "purpose": "lessons", "inputId": "i", "created": "c", "model": "m",
        "version": "v", "elapsedMs": 1, "summary": "s", "items": [], "notices": []
    }))
    .unwrap();
    assert_eq!(work.runner, "Codex");
}

#[test]
fn only_claude_transcripts_under_a_generation_folder_are_skipped() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let folder = source.path().join("tezcatl-generation-feature");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("rollout.jsonl"),
        include_bytes!("fixtures/codex.jsonl"),
    )
    .unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.enable(source.path()).unwrap();
    sessions.scan(|_| true).unwrap();
    assert!(!sessions.search("moon").unwrap().is_empty());
}
