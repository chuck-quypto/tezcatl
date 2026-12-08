use serde_json::{json, Value};
use std::{fs, path::Path, sync::atomic::AtomicBool};
use tezcatl_lib::{
    antigravity::{Antigravity, DEFAULT_MODEL},
    extraction::{Invocation, OutputContract, Preview, Runner},
};

const STUB_PY: &str = r#"
import json, os, subprocess, sys, time

mode_file = sys.argv[1]
args = sys.argv[2:]
mode = open(mode_file, "r", encoding="utf-8").read().strip() if os.path.exists(mode_file) else "ok"

if "--version" in args:
    if mode == "slow-version":
        time.sleep(15)
    elif mode == "old-version":
        print("1.4.0")
    else:
        print("1.5.16")
    sys.exit(0)

if "--help" in args:
    flags = [
        "  --input-format    Input format",
        "  --output-format   Output format",
        "  --json-schema     Schema file",
        "  --model           Model slug",
        "  --disable-slash-commands  Disable slash commands",
    ]
    if mode != "missing-sandbox":
        flags.append("  --sandbox         Run in sandbox")
    print("Usage of agy:\n" + "\n".join(flags))
    sys.exit(0)

raw = sys.stdin.read().strip()
msg = json.loads(raw)
assert msg.get("event") == "user", "expected stream-json user event"
assert os.path.isfile(os.path.join(os.getcwd(), ".agents", "hooks.json")), "missing deny-tools hook"
assert "--sandbox" in args and "--disable-slash-commands" in args

if mode == "hook-decisions":
    with open(os.path.join(".agents", "hooks.json"), encoding="utf-8") as file:
        hooks = json.load(file)
    hook = hooks["tezcatl-deny-tools"]["PreToolUse"][0]["hooks"][0]["command"]
    events = [
        ('{\n "toolCall": { "name" : "finish" }\n}', "allow"),
        ('{"toolCall":{"name":"fi\\u006eish","arguments":{"name":"sample"}}}', "allow"),
        ('{"toolCall":{"name":"other","arguments":{"name":"finish"}}}', "deny"),
        ('{"toolCall":{"name":"other"},"metadata":{"name":"finish"}}', "deny"),
        ('{"toolCall":[{"name":"finish"}]}', "deny"),
        ('[{"toolCall":{"name":"finish"}}]', "deny"),
        ('{"ToolCall":{"name":"finish"}}', "deny"),
        ('{"toolCall":{"name":"Finish"}}', "deny"),
        ('{"toolCall":{"name":"finish"}', "deny"),
    ]
    if os.name != "nt":
        events.append(('{"toolCall":{"name":"other","name":"finish"}}', "deny"))
    # Windows PowerShell can take tens of seconds to start on a busy machine, so the checks run
    # together, and each finished one is reported to keep the run from looking stalled.
    import concurrent.futures, time
    started = time.monotonic()
    def decide(event):
        return subprocess.run(hook, input=event, text=True, capture_output=True, shell=True, timeout=120, check=True)
    with concurrent.futures.ThreadPoolExecutor(len(events)) as pool:
        pending = {pool.submit(decide, event): (event, decision) for event, decision in events}
        for done in concurrent.futures.as_completed(pending):
            event, decision = pending[done]
            assert json.loads(done.result().stdout)["decision"] == decision, (event, time.monotonic() - started)
            print(json.dumps({"event": "hook_check"}), flush=True)

if mode == "no-init":
    print(json.dumps({"event": "result", "result": {"status": "SUCCESS", "structured_output": {"summary": "ok"}}}))
    sys.exit(0)

print(json.dumps({"event": "init", "conversation_id": "stub-1", "init": {"cwd": os.getcwd(), "tools": ["finish"]}}))

if mode == "tool-attempt":
    print(json.dumps({
        "event": "step_update",
        "step_update": {"step_index": 1, "state": "ERROR", "step_type": "tool", "tool_name": "run_command"}
    }))

if mode == "auth-error":
    print(json.dumps({"event": "result", "result": {"status": "ERROR", "error": "authentication required"}}))
    sys.exit(0)

print(json.dumps({
    "event": "result",
    "result": {
        "conversation_id": "stub-1",
        "status": "SUCCESS",
        "structured_output": {"summary": "Grounded synthetic result"}
    }
}))
"#;

