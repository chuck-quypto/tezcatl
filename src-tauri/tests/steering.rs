use std::collections::HashMap;
use tezcatl_lib::{
    charters::{self, Change, Charter, Milestone},
    project_status::{Document, Finished, ProjectStatus, Pull, Remote, Sessions},
    projects::{Decision, GitHub, Projects, RemoteRepo},
    steering,
    suggestions::{self, Preferences, Work},
    vault::Error,
};

const DAY: i64 = 24 * 60 * 60 * 1000;
// 2026-10-14T12:00:00Z, a Wednesday
const NOW: i64 = 1_791_979_200_000;

fn ago(days: i64) -> String {
    chrono::DateTime::from_timestamp_millis(NOW - days * DAY)
        .unwrap()
        .to_rfc3339()
}

fn repo(name: &str) -> RemoteRepo {
    RemoteRepo {
        name: name.into(),
        url: format!("https://github.com/{name}"),
        description: String::new(),
        private: true,
        archived: false,
        fork: false,
        pushed_at: String::new(),
    }
}

struct Account(Vec<RemoteRepo>);
impl GitHub for Account {
    fn owned(&self) -> Result<Vec<RemoteRepo>, Error> {
        Ok(self.0.clone())
    }
    fn repo(&self, name: &str) -> Result<RemoteRepo, Error> {
        Ok(repo(name))
    }
}

