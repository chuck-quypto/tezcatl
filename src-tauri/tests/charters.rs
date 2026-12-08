use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tezcatl_lib::{
    charters::{self, Change, Charter, Store},
    project_status::{Document, ProjectStatus, Remote, Sessions},
    projects::{Decision, GitHub, Projects, RemoteRepo},
    vault::Error,
};

const DAY: i64 = 24 * 60 * 60 * 1000;
// 2026-10-14T12:00:00Z
const NOW: i64 = 1_791_979_200_000;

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

// The portfolio repository: files by path with a SHA that changes on every write.
#[derive(Default)]
struct FakeStore {
    repo: Option<&'static str>,
    identity: Option<&'static str>,
    account_changed: Arc<AtomicBool>,
    files: Mutex<HashMap<String, (String, String)>>,
    writes: Mutex<usize>,
    offline: Mutex<bool>,
    during_list: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    during_read: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    during_upload_preflight: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}
impl FakeStore {
    fn put(&self, path: &str, text: &str) {
        let mut writes = self.writes.lock().unwrap();
        *writes += 1;
        self.files
            .lock()
            .unwrap()
            .insert(path.into(), (text.into(), format!("sha{writes}")));
    }
    fn text(&self, path: &str) -> Option<String> {
        self.files.lock().unwrap().get(path).map(|f| f.0.clone())
    }
}
fn offline() -> Error {
    Error {
        kind: "projects",
        message: "The GitHub CLI failed: could not connect".into(),
    }
}
impl Store for FakeStore {
    fn name(&self) -> String {
        self.repo.unwrap_or("me/portfolio").into()
    }
    fn sync_identity(&self) -> Result<String, Error> {
        Ok(self.identity.map_or_else(|| self.name(), String::from))
    }
    fn check_destination(&self) -> Result<(), Error> {
        if self.account_changed.load(Ordering::SeqCst) {
            return Err(Error {
                kind: "charters",
                message: "The GitHub account changed.".into(),
            });
        }
        Ok(())
    }
    fn list(&self) -> Result<Vec<(String, String)>, Error> {
        if *self.offline.lock().unwrap() {
            return Err(offline());
        }
        if let Some(edit) = self.during_list.lock().unwrap().take() {
            edit();
        }
        Ok(self
            .files
            .lock()
            .unwrap()
            .iter()
            .map(|(p, (_, sha))| (p.clone(), sha.clone()))
            .collect())
    }
    fn read(&self, path: &str, _sha: &str) -> Result<String, Error> {
        if let Some(edit) = self.during_read.lock().unwrap().take() {
            edit();
        }
        Ok(self.text(path).unwrap())
    }
    fn prepare_write(&self) -> Result<(), Error> {
        if let Some(edit) = self.during_upload_preflight.lock().unwrap().take() {
            edit();
        }
        Ok(())
    }
    fn write(&self, path: &str, text: &str, sha: Option<&str>, _: &str) -> Result<String, Error> {
        if *self.offline.lock().unwrap() {
            return Err(offline());
        }
        let current = self.files.lock().unwrap().get(path).map(|f| f.1.clone());
        if current.as_deref() != sha {
            return Err(Error {
                kind: "charters",
                message: "conflict".into(),
            });
        }
        self.put(path, text);
        Ok(self.files.lock().unwrap()[path].1.clone())
    }
}

fn change(edit: impl FnOnce(&mut Change)) -> Change {
    let mut change = Change::default();
    edit(&mut change);
    change
}

fn status(name: &str) -> ProjectStatus {
    ProjectStatus {
        name: name.into(),
        url: format!("https://github.com/{name}"),
        description: String::new(),
        pushed_at: String::new(),
        archived: false,
        fetched: Some(NOW),
        error: None,
        remote: Remote::default(),
        sessions: Sessions::default(),
    }
}

#[test]
fn a_charter_reads_back_as_written() {
    let mut charter = Charter {
        repo: "me/a".into(),
        tier: "focus".into(),
        rank: Some(1),
        goal: "A one-stop portfolio manager".into(),
        done_when: vec!["Projects move without me".into()],
        attention: "daily".into(),
        autonomy: "suggest".into(),
        harness: "any".into(),
        notes: "Never push to main.\n\nAsk before deleting.".into(),
        questions: vec!["Is macOS in scope?".into()],
        ..Default::default()
    };
    charter.milestone.name = "Capture intent".into();
    charter.milestone.target = "2026-10-31".into();
    charter.decisions.push(charters::Decision {
        date: "2026-10-14".into(),
        text: "Charters live in a private repository".into(),
    });
    let text = charter.to_text();
    assert!(text.starts_with("+++\nrepo = \"me/a\"\n"));
    assert!(
        text.contains("\n## Decisions\n\n- 2026-10-14: Charters live in a private repository\n")
    );
    assert_eq!(Charter::parse(&text).unwrap(), charter);
    // Windows line endings from a hand edit read the same.
    assert_eq!(
        Charter::parse(&text.replace('\n', "\r\n")).unwrap(),
        charter
    );
    assert!(Charter::parse("no front matter").is_err());
}