fn make_runner(dir: &Path, mode: &str) -> Antigravity {
    let script = dir.join("agy-stub.py");
    let mode_file = dir.join("mode.txt");
    fs::write(&script, STUB_PY).unwrap();
    fs::write(&mode_file, mode).unwrap();
    Antigravity::new(
        (if cfg!(windows) {
            "python.exe"
        } else {
            "python3"
        })
        .into(),
        vec![
            script.to_string_lossy().into_owned(),
            mode_file.to_string_lossy().into_owned(),
        ],
        dir.join("data"),
    )
    .with_home(dir.join("home"))
}

fn invocation() -> Invocation {
    Invocation {
        model: DEFAULT_MODEL.into(),
        prompt: "Summarize the transcript.".into(),
        contract: OutputContract::Summary,
        preview: Preview {
            id: "preview-1".into(),
            excerpts: Vec::new(),
            characters: 25,
            masking: None,
        },
    }
}

#[test]
fn antigravity_status_reports_version_and_default_model() {
    let dir = tempfile::tempdir().unwrap();
    let runner = make_runner(dir.path(), "ok");
    let status = runner.status().unwrap();
    assert_eq!(status.version, "1.5.16");
    assert_eq!(status.model, DEFAULT_MODEL);
    assert!(status.notices.is_empty());
}

#[test]
fn older_antigravity_version_requires_explicit_acceptance_and_missing_flag_blocks() {
    let dir = tempfile::tempdir().unwrap();
    let runner = make_runner(dir.path(), "old-version");
    let err = runner.status().unwrap_err();
    assert_eq!(err.kind, "untested-runner");
    let accepted = runner.accept_version(&err.message).unwrap();
    assert_eq!(accepted.version, "1.4.0");
    assert_eq!(accepted.notices.len(), 1);

    let blocked = make_runner(dir.path(), "missing-sandbox")
        .status()
        .unwrap_err();
    assert_ne!(blocked.kind, "untested-runner");
    assert!(blocked.message.contains("--sandbox"));
}

#[test]
fn restricted_antigravity_run_returns_structured_output_and_enforces_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);

    let answer = make_runner(dir.path(), "ok")
        .run(&invocation(), &cancel)
        .unwrap();
    let parsed: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(parsed, json!({"summary": "Grounded synthetic result"}));

    let tool_err = make_runner(dir.path(), "tool-attempt")
        .run(&invocation(), &cancel)
        .unwrap_err();
    assert!(tool_err.message.contains("attempted a tool action"));

    let init_err = make_runner(dir.path(), "no-init")
        .run(&invocation(), &cancel)
        .unwrap_err();
    assert!(init_err.message.contains("start-up event"));

    let auth_err = make_runner(dir.path(), "auth-error")
        .run(&invocation(), &cancel)
        .unwrap_err();
    assert!(auth_err.message.contains("authentication failed"));
}

// What a failed run kept for diagnosis: the fixture's assertion or timeout is on its stderr.
fn retained_diagnostics(dir: &Path) -> String {
    let mut text = String::new();
    for entry in fs::read_dir(dir.join("data"))
        .into_iter()
        .flatten()
        .flatten()
    {
        for file in fs::read_dir(entry.path()).into_iter().flatten().flatten() {
            if let Ok(contents) = fs::read_to_string(file.path()) {
                text.push_str(&format!("--- {}\n{contents}\n", file.path().display()));
            }
        }
    }
    text
}

#[test]
fn the_installed_hook_authorizes_only_the_exact_finish_tool() {
    let dir = tempfile::tempdir().unwrap();
    let answer = make_runner(dir.path(), "hook-decisions")
        .run(&invocation(), &AtomicBool::new(false))
        .unwrap_or_else(|e| panic!("{}\n{}", e.message, retained_diagnostics(dir.path())));
    assert_eq!(
        serde_json::from_str::<Value>(&answer).unwrap(),
        json!({"summary": "Grounded synthetic result"})
    );
}

#[test]
fn antigravity_run_cancels_a_stalled_startup_probe() {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().unwrap();
    let runner = make_runner(dir.path(), "slow-version");
    let cancel = AtomicBool::new(false);
    let started = Instant::now();
    let err = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(100));
            cancel.store(true, Ordering::SeqCst);
        });
        runner.run(&invocation(), &cancel).unwrap_err()
    });
    assert!(err.message.contains("cancelled"), "{}", err.message);
    assert!(started.elapsed() < Duration::from_secs(5));
}
