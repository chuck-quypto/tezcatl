use std::{collections::HashMap, fs, path::Path, sync::Mutex};
use tezcatl_lib::{
    project_status::{Commit, GitHubStatus, Origin, Pull, Remote},
    projects::{Decision, GitHub, Projects, RemoteRepo},
    report,
    sessions::CatalogSession,
    suggestions::{self, Preferences},
    vault::Error,
};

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

struct Fake {
    names: Vec<String>,
    answers: Mutex<HashMap<String, Result<Remote, String>>>,
}
impl GitHub for Fake {
    fn owned(&self) -> Result<Vec<RemoteRepo>, Error> {
        Ok(self.names.iter().map(|n| repo(n)).collect())
    }
    fn repo(&self, name: &str) -> Result<RemoteRepo, Error> {
        Ok(repo(name))
    }
}
impl GitHubStatus for Fake {
    fn status(&self, name: &str) -> Result<Remote, Error> {
        self.answers
            .lock()
            .unwrap()
            .get(name)
            .cloned()
            .unwrap_or_else(|| Ok(Remote::default()))
            .map_err(|message| Error {
                kind: "projects",
                message,
            })
    }
}

fn pull(number: u64, checks: &str) -> Pull {
    Pull {
        number,
        title: format!("PR {number}"),
        url: format!("pr/{number}"),
        checks: checks.into(),
        mergeable: "MERGEABLE".into(),
        merge_state: "CLEAN".into(),
        ..Default::default()
    }
}

fn commit(message: &str, date: &str) -> Commit {
    Commit {
        sha: "abc1234".into(),
        message: message.into(),
        author: "me".into(),
        date: date.into(),
    }
}

fn chat(id: &str, harness: &str, project: &str, last: &str) -> CatalogSession {
    CatalogSession {
        id: id.into(),
        source: "s".into(),
        path: format!("{id}.jsonl"),
        session: id.into(),
        parent_session: None,
        harness: harness.into(),
        kind: "main".into(),
        title: format!("Chat {id}"),
        title_origin: "first prompt".into(),
        title_masked: Default::default(),
        project: project.into(),
        started: last.into(),
        last_active: last.into(),
        description: "asked".into(),
        latest_message: "done".into(),
        opening_evidence: None,
        latest_evidence: None,
        passages: 12,
        fingerprint: String::new(),
        antigravity_metadata_digest: None,
    }
}

// New York in October: UTC-4.
fn eastern(_: i64) -> i32 {
    -240
}
fn ms(value: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(value)
        .unwrap()
        .timestamp_millis()
}

fn report_data() -> tempfile::TempDir {
    let data = tempfile::tempdir().unwrap();
    let database = data.path().join("missing-mdash.sqlite");
    let preferences = Preferences {
        mdash_database: Some(database.clone()),
        ..Preferences::default()
    };
    fs::write(
        data.path().join(suggestions::PREFERENCES),
        toml::to_string(&preferences).unwrap(),
    )
    .unwrap();
    let (loaded, _, notice) = suggestions::preferences(data.path());
    assert!(notice.is_none(), "{notice:?}");
    assert_eq!(loaded.mdash_database, Some(database));
    data
}

#[test]
fn the_morning_is_the_latest_local_report_hour() {
    // 08:30 local: this morning at 06:00 local (10:00 UTC).
    assert_eq!(
        report::morning(ms("2026-10-13T12:30:00Z"), 6, &eastern),
        ms("2026-10-13T10:00:00Z")
    );
    // 05:00 local: yesterday's morning.
    assert_eq!(
        report::morning(ms("2026-10-13T09:00:00Z"), 6, &eastern),
        ms("2026-10-12T10:00:00Z")
    );
    // Daylight saving ends in New York on 2026-11-01: the boundary uses its own offset.
    let new_york = |at: i64| {
        if at < ms("2026-11-01T06:00:00Z") {
            -240
        } else {
            -300
        }
    };
    assert_eq!(
        report::morning(ms("2026-11-01T15:00:00Z"), 6, &new_york),
        ms("2026-11-01T11:00:00Z")
    );
}

