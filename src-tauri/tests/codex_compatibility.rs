use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use tezcatl_lib::{
    claude::Claude,
    codex::Codex,
    extraction::{Extraction, Invocation, OutputContract, Runner},
    sessions::Sessions,
};

struct Fixture {
    _source: tempfile::TempDir,
    data: tempfile::TempDir,
    home: tempfile::TempDir,
    extraction: Extraction,
    preview: tezcatl_lib::extraction::Preview,
}
impl Fixture {
    fn new() -> Self {
        let source = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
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
            home,
            extraction,
            preview,
        }
    }
    fn mode(&self, mode: &str) {
        fs::write(self.home.path().join("fixture-mode"), mode).unwrap();
    }
    fn codex(&self) -> Codex {
        codex(self.data.path(), self.home.path())
    }
    fn extract(&self) -> Result<usize, tezcatl_lib::vault::Error> {
        self.extraction
            .extract(
                &self.preview,
                "fixture-model",
                &self.codex(),
                &AtomicBool::new(false),
            )
            .map(|proposals| proposals.len())
    }
}
fn codex(data: &Path, home: &Path) -> Codex {
    Codex::new(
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
        data.into(),
        home.into(),
    )
}

#[test]
fn cancellation_stops_a_running_startup_probe_before_generation() {
    let fixture = Fixture::new();
    let invocation = Invocation {
        model: "fixture-model".into(),
        preview: fixture.preview.clone(),
        contract: OutputContract::Insights,
        prompt: "Fixture prompt".into(),
    };
    for kind in ["Codex", "Claude Code"] {
        let ready = fixture.home.path().join(kind);
        let executable = if cfg!(windows) {
            "python.exe"
        } else {
            "python3"
        };
        let prefix = vec![
            "-I".into(), "-S".into(), "-c".into(),
            "import pathlib, sys, time; assert sys.argv[2:] == ['--version']; pathlib.Path(sys.argv[1]).touch(); time.sleep(7)".into(),
            ready.to_string_lossy().into_owned(),
        ];
        let runner: Box<dyn Runner> = if kind == "Codex" {
            Box::new(Codex::new(
                executable.into(),
                prefix,
                fixture.data.path().into(),
                fixture.home.path().into(),
            ))
        } else {
            Box::new(Claude::new(
                executable.into(),
                prefix,
                fixture.data.path().into(),
                Some(fixture.home.path().into()),
            ))
        };
        let cancel = AtomicBool::new(false);
        let started = Instant::now();
        let failure = std::thread::scope(|scope| {
            scope.spawn(|| {
                while started.elapsed() < Duration::from_secs(4) {
                    if ready.exists() {
                        cancel.store(true, Ordering::SeqCst);
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            });
            runner.run(&invocation, &cancel).unwrap_err()
        });
        assert!(ready.exists(), "{kind} did not start the version probe");
        assert!(
            failure.message.contains("cancelled"),
            "{kind}: {}",
            failure.message
        );
        assert!(
            started.elapsed() < Duration::from_secs(6),
            "{kind} did not stop promptly"
        );
    }
}

#[test]
fn a_startup_probe_with_oversized_diagnostics_fails_before_compatibility() {
    let fixture = Fixture::new();
    let runner = Codex::new(
        (if cfg!(windows) {
            "python.exe"
        } else {
            "python3"
        })
        .into(),
        vec![
            "-I".into(),
            "-S".into(),
            "-c".into(),
            "import sys; print('codex-cli 0.160.2'); sys.stderr.buffer.write(b'x' * 300000)".into(),
        ],
        fixture.data.path().into(),
        fixture.home.path().into(),
    );
    let failure = runner.status().unwrap_err();
    assert!(
        failure.message.contains("exceeded output bounds"),
        "{}",
        failure.message
    );
}

#[test]
fn a_newer_codex_with_every_required_option_and_feature_runs_without_owner_action() {
    let fixture = Fixture::new();
    fixture.mode("newer");
    let status = fixture.codex().status().unwrap();
    assert_eq!(status.version, "codex-cli 0.160.2");
    assert!(status.notices.is_empty(), "{:?}", status.notices);
    assert_eq!(fixture.extract().unwrap(), 1);
}

#[test]
fn a_missing_command_line_option_blocks_generation_even_after_acceptance() {
    let fixture = Fixture::new();
    fixture.mode("missing-option");
    let failure = fixture.codex().status().unwrap_err();
    assert_eq!(failure.kind, "extraction");
    assert!(
        failure.message.contains("--ignore-rules"),
        "{}",
        failure.message
    );
    let refused = fixture
        .codex()
        .accept_version(&failure.message)
        .unwrap_err();
    assert!(
        refused.message.contains("--ignore-rules"),
        "{}",
        refused.message
    );
    assert!(fixture
        .extract()
        .unwrap_err()
        .message
        .contains("--ignore-rules"));
    assert!(fixture.extraction.pending().unwrap().is_empty());
}

#[test]
fn an_older_codex_needs_owner_acceptance_for_that_exact_version() {
    let fixture = Fixture::new();
    fixture.mode("older");
    let failure = fixture.codex().status().unwrap_err();
    assert_eq!(failure.kind, "untested-runner");
    assert!(failure.message.contains("0.150.0"), "{}", failure.message);
    assert!(failure.message.contains("0.153.4"), "{}", failure.message);
    assert!(fixture.extract().is_err());
    assert!(fixture.extraction.pending().unwrap().is_empty());

    let accepted = fixture.codex().accept_version(&failure.message).unwrap();
    assert_eq!(accepted.version, "codex-cli 0.150.0");
    assert!(
        accepted.notices.iter().any(|n| n.contains("0.153.4")),
        "{:?}",
        accepted.notices
    );
    assert_eq!(fixture.extract().unwrap(), 1);

    fixture.mode("older-patch");
    assert_eq!(
        fixture.codex().status().unwrap_err().kind,
        "untested-runner"
    );
}

#[test]
fn an_unreadable_version_needs_owner_acceptance() {
    let fixture = Fixture::new();
    fixture.mode("version");
    let failure = fixture.codex().status().unwrap_err();
    assert_eq!(failure.kind, "untested-runner");
    assert!(
        failure.message.contains("incompatible"),
        "{}",
        failure.message
    );
}

#[test]
fn a_feature_codex_no_longer_lists_is_not_passed_once_the_owner_accepts() {
    let fixture = Fixture::new();
    fixture.mode("missing-feature");
    let failure = fixture.codex().status().unwrap_err();
    assert_eq!(failure.kind, "untested-runner");
    assert!(
        failure.message.contains("computer_use"),
        "{}",
        failure.message
    );
    let accepted = fixture.codex().accept_version(&failure.message).unwrap();
    assert!(
        accepted.notices.iter().any(|n| n.contains("computer_use")),
        "{:?}",
        accepted.notices
    );
    // The fixture asserts that every `--disable` name is one Codex still lists.
    assert_eq!(fixture.extract().unwrap(), 1);
}

#[test]
fn acceptance_is_not_recorded_for_a_compatible_codex() {
    let fixture = Fixture::new();
    let status = fixture.codex().accept_version("").unwrap();
    assert!(status.notices.is_empty());
    fixture.mode("older");
    assert_eq!(
        fixture.codex().status().unwrap_err().kind,
        "untested-runner"
    );
}

#[test]
fn acceptance_refuses_a_check_that_changed_since_the_owner_saw_it() {
    let fixture = Fixture::new();
    fixture.mode("older");
    let seen = fixture.codex().status().unwrap_err().message;
    fixture.mode("older-patch");
    let refused = fixture.codex().accept_version(&seen).unwrap_err();
    assert!(refused.message.contains("changed"), "{}", refused.message);
    assert_eq!(
        fixture.codex().status().unwrap_err().kind,
        "untested-runner"
    );
    fixture.mode("older");
    assert_eq!(
        fixture.codex().status().unwrap_err().kind,
        "untested-runner"
    );
}

#[test]
fn an_empty_version_blocks_without_an_acceptance_path() {
    let fixture = Fixture::new();
    fixture.mode("empty-version");
    let failure = fixture.codex().status().unwrap_err();
    assert_eq!(failure.kind, "extraction");
    assert!(fixture.codex().accept_version(&failure.message).is_err());
    assert!(fixture.codex().accept_version("").is_err());
    assert!(fixture.extract().is_err());
    assert!(fixture.extraction.pending().unwrap().is_empty());
}

#[test]
fn an_unrecognized_feature_list_blocks_without_an_acceptance_path() {
    let fixture = Fixture::new();
    fixture.mode("features-json");
    let failure = fixture.codex().status().unwrap_err();
    assert_eq!(failure.kind, "extraction");
    assert!(fixture.codex().accept_version(&failure.message).is_err());
    assert!(fixture.extract().is_err());
}

#[test]
fn an_option_only_mentioned_in_help_text_still_blocks() {
    let fixture = Fixture::new();
    for mode in ["mentioned-option", "sandbox-value"] {
        fixture.mode(mode);
        let failure = fixture.codex().status().unwrap_err();
        assert_eq!(failure.kind, "extraction", "{mode}");
        assert!(
            failure.message.contains(if mode == "sandbox-value" {
                "read-only"
            } else {
                "--ignore-rules"
            }),
            "{}",
            failure.message
        );
    }
}

#[test]
fn codex_status_reads_a_config_at_the_size_limit_and_reports_invalid_configs() {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let codex = codex(data.path(), home.path());
    let path = home.path().join("config.toml");
    let mut config = String::from("model = 'fixture-model'\n#");
    config.push_str(&"x".repeat(1_048_576 - config.len()));
    fs::write(&path, &config).unwrap();
    assert_eq!(codex.status().unwrap().model, "fixture-model");

    config.push('x');
    fs::write(&path, config).unwrap();
    assert!(codex
        .status()
        .unwrap_err()
        .message
        .contains("unexpectedly large"));
    fs::write(&path, "model = [").unwrap();
    assert!(codex
        .status()
        .unwrap_err()
        .message
        .contains("Repair config.toml"));
}
