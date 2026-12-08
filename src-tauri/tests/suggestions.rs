use rusqlite::Connection;
use serde_json::json;
use std::fs;
use tezcatl_lib::{
    project_status::{self, Document, Issue, ProjectStatus, Pull, Remote, Sessions},
    suggestions::{self, Headroom, Preferences},
};

fn status(
    name: &str,
    remote: Remote,
    streak: Option<(&str, usize)>,
    recent: usize,
) -> ProjectStatus {
    ProjectStatus {
        name: name.into(),
        url: format!("https://github.com/{name}"),
        description: String::new(),
        pushed_at: String::new(),
        archived: false,
        fetched: Some(1),
        error: None,
        remote,
        sessions: Sessions {
            recent,
            streak: streak.map(|(h, n)| (h.to_string(), n)),
            ..Default::default()
        },
    }
}

fn pull(number: u64, checks: &str, extra: impl FnOnce(&mut Pull)) -> Pull {
    let mut pull = Pull {
        number,
        title: format!("PR {number}"),
        url: format!("pr/{number}"),
        checks: checks.into(),
        mergeable: "MERGEABLE".into(),
        merge_state: "CLEAN".into(),
        ..Default::default()
    };
    extra(&mut pull);
    pull
}

fn issue(number: u64, labels: &[&str], updated: &str) -> Issue {
    Issue {
        number,
        title: format!("Issue {number}"),
        url: format!("issue/{number}"),
        labels: labels.iter().map(|l| l.to_string()).collect(),
        updated: updated.into(),
        blocked: false,
    }
}

fn room(harness: &str, remaining: f64, stale: bool) -> Headroom {
    Headroom {
        harness: harness.into(),
        remaining_percent: remaining,
        window: "5h".into(),
        resets_at: None,
        observed_at: 0,
        stale,
        pace_hint: None,
    }
}

#[test]
fn a_handoff_names_its_next_action_in_common_shapes() {
    for (text, next) in [
        (
            "# Plan\n\nNext action: build the status view.\n",
            Some("build the status view."),
        ),
        ("- **Next step:** merge #82\n", Some("merge #82")),
        (
            "Some text.\n\n## Next\n\n- Wire m-dash over MCP\n- Later things\n",
            Some("Wire m-dash over MCP"),
        ),
        ("## Next steps\n\n## Other\nNot this\n", None),
        (
            "Nothing is next here.\nThe next release is unplanned.\n",
            None,
        ),
        // A lead-in introduces a list: the first item is the action.
        ("## Next action\n\nOpen with the owner:\n\n1. **Lessons redesign (conversation first):** rebuild it.\n2. Later\n", Some("Lessons redesign (conversation first): rebuild it.")),
        ("Next action: decide with the owner:\n- Merge #82\n", Some("Merge #82")),
        ("## Next\n\nAsk the owner:\n\n## Done\n", Some("Ask the owner:")),
        // An item that itself ends by introducing a list stops at its last full sentence.
        ("## Next action\n\nOpen with the owner:\n1. **Lessons redesign:** picking sessions is the wrong job. The proposal on the table:\n   - Detect corrections.\n", Some("Lessons redesign: picking sessions is the wrong job.")),
    ] {
        assert_eq!(project_status::next_action(text).as_deref(), next, "{text}");
    }
    // A long action ends at a full sentence, never mid-word.
    let long = format!(
        "Next action: {}Then more{}",
        "Install it on the PC. ".repeat(14),
        " words".repeat(20)
    );
    let next = project_status::next_action(&long).unwrap();
    assert!(next.ends_with("on the PC."), "{next}");
}