fn tracked(names: &[&str]) -> (tempfile::TempDir, Projects) {
    let data = tempfile::tempdir().unwrap();
    let list = Projects::new(data.path().into()).unwrap();
    list.scan(&Account(names.iter().map(|n| repo(n)).collect()), 0)
        .unwrap();
    list.decide(
        &names.iter().map(|n| n.to_string()).collect::<Vec<_>>(),
        Decision::Tracked,
        0,
    )
    .unwrap();
    (data, list)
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

fn change(edit: impl FnOnce(&mut Change)) -> Change {
    let mut change = Change::default();
    edit(&mut change);
    change
}

fn work(kind: &str, priority: u32, task: &str) -> Work {
    Work {
        task: task.into(),
        reason: String::new(),
        url: None,
        kind: kind.into(),
        priority,
    }
}

fn charter(tier: &str, rank: Option<u32>, items: &[&str]) -> Charter {
    Charter {
        repo: "me/app".into(),
        tier: tier.into(),
        rank,
        milestone: Milestone {
            name: "Beta".into(),
            done_when: items.iter().map(|s| s.to_string()).collect(),
            target: String::new(),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn work_is_weighed_by_tier_rank_and_milestone() {
    let fix = work("fix-checks", 100, "Fix the failing checks on #3");
    let beta = work("handoff", 60, "Ship the beta build");
    // No charter: plain urgency.
    assert_eq!(steering::weigh(&fix, None, None).unwrap().score, 100.0);
    let focus = charter("focus", Some(1), &["Beta build shipped"]);
    let weighed = steering::weigh(&beta, Some(&focus), None).unwrap();
    assert_eq!(
        weighed.reasons,
        ["focus project", "toward the milestone \"Beta\""]
    );
    assert!((weighed.score - 60.0 * 3.18 * 1.5).abs() < 1e-9);
    // A focus project's milestone work outranks a red check on a maintained one.
    let maintain = charter("maintain", None, &[]);
    assert!(weighed.score > steering::weigh(&fix, Some(&maintain), None).unwrap().score);
    // Parked projects surface only for breakage.
    let parked = charter("parked", None, &[]);
    assert!(steering::weigh(&beta, Some(&parked), None).is_none());
    let broken = steering::weigh(&fix, Some(&parked), None).unwrap();
    assert_eq!(broken.score, 50.0);
    assert_eq!(broken.reasons[1], "parked project, but something is broken");
}

#[test]
fn only_unfinished_milestone_items_raise_the_priority_of_related_work() {
    let plan = charter(
        "focus",
        None,
        &["Beta build shipped", "Publish release notes"],
    );
    let briefing = tezcatl_lib::briefing::brief(&plan, &met_app(), NOW);
    let weight =
        |task| steering::weigh(&work("handoff", 60, task), Some(&plan), Some(&briefing)).unwrap();
    let ordinary = weight("Update menu icons");
    let finished = weight("Ship the beta build");
    let unfinished = weight("Publish release notes");
    assert_eq!(finished, ordinary);
    assert!(unfinished.score > ordinary.score);
    assert!(unfinished
        .reasons
        .iter()
        .any(|r| r.contains("toward the milestone")));
}

#[test]
fn suggestions_follow_the_owners_intent() {
    let mut red = status("me/red", 1);
    red.remote.pulls = vec![Pull {
        number: 3,
        title: "Tweak".into(),
        url: "pr/3".into(),
        checks: "failing".into(),
        ..Default::default()
    }];
    let mut app = status("me/app", 1);
    app.remote.documents = vec![Document {
        path: "docs/handoff.md".into(),
        excerpt: String::new(),
        next: Some("Ship the beta build".into()),
    }];
    let mut idle = status("me/idle", 1);
    idle.remote.issues = vec![tezcatl_lib::project_status::Issue {
        number: 1,
        title: "Ready".into(),
        url: "i/1".into(),
        labels: vec!["ready-for-agent".into()],
        updated: String::new(),
        blocked: false,
    }];
    let mut charters = HashMap::new();
    charters.insert(
        "me/app".to_string(),
        charter("focus", Some(1), &["Beta build shipped"]),
    );
    charters.insert("me/red".to_string(), charter("maintain", None, &[]));
    charters.insert("me/idle".to_string(), charter("parked", None, &[]));
    let result = suggestions::suggest(
        &[red, app, idle],
        &charters,
        vec![],
        &Preferences::default(),
        std::path::Path::new("r.toml"),
        vec![],
        NOW,
    );
    let order = result
        .suggestions
        .iter()
        .map(|s| s.project.as_str())
        .collect::<Vec<_>>();
    assert_eq!(order, ["me/app", "me/red"]);
    let text = suggestions::markdown(&result);
    assert!(
        text.contains("Priority: focus project; toward the milestone \"Beta\"."),
        "{text}"
    );
}

fn met_app() -> ProjectStatus {
    let mut app = status("me/app", 1);
    app.remote.done = vec![Finished {
        kind: "pull".into(),
        number: 3,
        title: "Ship the beta build".into(),
        url: "pr/3".into(),
        at: ago(1),
    }];
    app.remote.documents = vec![Document {
        path: "docs/handoff.md".into(),
        excerpt: String::new(),
        next: Some("Public launch".into()),
    }];
    app
}

#[test]
fn cli_rejects_a_milestone_answer_after_the_reviewed_plan_changes() {
    use tezcatl_lib::{
        cli,
        project_status::{GitHubStatus, Origin},
    };

    struct CachedRemote;
    impl GitHubStatus for CachedRemote {
        fn status(&self, _: &str) -> Result<Remote, Error> {
            Ok(met_app().remote)
        }
    }

    let (data, list) = tracked(&["me/app"]);
    std::fs::write(data.path().join("routing.toml"), "portfolio_repo = 'local'").unwrap();
    let now = cli::now();
    list.status(Ok(&CachedRemote), &[], false, None, now, &|_| {
        Origin::Unknown
    })
    .unwrap();
    list.set_charter(
        "me/app",
        &change(|c| {
            c.tier = Some("focus".into());
            c.milestone = Some("Beta".into());
            c.milestone_done_when = Some(vec!["Beta build shipped".into()]);
        }),
        None,
        3,
        now,
    )
    .unwrap();
    let run = |command: &[&str]| {
        let mut args = vec![
            "--data".into(),
            data.path().to_string_lossy().into_owned(),
            "projects".into(),
        ];
        args.extend(command.iter().map(|arg| arg.to_string()));
        let mut output = Vec::new();
        cli::run(&args, &mut output)?;
        Ok::<_, Error>(String::from_utf8(output).unwrap())
    };
    let listing = run(&["decisions"]).unwrap();
    let revision = listing
        .split_once("projects answer me/app milestone-met ")
        .unwrap()
        .1
        .split_whitespace()
        .next()
        .unwrap();
    list.set_charter(
        "me/app",
        &change(|c| c.milestone_target = Some("2099-01-01".into())),
        None,
        3,
        now,
    )
    .unwrap();

    let refused = run(&["answer", "me/app", "milestone-met", revision, "next"]).unwrap_err();
    assert!(refused.message.contains("decision or plan changed"));
    let plan = &list.charters().unwrap()["me/app"];
    assert_eq!(plan.milestone.name, "Beta");
    assert_eq!(plan.milestone.done_when, ["Beta build shipped"]);
    assert_eq!(plan.milestone.target, "2099-01-01");
}

#[test]
fn a_next_answer_requires_the_reviewed_suggestion_and_plan_revision() {
    let (data, list) = tracked(&["me/app"]);
    list.set_charter(
        "me/app",
        &change(|c| {
            c.tier = Some("focus".into());
            c.milestone = Some("Beta".into());
            c.milestone_done_when = Some(vec!["Beta build shipped".into()]);
            c.milestone_target = Some("2026-11-02".into());
        }),
        None,
        3,
        NOW,
    )
    .unwrap();
    let overview = |status| charters::overview(&list, &[status], 3, vec![], NOW).unwrap();
    let shown = overview(met_app());
    let reviewed = &shown.asks[0];
    let mut revised_option = reviewed.clone();
    revised_option.options[0]
        .change
        .as_mut()
        .unwrap()
        .milestone_target = Some("2026-12-03".into());
    assert!(list
        .answer_reviewed_ask(&[revised_option], reviewed, "next", None, 3, NOW)
        .is_err());
    let mut changed = met_app();
    changed.remote.documents[0].next = Some("New suggestion".into());
    let newer = overview(changed);
    assert!(list
        .answer_reviewed_ask(&newer.asks, reviewed, "next", None, 3, NOW)
        .is_err());

    // A same-day edit can also arrive after the backend rebuilt the question.
    list.set_charter(
        "me/app",
        &change(|c| c.milestone_target = Some("2026-12-01".into())),
        None,
        3,
        NOW,
    )
    .unwrap();
    assert!(list
        .answer_reviewed_ask(&shown.asks, reviewed, "next", None, 3, NOW)
        .is_err());
    let before = &list.charters().unwrap()["me/app"];
    assert_eq!(before.milestone.name, "Beta");
    assert_eq!(before.milestone.done_when, ["Beta build shipped"]);
    assert_eq!(before.milestone.target, "2026-12-01");
    // Hand-written plans may omit the repository already named by their file.
    rusqlite::Connection::open(data.path().join("projects.sqlite"))
        .unwrap()
        .execute(
            "UPDATE charters SET text=replace(text,?1,'') WHERE repo='me/app'",
            ["repo = \"me/app\"\n"],
        )
        .unwrap();
    let latest = overview(met_app());
    list.answer_reviewed_ask(&latest.asks, &latest.asks[0], "next", None, 3, NOW)
        .unwrap();
    assert_eq!(
        list.charters().unwrap()["me/app"].milestone.name,
        "Public launch"
    );
}

#[test]
fn signals_become_decisions_with_a_recommended_answer() {
    let (_data, list) = tracked(&["me/app", "me/old", "me/side", "me/late"]);
    let set = |repo: &str, edit: fn(&mut Change)| {
        list.set_charter(repo, &change(edit), None, 3, NOW).unwrap();
    };
    set("me/app", |c| {
        c.tier = Some("focus".into());
        c.milestone = Some("Beta".into());
        c.milestone_done_when = Some(vec!["Beta build shipped".into()]);
    });
    set("me/old", |c| c.tier = Some("focus".into()));
    set("me/side", |c| c.tier = Some("parked".into()));
    set("me/late", |c| {
        c.tier = Some("active".into());
        c.milestone = Some("RC".into());
        c.milestone_done_when = Some(vec!["Release candidate tagged".into()]);
        c.milestone_target = Some("2026-10-10".into());
    });
    let mut side = status("me/side", 1);
    side.sessions.recent = 4;
    let statuses = [met_app(), status("me/old", 30), side, status("me/late", 2)];
    let overview = charters::overview(&list, &statuses, 3, vec![], NOW).unwrap();
    let asks = overview
        .asks
        .iter()
        .map(|a| (a.repo.as_str(), a.kind.as_str(), a.recommended.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        asks,
        [
            ("me/app", "milestone-met", "next"),
            ("me/late", "at-risk", "clear target"),
            ("me/old", "stalled", "active"),
            ("me/side", "drift", "unpark"),
        ]
    );
    assert_eq!(
        overview.asks[0].question,
        "me/app met \"Beta\". Make \"Public launch\" the next milestone?"
    );
    let text = steering::asks_markdown(&overview.asks, &["me/new"], 2);
    assert!(text.starts_with(&format!("## Decisions needed\n\n- me/app met \"Beta\". Make \"Public launch\" the next milestone? **Recommended: next** (every done-when item has evidence (1 item), so the next milestone is due). Options: next / done / not yet. Answer: `tezcatl-cli projects answer me/app milestone-met {} \"<option>\"`.\n", overview.asks[0].revision())), "{text}");
    assert!(text.contains("- 2 more decisions: `tezcatl-cli projects decisions`.\n"));
    assert!(text.contains("- 1 project without a charter"));

    // Answering with a change updates the charter and logs the decision.
    list.answer_ask(
        &overview.asks,
        "me/app",
        "milestone-met",
        "next",
        None,
        3,
        NOW,
    )
    .unwrap();
    let app = &list.charters().unwrap()["me/app"];
    assert_eq!(app.milestone.name, "Public launch");
    assert!(app.milestone.done_when.is_empty());
    assert!(app.decisions[0]
        .text
        .contains("next milestone: Public launch"));
    // Keeping things as they are logs it and quiets the question for a week.
    list.answer_ask(
        &overview.asks,
        "me/side",
        "drift",
        "keep parked",
        None,
        3,
        NOW,
    )
    .unwrap();
    assert_eq!(list.charters().unwrap()["me/side"].tier, "parked");
    let again = charters::overview(&list, &statuses, 3, vec![], NOW).unwrap();
    assert!(!again.asks.iter().any(|a| a.repo == "me/side"));
    let later = charters::overview(&list, &statuses, 3, vec![], NOW + 8 * DAY).unwrap();
    assert!(later.asks.iter().any(|a| a.repo == "me/side"));
    // An unknown option says which ones there are.
    let wrong = list
        .answer_ask(&again.asks, "me/old", "stalled", "maybe", None, 3, NOW)
        .unwrap_err();
    assert_eq!(wrong.message, "Answer with one of: keep, active, park.");
}

#[test]
fn proposals_and_the_focus_question_are_answered_too() {
    let (_data, list) = tracked(&["me/a", "me/b"]);
    for repo in ["me/a", "me/b"] {
        list.set_charter(
            repo,
            &change(|c| c.tier = Some("active".into())),
            None,
            3,
            NOW,
        )
        .unwrap();
    }
    list.propose_charter_change(
        "me/b",
        &change(|c| c.goal = Some("Ship".into())),
        "",
        "ship b",
        NOW,
    )
    .unwrap();
    let mut a = status("me/a", 1);
    a.sessions.recent = 5;
    let statuses = [a, status("me/b", 1)];
    let overview = charters::overview(&list, &statuses, 3, vec![], NOW).unwrap();
    let kinds = overview
        .asks
        .iter()
        .map(|a| a.kind.as_str())
        .collect::<Vec<_>>();
    assert_eq!(kinds, ["proposal", "focus"]);
    assert_eq!(overview.asks[0].why, "you said \"ship b\"");
    assert_eq!(overview.asks[1].recommended, "me/a, me/b");
    list.answer_ask(&overview.asks, "me/b", "proposal", "accept", None, 3, NOW)
        .unwrap();
    list.answer_ask(&overview.asks, "", "focus", "me/a", None, 3, NOW)
        .unwrap();
    let saved = list.charters().unwrap();
    assert_eq!(saved["me/b"].goal, "Ship");
    assert_eq!(saved["me/a"].tier, "focus");
    assert!(charters::overview(&list, &statuses, 3, vec![], NOW)
        .unwrap()
        .asks
        .is_empty());
}

#[test]
fn the_weekly_review_covers_every_project() {
    let (_data, list) = tracked(&["me/app", "me/old", "me/side", "me/up"]);
    let set = |repo: &str, edit: fn(&mut Change)| {
        list.set_charter(repo, &change(edit), None, 3, NOW).unwrap();
    };
    set("me/app", |c| {
        c.tier = Some("focus".into());
        c.milestone = Some("Beta".into());
        c.milestone_done_when = Some(vec!["Beta build shipped".into()]);
    });
    set("me/old", |c| c.tier = Some("active".into()));
    set("me/side", |c| c.tier = Some("parked".into()));
    set("me/up", |c| c.tier = Some("maintain".into()));
    let mut side = status("me/side", 1);
    side.sessions.recent = 1;
    let mut up = status("me/up", 2);
    up.sessions.recent = 4;
    let statuses = [met_app(), status("me/old", 70), side, up];
    let overview = charters::overview(&list, &statuses, 3, vec![], NOW).unwrap();
    let text = steering::review(&overview, &statuses);
    assert!(
        text.starts_with("## Weekly steering review\n\n- Milestones met: me/app (Beta).\n"),
        "{text}"
    );
    assert!(text.contains("- Gone quiet: me/old (active, 70 days still).\n"));
    assert!(text.contains("me/old active → maintain (nothing moved for over 60 days; `tezcatl-cli projects charter me/old tier maintain`)"));
    assert!(text.contains("me/side parked → active (work happened this week;"));
    assert!(text.contains("me/up maintain → active (3 or more harness sessions this week;"));
    assert!(text.contains("- Proposed focus for the week (at most 3): me/app.\n"));
    assert!(text.contains("| me/app | focus | milestone met | 1/1 | 0 |"));

    let utc = |_: i64| 0;
    assert!(!steering::review_day("Monday", NOW, &utc));
    assert!(steering::review_day("wednesday", NOW, &utc));
    assert!(!steering::review_day("", NOW, &utc));
    // Late Wednesday in UTC is already Thursday at UTC+13.
    assert!(steering::review_day(
        "Thursday",
        NOW + 11 * 60 * 60 * 1000,
        &|_| 13 * 60
    ));
}

#[path = "fixtures/dispatched_pr.rs"]
mod legacy_dispatch;

#[test]
fn dispatched_pr_decisions_are_scoped_snoozable_and_close_follow_through() {
    let (data, list) = tracked(&["me/app"]);
    list.set_charter(
        "me/app",
        &change(|c| c.tier = Some("focus".into())),
        None,
        3,
        NOW,
    )
    .unwrap();
    for number in [7, 8] {
        legacy_dispatch::published(data.path(), "me/app", number, NOW - 100);
    }
    let mut app = status("me/app", 1);
    for (number, mergeable) in [(7, "MERGEABLE"), (8, "CONFLICTING")] {
        app.remote.pulls.push(Pull {
            number,
            checks: "passing".into(),
            mergeable: mergeable.into(),
            merge_state: "CLEAN".into(),
            draft: true,
            head_sha: format!("head-{number}"),
            ..Default::default()
        });
    }
    let asks = |at| {
        charters::overview(&list, std::slice::from_ref(&app), 3, vec![], at)
            .unwrap()
            .asks
            .into_iter()
            .filter(|a| a.dispatched_pr.is_some())
            .collect::<Vec<_>>()
    };
    list.reconcile_dispatched(std::slice::from_ref(&app), NOW)
        .unwrap();
    let first = asks(NOW);
    assert_eq!(first[0].question, "Decide on stalled dispatched PR #8");
    assert!(first[0].why.contains("conflict"));
    let ready = &first[1];
    assert_eq!(ready.question, "Review dispatched PR #7");
    assert_eq!(ready.recommended, "Open PR to review");
    let printed = steering::asks_markdown(&first, &[], 5);
    for text in [
        "Added CSV export",
        "checks passed on the draft",
        "https://github.com/me/app/pull/7",
        "Open PR to review / Snooze / Close order",
    ] {
        assert!(printed.contains(text), "{printed}");
    }
    list.answer_reviewed_ask(&first, ready, "Snooze", None, 3, NOW)
        .unwrap();
    assert_eq!(asks(NOW + DAY).len(), 1);
    let later = asks(NOW + 8 * DAY);
    assert_eq!(later.len(), 2);
    list.answer_reviewed_ask(&later, &later[1], "Close order", None, 3, NOW + 8 * DAY)
        .unwrap();
    assert_eq!(asks(NOW + 16 * DAY).len(), 1);
    assert!(list.charters().unwrap()["me/app"]
        .decisions
        .iter()
        .any(|d| d.text.contains("Close order")));
}