#[test]
fn a_change_checks_its_values_and_masks_secrets() {
    let mut charter = Charter::default();
    let bad = change(|c| c.tier = Some("urgent".into()));
    assert!(bad
        .apply(&mut charter, "2026-10-14")
        .unwrap_err()
        .message
        .contains("focus, active"));
    let bad = change(|c| c.milestone_target = Some("next week".into()));
    assert!(bad.apply(&mut charter, "2026-10-14").is_err());
    let good = change(|c| {
        c.tier = Some(" Active ".into());
        c.notes = Some("Deploy key ghp_abcdefghijklmnopqrstuvwxyz0123456789 stays out".into());
        c.decision = Some("Keep it small".into());
    });
    good.apply(&mut charter, "2026-10-14").unwrap();
    assert_eq!(charter.tier, "active");
    assert!(!charter
        .notes
        .contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"));
    assert_eq!(charter.decisions[0].text, "Keep it small");
    assert_eq!(charter.updated, "2026-10-14");
}

#[test]
fn both_sides_edits_are_merged_field_by_field() {
    let base = Charter {
        repo: "me/a".into(),
        tier: "active".into(),
        goal: "Old goal".into(),
        ..Default::default()
    };
    let mut ours = base.clone();
    ours.tier = "focus".into();
    ours.decisions.push(charters::Decision {
        date: "2026-10-14".into(),
        text: "ours".into(),
    });
    let mut theirs = base.clone();
    theirs.goal = "New goal".into();
    theirs.decisions.push(charters::Decision {
        date: "2026-10-13".into(),
        text: "theirs".into(),
    });
    let merged = charters::merge(&base, &ours, &theirs);
    assert_eq!(merged.tier, "focus");
    assert_eq!(merged.goal, "New goal");
    assert_eq!(
        merged
            .decisions
            .iter()
            .map(|d| d.text.as_str())
            .collect::<Vec<_>>(),
        ["theirs", "ours"]
    );
}

#[test]
fn owner_edits_are_saved_ranked_and_pushed_to_the_portfolio_repository() {
    let (_data, list) = tracked(&["me/a", "me/b", "me/c", "me/d"]);
    let store = FakeStore::default();
    let (saved, notice) = list
        .set_charter(
            "ME/A",
            &change(|c| {
                c.tier = Some("focus".into());
                c.goal = Some("Ship it".into());
            }),
            Some(&store),
            2,
            NOW,
        )
        .unwrap();
    assert_eq!(notice, None);
    assert_eq!(
        (saved.repo.as_str(), saved.rank, saved.autonomy.as_str()),
        ("me/a", Some(1), "suggest")
    );
    let pushed = Charter::parse(&store.text("charters/me/a.md").unwrap()).unwrap();
    assert_eq!(pushed.goal, "Ship it");
    // A new milestone records when it was set; restating it keeps that date.
    let milestone = |name: &str, now: i64| {
        list.set_charter(
            "me/a",
            &change(|c| c.milestone = Some(name.into())),
            None,
            2,
            now,
        )
        .unwrap()
        .0
        .milestone
        .since
    };
    let set = milestone("Beta", NOW);
    assert_eq!(set.len(), 10);
    assert_eq!(milestone("Beta", NOW + 3 * 86_400_000), set);
    assert_ne!(milestone("1.0", NOW + 3 * 86_400_000), set);
    assert_eq!(milestone("", NOW), "");
    list.set_charter(
        "me/b",
        &change(|c| c.tier = Some("focus".into())),
        Some(&store),
        2,
        NOW,
    )
    .unwrap();
    assert_eq!(list.charters().unwrap()["me/b"].rank, Some(2));
    // Focus is capped.
    let full = list
        .set_charter(
            "me/c",
            &change(|c| c.tier = Some("focus".into())),
            Some(&store),
            2,
            NOW,
        )
        .unwrap_err();
    assert!(full
        .message
        .contains("Focus is limited to 2 projects (me/a, me/b)"));
    assert!(!list.charters().unwrap().contains_key("me/c"));
    // Only tracked projects have charters.
    assert!(list
        .set_charter(
            "me/zzz",
            &change(|c| c.goal = Some("x".into())),
            None,
            2,
            NOW
        )
        .is_err());
    // Moving within a tier renumbers it.
    list.move_charter("me/b", true, Some(&store), NOW).unwrap();
    let charters = list.charters().unwrap();
    assert_eq!(
        (charters["me/b"].rank, charters["me/a"].rank),
        (Some(1), Some(2))
    );
    assert_eq!(
        Charter::parse(&store.text("charters/me/b.md").unwrap())
            .unwrap()
            .rank,
        Some(1)
    );
}

#[test]
fn a_batch_syncs_the_saved_charters_before_the_first_refused_change() {
    let (_data, list) = tracked(&["me/a", "me/b", "me/c"]);
    let store = FakeStore::default();
    let focus = change(|c| c.tier = Some("focus".into()));
    let changes = [
        ("me/a".into(), focus.clone()),
        ("me/b".into(), focus),
        ("me/c".into(), change(|c| c.tier = Some("active".into()))),
    ];
    let error = list
        .set_charters(&changes, Some(&store), 1, NOW)
        .unwrap_err();
    assert!(error.message.contains("Focus is limited to 1"));

    let saved = list.charters().unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved["me/a"].tier, "focus");
    let copy = store.text(&charters::path_of("me/a")).unwrap();
    assert_eq!(Charter::parse(&copy).unwrap(), saved["me/a"]);
    assert!(store.text(&charters::path_of("me/b")).is_none());
    assert!(store.text(&charters::path_of("me/c")).is_none());
}

#[test]
fn offline_edits_wait_and_merge_with_edits_made_elsewhere() {
    let (_data, list) = tracked(&["me/a", "me/b"]);
    let store = FakeStore::default();
    list.set_charter(
        "me/a",
        &change(|c| c.tier = Some("active".into())),
        Some(&store),
        3,
        NOW,
    )
    .unwrap();
    // Meanwhile, on the other computer: a new goal for me/a and a charter for me/b.
    let mut elsewhere = Charter::parse(&store.text("charters/me/a.md").unwrap()).unwrap();
    elsewhere.goal = "Goal from the Mac".into();
    store.put("charters/me/a.md", &elsewhere.to_text());
    store.put(
        "charters/me/b.md",
        &Charter {
            repo: "me/b".into(),
            tier: "parked".into(),
            ..Default::default()
        }
        .to_text(),
    );
    // Here, offline: a new milestone for me/a.
    *store.offline.lock().unwrap() = true;
    let (_, notice) = list
        .set_charter(
            "me/a",
            &change(|c| c.milestone = Some("Triage".into())),
            Some(&store),
            3,
            NOW,
        )
        .unwrap();
    assert!(notice.unwrap().contains("next sync"));
    assert_eq!(list.charter_sync_status().unwrap().unwrap().pending, 1);
    *store.offline.lock().unwrap() = false;
    let status = list.sync_charters(Some(&store), NOW + 1).unwrap();
    assert_eq!((status.pending, status.error), (0, None));
    let a = Charter::parse(&store.text("charters/me/a.md").unwrap()).unwrap();
    assert_eq!(
        (a.goal.as_str(), a.milestone.name.as_str()),
        ("Goal from the Mac", "Triage")
    );
    assert_eq!(list.charters().unwrap()["me/b"].tier, "parked");
    // A charter removed from the repository by hand goes here too.
    store.files.lock().unwrap().remove("charters/me/b.md");
    list.sync_charters(Some(&store), NOW + 2).unwrap();
    assert!(!list.charters().unwrap().contains_key("me/b"));
}

#[test]
fn local_only_charters_are_never_pending() {
    let (_data, list) = tracked(&["me/a"]);
    list.set_charter(
        "me/a",
        &change(|c| c.tier = Some("active".into())),
        None,
        3,
        NOW,
    )
    .unwrap();
    let status = list.sync_charters(None, NOW).unwrap();
    assert_eq!((status.repo.as_str(), status.pending), ("", 0));
    // Choosing a repository later pushes what was kept here.
    let store = FakeStore::default();
    list.sync_charters(Some(&store), NOW).unwrap();
    assert!(store.text("charters/me/a.md").is_some());
}

