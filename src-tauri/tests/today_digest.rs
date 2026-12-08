// The one Today implementation, shared by the app, the command line and MCP. Times are UTC so the
// results do not depend on the test machine's zone.
use chrono::{TimeZone, Utc};
use std::collections::HashMap;
use tezcatl_lib::{
    digest::{self, Period},
    sessions::CatalogSession,
};

fn utc(_: i64) -> i32 {
    0
}
fn at(day: u32, hour: u32, minute: u32) -> i64 {
    Utc.with_ymd_and_hms(2026, 10, day, hour, minute, 0)
        .unwrap()
        .timestamp_millis()
}
fn iso(millis: i64) -> String {
    Utc.timestamp_millis_opt(millis).unwrap().to_rfc3339()
}
fn session(id: &str, project: &str, started: i64, last_active: i64) -> CatalogSession {
    CatalogSession {
        id: id.into(),
        source: "source".into(),
        path: format!("{id}.jsonl"),
        session: id.into(),
        parent_session: None,
        harness: "Codex".into(),
        kind: "main".into(),
        title: format!("Chat {id}"),
        title_origin: "Codex title".into(),
        title_masked: Default::default(),
        project: project.into(),
        started: iso(started),
        last_active: iso(last_active),
        description: String::new(),
        latest_message: format!("Latest from {id}"),
        opening_evidence: None,
        latest_evidence: None,
        passages: 1,
        fingerprint: String::new(),
        antigravity_metadata_digest: None,
    }
}
fn with(mut row: CatalogSession, change: impl FnOnce(&mut CatalogSession)) -> CatalogSession {
    change(&mut row);
    row
}
fn today(sessions: &[CatalogSession], period: &str, last_look: Option<i64>) -> digest::Today {
    digest::today(
        sessions,
        &Period::parse(period).unwrap(),
        at(8, 9, 0),
        last_look,
        &utc,
    )
}
fn ids(group: &digest::Group) -> Vec<&str> {
    group.sessions.iter().map(|s| s.row.id.as_str()).collect()
}

#[test]
fn periods_use_local_calendar_days_the_last_24_hours_or_a_chosen_day() {
    let window = |period: &str| {
        let day = today(&[], period, None);
        (day.start, day.end, day.heading)
    };
    assert_eq!(
        window("today"),
        (
            at(8, 0, 0),
            at(9, 0, 0),
            "Today, Thursday, October 8, 2026".into()
        )
    );
    assert_eq!(window("yesterday").0, at(7, 0, 0));
    assert_eq!(window("last24").0, at(7, 9, 0));
    assert_eq!(window("last24").2, "Last 24 hours to Oct 8, 9:00 AM");
    assert_eq!(
        window("2026-10-05"),
        (at(5, 0, 0), at(6, 0, 0), "Monday, October 5, 2026".into())
    );
}

#[test]
fn a_local_day_can_span_23_or_25_hours_while_last24_stays_24_hours() {
    // East of UTC, the offset at local midnight differs from the one at 00:00 UTC.
    let change_at = at(7, 14, 0);
    let now = at(8, 6, 0);
    for (before, after, start, end) in [
        (720, 780, at(7, 12, 0), at(8, 11, 0)),
        (780, 720, at(7, 11, 0), at(8, 12, 0)),
    ] {
        let offset = |t| if t < change_at { before } else { after };
        let day = digest::window(&Period::Today, now, &offset);
        assert_eq!((day.start, day.end), (start, end));
        let rolling = digest::window(&Period::Last24, now, &offset);
        assert_eq!((rolling.start, rolling.end), (at(7, 6, 0), now));
    }
}

#[test]
fn the_week_ends_today_locally_and_spans_spring_and_fall_clock_changes() {
    let rfc = digest::parse_time;
    for (change, now, before, after, start, end, heading) in [
        (
            "2026-03-08T07:00:00Z",
            "2026-03-10T01:00:00Z",
            -300,
            -240,
            "2026-03-03T05:00:00Z",
            "2026-03-10T04:00:00Z",
            "Last 7 days · Mar 3, 2026 – Mar 9, 2026",
        ),
        (
            "2026-11-01T06:00:00Z",
            "2026-11-03T01:00:00Z",
            -240,
            -300,
            "2026-10-27T04:00:00Z",
            "2026-11-03T05:00:00Z",
            "Last 7 days · Oct 27, 2026 – Nov 2, 2026",
        ),
    ] {
        let offset = |millis| if millis < rfc(change) { before } else { after };
        let period = Period::parse("last7days").unwrap();
        let window = digest::window(&period, rfc(now), &offset);
        assert_eq!((window.start, window.end), (rfc(start), rfc(end)));
        assert_eq!(digest::heading(&period, &window, &offset), heading);
    }
}

#[test]
fn the_week_begins_at_the_first_instant_of_a_day_with_a_midnight_clock_change() {
    for (before, after) in [(-300, -240), (-240, -300)] {
        // A jump from midnight to 1 AM, or a repeat of midnight after 1 AM.
        let offset = |millis| if millis < at(2, 5, 0) { before } else { after };
        let week = digest::window(&Period::parse("last7days").unwrap(), at(8, 9, 0), &offset);
        assert_eq!(week.start, at(2, if before < after { 5 } else { 4 }, 0));
        assert_eq!(
            digest::heading(&Period::Last7Days, &week, &offset),
            "Last 7 days · Oct 2, 2026 – Oct 8, 2026"
        );
    }
}