#[test]
fn reports_say_what_moved_what_is_blocked_and_what_is_next() {
    let data = report_data();
    let list = Projects::new(data.path().into()).unwrap();
    let fake = Fake {
        names: vec!["me/tezcatl".into(), "me/quiet".into()],
        answers: Mutex::new(HashMap::new()),
    };
    list.scan(&fake, 0).unwrap();
    list.decide(
        &["me/tezcatl".into(), "me/quiet".into()],
        Decision::Tracked,
        0,
    )
    .unwrap();
    fake.answers.lock().unwrap().insert(
        "me/tezcatl".into(),
        Ok(Remote {
            pulls: vec![pull(82, "failing"), pull(83, "passing")],
            commits: vec![
                commit("Suggest next work", "2026-10-13T11:00:00Z"),
                commit("Older work", "2026-10-10T11:00:00Z"),
            ],
            ..Default::default()
        }),
    );
    let rows = vec![
        chat("a", "Codex", "/work/tezcatl", "2026-10-13T09:00:00Z"),
        chat("b", "Claude Code", "/work/tezcatl", "2026-10-13T11:00:00Z"),
        chat("old", "Codex", "/work/tezcatl", "2026-10-01T09:00:00Z"),
    ];
    let none = |_: &Path| Origin::Unknown;
    let first_at = ms("2026-10-13T12:30:00Z");
    let (first, made) = report::ensure(
        data.path(),
        &list,
        &rows,
        Ok(&fake as &dyn GitHubStatus),
        false,
        first_at,
        &none,
        &eastern,
    )
    .unwrap();
    assert!(made);
    let text = &first.markdown;
    assert!(!text.contains("Allowance (m-dash):"), "{text}");
    assert!(
        text.starts_with(
            "# Portfolio report · Tuesday, October 13, 2026\n\nSince 24 hours ago.\n\n"
        ),
        "{text}"
    );
    assert!(text.contains("### me/tezcatl\n\n- 1 commit: Suggest next work\n- 2 harness sessions (Claude Code 1, Codex 1): Chat b; Chat a\n"), "{text}");
    // The first report has nothing to compare pull requests with.
    assert!(!text.contains("Opened"), "{text}");
    assert!(text.contains("Quiet: me/quiet."), "{text}");
    assert!(
        text.contains("## Blocked\n\n- me/tezcatl: #82 PR 82 has failing checks\n"),
        "{text}"
    );
    assert!(text.contains("## Next\n\n1. **me/tezcatl**: Fix the failing checks on #82 PR 82 (Codex)\n2. **me/quiet**: Write the next plan: nothing is queued (Codex)\n"), "{text}");

    // Later the same morning, the saved report is returned.
    let (again, made) = report::ensure(
        data.path(),
        &list,
        &rows,
        Ok(&fake as &dyn GitHubStatus),
        false,
        first_at + 3_600_000,
        &none,
        &eastern,
    )
    .unwrap();
    assert!(!made);
    assert_eq!(again.id, first.id);

    // Next morning: #82 went green, #83 merged, #84 opened, and the quiet project failed to load.
    fake.answers.lock().unwrap().insert(
        "me/tezcatl".into(),
        Ok(Remote {
            pulls: vec![
                pull(82, "passing"),
                pull(84, "pending"),
                Pull {
                    updated: "2026-10-14T09:00:00Z".into(),
                    ..pull(83, "passing")
                },
            ],
            ..Default::default()
        }),
    );
    fake.answers
        .lock()
        .unwrap()
        .insert("me/quiet".into(), Err("rate limited".into()));
    let (second, made) = report::ensure(
        data.path(),
        &list,
        &rows,
        Ok(&fake as &dyn GitHubStatus),
        false,
        ms("2026-10-14T11:00:00Z"),
        &none,
        &eastern,
    )
    .unwrap();
    assert!(made);
    let text = &second.markdown;
    assert!(text.contains("Since the last report."), "{text}");
    assert!(
        text.contains(
            "- #82 checks went from failing to passing\n- Opened #84 PR 84\n- Updated #83 PR 83\n"
        ),
        "{text}"
    );
    assert!(!text.contains("Merged or closed"), "{text}");
    assert!(
        text.contains("- me/quiet: GitHub could not be read (rate limited)"),
        "{text}"
    );
    assert_eq!(second.since, first.created);
    assert_eq!(
        second.pulls.iter().map(|p| p.number).collect::<Vec<_>>(),
        [82, 84, 83]
    );

    // On demand, a new one is made even within the same morning.
    let (third, made) = report::ensure(
        data.path(),
        &list,
        &rows,
        Ok(&fake as &dyn GitHubStatus),
        true,
        ms("2026-10-14T11:05:00Z"),
        &none,
        &eastern,
    )
    .unwrap();
    assert!(made);
    assert!(third.id > second.id);
    assert!(
        third
            .markdown
            .contains("Nothing moved in the tracked projects.")
            || third.markdown.contains("### me/tezcatl"),
        "{}",
        third.markdown
    );
    assert_eq!(list.latest_report().unwrap().unwrap().id, third.id);
}

