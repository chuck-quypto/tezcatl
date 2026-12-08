use std::{
    fs::{File, TryLockError},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use tezcatl_lib::runner_process::{bounded_with, output_before, Limits};

fn python(script: &str) -> Command {
    let mut command = Command::new(if cfg!(windows) {
        "python.exe"
    } else {
        "python3"
    });
    command.args(["-c", script]);
    command
}

#[test]
fn a_command_deadline_releases_a_lock_held_by_a_stalled_descendant() {
    let folder = tempfile::tempdir().unwrap();
    let locked = folder.path().join("helper.lock");
    let ready = folder.path().join("ready");
    std::fs::write(&locked, "locked by the fixture").unwrap();
    let mut wrapper = python(
        r#"
import subprocess, sys
helper = '''
import os, pathlib, sys, time
with open(sys.argv[1], "r+b") as lock:
    if os.name == "nt":
        import msvcrt
        msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
    else:
        import fcntl
        fcntl.flock(lock, fcntl.LOCK_EX)
    pathlib.Path(sys.argv[2]).touch()
    time.sleep(30)
'''
subprocess.run([sys.executable, '-I', '-S', '-c', helper, *sys.argv[1:]], check=True)
"#,
    );
    wrapper.arg(&locked).arg(&ready);
    let deadline = Instant::now() + Duration::from_secs(2);
    let problem = output_before(wrapper, "git", deadline, 1024, || Ok(())).unwrap_err();
    assert!(problem.message.contains("git exceeded its deadline"));
    assert!(ready.is_file(), "the helper never acquired its lock");

    let file = File::options()
        .read(true)
        .write(true)
        .open(&locked)
        .unwrap();
    let cleanup = Instant::now() + Duration::from_secs(2);
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) if Instant::now() < cleanup => {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => panic!("the stalled helper still owns the lock: {result:?}"),
        }
    }
}

// A run that started but then produced nothing (a stalled request) stops at the silence limit,
// well before the overall time limit, and says it stalled.
#[test]
fn a_run_that_goes_silent_stops_as_stalled() {
    let folder = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let error = bounded_with(
        python("import sys,time; print('{\"type\":\"system\"}', flush=True); time.sleep(30)"),
        "Fixture",
        folder.path(),
        "",
        &AtomicBool::new(false),
        Limits {
            total: Duration::from_secs(60),
            silence: Duration::from_secs(2),
        },
    )
    .err()
    .expect("a stalled run fails")
    .message;
    assert!(error.contains("stalled"), "{error}");
    assert!(error.contains("Fixture"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(15));
}

// Steady output keeps a run alive past the silence limit.
#[test]
fn a_run_that_keeps_writing_is_not_stalled() {
    let folder = tempfile::tempdir().unwrap();
    let run = bounded_with(
        python("import time\nfor i in range(5):\n    print(i, flush=True); time.sleep(0.8)"),
        "Fixture",
        folder.path(),
        "",
        &AtomicBool::new(false),
        Limits {
            total: Duration::from_secs(60),
            silence: Duration::from_secs(2),
        },
    )
    .unwrap();
    assert!(run.status.success());
}

#[test]
fn supervision_applies_while_a_large_prompt_is_still_in_the_pipe() {
    let prompt = "x".repeat(384 * 1024);
    for (script, cancel_at_startup, total, expected) in [
        (
            "import time; time.sleep(5)",
            false,
            Duration::from_millis(300),
            "timed out",
        ),
        (
            "import time; print('ready', flush=True); time.sleep(5)",
            true,
            Duration::from_secs(4),
            "cancelled",
        ),
        (
            "import sys,time; sys.stderr.write('x' * 300000); sys.stderr.flush(); time.sleep(5)",
            false,
            Duration::from_secs(4),
            "exceeded output bounds",
        ),
    ] {
        let folder = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let started = Instant::now();
        let result = std::thread::scope(|scope| {
            if cancel_at_startup {
                scope.spawn(|| {
                    let events = folder.path().join("events.jsonl");
                    while started.elapsed() < total {
                        if std::fs::read_to_string(&events).is_ok_and(|s| s.contains("ready")) {
                            cancel.store(true, Ordering::SeqCst);
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                });
            }
            bounded_with(
                python(script),
                "Fixture",
                folder.path(),
                &prompt,
                &cancel,
                Limits {
                    total,
                    silence: Duration::from_secs(10),
                },
            )
        });
        let error = result.err().expect("a blocked write must stop");
        assert!(error.message.contains(expected), "{}", error.message);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
    let folder = tempfile::tempdir().unwrap();
    let run = bounded_with(
        python("import sys; assert len(sys.stdin.buffer.read()) == 384 * 1024"),
        "Fixture",
        folder.path(),
        &prompt,
        &AtomicBool::new(false),
        Limits {
            total: Duration::from_secs(5),
            silence: Duration::from_secs(5),
        },
    )
    .unwrap();
    assert!(run.status.success());
}

#[cfg(unix)]
#[test]
fn stopping_a_wrapper_also_stops_its_child() {
    let folder = tempfile::tempdir().unwrap();
    let escaped = folder.path().join("escaped");
    let script = format!(
        "import subprocess,sys,time\nsubprocess.Popen([sys.executable, '-c', 'import time,pathlib; time.sleep(1); pathlib.Path({:?}).touch()'])\nprint('child started', flush=True)\ntime.sleep(30)",
        escaped.to_str().unwrap()
    );
    let result = bounded_with(
        python(&script),
        "Fixture",
        folder.path(),
        "",
        &AtomicBool::new(false),
        Limits {
            total: Duration::from_secs(5),
            silence: Duration::from_millis(250),
        },
    );
    assert!(result.is_err());
    assert!(std::fs::read_to_string(folder.path().join("events.jsonl"))
        .unwrap()
        .contains("child started"));
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        !escaped.exists(),
        "the wrapper's child survived the stopped run"
    );
}

#[cfg(windows)]
#[test]
fn cancellation_joins_a_blocked_writer_and_stops_the_inherited_reader() {
    let folder = tempfile::tempdir().unwrap();
    let received = folder.path().join("received");
    let script = r#"
import subprocess, sys, time
reader = "import pathlib, sys, time; time.sleep(1); sys.stdin.buffer.read(); pathlib.Path(sys.argv[1]).touch()"
subprocess.Popen([sys.executable, "-I", "-S", "-c", reader, sys.argv[1]], stdin=sys.stdin)
print("reader started", flush=True)
time.sleep(10)
"#;
    let mut wrapper = python(script);
    wrapper.arg(&received);
    let started = Instant::now();
    let cancel = AtomicBool::new(false);
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            let events = folder.path().join("events.jsonl");
            while started.elapsed() < Duration::from_secs(4) {
                if std::fs::read_to_string(&events)
                    .is_ok_and(|text| text.contains("reader started"))
                {
                    cancel.store(true, Ordering::SeqCst);
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        bounded_with(
            wrapper,
            "Fixture",
            folder.path(),
            &"x".repeat(384 * 1024),
            &cancel,
            Limits {
                total: Duration::from_secs(5),
                silence: Duration::from_secs(5),
            },
        )
    });
    let error = result.err().expect("a cancelled run fails");
    assert!(error.message.contains("cancelled"), "{}", error.message);
    assert!(started.elapsed() < Duration::from_secs(5));
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        !received.exists(),
        "the inherited reader outlived cancellation"
    );
}