#[test]
fn resuming_remote_sync_merges_edits_kept_on_this_computer_against_the_saved_base() {
    let (data, list) = tracked(&["me/a"]);
    let store = FakeStore::default();
    let path = charters::path_of("me/a");
    list.set_charter(
        "me/a",
        &change(|c| c.tier = Some("active".into())),
        Some(&store),
        3,
        NOW,
    )
    .unwrap();
    let mut remote = Charter::parse(&store.text(&path).unwrap()).unwrap();
    let db = rusqlite::Connection::open(data.path().join("projects.sqlite")).unwrap();
    let row = || {
        db.query_row(
            "SELECT base,sha,pending FROM charters WHERE repo='me/a'",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, bool>(2)?,
                ))
            },
        )
        .unwrap()
    };
    let (base, sha, _) = row();
    list.set_charter(
        "me/a",
        &change(|c| c.goal = Some("Local goal".into())),
        None,
        3,
        NOW,
    )
    .unwrap();
    assert_eq!(list.sync_charters(None, NOW).unwrap().pending, 0);
    assert_eq!(list.charter_sync_status().unwrap().unwrap().pending, 0);
    assert_eq!(row(), (base, sha, true));
    remote.milestone.name = "Remote milestone".into();
    store.put(&path, &remote.to_text());
    let restarted = Projects::new(data.path().into()).unwrap();
    assert_eq!(
        restarted.sync_charters(Some(&store), NOW).unwrap().pending,
        0
    );
    let merged = &restarted.charters().unwrap()["me/a"];
    assert_eq!(merged.goal, "Local goal");
    assert_eq!(merged.milestone.name, "Remote milestone");
    assert_eq!(
        Charter::parse(&store.text(&path).unwrap()).unwrap(),
        *merged
    );

    // A database from before the fix may already have a false clean flag.
    restarted
        .set_charter(
            "me/a",
            &change(|c| c.goal = Some("Older offline edit".into())),
            None,
            3,
            NOW,
        )
        .unwrap();
    db.execute("UPDATE charters SET pending=0", []).unwrap();
    let mut remote = merged.clone();
    remote.notes = "Second remote edit".into();
    store.put(&path, &remote.to_text());
    restarted.sync_charters(Some(&store), NOW).unwrap();
    let merged = Charter::parse(&store.text(&path).unwrap()).unwrap();
    assert_eq!(merged.goal, "Older offline edit");
    assert_eq!(merged.notes, "Second remote edit");
}

#[test]
fn a_remote_merge_import_or_removal_preserves_a_plan_saved_during_listing() {
    let (data, list) = tracked(&["me/edited", "me/new", "me/removed"]);
    let store = FakeStore::default();
    let put = |name: &str, goal: &str| {
        let plan = Charter {
            repo: name.into(),
            tier: "active".into(),
            goal: goal.into(),
            ..Default::default()
        };
        store.put(&charters::path_of(name), &plan.to_text());
    };
    put("me/edited", "Original");
    put("me/removed", "Original");
    list.sync_charters(Some(&store), NOW).unwrap();
    list.set_charter(
        "me/edited",
        &change(|c| c.notes = Some("Offline notes".into())),
        None,
        3,
        NOW,
    )
    .unwrap();

    put("me/edited", "Remote revision");
    put("me/new", "Remote addition");
    store.files.lock().unwrap().remove("charters/me/removed.md");
    let writes = *store.writes.lock().unwrap();
    let writer = Projects::new(data.path().into()).unwrap();
    *store.during_list.lock().unwrap() = Some(Box::new(move || {
        for name in ["me/edited", "me/new", "me/removed"] {
            writer
                .set_charter(
                    name,
                    &change(|c| {
                        c.tier = Some("active".into());
                        c.goal = Some("New local revision".into());
                    }),
                    None,
                    3,
                    NOW,
                )
                .unwrap();
        }
    }));

    assert_eq!(list.sync_charters(Some(&store), NOW).unwrap().pending, 3);
    assert_eq!(*store.writes.lock().unwrap(), writes);
    let plans = list.charters().unwrap();
    for name in ["me/edited", "me/new", "me/removed"] {
        assert_eq!(plans[name].goal, "New local revision", "{name}");
    }
    assert_eq!(plans["me/edited"].notes, "Offline notes");
}

#[test]
fn a_charter_cannot_be_imported_or_ranked_under_a_different_repository() {
    let (data, list) = tracked(&["me/first", "me/second"]);
    let plan = |repo: &str, goal: &str, rank| Charter {
        repo: repo.into(),
        tier: "active".into(),
        goal: goal.into(),
        rank: Some(rank),
        ..Default::default()
    };
    let first = plan("me/first", "First plan", 1);
    let copied = plan("me/first", "Copied plan", 2);
    let store = FakeStore::default();
    store.put(&charters::path_of("me/first"), &first.to_text());
    list.sync_charters(Some(&store), NOW).unwrap();
    store.put(&charters::path_of("me/second"), &copied.to_text());
    assert!(list.sync_charters(Some(&store), NOW + 1).is_err());
    assert_eq!(list.charters().unwrap().len(), 1);

    // A copy already present in an older local database cannot participate in tier moves.
    let db = rusqlite::Connection::open(data.path().join("projects.sqlite")).unwrap();
    db.execute(
        "INSERT INTO charters VALUES('me/second',?1,NULL,NULL,1)",
        [copied.to_text()],
    )
    .unwrap();
    assert!(list.move_charter("me/second", true, None, NOW).is_err());
    assert_eq!(list.charters().unwrap()["me/first"], first);
}

#[test]
fn a_legacy_local_sync_establishes_bases_in_the_new_portfolio_without_deleting_plans() {
    let (data, list) = tracked(&["me/clean", "me/edited"]);
    let old = FakeStore::default();
    for name in ["me/clean", "me/edited"] {
        list.set_charter(
            name,
            &change(|c| c.tier = Some("focus".into())),
            Some(&old),
            3,
            NOW,
        )
        .unwrap();
    }
    list.set_charter(
        "me/edited",
        &change(|c| c.goal = Some("Local edit".into())),
        None,
        3,
        NOW,
    )
    .unwrap();
    let db = rusqlite::Connection::open(data.path().join("projects.sqlite")).unwrap();
    db.execute_batch(
        "DROP TABLE IF EXISTS charter_sync_runs;
         UPDATE charter_sync SET value = '{\"at\":0,\"repo\":\"\",\"error\":null,\"pending\":0}';",
    )
    .unwrap();
    let new = FakeStore {
        repo: Some("me/second-portfolio"),
        ..Default::default()
    };
    new.put(
        &charters::path_of("me/remote"),
        &Charter {
            repo: "me/remote".into(),
            ..Default::default()
        }
        .to_text(),
    );
    assert_eq!(list.sync_charters(Some(&new), NOW).unwrap().pending, 0);
    let plans = list.charters().unwrap();
    assert_eq!(plans["me/edited"].goal, "Local edit");
    assert_eq!(plans["me/clean"].tier, "focus");
    for name in ["me/clean", "me/edited"] {
        assert_eq!(
            new.text(&charters::path_of(name)).unwrap(),
            plans[name].to_text()
        );
    }
}