#[test]
fn a_missing_github_cli_is_reported_not_called_quiet() {
    let data = report_data();
    let list = Projects::new(data.path().into()).unwrap();
    let fake = Fake {
        names: vec!["me/a".into()],
        answers: Mutex::new(HashMap::new()),
    };
    list.scan(&fake, 0).unwrap();
    list.decide(&["me/a".into()], Decision::Tracked, 0).unwrap();
    let (report, _) = report::ensure(
        data.path(),
        &list,
        &[],
        Err("The GitHub CLI (gh) is not installed.".into()),
        false,
        ms("2026-10-13T12:30:00Z"),
        &|_| Origin::Unknown,
        &eastern,
    )
    .unwrap();
    assert!(
        report
            .markdown
            .contains("- me/a: GitHub could not be read (The GitHub CLI (gh) is not installed.)"),
        "{}",
        report.markdown
    );
}

#[path = "fixtures/dispatched_pr.rs"]
mod legacy_dispatch;

#[test]
fn the_morning_rollup_counts_dispatched_prs_and_keeps_merged_history() {
    let data = report_data();
    let list = Projects::new(data.path().into()).unwrap();
    let at = ms("2026-10-15T12:00:00Z");
    let fake = Fake {
        names: vec!["me/app".into()],
        answers: Mutex::new(HashMap::new()),
    };
    list.scan(&fake, at).unwrap();
    list.decide(&["me/app".into()], Decision::Tracked, at)
        .unwrap();
    list.set_charter(
        "me/app",
        &tezcatl_lib::charters::Change {
            tier: Some("focus".into()),
            ..Default::default()
        },
        None,
        3,
        at,
    )
    .unwrap();
    for n in [7, 8, 9] {
        legacy_dispatch::published(data.path(), "me/app", n, at - 100);
    }
    fake.answers.lock().unwrap().insert(
        "me/app".into(),
        Ok(Remote {
            pulls: vec![pull(7, "passing"), pull(8, "pending"), pull(12, "passing")],
            done: vec![tezcatl_lib::project_status::Finished {
                kind: "pull".into(),
                number: 9,
                ..Default::default()
            }],
            ..Default::default()
        }),
    );
    let report = |time| {
        report::ensure(
            data.path(),
            &list,
            &[],
            Ok(&fake),
            true,
            time,
            &|_| Origin::Unknown,
            &eastern,
        )
        .unwrap()
        .0
        .markdown
    };
    let first = report(at);
    assert!(first.contains("## Dispatched PRs\n\n1 ready for review · 0 in-flight fixes · 1 waiting on checks · 1 merged"), "{first}");
    assert!(
        first.contains("Review dispatched PR #7") && !first.contains("Review dispatched PR #12")
    );
    fake.answers
        .lock()
        .unwrap()
        .insert("me/app".into(), Ok(Remote::default()));
    let later = report(at + 86_400_000);
    assert!(
        later.contains("0 ready for review · 0 in-flight fixes · 0 waiting on checks · 0 merged"),
        "{later}"
    );
    assert!(list.dispatched_prs().unwrap().iter().any(
        |pr| pr.pr_number == Some(9) && pr.state == tezcatl_lib::dispatch::FollowState::Merged
    ));
}