#[test]
fn the_most_pressing_work_comes_first() {
    let remote = Remote {
        pulls: vec![
            pull(1, "pending", |p| p.draft = true),
            pull(2, "passing", |p| p.review = "APPROVED".into()),
            pull(3, "failing", |_| {}),
            pull(4, "passing", |p| p.mergeable = "CONFLICTING".into()),
            pull(5, "pending", |_| {}),
        ],
        issues: vec![
            issue(9, &["ready-for-agent"], ""),
            issue(7, &["Ready"], ""),
            issue(8, &[], ""),
        ],
        documents: vec![Document {
            path: "docs/handoff.md".into(),
            excerpt: String::new(),
            next: Some("Ship step 3".into()),
        }],
        ..Default::default()
    };
    let work = suggestions::candidates(&status("me/a", remote, None, 0));
    let kinds = work
        .iter()
        .map(|w| (w.kind.as_str(), w.task.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        [
            ("fix-checks", "Fix the failing checks on #3 PR 3"),
            ("resolve-conflict", "Resolve the merge conflict on #4 PR 4"),
            ("merge", "Review and merge #2 PR 2"),
            ("handoff", "Ship step 3"),
            ("issue", "#7 Issue 7"),
            ("issue", "#9 Issue 9"),
            ("continue-draft", "Finish the draft #1 PR 1"),
        ]
    );
    assert_eq!(
        work[3].url.as_deref(),
        Some("https://github.com/me/a/blob/HEAD/docs/handoff.md")
    );

    // With nothing queued, the latest issue, then a prompt to plan.
    let quiet = Remote {
        issues: vec![issue(1, &[], "2026-01-01"), issue(2, &[], "2026-10-01")],
        ..Default::default()
    };
    let work = suggestions::candidates(&status("me/b", quiet, None, 0));
    assert_eq!((work.len(), work[0].task.as_str()), (1, "#2 Issue 2"));
    let work = suggestions::candidates(&status("me/c", Remote::default(), None, 0));
    assert_eq!(work[0].kind, "plan");
    let mut never = status("me/d", Remote::default(), None, 0);
    never.fetched = None;
    assert!(suggestions::candidates(&never).is_empty());
}

#[test]
fn the_harness_follows_headroom_fresh_perspective_and_the_default() {
    let preferences = Preferences::default();
    let project = status("me/a", Remote::default(), None, 0);
    let work = suggestions::candidates(&project).remove(0);
    let pick = |project: &ProjectStatus, rooms: &[Headroom]| {
        suggestions::choose_harness(project, &work, rooms, &preferences)
    };

    let (harness, why, review) = pick(&project, &[]);
    assert_eq!((harness.as_str(), review), ("Codex", false));
    assert_eq!(why, ["your default"]);

    // Codex is nearly out: Claude Code, and the reason says so.
    let (harness, why, _) = pick(
        &project,
        &[room("Codex", 5.0, false), room("Claude Code", 60.0, false)],
    );
    assert_eq!(harness, "Claude Code");
    assert_eq!(
        why,
        ["60% of its 5-hour allowance left", "Codex is low (5% left)"]
    );

    // A long Codex run: Claude Code, starting with a review.
    let streak = status("me/a", Remote::default(), Some(("Codex", 4)), 4);
    let (harness, why, review) = pick(&streak, &[]);
    assert_eq!((harness.as_str(), review), ("Claude Code", true));
    assert_eq!(why, ["fresh perspective after 4 Codex sessions in a row"]);
    // ...unless Claude Code itself is out of allowance.
    let (harness, _, review) = pick(&streak, &[room("Claude Code", 2.0, false)]);
    assert_eq!((harness.as_str(), review), ("Codex", true));

    // A short run does not trigger it; 0 turns it off.
    let short = status("me/a", Remote::default(), Some(("Codex", 2)), 2);
    assert_eq!(pick(&short, &[]).0, "Codex");
    let off = Preferences {
        fresh_after_sessions: 0,
        ..Preferences::default()
    };
    assert_eq!(
        suggestions::choose_harness(&streak, &work, &[], &off).0,
        "Codex"
    );

    // A pull request ready to merge gets a second opinion from the other harness.
    let ready = status(
        "me/a",
        Remote {
            pulls: vec![pull(1, "passing", |_| {})],
            ..Default::default()
        },
        Some(("Codex", 1)),
        1,
    );
    let merge = suggestions::candidates(&ready).remove(0);
    let (harness, why, _) = suggestions::choose_harness(&ready, &merge, &[], &preferences);
    assert_eq!(harness, "Claude Code");
    assert_eq!(why, ["a second opinion on Codex's recent work"]);
}

#[test]
fn preferences_are_written_once_and_a_broken_file_falls_back() {
    let data = tempfile::tempdir().unwrap();
    let (preferences, path, notice) = suggestions::preferences(data.path());
    assert_eq!(path, data.path().join("routing.toml"));
    assert!(notice.is_none());
    assert_eq!(preferences.default, "Codex");
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("fresh_after_sessions = 3"));
    assert_eq!(
        preferences.portfolio_repo.as_deref(),
        Some("local"),
        "a new install keeps plans on this computer until the owner names a repository"
    );

    fs::write(
        &path,
        "default = \"Claude Code\"\nfresh_after_sessions = 5\nharnesses = []\n",
    )
    .unwrap();
    let (preferences, _, notice) = suggestions::preferences(data.path());
    assert!(notice.is_none());
    assert_eq!(
        (
            preferences.default.as_str(),
            preferences.fresh_after_sessions
        ),
        ("Claude Code", 5)
    );
    assert_eq!(preferences.harnesses, ["Codex", "Claude Code"]);

    fs::write(&path, "defualt = \"typo\"\n").unwrap();
    let (preferences, _, notice) = suggestions::preferences(data.path());
    assert!(notice.unwrap().contains("using the defaults"));
    assert_eq!(preferences.default, "Codex");
}