#[test]
fn sessions_are_grouped_by_project_most_recent_first_with_logs_counted() {
    let day = today(
        &[
            session("overnight", "C:\\work\\tezcatl", at(7, 22, 0), at(8, 2, 0)),
            session("morning", "c:/work/tezcatl/", at(8, 7, 0), at(8, 8, 55)),
            session("inkwell", "C:\\work\\inkwell", at(8, 6, 0), at(8, 6, 30)),
            with(
                session("worker", "C:\\work\\tezcatl", at(8, 7, 10), at(8, 7, 20)),
                |r| r.kind = "worker".into(),
            ),
            with(
                session("approval", "C:\\work\\tezcatl", at(8, 7, 15), at(8, 7, 16)),
                |r| r.kind = "approval".into(),
            ),
            session("old", "C:\\work\\inkwell", at(6, 9, 0), at(6, 10, 0)),
        ],
        "today",
        None,
    );
    let names = day
        .groups
        .iter()
        .map(|g| g.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, ["tezcatl", "inkwell"]);
    assert_eq!(ids(&day.groups[0]), ["morning", "overnight"]);
    // The most recently active spelling of a project path is shown, without trailing separators.
    assert_eq!(day.groups[0].path, "c:/work/tezcatl");
    assert_eq!((day.groups[0].workers, day.groups[0].approvals), (1, 1));
    assert_eq!(ids(&day.groups[1]), ["inkwell"]);
}

#[test]
fn agent_worktrees_group_with_their_repository() {
    let day = today(
        &[
            session("main", "C:\\work\\tezcatl", at(8, 6, 0), at(8, 6, 30)),
            session(
                "claude",
                "C:\\work\\tezcatl\\.claude\\worktrees\\review-1",
                at(8, 7, 0),
                at(8, 8, 0),
            ),
            session(
                "codex",
                "C:\\Users\\me\\.codex\\worktrees\\a1b2\\tezcatl",
                at(8, 7, 0),
                at(8, 7, 30),
            ),
            session(
                "other",
                "C:\\Users\\me\\.codex\\worktrees\\c3d4\\jev",
                at(8, 5, 0),
                at(8, 5, 30),
            ),
        ],
        "today",
        None,
    );
    let groups = day
        .groups
        .iter()
        .map(|g| (g.name.as_str(), g.path.as_str(), ids(g)))
        .collect::<Vec<_>>();
    assert_eq!(
        groups,
        [
            (
                "tezcatl",
                "C:\\work\\tezcatl",
                vec!["claude", "codex", "main"]
            ),
            (
                "jev",
                "C:\\Users\\me\\.codex\\worktrees\\c3d4\\jev",
                vec!["other"]
            ),
        ]
    );
}

#[test]
fn repository_and_harness_filters_match_exactly_and_keep_worktrees_with_their_repository() {
    let rows = [
        with(
            session("claude", "C:/work/app", at(8, 8, 0), at(8, 8, 50)),
            |r| r.harness = "Claude Code".into(),
        ),
        session(
            "codex",
            "C:/Users/me/.codex/worktrees/123/app",
            at(3, 8, 0),
            at(4, 8, 0),
        ),
        session("sibling", "C:/work/app-tools", at(6, 8, 0), at(6, 8, 10)),
        with(
            session("worker", "C:/work/app", at(5, 8, 0), at(5, 8, 20)),
            |r| r.kind = "worker".into(),
        ),
        with(
            session("approval", "C:/work/app", at(8, 8, 0), at(8, 8, 45)),
            |r| {
                r.harness = "Claude Code".into();
                r.kind = "approval".into();
            },
        ),
        with(
            session("pi-worker", "C:/work/automation", at(7, 8, 0), at(7, 8, 20)),
            |r| {
                r.harness = "Pi".into();
                r.kind = "worker".into();
            },
        ),
    ];
    let week = || today(&rows, "last7days", None);
    assert_eq!(
        serde_json::to_value(week().filtered(None, None)).unwrap(),
        serde_json::to_value(week()).unwrap()
    );
    let repo = week().filtered(Some("c:/work/app"), None);
    assert_eq!(repo.groups.len(), 1);
    assert_eq!(ids(&repo.groups[0]), ["claude", "codex"]);
    let codex = week().filtered(None, Some("Codex"));
    assert_eq!(
        codex.groups.iter().map(ids).collect::<Vec<_>>(),
        [vec!["sibling"], vec!["codex"]]
    );
    let both = week().filtered(Some("c:/work/app"), Some("Codex"));
    assert_eq!(both.groups.len(), 1);
    let group = &both.groups[0];
    assert_eq!(group.name, "app");
    assert_eq!(ids(group), ["codex"]);
    assert_eq!(
        (group.workers, group.approvals, group.last_active),
        (1, 0, at(5, 8, 20))
    );
    assert!(week().filtered(Some("c:/work"), None).groups.is_empty());
    assert!(week().filtered(None, Some("codex")).groups.is_empty());
    assert!(week()
        .filtered(Some("c:/work/app-tools"), Some("Claude Code"))
        .groups
        .is_empty());
    let timeline =
        serde_json::to_value(week().timeline(Some("c:/work/app"), Some("Codex"))).unwrap();
    assert_eq!(timeline["groups"].as_array().unwrap().len(), 1);
    assert_eq!(timeline["repositories"].as_array().unwrap().len(), 3);
    assert_eq!(
        timeline["harnesses"],
        serde_json::json!(["Claude Code", "Codex", "Pi"])
    );
}