#[test]
fn combining_two_disabled_charters_requires_owner_review_before_dispatch() {
    for local_enables_autonomy in [true, false] {
        let (_data, projects) = tracked(&["me/app"]);
        let store = FakeStore::default();
        let path = charters::path_of("me/app");
        let base = Charter {
            repo: "me/app".into(),
            tier: "active".into(),
            autonomy: "suggest".into(),
            ..Default::default()
        };
        store.put(&path, &base.to_text());
        projects.sync_charters(Some(&store), NOW).unwrap();

        let mut remote = base;
        let local = if local_enables_autonomy {
            remote.budget.runs_per_day = 2;
            change(|edit| edit.autonomy = Some("approve-each".into()))
        } else {
            remote.autonomy = "approve-each".into();
            change(|edit| edit.runs_per_day = Some(2))
        };
        projects
            .set_charter("me/app", &local, None, 3, NOW + 1)
            .unwrap();
        store.put(&path, &remote.to_text());
        projects.sync_charters(Some(&store), NOW + 2).unwrap();
        let saved = Charter::parse(&store.text(&path).unwrap()).unwrap();
        assert_eq!(saved.autonomy, remote.autonomy);
        assert_eq!(saved.budget, remote.budget);

        let proposals = projects.charter_proposals().unwrap();
        assert_eq!(proposals.len(), 1);
        assert_eq!(proposals[0].change, local);
        projects
            .decide_charter_proposal(proposals[0].id, true, Some(&store), 3, NOW + 3)
            .unwrap();
        let reviewed = Charter::parse(&store.text(&path).unwrap()).unwrap();
        assert_eq!(reviewed.autonomy, "approve-each");
        assert_eq!(reviewed.budget.runs_per_day, 2);
    }
}

#[test]
fn an_offline_increase_cannot_overwrite_a_concurrent_remote_revocation() {
    let (_data, projects) = tracked(&["me/app"]);
    let remote = FakeStore::default();
    let path = charters::path_of("me/app");
    let mut revoked = Charter {
        repo: "me/app".into(),
        tier: "active".into(),
        autonomy: "approve-each".into(),
        standing: vec!["Update documentation".into(), "Run tests".into()],
        budget: charters::Budget { runs_per_day: 2 },
        ..Default::default()
    };
    remote.put(&path, &revoked.to_text());
    projects.sync_charters(Some(&remote), NOW).unwrap();
    projects
        .set_charter(
            "me/app",
            &Change {
                goal: Some("Ship the export".into()),
                autonomy: Some("standing".into()),
                standing: Some(vec!["Update documentation".into()]),
                runs_per_day: Some(5),
                ..Default::default()
            },
            None,
            3,
            NOW + 1,
        )
        .unwrap();
    revoked.autonomy = "suggest".into();
    revoked.standing = vec!["Run tests".into()];
    revoked.budget.runs_per_day = 0;
    remote.put(&path, &revoked.to_text());

    for now in [NOW + 2, NOW + 3] {
        assert_eq!(
            projects.sync_charters(Some(&remote), now).unwrap().pending,
            0
        );
        let published = Charter::parse(&remote.text(&path).unwrap()).unwrap();
        assert_eq!(published.goal, "Ship the export");
        assert_eq!(published.autonomy, "suggest");
        assert!(published.standing.is_empty());
        assert_eq!(published.budget.runs_per_day, 0);
    }
    let proposals = projects.charter_proposals().unwrap();
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0].change.runs_per_day, Some(5));
    assert_eq!(proposals[0].change.autonomy.as_deref(), Some("standing"));
    assert_eq!(
        proposals[0].change.standing.as_deref().unwrap(),
        ["Update documentation", "Run tests"]
    );
}

#[test]
fn migrating_a_synced_plan_without_a_destination_charter_requires_permission_review() {
    for legacy in [false, true] {
        let (data, projects) = tracked(&["me/app"]);
        let old = FakeStore {
            identity: Some("github.com/me/portfolio#1@me"),
            ..Default::default()
        };
        let path = charters::path_of("me/app");
        projects
            .set_charter(
                "me/app",
                &Change {
                    tier: Some("active".into()),
                    goal: Some("Keep this plan".into()),
                    autonomy: Some("standing".into()),
                    standing: Some(vec!["Update documentation".into()]),
                    runs_per_day: Some(3),
                    ..Default::default()
                },
                Some(&old),
                3,
                NOW,
            )
            .unwrap();
        let new = if legacy {
            rusqlite::Connection::open(data.path().join("projects.sqlite"))
                .unwrap()
                .execute_batch(
                    "DROP TABLE charter_sync_runs;
                     UPDATE charter_sync SET value = '{\"at\":0,\"repo\":\"\",\"error\":null,\"pending\":0}';",
                )
                .unwrap();
            FakeStore::default()
        } else {
            FakeStore {
                identity: Some("github.com/me/portfolio#2@me"),
                ..Default::default()
            }
        };
        assert_eq!(old.name(), new.name());
        let owner = Projects::new(data.path().into()).unwrap();
        *new.during_list.lock().unwrap() = Some(Box::new(move || {
            owner
                .set_charter(
                    "me/app",
                    &change(|c| c.notes = Some("Edited during sync".into())),
                    None,
                    3,
                    NOW + 1,
                )
                .unwrap();
        }));
        projects.sync_charters(Some(&new), NOW + 1).unwrap();
        assert!(new.text(&path).is_none());
        for now in [NOW + 2, NOW + 3] {
            assert_eq!(projects.sync_charters(Some(&new), now).unwrap().pending, 0);
            let published = Charter::parse(&new.text(&path).unwrap()).unwrap();
            assert_eq!(published.goal, "Keep this plan");
            assert_eq!(published.notes, "Edited during sync");
            assert_eq!(published.autonomy, "suggest");
            assert!(published.standing.is_empty());
            assert_eq!(published.budget.runs_per_day, 0);
        }
        let proposals = projects.charter_proposals().unwrap();
        assert_eq!(proposals.len(), 1);
        let review = &proposals[0].change;
        assert_eq!(review.autonomy.as_deref(), Some("standing"));
        assert_eq!(
            review.standing.as_deref().unwrap(),
            ["Update documentation"]
        );
        assert_eq!(review.runs_per_day, Some(3));
        projects
            .decide_charter_proposal(proposals[0].id, true, Some(&new), 3, NOW + 4)
            .unwrap();
        assert_eq!(
            Charter::parse(&new.text(&path).unwrap())
                .unwrap()
                .budget
                .runs_per_day,
            3
        );
    }
}