#[test]
fn headroom_is_read_from_mdash_without_changing_it() {
    let folder = tempfile::tempdir().unwrap();
    let database = folder.path().canonicalize().unwrap().join("usage.sqlite");
    let db = Connection::open(&database).unwrap();
    db.execute_batch("CREATE TABLE latest (account TEXT PRIMARY KEY, observed_at INTEGER NOT NULL, snapshot TEXT NOT NULL);").unwrap();
    let insert = |account: &str, at: i64, snapshot: serde_json::Value| {
        db.execute(
            "INSERT INTO latest VALUES (?1,?2,?3)",
            rusqlite::params![account, at, snapshot.to_string()],
        )
        .unwrap();
    };
    insert(
        "codex-1",
        1_000,
        json!({"provider":"codex","windows":[
        {"label":"5-hour","remainingPercent":64.0,"resetsAt":2_000,"blocked":false},
        {"label":"Weekly","remainingPercent":31.5,"resetsAt":1_500,"blocked":false}]}),
    );
    insert(
        "codex-old",
        10,
        json!({"provider":"codex","windows":[{"label":"5-hour","remainingPercent":99.0}]}),
    );
    insert(
        "claude-1",
        900,
        json!({"provider":"claude","windows":[{"label":"Session","remainingPercent":80.0,"blocked":true}]}),
    );
    insert(
        "grok-1",
        1_000,
        json!({"provider":"grok","windows":[{"label":"x","remainingPercent":1.0}]}),
    );
    insert("broken", 1_000, json!("not a snapshot"));
    insert(
        "oversize",
        1_001,
        json!({"provider":"codex","windows":[{"remainingPercent":100.0}],"unused":"x".repeat(1024 * 1024)}),
    );
    db.execute_batch(
        "WITH RECURSIVE accounts(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM accounts WHERE n < 128)
         INSERT INTO latest SELECT 'untracked-' || n, 1002, '{\"provider\":\"grok\"}' FROM accounts;",
    ).unwrap();
    drop(db);
    let before = fs::read(&database).unwrap();

    let rooms = suggestions::read_mdash(&database, 1_000 + 60);
    assert_eq!(
        rooms,
        [
            Headroom {
                harness: "Codex".into(),
                remaining_percent: 31.5,
                window: "Weekly".into(),
                resets_at: Some(1_500),
                observed_at: 1_000,
                stale: false,
                pace_hint: None,
            },
            Headroom {
                harness: "Claude Code".into(),
                remaining_percent: 0.0,
                window: "Session".into(),
                resets_at: None,
                observed_at: 900,
                stale: false,
                pace_hint: None,
            },
        ]
    );
    assert_eq!(suggestions::read_mdash_pace(&database, 1_060).0, rooms);
    assert!(suggestions::read_mdash(&database, 1_500)[0].stale);
    assert!(suggestions::read_mdash(&database, 1_000 + 3_600)[0].stale);
    assert_eq!(fs::read(&database).unwrap(), before);
    assert!(suggestions::read_mdash(&folder.path().join("missing.sqlite"), 0).is_empty());
    assert!(!folder.path().join("missing.sqlite").exists());

    let link = database.with_file_name("linked.sqlite");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&database, &link).unwrap();
    #[cfg(windows)]
    if let Err(error) = std::os::windows::fs::symlink_file(&database, &link) {
        assert_eq!(error.raw_os_error(), Some(1314), "{error}");
    }
    assert!(suggestions::read_mdash(&link, 1_060).is_empty());
    assert!(suggestions::read_mdash_pace(&link, 1_060).1.is_empty());

    for suffix in ["-wal", "-shm", "-journal"] {
        let sidecar = database.with_file_name(format!("usage.sqlite{suffix}"));
        fs::create_dir(&sidecar).unwrap();
        assert!(suggestions::read_mdash_pace(&database, 1_060).1.is_empty());
        fs::remove_dir(&sidecar).unwrap();
        if link.exists() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(&database, &sidecar).unwrap();
            #[cfg(windows)]
            std::os::windows::fs::symlink_file(&database, &sidecar).unwrap();
            assert!(suggestions::read_mdash_pace(&database, 1_060).1.is_empty());
            fs::remove_file(&sidecar).unwrap();
        }
    }
}

