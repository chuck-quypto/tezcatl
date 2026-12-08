use tezcatl_lib::{
    briefing,
    charters::{Charter, Milestone},
    project_status::{Commit, Finished, ProjectStatus, Pull, Remote, Sessions},
};

const DAY: i64 = 24 * 60 * 60 * 1000;
// 2026-10-14T12:00:00Z
const NOW: i64 = 1_791_979_200_000;

fn ago(days: i64) -> String {
    chrono::DateTime::from_timestamp_millis(NOW - days * DAY)
        .unwrap()
        .to_rfc3339()
}

fn status(name: &str, pushed_days_ago: i64) -> ProjectStatus {
    ProjectStatus {
        name: name.into(),
        url: format!("https://github.com/{name}"),
        description: String::new(),
        pushed_at: ago(pushed_days_ago),
        archived: false,
        fetched: Some(NOW),
        error: None,
        remote: Remote::default(),
        sessions: Sessions::default(),
    }
}

fn merged(number: u64, title: &str, days_ago: i64) -> Finished {
    Finished {
        kind: "pull".into(),
        number,
        title: title.into(),
        url: format!("https://github.com/me/app/pull/{number}"),
        at: ago(days_ago),
    }
}

fn charter(tier: &str, items: &[&str], target: &str) -> Charter {
    Charter {
        repo: "me/app".into(),
        tier: tier.into(),
        goal: "Ship it".into(),
        milestone: Milestone {
            name: "Beta".into(),
            done_when: items.iter().map(|s| s.to_string()).collect(),
            target: target.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn done_when_items_find_their_evidence() {
    let mut app = status("me/app", 1);
    app.remote.done = vec![
        merged(12, "Windows installer builds in CI", 2),
        merged(11, "Unrelated tidy-up", 3),
    ];
    app.remote.commits = vec![Commit {
        sha: "abcdef1234".into(),
        message: "Add charter sync with merge\n\nbody".into(),
        author: "me".into(),
        date: ago(1),
    }];
    let items = [
        "The installer builds on Windows",
        "Charter sync merges both sides",
        "Fixes #40",
        "[x] Owner signs off the copy",
        "Docs published",
    ];
    let b = briefing::brief(&charter("focus", &items, ""), &app, NOW);
    let found = b
        .items
        .iter()
        .map(|i| i.evidence.as_ref().map(|e| e.what.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        found,
        [
            Some("merged #12: Windows installer builds in CI"),
            Some("commit abcdef1: Add charter sync with merge"),
            None,
            Some("ticked off in the charter"),
            None,
        ]
    );
    assert_eq!(b.items[3].text, "Owner signs off the copy");
    assert_eq!(b.state, "moving");
    assert!(b.signals.is_empty());

    // A done-when item that names an issue is met only by that issue.
    app.remote.done.push(Finished {
        kind: "issue".into(),
        number: 40,
        title: "Crash on start".into(),
        url: "https://github.com/me/app/issues/40".into(),
        at: ago(1),
    });
    let b = briefing::brief(
        &charter("focus", &["Fixes #40", "Fixes #41"], ""),
        &app,
        NOW,
    );
    assert!(b.items[0].evidence.is_some());
    assert!(b.items[1].evidence.is_none());
}

#[test]
fn numbered_milestones_require_an_exact_issue_reference() {
    let mut app = status("me/app", 1);
    app.remote.done = vec![
        merged(120, "Export images", 1),
        merged(81, "Closes #12 and #37", 2),
    ];
    let plan = charter(
        "active",
        &["Export images #12", "Export images #1", "Resolve #37"],
        "",
    );
    let briefing = briefing::brief(&plan, &app, NOW);
    let evidence: Vec<_> = briefing
        .items
        .iter()
        .map(|item| item.evidence.as_ref().and_then(|e| e.url.as_deref()))
        .collect();
    assert_eq!(
        evidence,
        [
            Some("https://github.com/me/app/pull/81"),
            None,
            Some("https://github.com/me/app/pull/81")
        ]
    );
}

#[test]
fn a_milestone_with_every_item_evidenced_is_met() {
    let mut app = status("me/app", 1);
    app.remote.done = vec![merged(3, "Ship the beta build", 1)];
    let b = briefing::brief(
        &charter("focus", &["Beta build shipped"], "2026-10-01"),
        &app,
        NOW,
    );
    assert_eq!(b.state, "met");
    assert_eq!(b.signals.len(), 1);
    assert!(b.signals[0].why.contains("next milestone is due"));
}

#[test]
fn a_target_date_close_or_past_puts_the_milestone_at_risk() {
    let app = status("me/app", 1);
    let soon = briefing::brief(
        &charter("active", &["A", "Beta build shipped"], "2026-10-18"),
        &app,
        NOW,
    );
    assert_eq!(soon.state, "at-risk");
    assert_eq!(soon.signals[0].why, "due in 4 days with 0 of 2 done");
    let past = briefing::brief(
        &charter("active", &["Beta build shipped"], "2026-10-01"),
        &app,
        NOW,
    );
    assert_eq!(
        past.signals[0].why,
        "the target 2026-10-01 has passed with 0 of 1 done"
    );
    // The target day itself is due today, not passed.
    let today = briefing::brief(
        &charter("active", &["Beta build shipped"], "2026-10-14"),
        &app,
        NOW,
    );
    assert_eq!(today.signals[0].why, "due today with 0 of 1 done");
    let later = briefing::brief(
        &charter("active", &["Beta build shipped"], "2026-12-01"),
        &app,
        NOW,
    );
    assert_eq!(later.state, "moving");
}

#[test]
fn a_focus_project_left_longer_than_its_attention_setting_is_stalled() {
    let still = status("me/app", 20);
    let mut focus = charter("focus", &["Beta build shipped"], "");
    let b = briefing::brief(&focus, &still, NOW);
    assert_eq!(b.state, "stalled");
    assert_eq!(b.idle_days, Some(20));
    assert!(b.signals[0].why.starts_with("no changes in 20 days"));
    // A recent session counts as movement.
    let mut worked = still.clone();
    worked.sessions.last_active = Some(ago(2));
    assert_eq!(briefing::brief(&focus, &worked, NOW).state, "moving");
    // "Only when blocked" never stalls; "daily" stalls after three days.
    focus.attention = "only-when-blocked".into();
    assert_eq!(briefing::brief(&focus, &still, NOW).state, "quiet");
    focus.attention = "daily".into();
    assert_eq!(
        briefing::brief(&focus, &status("me/app", 4), NOW).state,
        "stalled"
    );
    // A far target with nothing moving is at risk.
    focus.milestone.target = "2026-12-01".into();
    let b = briefing::brief(&focus, &still, NOW);
    assert_eq!(b.state, "at-risk");
    assert!(b.signals.iter().any(|s| s.kind == "stalled"));
}

#[test]
fn work_on_a_parked_project_or_beside_the_milestone_is_drift() {
    let mut parked = status("me/app", 1);
    parked.sessions.recent = 2;
    parked.remote.done = vec![merged(5, "Something", 2)];
    let b = briefing::brief(&charter("parked", &[], ""), &parked, NOW);
    assert_eq!(b.state, "drifting");
    assert_eq!(
        b.signals[0].why,
        "2 harness sessions and 1 merged pull request this week on a project you marked parked"
    );

    let mut busy = status("me/app", 1);
    busy.remote.done = vec![
        merged(7, "Polish the theme", 1),
        merged(6, "Rename settings", 2),
        merged(5, "Tweak logging", 3),
    ];
    let active = charter("active", &["Beta build shipped", "Docs published"], "");
    let b = briefing::brief(&active, &busy, NOW);
    assert_eq!(b.state, "drifting");
    assert_eq!(
        b.signals[0].why,
        "3 pull requests merged in 14 days, none toward the milestone"
    );
    // Work merged before the milestone was set was not aimed at it.
    let mut fresh = active.clone();
    fresh.milestone.since = ago(2)[..10].to_string();
    assert!(briefing::brief(&fresh, &busy, NOW)
        .signals
        .iter()
        .all(|s| s.kind != "drift"));
    busy.remote.done.push(merged(8, "Beta build pipeline", 1));
    assert_eq!(briefing::brief(&active, &busy, NOW).state, "moving");
}

#[test]
fn briefings_read_as_markdown_most_pressing_first() {
    let mut app = status("me/app", 1);
    app.remote.pulls = vec![Pull {
        number: 9,
        checks: "failing".into(),
        ..Default::default()
    }];
    app.remote.done = vec![merged(3, "Ship the beta build", 1)];
    let met = briefing::brief(
        &charter("focus", &["Beta build shipped", "Docs"], ""),
        &app,
        NOW,
    );
    let text = briefing::markdown(&met);
    assert!(text.starts_with("## me/app (focus): moving\n\n"), "{text}");
    assert!(text.contains("- Milestone: Beta; 1 of 2 done\n"));
    assert!(text.contains("  - [x] Beta build shipped (merged #3: Ship the beta build, https://github.com/me/app/pull/3)\n"));
    assert!(text.contains("  - [ ] Docs\n"));
    assert!(text.contains("1 pull request open, 1 failing"));

    let mut quiet = status("me/old", 200);
    quiet.name = "me/old".into();
    let mut stalled_charter = charter("focus", &["X"], "");
    stalled_charter.repo = "me/old".into();
    let stalled = briefing::brief(&stalled_charter, &quiet, NOW);
    let all = briefing::portfolio_markdown(&[met, stalled], 2);
    assert!(all.find("## me/old").unwrap() < all.find("## me/app").unwrap());
    assert!(all.ends_with("2 projects without a confirmed charter are not briefed.\n"));
    assert!(briefing::portfolio_markdown(&[], 3).contains("No project has a confirmed charter yet"));
}

#[test]
fn finished_work_comes_from_the_github_cli() {
    let pulls = r#"[{"number":4,"title":"Ship","url":"u4","mergedAt":"2026-10-10T00:00:00Z"}]"#;
    let issues = r#"[{"number":5,"title":"Done","url":"u5","closedAt":"2026-10-11T00:00:00Z","stateReason":"COMPLETED"},{"number":6,"title":"Nope","url":"u6","closedAt":"2026-10-12T00:00:00Z","stateReason":"NOT_PLANNED"},{"number":7,"title":"Same","url":"u7","closedAt":"2026-10-12T00:00:00Z","stateReason":"DUPLICATE"}]"#;
    let found = tezcatl_lib::project_status::parse_finished("pull", pulls).unwrap();
    assert_eq!(found[0].at, "2026-10-10T00:00:00Z");
    let found = tezcatl_lib::project_status::parse_finished("issue", issues).unwrap();
    assert_eq!(found.iter().map(|f| f.number).collect::<Vec<_>>(), [5]);
}