#[test]
fn an_imported_credential_stays_pending_when_moving_to_another_portfolio() {
    let (_data, projects) = tracked(&["me/app"]);
    let original = FakeStore::default();
    let path = charters::path_of("me/app");
    let token = format!("ghp_{}", "F".repeat(36));
    let plan = Charter {
        repo: "me/app".into(),
        notes: format!("Old deployment notes included {token}."),
        ..Default::default()
    };
    original.put(&path, &plan.to_text());
    assert_eq!(
        projects
            .sync_charters(Some(&original), NOW)
            .unwrap()
            .pending,
        0
    );
    assert_eq!(projects.charters().unwrap()["me/app"], plan);

    let destination = FakeStore {
        repo: Some("me/new-portfolio"),
        ..Default::default()
    };
    let problem = projects
        .sync_charters(Some(&destination), NOW + 1)
        .unwrap_err();
    assert!(problem.message.contains("notes"));
    assert!(!problem.message.contains(&token));
    assert_eq!(*destination.writes.lock().unwrap(), 0);
    let status = projects.charter_sync_status().unwrap().unwrap();
    assert_eq!(status.pending, 1);
    assert_eq!(projects.charters().unwrap()["me/app"], plan);

    projects
        .set_charter(
            "me/app",
            &change(|c| c.notes = Some("Updated deployment notes".into())),
            None,
            3,
            NOW + 2,
        )
        .unwrap();
    assert_eq!(
        projects
            .sync_charters(Some(&destination), NOW + 3)
            .unwrap()
            .pending,
        0
    );
    let uploaded = destination.text(&path).unwrap();
    assert!(uploaded.contains("Updated deployment notes"));
    assert!(!uploaded.contains(&token));
}

#[test]
fn a_legacy_overlap_imports_revoked_permissions_and_keeps_the_old_grant_for_review() {
    let (data, projects) = tracked(&["me/app"]);
    let old = FakeStore::default();
    let (mut revoked, _) = projects
        .set_charter(
            "me/app",
            &Change {
                tier: Some("active".into()),
                notes: Some("Local planning notes".into()),
                autonomy: Some("standing".into()),
                standing: Some(vec!["Update the documentation".into()]),
                runs_per_day: Some(2),
                ..Default::default()
            },
            Some(&old),
            3,
            NOW,
        )
        .unwrap();
    rusqlite::Connection::open(data.path().join("projects.sqlite"))
        .unwrap()
        .execute_batch(
            "DROP TABLE charter_sync_runs;
             UPDATE charter_sync SET value = '{\"at\":0,\"repo\":\"\",\"error\":null,\"pending\":0}';",
        )
        .unwrap();

    let remote = FakeStore::default();
    let path = charters::path_of("me/app");
    revoked.autonomy = "suggest".into();
    revoked.budget.runs_per_day = 0;
    revoked.standing.clear();
    remote.put(&path, &revoked.to_text());

    for now in [NOW + 1, NOW + 2] {
        assert_eq!(
            projects.sync_charters(Some(&remote), now).unwrap().pending,
            0
        );
        assert_eq!(projects.charters().unwrap()["me/app"], revoked);
        assert_eq!(remote.text(&path).unwrap(), revoked.to_text());
        assert_eq!(*remote.writes.lock().unwrap(), 1);
    }
    let proposals = projects.charter_proposals().unwrap();
    assert_eq!(proposals.len(), 1);
    let review = &proposals[0].change;
    assert_eq!(review.autonomy.as_deref(), Some("standing"));
    assert_eq!(
        review.standing.as_deref().unwrap(),
        ["Update the documentation"]
    );
    assert_eq!(review.runs_per_day, Some(2));
}

#[test]
fn delayed_charter_results_cannot_publish_after_the_route_or_sync_revision_changes() {
    for change_route in [true, false] {
        let (data, list) = tracked(&["me/app"]);
        let old = FakeStore::default();
        std::fs::write(
            data.path().join("routing.toml"),
            "portfolio_repo = 'me/portfolio'",
        )
        .unwrap();
        list.sync_charters(Some(&old), NOW).unwrap();
        old.put(
            &charters::path_of("me/app"),
            &Charter {
                repo: "me/app".into(),
                autonomy: "approve-each".into(),
                ..Default::default()
            }
            .to_text(),
        );
        let writer = Projects::new(data.path().into()).unwrap();
        *old.during_read.lock().unwrap() = Some(Box::new(move || {
            if change_route {
                std::fs::write(
                    writer.data().join("routing.toml"),
                    "portfolio_repo = 'local'",
                )
                .unwrap();
            } else {
                let current = FakeStore::default();
                writer.sync_charters(Some(&current), NOW + 2).unwrap();
            }
        }));

        assert!(
            list.sync_charters(Some(&old), NOW + 1).is_err(),
            "route changed: {change_route}"
        );
        assert!(list.charters().unwrap().is_empty());
        let at = if change_route { NOW } else { NOW + 2 };
        assert_eq!(list.charter_sync_status().unwrap().unwrap().at, at);
    }
}

#[test]
fn a_plan_edit_or_new_sync_during_upload_preflight_prevents_the_old_put() {
    for supersede_with_sync in [false, true] {
        let (data, projects) = tracked(&["me/app"]);
        let remote = FakeStore::default();
        let path = charters::path_of("me/app");
        let initial = Charter {
            repo: "me/app".into(),
            tier: "active".into(),
            autonomy: "approve-each".into(),
            ..Default::default()
        };
        remote.put(&path, &initial.to_text());
        projects.sync_charters(Some(&remote), NOW).unwrap();
        projects
            .set_charter(
                "me/app",
                &change(|c| c.runs_per_day = Some(2)),
                None,
                3,
                NOW + 1,
            )
            .unwrap();
        let owner = Projects::new(data.path().into()).unwrap();
        *remote.during_upload_preflight.lock().unwrap() = Some(Box::new(move || {
            if supersede_with_sync {
                let unavailable = FakeStore {
                    offline: Mutex::new(true),
                    ..Default::default()
                };
                assert!(owner.sync_charters(Some(&unavailable), NOW + 3).is_err());
            } else {
                owner
                    .set_charter(
                        "me/app",
                        &change(|c| c.runs_per_day = Some(0)),
                        None,
                        3,
                        NOW + 3,
                    )
                    .unwrap();
            }
        }));

        assert_eq!(
            projects.sync_charters(Some(&remote), NOW + 2).is_err(),
            supersede_with_sync
        );
        assert_eq!(remote.text(&path).unwrap(), initial.to_text());
        assert_eq!(*remote.writes.lock().unwrap(), 1);
        assert_eq!(
            projects.charters().unwrap()["me/app"].budget.runs_per_day,
            if supersede_with_sync { 2 } else { 0 }
        );
        assert_eq!(projects.charter_sync_status().unwrap().unwrap().pending, 1);
    }
}