#[test]
fn the_weekly_markdown_masks_repository_names_titles_and_excerpts_before_escaping() {
    let repo = "C:/work/alpha owner@example.test [team]";
    let token = "ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ1234567890";
    let rows = [
        with(session("first", repo, at(2, 0, 0), at(2, 0, 0)), |r| {
            r.title = "Fixed *release* with password=q4!".into();
            r.latest_message = format!("Shipped <artifact> to person@example.test\nToken: {token}");
        }),
        session("second", repo, at(7, 15, 0), at(7, 15, 0)),
        with(session("review", repo, at(8, 8, 0), at(8, 8, 0)), |r| {
            r.harness = "Claude Code".into();
        }),
        session("other", "C:/work/beta", at(8, 8, 0), at(8, 8, 0)),
        session("too early", repo, at(1, 23, 59), at(1, 23, 59)),
        session("too late", repo, at(9, 0, 0), at(9, 0, 0)),
    ];
    let markdown = |repo, harness| {
        let week = today(&rows, "last7days", None).filtered(repo, harness);
        digest::work_log(&week, &HashMap::new(), &utc)
    };
    let repo_key = digest::project_key(repo);
    let filtered = markdown(Some(&repo_key), Some("Codex"));
    assert!(filtered.starts_with("# Agent work · Last 7 days · Oct 2, 2026 – Oct 8, 2026\n"));
    assert!(filtered.contains("2 sessions in 1 project"));
    assert_eq!(
        filtered
            .lines()
            .filter(|line| line.starts_with("## "))
            .collect::<Vec<_>>(),
        [r"## alpha \[REDACTED:email\] \[team\]"]
    );
    assert!(filtered.contains(r"**Fixed \*release\* with password=\[REDACTED:secret-value\]**"));
    assert!(filtered
        .contains(r"Shipped \<artifact\> to \[REDACTED:email\] Token: \[REDACTED:github-token\]"));
    assert!(filtered.contains("Chat second"));
    for excluded in [
        "example.test",
        token,
        "q4!",
        "Chat review",
        "Chat other",
        "too early",
        "too late",
    ] {
        assert!(
            !filtered.contains(excluded),
            "{excluded} appeared in the digest"
        );
    }
    let all = markdown(None, None);
    assert!(all.contains("4 sessions in 2 projects"));
    assert!(all.contains("## beta"));
    assert!(all.contains("Chat review"));
    assert!(!all.contains("example.test"));
}

#[test]
fn a_session_appears_on_the_days_it_started_and_was_last_active_not_between() {
    let resumed = [session("resumed", "C:/work/a", at(5, 9, 0), at(8, 8, 0))];
    assert_eq!(today(&resumed, "today", None).groups.len(), 1);
    assert_eq!(today(&resumed, "2026-10-05", None).groups.len(), 1);
    assert_eq!(today(&resumed, "2026-10-06", None).groups.len(), 0);
}

#[test]
fn recent_activity_is_active_and_activity_after_the_last_look_is_new() {
    let sessions = [
        session("active", "C:/work/a", at(8, 8, 0), at(8, 8, 55)),
        session("quiet", "C:/work/a", at(8, 7, 0), at(8, 7, 30)),
    ];
    let marks = |last_look| {
        today(&sessions, "today", last_look).groups[0]
            .sessions
            .iter()
            .map(|s| (s.row.id.clone(), s.active, s.new_since_last_look))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        marks(Some(at(8, 8, 0))),
        [
            ("active".into(), true, true),
            ("quiet".into(), false, false)
        ]
    );
    assert!(marks(None).iter().all(|(_, _, new)| !new));
}

#[test]
fn the_app_receives_flat_rows_with_their_marks() {
    let day = today(
        &[session("a", "C:/work/app", at(8, 8, 0), at(8, 8, 55))],
        "today",
        Some(at(8, 8, 0)),
    );
    let json = serde_json::to_value(&day).unwrap();
    assert_eq!(json["start"], at(8, 0, 0));
    let group = &json["groups"][0];
    assert_eq!(group["name"], "app");
    assert_eq!(group["lastActive"], at(8, 8, 55));
    let row = &group["sessions"][0];
    assert_eq!(row["id"], "a");
    assert_eq!(row["latestMessage"], "Latest from a");
    assert_eq!(
        (&row["active"], &row["newSinceLastLook"]),
        (&true.into(), &true.into())
    );
}