#[test]
fn account_pace_rolls_up_observed_requests_tokens_and_priced_events_across_accounts() {
    let folder = tempfile::tempdir().unwrap();
    let database = folder.path().canonicalize().unwrap().join("usage.sqlite");
    let db = Connection::open(&database).unwrap();
    db.execute_batch(
        "CREATE TABLE latest (account TEXT PRIMARY KEY, observed_at INTEGER, snapshot TEXT);
         CREATE TABLE usage_events (account TEXT, occurred_at INTEGER, input INTEGER,
           output INTEGER, cache_read INTEGER, cache_write INTEGER, reasoning INTEGER, cost_micros INTEGER);",
    ).unwrap();
    let day = 86_400_i64;
    let now = 40 * day;
    let record = |account: &str, provider: &str, at: i64, remaining: u32| {
        db.execute("INSERT INTO latest VALUES (?1,?2,?3)", rusqlite::params![account, at, json!({
            "provider": provider, "windows": [{ "remainingPercent": remaining, "resetsAt": now + 7_200 }]
        }).to_string()]).unwrap();
    };
    record("codex-opaque-id", "codex", now, 60);
    record("codex-secondary-id", "codex", now - 30, 95);
    record("claude:me", "claude", now - 2_000, 50);
    record("ag-account", "gemini", now, 24);
    db.execute(
        "INSERT INTO latest VALUES ('openrouter-opaque-id', ?1, ?2)",
        rusqlite::params![
            now,
            json!({
                "provider": "openrouter",
                "totalUsageUsd": 21.0,
                "windows": [{ "remainingPercent": 45, "resetsAt": now + 7_200 }],
                "dailyUsage": [{ "date": "1970-02-09", "tokens": 1_000 }],
            })
            .to_string()
        ],
    )
    .unwrap();
    let event = |account: &str, at: i64, input: i64, cost: Option<i64>| {
        db.execute(
            "INSERT INTO usage_events VALUES (?1,?2,?3,2,3,4,2,?4)",
            rusqlite::params![account, at, input, cost],
        )
        .unwrap();
    };
    event("codex-opaque-id", now, 1, Some(250_000));
    event("codex-secondary-id", now - 7 * day, 11, None);
    event("codex-opaque-id", now - 30 * day, 21, Some(500_000));
    event("codex-opaque-id", now - 30 * day - 1, 99, None);
    event("codex-opaque-id", now + 1, 99, None);
    event("codex-opaque-id", now, -2, None);
    event("openrouter:me", now, 99, Some(1));
    for _ in 0..3 {
        event("claude:me", now - day, i64::MAX, Some(i64::MAX));
    }
    event("ag-account", now - 10 * day, 1, None);
    db.execute(
        "INSERT INTO usage_events VALUES ('ag-account',?1,'invalid',0,0,0,NULL,0)",
        [now],
    )
    .unwrap();
    drop(db);

    let before = fs::read(&database).unwrap();
    let (headroom, pace) = suggestions::read_mdash_pace(&database, now as u64);
    assert_eq!(headroom, suggestions::read_mdash(&database, now as u64));
    assert_eq!(headroom.len(), 3);
    assert_eq!(pace.len(), 4);
    let codex = pace
        .iter()
        .find(|account| account.provider == "Codex")
        .unwrap();
    assert_eq!(codex.remaining_percent, Some(60.0));
    assert_eq!(
        codex.pace_label.as_deref(),
        Some("30.0% allowance per hour until reset")
    );
    assert_eq!(
        (codex.requests_7d, codex.tokens_7d, codex.cost_micros_7d),
        (Some(2), Some(30), Some(250_000))
    );
    assert_eq!(
        (codex.requests_30d, codex.tokens_30d, codex.cost_micros_30d),
        (Some(3), Some(60), Some(750_000))
    );
    let claude = pace
        .iter()
        .find(|account| account.provider == "Claude Code")
        .unwrap();
    assert!(claude.stale);
    assert_eq!(claude.pace_label, None);
    assert_eq!(claude.tokens_7d, Some(u64::MAX));
    assert_eq!(claude.cost_micros_30d, Some(u64::MAX));
    let ag = pace
        .iter()
        .find(|account| account.provider == "Antigravity")
        .unwrap();
    assert_eq!(
        (ag.requests_7d, ag.tokens_7d, ag.cost_micros_7d),
        (Some(0), Some(0), None)
    );
    assert_eq!(
        (ag.requests_30d, ag.tokens_30d, ag.cost_micros_30d),
        (Some(1), Some(10), None)
    );
    let openrouter = pace
        .iter()
        .find(|account| account.provider == "OpenRouter")
        .unwrap();
    assert!(openrouter.snapshot_tokens);
    assert_eq!(openrouter.remaining_percent, None);
    assert_eq!(
        (
            openrouter.requests_7d,
            openrouter.tokens_7d,
            openrouter.cost_micros_7d
        ),
        (Some(1), Some(1_108), Some(1))
    );
    assert_eq!(
        (
            openrouter.requests_30d,
            openrouter.tokens_30d,
            openrouter.cost_micros_30d
        ),
        (Some(1), Some(1_108), Some(1))
    );
    assert_eq!(fs::read(&database).unwrap(), before);
}