#[test]
fn an_account_switch_after_upload_preflight_defers_the_put_to_the_same_named_portfolio() {
    let (_data, projects) = tracked(&["me/app"]);
    let remote = FakeStore::default();
    let path = charters::path_of("me/app");
    let plan = Charter {
        repo: "me/app".into(),
        tier: "active".into(),
        ..Default::default()
    };
    remote.put(&path, &plan.to_text());
    projects.sync_charters(Some(&remote), NOW).unwrap();
    projects
        .set_charter(
            "me/app",
            &change(|c| c.goal = Some("Finish the export".into())),
            None,
            3,
            NOW + 1,
        )
        .unwrap();
    let account_changed = Arc::clone(&remote.account_changed);
    *remote.during_upload_preflight.lock().unwrap() = Some(Box::new(move || {
        account_changed.store(true, Ordering::SeqCst);
    }));
    let failure = projects.sync_charters(Some(&remote), NOW + 2).unwrap_err();
    assert!(failure.message.contains("account changed"));
    assert_eq!(remote.text(&path).unwrap(), plan.to_text());
    assert_eq!(projects.charter_sync_status().unwrap().unwrap().pending, 1);
    assert_eq!(
        projects.charters().unwrap()["me/app"].goal,
        "Finish the export"
    );
}