#[test]
fn account_pace_retains_available_metrics_on_older_schemas() {
    let folder = tempfile::tempdir().unwrap();
    let database = folder.path().canonicalize().unwrap().join("usage.sqlite");
    let now = 40 * 86_400_i64;
    assert!(suggestions::read_mdash_pace(&database, now as u64)
        .1
        .is_empty());
    let db = Connection::open(&database).unwrap();
    db.execute_batch("CREATE TABLE latest (observed_at INTEGER, snapshot TEXT);")
        .unwrap();
    db.execute(
        "INSERT INTO latest VALUES (?1,?2)",
        rusqlite::params![
            now,
            json!({
                "provider": "codex", "accountId": "codex-id", "windows": [{"remainingPercent":80}],
                "dailyUsage": [
                    {"date":"1970-02-10","tokens":5}, {"date":"1970-02-04","tokens":7},
                    {"date":"1970-02-03","tokens":13}, {"date":"1970-02-11","tokens":100},
                    {"date":"1970-01-11","tokens":100}, {"date":"not-a-date","tokens":100}
                ]
            })
            .to_string()
        ],
    )
    .unwrap();
    db.execute(
        "INSERT INTO latest VALUES (?1,?2)",
        rusqlite::params![now + 1, json!({
        "provider": "codex", "windows":[{"remainingPercent":99}], "unused":"x".repeat(1024 * 1024)
    }).to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO latest VALUES (?1,?2)",
        rusqlite::params![
            now - 60,
            json!({
                "provider": "codex", "accountId": "codex-alt-id",
                "dailyUsage": [{"date":"1970-02-10","tokens":4}, {"date":"1970-02-03","tokens":6}]
            })
            .to_string()
        ],
    )
    .unwrap();
    let (_, pace) = suggestions::read_mdash_pace(&database, now as u64);
    assert_eq!(pace.len(), 1);
    assert_eq!(pace[0].remaining_percent, Some(80.0));
    assert_eq!((pace[0].requests_7d, pace[0].requests_30d), (None, None));
    assert_eq!(
        (pace[0].tokens_7d, pace[0].tokens_30d),
        (Some(16), Some(35))
    );
    assert!(pace[0].snapshot_tokens);

    db.execute_batch(
        "CREATE TABLE usage_events (account TEXT, occurred_at INTEGER, input INTEGER, surface TEXT);",
    )
    .unwrap();
    db.execute(
        "INSERT INTO usage_events VALUES ('codex-id',?1,17,'codex'),('antigravity:example',?1,8,NULL)",
        [now],
    )
    .unwrap();
    let (_, pace) = suggestions::read_mdash_pace(&database, now as u64);
    let codex = pace
        .iter()
        .find(|account| account.provider == "Codex")
        .unwrap();
    assert_eq!(
        (codex.requests_7d, codex.tokens_7d, codex.cost_micros_7d),
        (Some(1), Some(28), None)
    );
    assert_eq!(codex.tokens_30d, Some(47));
    assert!(codex.snapshot_tokens);

    db.execute_batch("DROP TABLE latest;").unwrap();
    let (headroom, pace) = suggestions::read_mdash_pace(&database, now as u64);
    assert!(headroom.is_empty());
    assert_eq!(pace.len(), 2);
    assert_eq!(pace[0].provider, "Codex");
    assert_eq!(
        (pace[0].remaining_percent, pace[0].tokens_7d),
        (None, Some(17))
    );
    assert_eq!(pace[1].provider, "Antigravity");
    assert_eq!(
        (pace[1].remaining_percent, pace[1].tokens_7d),
        (None, Some(8))
    );
}

#[test]
fn account_pace_marks_partial_totals_at_the_event_read_limit() {
    let folder = tempfile::tempdir().unwrap();
    let database = folder.path().canonicalize().unwrap().join("usage.sqlite");
    let db = Connection::open(&database).unwrap();
    db.execute_batch(
        "CREATE TABLE usage_events (account TEXT, occurred_at INTEGER, input INTEGER);
         WITH RECURSIVE numbers(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM numbers WHERE n < 100001)
         INSERT INTO usage_events SELECT 'claude:example', 1000, 5 FROM numbers;",
    )
    .unwrap();
    let (_, pace) = suggestions::read_mdash_pace(&database, 1_000);
    assert_eq!(pace.len(), 1);
    assert_eq!(
        (pace[0].requests_7d, pace[0].tokens_7d),
        (Some(100_000), Some(500_000))
    );
    assert!(pace[0].history_limited);

    let now = 40 * 86_400_i64;
    db.execute(
        "UPDATE usage_events SET occurred_at = ?1 WHERE rowid = 1",
        [now],
    )
    .unwrap();
    let (_, pace) = suggestions::read_mdash_pace(&database, now as u64);
    assert_eq!(pace[0].requests_7d, Some(1));
    assert!(!pace[0].history_limited);
}

#[test]
fn suggestions_rank_projects_and_carry_a_starting_prompt() {
    let urgent = status(
        "me/red",
        Remote {
            pulls: vec![pull(3, "failing", |_| {})],
            ..Default::default()
        },
        Some(("Codex", 5)),
        5,
    );
    let mut planned = status(
        "me/planned",
        Remote {
            documents: vec![Document {
                path: "docs/handoff.md".into(),
                excerpt: String::new(),
                next: Some("Ship step 3".into()),
            }],
            issues: vec![issue(4, &["ready-for-agent"], "")],
            ..Default::default()
        },
        None,
        1,
    );
    planned.sessions.recent = 1;
    let path = std::path::Path::new("/data/routing.toml");
    let result = suggestions::suggest(
        &[planned, urgent],
        &Default::default(),
        vec![],
        &Preferences::default(),
        path,
        vec![],
        0,
    );
    let order = result
        .suggestions
        .iter()
        .map(|s| s.project.as_str())
        .collect::<Vec<_>>();
    assert_eq!(order, ["me/red", "me/planned"]);
    let red = &result.suggestions[0];
    assert_eq!(
        (red.harness.as_str(), red.review_first),
        ("Claude Code", true)
    );
    assert_eq!(
        red.prompt,
        "In me/red (https://github.com/me/red): Fix the failing checks on #3 PR 3. An open pull request is red. See pr/3. Start with a review of the recent work on this project and note what you find for your final report before you start."
    );
    let planned = &result.suggestions[1];
    assert_eq!(planned.alternatives.len(), 1);
    assert!(planned.prompt.contains("Read docs/handoff.md first"));
    let text = suggestions::markdown(&result);
    assert!(text.contains("No m-dash usage readings found"), "{text}");
    assert!(text.contains("1. **me/red**: Fix the failing checks on #3 PR 3\n   - Why: An open pull request is red.\n   - Where: Claude Code (fresh perspective after 5 Codex sessions in a row), starting with a review\n"), "{text}");
    assert!(
        text.contains("   - Also: #4 Issue 4 (The issue is labelled ready.)\n"),
        "{text}"
    );
    assert!(
        text.ends_with("Routing preferences: /data/routing.toml\n"),
        "{text}"
    );
}

#[test]
fn archived_projects_get_no_suggestions() {
    let mut archived = status("me/old", Remote::default(), Some(("Claude Code", 11)), 0);
    archived.archived = true;
    assert!(suggestions::candidates(&archived).is_empty());
    let result = suggestions::suggest(
        &[archived],
        &Default::default(),
        vec![],
        &Preferences::default(),
        std::path::Path::new("r.toml"),
        vec![],
        0,
    );
    assert!(result.suggestions.is_empty());
}