#[test]
fn pending_proposal_text_is_masked_before_it_is_returned_or_stored() {
    let (data, list) = tracked(&["me/a"]);
    let secret = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let change_with = |text: &str| Change {
        tier: Some("active".into()),
        goal: Some(text.into()),
        done_when: Some(vec![text.into()]),
        milestone: Some(text.into()),
        milestone_done_when: Some(vec![text.into()]),
        standing: Some(vec![text.into()]),
        notes: Some(format!("Keep this note {text}")),
        questions: Some(vec![text.into()]),
        decision: Some(text.into()),
        ..Default::default()
    };
    let proposal = list
        .propose_charter_change("me/a", &change_with(secret), secret, secret, NOW)
        .unwrap();
    let db = rusqlite::Connection::open(data.path().join("projects.sqlite")).unwrap();
    let stored: String = db
        .query_row(
            "SELECT change FROM charter_proposals WHERE id=?1",
            [proposal.id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!stored.contains(secret));
    assert_eq!(
        serde_json::from_str::<Change>(&stored).unwrap(),
        proposal.change
    );
    assert!(!serde_json::to_string(&proposal).unwrap().contains(secret));
    assert_eq!(
        list.charter_proposals().unwrap(),
        std::slice::from_ref(&proposal)
    );
    assert_eq!(proposal.change, change_with("[REDACTED:github-token]"));
    list.decide_charter_proposal(proposal.id, true, None, 3, NOW)
        .unwrap();
    assert_eq!(
        list.charters().unwrap()["me/a"].notes,
        proposal.change.notes.unwrap()
    );
}

#[test]
fn opening_a_pending_proposal_from_an_older_version_masks_its_stored_change() {
    let (data, list) = tracked(&["me/a"]);
    let proposal = list
        .propose_charter_change(
            "me/a",
            &change(|c| c.tier = Some("active".into())),
            "",
            "",
            NOW,
        )
        .unwrap();
    let db = rusqlite::Connection::open(data.path().join("projects.sqlite")).unwrap();
    db.execute(
        "UPDATE charter_proposals SET change=?1 WHERE id=?2",
        rusqlite::params![
            r#"{"goal":"Ship with ghp_abcdefghijklmnopqrstuvwxyz0123456789"}"#,
            proposal.id
        ],
    )
    .unwrap();
    let pending = list.charter_proposals().unwrap();
    assert_eq!(
        pending[0].change.goal.as_deref(),
        Some("Ship with [REDACTED:github-token]")
    );
    let stored: String = db
        .query_row(
            "SELECT change FROM charter_proposals WHERE id=?1",
            [proposal.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Change>(&stored).unwrap(),
        pending[0].change
    );
}

#[test]
fn agents_propose_and_the_owner_decides() {
    let (_data, list) = tracked(&["me/a"]);
    let proposed = list
        .propose_charter_change(
            "me/a",
            &change(|c| c.tier = Some("parked".into())),
            "The owner said to pause it until m-dash ships.",
            "let's park a until m-dash ships",
            NOW,
        )
        .unwrap();
    assert!(list
        .propose_charter_change(
            "me/a",
            &change(|c| c.tier = Some("someday".into())),
            "x",
            "",
            NOW
        )
        .is_err());
    assert_eq!(
        list.charter_proposals().unwrap(),
        std::slice::from_ref(&proposed)
    );
    assert!(list.charters().unwrap().is_empty());
    list.decide_charter_proposal(proposed.id, true, None, 3, NOW)
        .unwrap();
    let charter = &list.charters().unwrap()["me/a"];
    assert_eq!(charter.tier, "parked");
    assert_eq!(
        charter.decisions[0].text,
        "The owner said to pause it until m-dash ships."
    );
    assert!(list.charter_proposals().unwrap().is_empty());
    let dropped = list
        .propose_charter_change("me/a", &change(|c| c.goal = Some("x".into())), "", "", NOW)
        .unwrap();
    list.decide_charter_proposal(dropped.id, false, None, 3, NOW)
        .unwrap();
    assert_eq!(list.charters().unwrap()["me/a"].goal, "");
    assert!(list
        .decide_charter_proposal(dropped.id, true, None, 3, NOW)
        .is_err());
}

#[test]
fn a_budget_change_and_its_approval_commit_together_before_sync() {
    let (data, list) = tracked(&["me/a"]);
    let store = FakeStore::default();
    list.set_charter(
        "me/a",
        &change(|c| c.tier = Some("active".into())),
        None,
        3,
        NOW,
    )
    .unwrap();
    let proposal = list
        .propose_charter_change(
            "me/a",
            &change(|c| c.runs_per_day = Some(2)),
            "New budget",
            "",
            NOW,
        )
        .unwrap();
    let db = rusqlite::Connection::open(data.path().join("projects.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER interrupt_approval BEFORE UPDATE OF state ON charter_proposals
        BEGIN SELECT RAISE(ABORT,'simulated interruption'); END;",
    )
    .unwrap();
    assert!(list
        .decide_charter_proposal(proposal.id, true, Some(&store), 3, NOW)
        .is_err());
    assert_eq!(list.charters().unwrap()["me/a"].budget.runs_per_day, 0);
    assert_eq!(
        list.charter_proposals().unwrap(),
        std::slice::from_ref(&proposal)
    );
    assert_eq!(*store.writes.lock().unwrap(), 0);

    db.execute_batch("DROP TRIGGER interrupt_approval").unwrap();
    let reader = Projects::new(data.path().into()).unwrap();
    let id = proposal.id;
    *store.during_list.lock().unwrap() = Some(Box::new(move || {
        assert!(reader.charter_proposals().unwrap().is_empty());
        assert_eq!(reader.charters().unwrap()["me/a"].budget.runs_per_day, 2);
        assert!(reader
            .decide_charter_proposal(id, false, None, 3, NOW)
            .is_err());
    }));
    list.decide_charter_proposal(id, true, Some(&store), 3, NOW)
        .unwrap();
    assert_eq!(list.charters().unwrap()["me/a"].decisions.len(), 1);
    assert!(list
        .decide_charter_proposal(id, true, None, 3, NOW)
        .is_err());
}

#[test]
fn drafts_come_from_activity_and_the_readme() {
    let mut busy = status("me/busy");
    busy.sessions.recent = 4;
    busy.remote.readme = Some("A tool that does things.".into());
    busy.remote.documents.push(Document {
        path: "docs/handoff.md".into(),
        excerpt: String::new(),
        next: Some("Ship the triage pass".into()),
    });
    let mut old = status("me/old");
    old.pushed_at = chrono_days_ago(200);
    old.description = "Old experiment".into();
    let mut recent = status("me/recent");
    recent.pushed_at = chrono_days_ago(30);
    let mut archived = status("me/gone");
    archived.archived = true;
    let drafted = |s: &ProjectStatus| charters::draft(s, NOW);
    assert_eq!(drafted(&busy).tier, "active");
    assert_eq!(drafted(&busy).goal, "A tool that does things.");
    assert_eq!(
        (drafted(&old).tier.as_str(), drafted(&old).goal.as_str()),
        ("parked", "Old experiment")
    );
    assert_eq!(drafted(&recent).tier, "maintain");
    assert_eq!(drafted(&archived).tier, "done");
    // The README is preferred over a GitHub description that may be stale.
    let mut described = busy.clone();
    described.description = "Something it used to be".into();
    assert_eq!(drafted(&described).goal, "A tool that does things.");
    assert_eq!(
        charters::questions(None, &described, NOW)[1].why,
        "its README"
    );

    let asked = charters::questions(None, &busy, NOW);
    let fields = asked.iter().map(|q| q.field.as_str()).collect::<Vec<_>>();
    assert_eq!(
        fields,
        ["tier", "goal", "doneWhen", "milestone", "attention"]
    );
    assert_eq!(asked[0].recommended, "active");
    assert_eq!(asked[0].why, "4 harness sessions on it this week");
    assert_eq!(asked[3].recommended, "Ship the triage pass");
    // A confirmed focus charter with a goal is asked only what is missing.
    let charter = Charter {
        repo: "me/busy".into(),
        tier: "focus".into(),
        goal: "Goal".into(),
        done_when: vec!["Done".into()],
        attention: "daily".into(),
        notes: "Careful".into(),
        questions: vec!["Is Linux in scope?".into()],
        milestone: charters::Milestone {
            name: "Triage".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let asked = charters::questions(Some(&charter), &busy, NOW);
    assert_eq!(
        asked.iter().map(|q| q.field.as_str()).collect::<Vec<_>>(),
        ["milestoneDoneWhen", "decision"]
    );
    // Maintained projects are not asked for milestones.
    let mut quiet = charter.clone();
    quiet.tier = "maintain".into();
    quiet.questions.clear();
    assert!(charters::questions(Some(&quiet), &busy, NOW).is_empty());
}

fn chrono_days_ago(days: i64) -> String {
    chrono::DateTime::from_timestamp_millis(NOW - days * DAY)
        .unwrap()
        .to_rfc3339()
}

#[test]
fn the_interview_starts_with_projects_that_have_no_charter() {
    let (_data, list) = tracked(&["me/a", "me/b", "me/c", "me/d"]);
    list.set_charter(
        "me/a",
        &change(|c| c.tier = Some("active".into())),
        None,
        3,
        NOW,
    )
    .unwrap();
    list.set_charter(
        "me/c",
        &change(|c| {
            c.tier = Some("parked".into());
            c.goal = Some("Someday".into());
        }),
        None,
        3,
        NOW,
    )
    .unwrap();
    let mut b = status("me/b");
    b.description = "Second project".into();
    // An archived project without a charter waits on nobody.
    let mut d = status("me/d");
    d.archived = true;
    let statuses = [status("me/a"), b, status("me/c"), d];
    let overview = charters::overview(&list, &statuses, 3, vec![], NOW).unwrap();
    assert_eq!(
        overview
            .entries
            .iter()
            .map(|e| (e.repo.as_str(), e.draft))
            .collect::<Vec<_>>(),
        [("me/a", false), ("me/c", false), ("me/b", true)]
    );
    let text = charters::interview(&overview, &statuses, 3);
    let b_at = text.find("## me/b (no charter yet)").unwrap();
    let a_at = text.find("## me/a\n").unwrap();
    assert!(b_at < a_at);
    assert!(text.contains("- GitHub description: Second project"));
    assert!(text.contains("[goal] What is the end goal for me/b, in a sentence or two? Recommended: Second project (its GitHub description)."));
    // Parked with a goal: nothing to ask.
    assert!(!text.contains("## me/c"));
    let listing = charters::markdown(&overview);
    assert!(listing.contains("## me/a\n\n- Tier: active #1\n"));
    assert!(listing.contains("## Drafts awaiting the owner (1)"));
}

#[test]
fn the_report_asks_for_missing_charters_and_open_proposals() {
    let (_data, list) = tracked(&["me/a", "me/b"]);
    let mut a = status("me/a");
    a.pushed_at = chrono_days_ago(1);
    let statuses = [a, status("me/b")];
    let prefs = tezcatl_lib::suggestions::Preferences::default();
    let utc = |_: i64| 0;
    let input = || tezcatl_lib::report::owner_input(&list, &statuses, &prefs, NOW, &utc).unwrap();
    assert!(input().starts_with("## Decisions needed\n\n"));
    assert!(input().contains("- 2 projects without a charter, so Tezcatl cannot tell what you want from them: me/a, me/b."));
    list.set_charter(
        "me/a",
        &change(|c| c.tier = Some("focus".into())),
        None,
        3,
        NOW,
    )
    .unwrap();
    list.set_charter(
        "me/b",
        &change(|c| c.tier = Some("parked".into())),
        None,
        3,
        NOW,
    )
    .unwrap();
    assert_eq!(input(), "");
    list.propose_charter_change(
        "me/b",
        &change(|c| c.tier = Some("active".into())),
        "Back on",
        "",
        NOW,
    )
    .unwrap();
    assert_eq!(
        input(),
        "## Decisions needed\n\n- Change me/b's charter: tier → active? **Recommended: accept** (Back on). Options: accept / reject. Answer: `tezcatl-cli projects accept|reject 1`.\n\n"
    );
}

#[test]
fn notes_may_hold_their_own_headings() {
    let charter = Charter {
        repo: "me/a".into(),
        tier: "focus".into(),
        notes: "Context first.\n\n## Never do\n- touch prod\n## Decisions".into(),
        ..Default::default()
    };
    let read = Charter::parse(&charter.to_text()).unwrap();
    assert_eq!(
        read.notes,
        "Context first.\n\n## Never do\n- touch prod\n### Decisions"
    );
    assert!(read.decisions.is_empty());
}

#[test]
fn a_new_charter_starts_with_its_tier_and_a_broken_file_is_never_replaced() {
    let (_data, list) = tracked(&["me/a", "me/b"]);
    let refused = list
        .set_charter(
            "me/a",
            &change(|c| c.goal = Some("Goal".into())),
            None,
            3,
            NOW,
        )
        .unwrap_err();
    assert!(refused.message.contains("start it with its tier"));
    let store = FakeStore::default();
    store.put("charters/me/b.md", "+++\ntier = [broken\n+++\n");
    list.sync_charters(Some(&store), NOW).unwrap();
    let refused = list
        .set_charter(
            "me/b",
            &change(|c| c.tier = Some("active".into())),
            Some(&store),
            3,
            NOW,
        )
        .unwrap_err();
    assert!(refused.message.contains("Fix or delete charters/me/b.md"));
    assert_eq!(
        store.text("charters/me/b.md").unwrap(),
        "+++\ntier = [broken\n+++\n"
    );
    let overview =
        charters::overview(&list, &[status("me/a"), status("me/b")], 3, vec![], NOW).unwrap();
    assert!(overview.notices[0].contains("The me/b charter does not read"));
}

#[test]
fn deleting_the_last_remote_charter_keeps_only_its_planning_content() {
    let (_data, projects) = tracked(&["me/app"]);
    let store = FakeStore::default();
    let path = charters::path_of("me/app");
    let plan = Charter {
        repo: "me/app".into(),
        goal: "Ship the export".into(),
        notes: "Keep CSV support".into(),
        autonomy: "standing".into(),
        standing: vec!["Update documentation".into()],
        budget: charters::Budget { runs_per_day: 2 },
        ..Default::default()
    };
    store.put(&path, &plan.to_text());
    projects.sync_charters(Some(&store), NOW).unwrap();
    store.files.lock().unwrap().remove(&path);
    projects.sync_charters(Some(&store), NOW + 1).unwrap();
    projects.sync_charters(Some(&store), NOW + 2).unwrap();
    assert!(store.text(&path).is_none());
    projects.sync_charters(None, NOW + 3).unwrap();

    let saved = &projects.charters().unwrap()["me/app"];
    assert_eq!(saved.goal, plan.goal);
    assert_eq!(saved.notes, plan.notes);
    assert_eq!(saved.autonomy, "suggest");
    assert!(saved.standing.is_empty());
    assert_eq!(saved.budget.runs_per_day, 0);
    let proposals = projects.charter_proposals().unwrap();
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0].change.runs_per_day, Some(2));
    assert_eq!(proposals[0].change.autonomy.as_deref(), Some("standing"));
}

#[test]
fn a_new_portfolio_repository_receives_every_charter_and_an_empty_one_deletes_nothing() {
    let (_data, list) = tracked(&["me/a"]);
    let first = FakeStore::default();
    list.set_charter(
        "me/a",
        &change(|c| c.tier = Some("active".into())),
        Some(&first),
        3,
        NOW,
    )
    .unwrap();
    // The same repository listing nothing (an outage or a reset) removes nothing here.
    first.files.lock().unwrap().clear();
    list.sync_charters(Some(&first), NOW).unwrap();
    assert!(list.charters().unwrap().contains_key("me/a"));

    struct Renamed(FakeStore);
    impl Store for Renamed {
        fn name(&self) -> String {
            "me/charters".into()
        }
        fn list(&self) -> Result<Vec<(String, String)>, Error> {
            self.0.list()
        }
        fn read(&self, path: &str, sha: &str) -> Result<String, Error> {
            self.0.read(path, sha)
        }
        fn write(
            &self,
            path: &str,
            text: &str,
            sha: Option<&str>,
            m: &str,
        ) -> Result<String, Error> {
            self.0.write(path, text, sha, m)
        }
    }
    // The other repository already has a charter for me/a from another computer: merged.
    let second = Renamed(FakeStore::default());
    second.0.put(
        "charters/me/a.md",
        &Charter {
            repo: "me/a".into(),
            tier: "active".into(),
            goal: "From the Mac".into(),
            ..Default::default()
        }
        .to_text(),
    );
    let status = list.sync_charters(Some(&second), NOW).unwrap();
    assert_eq!((status.repo.as_str(), status.pending), ("me/charters", 0));
    let a = Charter::parse(&second.0.text("charters/me/a.md").unwrap()).unwrap();
    assert_eq!(
        (a.tier.as_str(), a.goal.as_str(), a.rank),
        ("active", "From the Mac", Some(1))
    );
}

#[test]
fn moving_ignores_charters_of_projects_not_tracked_here() {
    let (_data, list) = tracked(&["me/a", "me/b"]);
    let store = FakeStore::default();
    store.put(
        "charters/other/lib.md",
        &Charter {
            repo: "other/lib".into(),
            tier: "active".into(),
            rank: Some(1),
            ..Default::default()
        }
        .to_text(),
    );
    list.sync_charters(Some(&store), NOW).unwrap();
    list.set_charters(
        &[
            ("me/a".into(), change(|c| c.tier = Some("active".into()))),
            ("me/b".into(), change(|c| c.tier = Some("active".into()))),
        ],
        Some(&store),
        3,
        NOW,
    )
    .unwrap();
    let ranks = |list: &Projects| {
        let charters = list.charters().unwrap();
        ["me/a", "me/b", "other/lib"].map(|r| charters[r].rank)
    };
    assert_eq!(ranks(&list), [Some(2), Some(3), Some(1)]);
    list.move_charter("me/b", true, Some(&store), NOW).unwrap();
    assert_eq!(ranks(&list), [Some(2), Some(1), Some(1)]);
    assert!(list.move_charter("other/lib", true, None, NOW).is_err());
}

#[test]
fn the_portfolio_repository_is_never_offered_as_a_new_project() {
    let (_data, list) = tracked(&["me/app"]);
    let store = FakeStore::default();
    list.sync_charters(Some(&store), NOW).unwrap();
    list.scan(
        &Account(vec![repo("me/app"), repo("me/portfolio"), repo("me/tool")]),
        NOW,
    )
    .unwrap();
    let portfolio = list.portfolio().unwrap();
    let names = |projects: &[tezcatl_lib::projects::Project]| {
        projects
            .iter()
            .map(|p| p.repo.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&portfolio.new), ["me/tool"]);
    assert_eq!(names(&portfolio.ignored), ["me/portfolio"]);
}
