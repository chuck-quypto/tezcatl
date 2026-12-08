use std::{cell::RefCell, collections::HashMap, path::Path};
use tezcatl_lib::{
    charters::{Budget, Change, Charter},
    dispatch::{self, Agent, Branch, Workspace},
    projects::{Decision, DiscoveredRepo, GitHub, Projects, RemoteRepo, RepositoryIdentity},
    suggestions::{Headroom, Preferences, Suggestion, Suggestions, Work},
    vault::Error,
    work_orders::{OrderApproval, OrderEdit, WorkOrder},
};

const NOW: i64 = 1_791_979_200_000;
const HOUR: i64 = 60 * 60 * 1000;

fn suggestion(project: &str, kind: &str, task: &str, url: Option<&str>) -> Suggestion {
    Suggestion {
        project: project.into(),
        work: Work {
            task: task.into(),
            reason: "Next.".into(),
            url: url.map(Into::into),
            kind: kind.into(),
            priority: 60,
        },
        alternatives: vec![],
        harness: "Codex".into(),
        harness_reasons: vec![],
        review_first: false,
        prompt: format!("In {project}: {task}."),
        score: 60.0,
        intent: vec![],
    }
}

fn charter(repo: &str, autonomy: &str, runs: u32) -> Charter {
    Charter {
        repo: repo.into(),
        tier: "active".into(),
        autonomy: autonomy.into(),
        budget: Budget { runs_per_day: runs },
        ..Default::default()
    }
}

struct FixtureGitHub;

impl GitHub for FixtureGitHub {
    fn owned(&self) -> Result<Vec<RemoteRepo>, Error> {
        unreachable!()
    }

    fn repo(&self, name: &str) -> Result<RemoteRepo, Error> {
        Ok(RemoteRepo {
            name: name.into(),
            url: format!("https://github.com/{name}"),
            description: String::new(),
            private: true,
            archived: false,
            fork: false,
            pushed_at: String::new(),
        })
    }

    fn repo_with_identity(&self, name: &str, _: Option<&str>) -> Result<DiscoveredRepo, Error> {
        Ok(DiscoveredRepo {
            repo: self.repo(name)?,
            identity: Some(RepositoryIdentity {
                host: "github.com".into(),
                id: format!("fixture-{}", name.to_ascii_lowercase()),
            }),
        })
    }
}

fn charters(projects: &Projects, list: &[Charter]) -> HashMap<String, Charter> {
    for charter in list {
        projects.add(&FixtureGitHub, &charter.repo, NOW).unwrap();
        projects
            .set_charter(
                &charter.repo,
                &Change {
                    tier: Some(charter.tier.clone()),
                    standing: Some(charter.standing.clone()),
                    autonomy: Some(charter.autonomy.clone()),
                    runs_per_day: Some(charter.budget.runs_per_day),
                    ..Default::default()
                },
                None,
                3,
                NOW,
            )
            .unwrap();
    }
    projects.charters().unwrap()
}

// Drafts and approves one order per suggestion; returns their ids.
fn approved(list: &Projects, top: Vec<Suggestion>) -> Vec<i64> {
    for suggestion in &top {
        list.add(&FixtureGitHub, &suggestion.project, NOW).unwrap();
    }
    let drafted = list
        .draft_orders(
            &Suggestions {
                suggestions: top,
                headroom: vec![],
                preferences: String::new(),
                notices: vec![],
            },
            &HashMap::new(),
            NOW,
        )
        .unwrap();
    drafted
        .iter()
        .map(|o| approve_unattended(list, o).id)
        .collect()
}

fn approve_unattended(list: &Projects, order: &WorkOrder) -> WorkOrder {
    list.approve_order(
        order.id,
        &OrderApproval {
            revision: order.revision(),
            unattended: true,
        },
        NOW,
    )
    .unwrap()
}

#[derive(Default)]
struct FakeWorkspace<'a> {
    commits: usize,
    // The branch ends identical to the default branch.
    same: bool,
    calls: RefCell<Vec<String>>,
    published_bodies: RefCell<Vec<String>>,
    after_prepare: Option<&'a dyn Fn()>,
    before_prepare: Option<&'a dyn Fn() -> Result<(), Error>>,
    after_remote_lookup: Option<&'a dyn Fn()>,
    after_push: Option<&'a dyn Fn()>,
    lose_push_response: bool,
}

impl Workspace for FakeWorkspace<'_> {
    fn prepare(&self, order: &WorkOrder, branch: &Branch, dir: &Path) -> Result<String, Error> {
        if let Some(before_prepare) = self.before_prepare {
            before_prepare()?;
        }
        std::fs::create_dir_all(dir)?;
        self.calls
            .borrow_mut()
            .push(format!("prepare {} {branch:?}", order.repo));
        if let Some(after_prepare) = self.after_prepare {
            after_prepare();
        }
        Ok("base".into())
    }
    fn new_commits(
        &self,
        _repo: &str,
        _dir: &Path,
        _branch: &Branch,
        base: &str,
        message: &str,
    ) -> Result<usize, Error> {
        assert_eq!(base, "base");
        assert!(!message.is_empty());
        Ok(self.commits)
    }
    fn matches_base(&self, _repo: &str, _dir: &Path, _branch: &Branch) -> bool {
        self.same
    }
    fn publish(
        &self,
        repo: &str,
        _dir: &Path,
        branch: &Branch,
        title: &str,
        body: &str,
        publication: &dispatch::Publication<'_>,
    ) -> Result<String, Error> {
        if let Some(after_lookup) = self.after_remote_lookup {
            after_lookup();
        }
        assert!(
            body.contains("## Report\n\nDid it.")
                || body.contains("## Report\n\nPull request #3 now has no changes"),
            "{body}"
        );
        if self.after_push.is_some() || self.lose_push_response {
            let Branch::New(name) = branch else {
                panic!("the fixture is creating a draft PR for a new branch");
            };
            let pushed =
                publication.record_push_intent(42, name, &"b".repeat(40), title, body, None)?;
            let guard = publication.begin()?;
            self.calls.borrow_mut().push("push".into());
            drop(guard);
            if self.lose_push_response {
                return Err(dispatch::error("fixture lost the push response"));
            }
            if let Some(after_push) = self.after_push {
                after_push();
            }
            let pushed = publication.confirm_push(pushed)?;
            return self
                .resume_publication(repo, &pushed, publication)
                .map(Option::unwrap);
        }
        let _guard = publication.begin()?;
        self.calls
            .borrow_mut()
            .push(format!("publish {repo} {branch:?} {title}"));
        self.published_bodies.borrow_mut().push(body.into());
        Ok(format!("https://github.com/{repo}/pull/77"))
    }

    fn resume_publication(
        &self,
        repo: &str,
        pushed: &dispatch::PushedBranch,
        publication: &dispatch::Publication<'_>,
    ) -> Result<Option<String>, Error> {
        let _guard = publication.begin()?;
        assert_eq!(pushed.commit, "b".repeat(40));
        self.calls
            .borrow_mut()
            .push(format!("draft {}", pushed.branch));
        Ok(Some(format!("https://github.com/{repo}/pull/77")))
    }
}

struct FakeAgent(Result<String, String>);

impl Agent for FakeAgent {
    fn run(
        &self,
        harness: &str,
        _model: &str,
        dir: &Path,
        prompt: &str,
        launch: &dispatch::Launch<'_>,
    ) -> Result<String, Error> {
        drop(launch()?);
        assert_eq!(harness, "Codex");
        assert!(dir.is_dir());
        assert!(prompt.contains("Do not push"), "{prompt}");
        self.0.clone().map_err(|message| Error {
            kind: "test",
            message,
        })
    }
}

#[derive(Default)]
struct RecordingAgent(RefCell<Vec<String>>);

impl Agent for RecordingAgent {
    fn run(
        &self,
        _: &str,
        _: &str,
        _: &Path,
        prompt: &str,
        launch: &dispatch::Launch<'_>,
    ) -> Result<String, Error> {
        let _permit = launch()?;
        self.0.borrow_mut().push(prompt.into());
        Ok("Did it.".into())
    }
}

// An agent during whose run the owner marks the started order finished.
struct OwnerFinishes<'a>(&'a Projects, i64);

impl Agent for OwnerFinishes<'_> {
    fn run(
        &self,
        _: &str,
        _: &str,
        _: &Path,
        _: &str,
        launch: &dispatch::Launch<'_>,
    ) -> Result<String, Error> {
        drop(launch()?);
        self.0.decide_order(self.1, "finish", "", NOW).unwrap();
        Err(Error {
            kind: "test",
            message: "Stopped.".into(),
        })
    }
}

fn list() -> (tempfile::TempDir, Projects) {
    let data = tempfile::tempdir().unwrap();
    let list = Projects::new(data.path().into()).unwrap();
    (data, list)
}

#[test]
fn setting_aside_a_project_stops_dispatch_and_removes_it_from_status() {
    let (_data, list) = list();
    let known = charters(&list, &[charter("me/app", "approve-each", 2)]);
    let id = approved(
        &list,
        vec![suggestion("me/app", "handoff", "Build export", None)],
    )[0];
    let prefs = Preferences::default();
    let first = list.dispatch_status(&known, &[], &prefs, NOW).unwrap();
    assert_eq!(first.enabled, ["me/app"]);
    assert_eq!(first.waiting[0].order, id);
    charters(&list, &[charter("me/app", "suggest", 2)]);
    let revoked = list.dispatch_status(&known, &[], &prefs, NOW).unwrap();
    assert!(revoked.enabled.is_empty());
    assert!(revoked.waiting[0].why.contains("is set to suggest"));
    charters(&list, &[charter("me/app", "approve-each", 2)]);
    list.decide(&["ME/App".into()], Decision::Ignored, NOW + 1)
        .unwrap();

    let status = list.dispatch_status(&known, &[], &prefs, NOW + 1).unwrap();
    assert!(status.enabled.is_empty());
    assert!(status.waiting.is_empty());
    let workspace = FakeWorkspace::default();
    assert_eq!(
        list.dispatch_once(
            &workspace,
            &FakeAgent(Ok("Did it.".into())),
            &known,
            &[],
            &prefs,
            NOW + 1,
            &|| NOW + 1,
        )
        .unwrap(),
        None
    );
    assert!(workspace.calls.borrow().is_empty());
    assert!(list.dispatch_runs(10, NOW + 1).unwrap().is_empty());
    assert_eq!(list.work_order(id).unwrap().state, "approved");
}

#[test]
fn dispatch_sends_the_same_masked_text_shown_during_approval() {
    let token = format!("ghp_{}", "F".repeat(36));
    for edit in [
        OrderEdit {
            scope: Some(format!("Keep export local. Fixture token {token}")),
            ..Default::default()
        },
        OrderEdit {
            prompt: Some(format!("Build export. Fixture token {token}")),
            ..Default::default()
        },
    ] {
        let (_data, list) = list();
        let known = charters(&list, &[charter("me/app", "approve-each", 1)]);
        let id = approved(
            &list,
            vec![suggestion("me/app", "handoff", "Build export", None)],
        )[0];
        let order = list.edit_order(id, &edit, NOW).unwrap();
        let shown = tezcatl_lib::work_orders::view(order.clone());
        assert!(shown.prompt.contains("[REDACTED:github-token]"));
        assert!(shown.prompt.contains("Do not push"));
        assert!(!shown.prompt.contains(&token));
        assert!(tezcatl_lib::work_orders::detail(&order).contains(&shown.prompt));
        list.approve_order(
            id,
            &OrderApproval {
                revision: shown.revision,
                unattended: true,
            },
            NOW,
        )
        .unwrap();

        let agent = RecordingAgent::default();
        let run = list
            .dispatch_once(
                &FakeWorkspace::default(),
                &agent,
                &known,
                &[],
                &Preferences::default(),
                NOW,
                &|| NOW,
            )
            .unwrap()
            .unwrap();
        assert_eq!(run.outcome, "no-changes");
        assert_eq!(*agent.0.borrow(), [shown.prompt]);
    }
}

#[test]
fn claude_shell_dispatch_requires_an_isolated_worker() {
    let (data, list) = list();
    let known = charters(&list, &[charter("me/app", "approve-each", 1)]);
    let id = approved(
        &list,
        vec![suggestion("me/app", "handoff", "Build export", None)],
    )[0];
    let order = list
        .edit_order(
            id,
            &OrderEdit {
                harness: Some("Claude Code".into()),
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    approve_unattended(&list, &order);
    let workspace = FakeWorkspace::default();
    let agent = dispatch::CliAgent::new(data.path().to_path_buf());
    assert!(list
        .dispatch_once(
            &workspace,
            &agent,
            &known,
            &[],
            &Preferences::default(),
            NOW,
            &|| NOW
        )
        .unwrap()
        .is_none());
    assert!(workspace.calls.borrow().is_empty());
    let status = list
        .dispatch_status(&known, &[], &Preferences::default(), NOW)
        .unwrap();
    assert!(status.waiting[0].why.contains("isolated worker"));
    let missing = data.path().join("uncreated").join("checkout");
    let failure = agent
        .run("Claude Code", "", &missing, "Fixture prompt", &|| {
            panic!("Claude must not start")
        })
        .unwrap_err();
    assert!(failure.message.contains("isolated worker"));
}

#[test]
fn gates_say_why_an_approved_order_waits() {
    let (_data, list) = list();
    let id = approved(
        &list,
        vec![suggestion("me/app", "handoff", "Ship the beta", None)],
    )[0];
    let order = list.work_order(id).unwrap();
    let preferences = Preferences::default();
    let ready = charter("me/app", "approve-each", 2);
    let gate = |c: Option<&Charter>, runs, running, paused, headroom: &[Headroom]| {
        dispatch::gate(&order, c, runs, running, paused, headroom, &preferences)
    };
    assert_eq!(gate(Some(&ready), 0, false, false, &[]), None);
    assert_eq!(
        gate(Some(&ready), 0, false, true, &[]).unwrap(),
        "dispatch is paused"
    );
    assert_eq!(
        gate(None, 0, false, false, &[]).unwrap(),
        "me/app has no charter"
    );
    assert!(gate(Some(&charter("me/app", "", 2)), 0, false, false, &[])
        .unwrap()
        .starts_with("me/app is set to suggest; raise it to approve-each"));
    assert_eq!(
        gate(
            Some(&charter("me/app", "approve-each", 0)),
            0,
            false,
            false,
            &[]
        )
        .unwrap(),
        "me/app has no unattended runs in its budget (runs-per-day)"
    );
    assert_eq!(
        gate(Some(&ready), 2, false, false, &[]).unwrap(),
        "me/app used its 2 runs for today"
    );
    let low = Headroom {
        harness: "Codex".into(),
        remaining_percent: 10.0,
        window: "5h".into(),
        resets_at: None,
        observed_at: 0,
        stale: false,
        pace_hint: None,
    };
    assert_eq!(
        gate(Some(&ready), 0, false, false, std::slice::from_ref(&low)).unwrap(),
        "Codex is low (10% left)"
    );
    // Stale readings do not block.
    let stale = Headroom { stale: true, ..low };
    assert_eq!(gate(Some(&ready), 0, false, false, &[stale]), None);
    assert_eq!(
        gate(Some(&ready), 0, true, false, &[]).unwrap(),
        "another run is under way"
    );
}

#[test]
fn dispatch_requires_owner_consent_for_the_current_revision() {
    let (data, list) = list();
    let db = rusqlite::Connection::open(data.path().join("projects.sqlite")).unwrap();
    list.work_orders(&[]).unwrap();
    db.execute(
        "INSERT INTO work_orders(key,state,body,created) VALUES('task','approved',?1,1)",
        [r#"{"state":"approved","repo":"me/app","harness":"Codex","task":"Legacy task"}"#],
    )
    .unwrap();
    let id = db.last_insert_rowid();
    let preferences = Preferences::default();
    let known = charters(&list, &[charter("me/app", "approve-each", 2)]);
    let workspace = FakeWorkspace::default();
    let dispatch = || {
        list.dispatch_once(
            &workspace,
            &FakeAgent(Ok("Did it.".into())),
            &known,
            &[],
            &preferences,
            NOW,
            &|| NOW,
        )
    };
    assert!(dispatch().unwrap().is_none());
    assert!(workspace.calls.borrow().is_empty());
    let approved = approve_unattended(&list, &list.work_order(id).unwrap());
    assert_eq!(
        dispatch::gate(
            &approved,
            known.get("me/app"),
            0,
            false,
            false,
            &[],
            &preferences
        ),
        None
    );
    let edited = list
        .edit_order(
            id,
            &OrderEdit {
                prompt: Some("Unreviewed prompt.".into()),
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    assert_eq!(edited.state, "approved");
    assert!(dispatch().unwrap().is_none());
    assert!(workspace.calls.borrow().is_empty());
    assert!(list.dispatch_runs(10, NOW).unwrap().is_empty());
}

#[test]
fn raising_autonomy_keeps_a_stale_manual_approval_idle() {
    let (_data, list) = list();
    let drafted = list
        .draft_orders(
            &Suggestions {
                suggestions: vec![suggestion("me/app", "handoff", "Ship the beta", None)],
                headroom: vec![],
                preferences: String::new(),
                notices: vec![],
            },
            &charters(&list, &[charter("me/app", "suggest", 2)]),
            NOW,
        )
        .unwrap()
        .remove(0);
    let manual = list.decide_order(drafted.id, "approve", "", NOW).unwrap();
    assert_eq!(
        manual.approval,
        Some(OrderApproval {
            revision: drafted.revision(),
            unattended: false
        })
    );
    let workspace = FakeWorkspace::default();
    let raised = charters(&list, &[charter("me/app", "approve-each", 2)]);
    let dispatch = || {
        list.dispatch_once(
            &workspace,
            &FakeAgent(Ok("Did it.".into())),
            &raised,
            &[],
            &Preferences::default(),
            NOW,
            &|| NOW,
        )
        .unwrap()
    };
    assert!(dispatch().is_none());

    let edited = list
        .edit_order(
            manual.id,
            &OrderEdit {
                prompt: Some("Changed after approval.".into()),
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    assert_ne!(edited.revision(), manual.revision());
    let stale = OrderApproval {
        revision: manual.revision(),
        unattended: true,
    };
    assert!(list
        .approve_order(manual.id, &stale, NOW)
        .unwrap_err()
        .message
        .contains("Review it again"));
    assert!(dispatch().is_none());
    assert!(workspace.calls.borrow().is_empty());
    assert!(list.dispatch_runs(10, NOW).unwrap().is_empty());
}

#[test]
fn an_order_names_its_branch_and_never_a_default_one() {
    let (_data, list) = list();
    let ids = approved(
        &list,
        vec![
            suggestion("me/app", "handoff", "Ship the beta", None),
            suggestion(
                "me/app",
                "resolve-conflict",
                "Resolve the merge conflict on #169",
                Some("https://github.com/me/app/pull/169"),
            ),
        ],
    );
    let new = list.work_order(ids[0]).unwrap();
    assert_eq!(
        dispatch::branch_of(&new),
        Some(Branch::New("bg/ship-the-beta".into()))
    );
    assert_eq!(
        dispatch::branch_of(&list.work_order(ids[1]).unwrap()),
        Some(Branch::Pull(169))
    );
    let mut edited = new.clone();
    edited.branch = "main".into();
    assert_eq!(
        dispatch::branch_of(&edited),
        Some(Branch::New("bg/ship-the-beta".into()))
    );
    edited.branch = "a new branch, feature/beta-build".into();
    assert_eq!(
        dispatch::branch_of(&edited),
        Some(Branch::New("feature/beta-build".into()))
    );
    // About a pull request that the order does not identify: no branch, and the gate says so.
    edited.branch = "the pull request's own branch".into();
    assert_eq!(dispatch::branch_of(&edited), None);
    assert!(dispatch::gate(
        &edited,
        Some(&charter("me/app", "approve-each", 1)),
        0,
        false,
        false,
        &[],
        &Preferences::default()
    )
    .unwrap()
    .starts_with("the order is about a pull request but does not give its number"));
    for bad in ["main", "-x", "a..b", "a b", "bg/", "HEAD"] {
        assert!(!dispatch::valid_branch(bad), "{bad}");
    }
}

#[test]
fn a_legacy_approved_order_with_a_secret_branch_never_reaches_the_workspace() {
    let (data, list) = list();
    let token = format!("ghp_{}", "F".repeat(36));
    let known = charters(&list, &[charter("me/app", "approve-each", 1)]);
    let id = approved(
        &list,
        vec![suggestion("me/app", "handoff", "Build export", None)],
    )[0];
    let mut order = list.work_order(id).unwrap();
    order.branch = format!("a new branch, feature/{token}");
    order.approval = Some(OrderApproval {
        revision: order.revision(),
        unattended: true,
    });
    let database = rusqlite::Connection::open(data.path().join("projects.sqlite")).unwrap();
    database
        .execute(
            "UPDATE work_orders SET body=?1 WHERE id=?2",
            rusqlite::params![serde_json::to_string(&order).unwrap(), id],
        )
        .unwrap();
    let prefs = Preferences::default();
    let status = list.dispatch_status(&known, &[], &prefs, NOW).unwrap();
    assert!(status.waiting[0].why.contains("credential"));
    assert!(!status.waiting[0].why.contains(&token));
    let workspace = FakeWorkspace::default();
    let agent = RecordingAgent::default();
    assert!(list
        .dispatch_once(&workspace, &agent, &known, &[], &prefs, NOW, &|| NOW)
        .unwrap()
        .is_none());
    assert!(workspace.calls.borrow().is_empty());
    assert!(agent.0.borrow().is_empty());
    assert!(list.dispatch_runs(10, NOW).unwrap().is_empty());
}

#[test]
fn the_workspace_starts_only_after_both_the_order_and_run_are_recorded() {
    let (data, list) = list();
    let id = approved(
        &list,
        vec![suggestion("me/app", "handoff", "Ship the beta", None)],
    )[0];
    let db = rusqlite::Connection::open(data.path().join("projects.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER lose_claim BEFORE UPDATE OF state ON work_orders WHEN NEW.state='started'
         BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    let workspace = FakeWorkspace::default();
    let dispatch = || {
        list.dispatch_once(
            &workspace,
            &FakeAgent(Ok("Did it.".into())),
            &charters(&list, &[charter("me/app", "approve-each", 1)]),
            &[],
            &Preferences::default(),
            NOW,
            &|| NOW,
        )
    };
    assert_eq!(dispatch().unwrap(), None);
    assert!(workspace.calls.borrow().is_empty());
    assert!(list.dispatch_runs(10, NOW).unwrap().is_empty());
    assert_eq!(list.work_order(id).unwrap().state, "approved");

    db.execute_batch(
        "DROP TRIGGER lose_claim;
         CREATE TRIGGER lose_run BEFORE INSERT ON dispatch_runs
         BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    assert!(dispatch().is_err());
    assert!(workspace.calls.borrow().is_empty());
    assert!(list.dispatch_runs(10, NOW).unwrap().is_empty());
    assert_eq!(list.work_order(id).unwrap().state, "approved");
}

#[test]
fn a_run_publishes_finishes_its_order_and_counts_against_the_budget() {
    let (_data, list) = list();
    let ids = approved(
        &list,
        vec![
            suggestion("me/app", "handoff", "Ship the beta", None),
            suggestion("me/app", "issue", "#4 Add export", None),
            suggestion("me/idle", "handoff", "Write docs", None),
        ],
    );
    let known = charters(
        &list,
        &[
            charter("me/app", "approve-each", 1),
            charter("me/idle", "suggest", 3),
        ],
    );
    let workspace = FakeWorkspace {
        commits: 2,
        ..Default::default()
    };
    let agent = FakeAgent(Ok("Did it.".into()));
    let prefs = Preferences::default();
    let run = list
        .dispatch_once(&workspace, &agent, &known, &[], &prefs, NOW, &|| NOW + HOUR)
        .unwrap()
        .unwrap();
    assert_eq!(
        (run.order, run.outcome.as_str(), run.url.as_deref()),
        (
            ids[0],
            "published",
            Some("https://github.com/me/app/pull/77")
        )
    );
    assert_eq!(run.ended, Some(NOW + HOUR));
    assert_eq!(
        workspace.calls.borrow().as_slice(),
        [
            "prepare me/app New(\"bg/ship-the-beta\")",
            "publish me/app New(\"bg/ship-the-beta\") Ship the beta"
        ]
    );
    let order = list.work_order(ids[0]).unwrap();
    assert_eq!(order.state, "finished");
    assert_eq!(
        order.reason,
        format!("Run {} pushed https://github.com/me/app/pull/77", run.id)
    );

    // me/app's one run a day is used and me/idle only suggests: nothing more starts today.
    assert_eq!(
        list.dispatch_once(&workspace, &agent, &known, &[], &prefs, NOW + HOUR, &|| NOW)
            .unwrap(),
        None
    );
    let status = list
        .dispatch_status(&known, &[], &prefs, NOW + HOUR)
        .unwrap();
    assert_eq!(
        status
            .waiting
            .iter()
            .map(|w| (w.order, w.why.as_str()))
            .collect::<Vec<_>>(),
        [
            (ids[1], "me/app used its 1 run for today"),
            (
                ids[2],
                "me/idle is set to suggest; raise it to approve-each to let Tezcatl start approved orders"
            )
        ]
    );
    let text = dispatch::markdown(&status);
    assert!(text.contains("## Dispatched PRs"), "{text}");
    assert!(text.contains("#77 · Awaiting PR"), "{text}");
    assert!(text.contains(&format!(
        "- Run {} (order #{}) me/app with Codex: published, https://github.com/me/app/pull/77\n",
        run.id, ids[0]
    )));
    // A day later the budget allows the next one.
    let next = list
        .dispatch_once(
            &workspace,
            &agent,
            &known,
            &[],
            &prefs,
            NOW + 25 * HOUR,
            &|| NOW + 26 * HOUR,
        )
        .unwrap()
        .unwrap();
    assert_eq!(next.order, ids[1]);
}

#[test]
fn a_draft_pull_request_gets_a_masked_title_and_report() {
    let (_data, list) = list();
    let id = approved(
        &list,
        vec![suggestion("me/app", "handoff", "Ship the beta", None)],
    )[0];
    let title_token = format!("ghp_{}", "A".repeat(36));
    let report_token = format!("glpat-{}", "B".repeat(24));
    let edited = list
        .edit_order(
            id,
            &OrderEdit {
                task: Some(format!("Ship the beta {title_token}")),
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    approve_unattended(&list, &edited);
    let workspace = FakeWorkspace {
        commits: 1,
        ..Default::default()
    };
    let run = list
        .dispatch_once(
            &workspace,
            &FakeAgent(Ok(format!("Did it. {report_token}"))),
            &charters(&list, &[charter("me/app", "approve-each", 1)]),
            &[],
            &Preferences::default(),
            NOW,
            &|| NOW,
        )
        .unwrap()
        .unwrap();
    assert_eq!(run.outcome, "published");
    assert_eq!(
        workspace.calls.borrow().last().unwrap(),
        "publish me/app New(\"bg/ship-the-beta\") Ship the beta [REDACTED:github-token]"
    );
    let bodies = workspace.published_bodies.borrow();
    assert_eq!(bodies.len(), 1);
    assert!(bodies[0].contains("## Report\n\nDid it. [REDACTED:gitlab-token]"));
    assert!(!bodies[0].contains(&report_token));
    assert_eq!(run.detail, "Did it. [REDACTED:gitlab-token]");
}

#[test]
fn an_unmasked_token_in_either_pull_request_field_stops_the_publisher() {
    for in_title in [true, false] {
        let (_data, list) = list();
        let id = approved(
            &list,
            vec![suggestion("me/app", "handoff", "Ship the beta", None)],
        )[0];
        // Masking the synthetic Google key exposes a word boundary for the adjacent GitHub token.
        let token = format!("ghp_{}", "A".repeat(36));
        let adjacent = format!("AIza{}{token}", "B".repeat(35));
        let mut report = "Did it.".to_string();
        if in_title {
            let edited = list
                .edit_order(
                    id,
                    &OrderEdit {
                        task: Some(format!("Ship the beta {adjacent}")),
                        ..Default::default()
                    },
                    NOW,
                )
                .unwrap();
            approve_unattended(&list, &edited);
        } else {
            report = format!("Did it. {adjacent}");
        }
        let workspace = FakeWorkspace {
            commits: 1,
            ..Default::default()
        };
        let recording = RecordingAgent::default();
        let reporting = FakeAgent(Ok(report));
        let agent: &dyn Agent = if in_title { &recording } else { &reporting };
        let run = list
            .dispatch_once(
                &workspace,
                agent,
                &charters(&list, &[charter("me/app", "approve-each", 1)]),
                &[],
                &Preferences::default(),
                NOW,
                &|| NOW,
            )
            .unwrap()
            .unwrap();
        if in_title {
            assert!(recording.0.borrow().is_empty());
            assert!(workspace.calls.borrow().is_empty());
        }
        assert!(workspace.published_bodies.borrow().is_empty());
        assert_eq!(run.outcome, "failed");
        assert!(run.url.is_none());
        assert!(run.detail.contains("unmasked GitHub token"));
        assert!(!run.detail.contains(&token));
        assert_eq!(list.work_order(id).unwrap().state, "approved");
    }
}

#[test]
fn a_run_without_commits_or_that_fails_returns_its_order_to_approved() {
    let (_data, list) = list();
    let id = approved(
        &list,
        vec![suggestion("me/app", "handoff", "Ship the beta", None)],
    )[0];
    let known = charters(&list, &[charter("me/app", "approve-each", 5)]);
    let prefs = Preferences::default();
    let nothing = FakeWorkspace::default();
    let run = list
        .dispatch_once(
            &nothing,
            &FakeAgent(Ok("Could not find the build script.".into())),
            &known,
            &[],
            &prefs,
            NOW,
            &|| NOW,
        )
        .unwrap()
        .unwrap();
    assert_eq!(run.outcome, "no-changes");
    assert_eq!(run.detail, "Could not find the build script.");
    let order = list.work_order(id).unwrap();
    assert_eq!(order.state, "approved");
    assert_eq!(
        order.reason,
        format!(
            "Run {} no-changes: Could not find the build script.",
            run.id
        )
    );
    assert_eq!(nothing.calls.borrow().len(), 1);

    let failed = list
        .dispatch_once(
            &nothing,
            &FakeAgent(Err("Codex stopped.".into())),
            &known,
            &[],
            &prefs,
            NOW,
            &|| NOW,
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        (failed.outcome.as_str(), failed.detail.as_str()),
        ("failed", "Codex stopped.")
    );
    assert_eq!(list.work_order(id).unwrap().state, "approved");

    // Paused: nothing starts.
    list.pause_dispatch(true).unwrap();
    assert!(list.dispatch_paused());
    assert_eq!(
        list.dispatch_once(
            &nothing,
            &FakeAgent(Ok(String::new())),
            &known,
            &[],
            &prefs,
            NOW,
            &|| NOW
        )
        .unwrap(),
        None
    );
    list.pause_dispatch(false).unwrap();
    assert!(!list.dispatch_paused());
}

#[test]
fn pausing_during_agent_work_prevents_publication_and_keeps_the_order_approved() {
    struct PauseDuringRun<'a>(&'a Projects);
    impl Agent for PauseDuringRun<'_> {
        fn run(
            &self,
            _: &str,
            _: &str,
            _: &Path,
            _: &str,
            launch: &dispatch::Launch<'_>,
        ) -> Result<String, Error> {
            drop(launch()?);
            self.0.pause_dispatch(true)?;
            Ok("Did it.".into())
        }
    }

    let (_data, list) = list();
    let id = approved(
        &list,
        vec![suggestion("me/app", "handoff", "Ship the beta", None)],
    )[0];
    let workspace = FakeWorkspace {
        commits: 1,
        ..Default::default()
    };
    let known = charters(&list, &[charter("me/app", "approve-each", 1)]);
    let run = list
        .dispatch_once(
            &workspace,
            &PauseDuringRun(&list),
            &known,
            &[],
            &Preferences::default(),
            NOW,
            &|| NOW + HOUR,
        )
        .unwrap()
        .unwrap();
    assert_eq!(run.outcome, "failed");
    assert!(run.detail.contains("paused during the run"));
    assert!(run.url.is_none());
    assert_eq!(
        workspace.calls.borrow().as_slice(),
        ["prepare me/app New(\"bg/ship-the-beta\")"]
    );
    assert_eq!(list.work_order(id).unwrap().state, "approved");
    assert!(list.dispatch_paused());
}

#[test]
fn pause_or_finishing_the_order_during_provider_preflight_blocks_prompt_delivery() {
    struct PreparingAgent<'a> {
        before_provider_start: &'a dyn Fn(),
        received: RecordingAgent,
    }
    impl Agent for PreparingAgent<'_> {
        fn run(
            &self,
            harness: &str,
            model: &str,
            dir: &Path,
            prompt: &str,
            launch: &dispatch::Launch<'_>,
        ) -> Result<String, Error> {
            (self.before_provider_start)();
            self.received.run(harness, model, dir, prompt, launch)
        }
    }

    for pause in [true, false] {
        let (data, projects) = list();
        let known = charters(&projects, &[charter("me/app", "approve-each", 2)]);
        let order = approved(
            &projects,
            vec![suggestion("me/app", "handoff", "Build export", None)],
        )[0];
        let owner = Projects::new(data.path().into()).unwrap();
        let action = || {
            if pause {
                owner.pause_dispatch(true).unwrap();
            } else {
                owner.decide_order(order, "finish", "", NOW + 1).unwrap();
            }
        };
        let agent = PreparingAgent {
            before_provider_start: &action,
            received: RecordingAgent::default(),
        };
        let workspace = FakeWorkspace {
            commits: 1,
            ..Default::default()
        };
        let run = projects
            .dispatch_once(
                &workspace,
                &agent,
                &known,
                &[],
                &Preferences::default(),
                NOW,
                &|| NOW + 2,
            )
            .unwrap()
            .unwrap();
        assert_eq!(run.outcome, "failed");
        assert!(
            run.detail.contains(if pause {
                "paused"
            } else {
                "authorization changed"
            }),
            "{}",
            run.detail
        );
        assert!(agent.received.0.borrow().is_empty());
        assert!(workspace.published_bodies.borrow().is_empty());
        assert_eq!(
            projects.work_order(order).unwrap().state,
            if pause { "approved" } else { "finished" }
        );
    }
}

#[test]
fn setting_a_project_aside_or_revoking_its_charter_during_clone_blocks_the_prompt() {
    for change in ["untrack", "autonomy", "budget"] {
        let (data, list) = list();
        let known = charters(&list, &[charter("me/app", "approve-each", 2)]);
        let id = approved(
            &list,
            vec![suggestion("me/app", "handoff", "Build export", None)],
        )[0];
        let owner = Projects::new(data.path().into()).unwrap();
        let revoke = || match change {
            "untrack" => {
                owner
                    .decide(&["me/app".into()], Decision::Ignored, NOW)
                    .unwrap();
            }
            "autonomy" => {
                charters(&owner, &[charter("me/app", "suggest", 2)]);
            }
            _ => {
                charters(&owner, &[charter("me/app", "approve-each", 0)]);
            }
        };
        let workspace = FakeWorkspace {
            after_prepare: Some(&revoke),
            ..Default::default()
        };
        let agent = RecordingAgent::default();
        let run = list
            .dispatch_once(
                &workspace,
                &agent,
                &known,
                &[],
                &Preferences::default(),
                NOW,
                &|| NOW,
            )
            .unwrap()
            .unwrap();
        assert_eq!(run.outcome, "failed", "{change}");
        assert!(
            run.detail.contains("authorization"),
            "{change}: {}",
            run.detail
        );
        assert!(agent.0.borrow().is_empty(), "{change}");
        assert_eq!(list.work_order(id).unwrap().state, "approved", "{change}");
    }
}

#[test]
fn pause_acknowledged_during_the_remote_lookup_blocks_the_push() {
    let (data, list) = list();
    let known = charters(&list, &[charter("me/app", "approve-each", 1)]);
    let id = approved(
        &list,
        vec![suggestion("me/app", "handoff", "Build export", None)],
    )[0];
    let owner = Projects::new(data.path().into()).unwrap();
    let pause = || owner.pause_dispatch(true).unwrap();
    let workspace = FakeWorkspace {
        commits: 1,
        after_remote_lookup: Some(&pause),
        ..Default::default()
    };
    let run = list
        .dispatch_once(
            &workspace,
            &FakeAgent(Ok("Did it.".into())),
            &known,
            &[],
            &Preferences::default(),
            NOW,
            &|| NOW,
        )
        .unwrap()
        .unwrap();
    assert!(list.dispatch_paused());
    assert_eq!(run.outcome, "failed");
    assert!(run.detail.contains("paused during the run"));
    assert!(workspace.published_bodies.borrow().is_empty());
    assert_eq!(list.work_order(id).unwrap().state, "approved");
}

#[test]
fn finishing_an_order_or_setting_its_project_aside_during_preflight_blocks_publication() {
    for finish in [true, false] {
        let (data, projects) = list();
        let known = charters(&projects, &[charter("me/app", "approve-each", 1)]);
        let id = approved(
            &projects,
            vec![suggestion("me/app", "handoff", "Build export", None)],
        )[0];
        let owner = Projects::new(data.path().into()).unwrap();
        let stop = || {
            if finish {
                owner.decide_order(id, "finish", "", NOW).unwrap();
            } else {
                owner
                    .decide(&["me/app".into()], Decision::Ignored, NOW)
                    .unwrap();
            }
        };
        let workspace = FakeWorkspace {
            commits: 1,
            after_remote_lookup: Some(&stop),
            ..Default::default()
        };
        let run = projects
            .dispatch_once(
                &workspace,
                &FakeAgent(Ok("Did it.".into())),
                &known,
                &[],
                &Preferences::default(),
                NOW,
                &|| NOW,
            )
            .unwrap()
            .unwrap();
        assert_eq!(run.outcome, "failed");
        assert!(run.detail.contains("authorization changed"));
        assert!(workspace.published_bodies.borrow().is_empty());
        assert_eq!(
            projects.work_order(id).unwrap().state,
            if finish { "finished" } else { "approved" }
        );
    }
}

#[test]
fn a_pause_after_push_defers_draft_creation_and_resumes_the_same_run() {
    let (data, projects) = list();
    let known = charters(&projects, &[charter("me/app", "approve-each", 1)]);
    let id = approved(
        &projects,
        vec![suggestion("me/app", "handoff", "Build export", None)],
    )[0];
    let order = projects.work_order(id).unwrap();
    let Branch::New(branch) = dispatch::branch_of(&order).unwrap() else {
        panic!("the order should name a new branch");
    };
    let owner = Projects::new(data.path().into()).unwrap();
    let agent = RecordingAgent::default();
    let pause = || owner.pause_dispatch(true).unwrap();
    let workspace = FakeWorkspace {
        commits: 1,
        after_push: Some(&pause),
        ..Default::default()
    };
    let pass = |workspace: &FakeWorkspace<'_>, now| {
        projects
            .dispatch_once(
                workspace,
                &agent,
                &known,
                &[],
                &Preferences::default(),
                now,
                &|| now,
            )
            .unwrap()
    };
    let stopped = pass(&workspace, NOW).unwrap();
    assert_eq!(stopped.outcome, "failed");
    assert!(stopped.detail.contains("branch was pushed"));
    let awaiting = projects.dispatched_prs().unwrap().remove(0);
    assert_eq!(
        (awaiting.parent_run_id, awaiting.pr_number, awaiting.state),
        (stopped.id, None, dispatch::FollowState::AwaitingPr)
    );
    let pushed = tezcatl_lib::project_status::Pull {
        number: 77,
        draft: true,
        head_branch: branch.clone(),
        head_sha: "b".repeat(40),
        same_repository: true,
        checks: "pending".into(),
        ..Default::default()
    };
    let github = PullStatus(tezcatl_lib::project_status::Remote {
        pulls: vec![pushed],
        ..Default::default()
    });
    projects
        .status(Ok(&github), &[], true, None, NOW, &|_| {
            tezcatl_lib::project_status::Origin::Unknown
        })
        .unwrap();
    assert_eq!(projects.dispatched_prs().unwrap()[0].pr_number, Some(77));
    assert!(stopped.detail.contains("paused during the run"));
    assert_eq!(workspace.calls.borrow().last().unwrap(), "push");
    assert!(pass(&workspace, NOW + 1).is_none());
    assert_eq!(projects.work_order(id).unwrap().state, "approved");
    assert_eq!(agent.0.borrow().len(), 1);

    owner.pause_dispatch(false).unwrap();
    let restarted_workspace = FakeWorkspace::default();
    let published = pass(&restarted_workspace, NOW + 2).unwrap();
    assert_eq!(published.id, stopped.id);
    assert_eq!(published.outcome, "published");
    assert_eq!(
        published.url.as_deref(),
        Some("https://github.com/me/app/pull/77")
    );
    assert_eq!(
        &*restarted_workspace.calls.borrow(),
        &[format!("draft {branch}")]
    );
    assert_eq!(agent.0.borrow().len(), 1);
    assert_eq!(projects.work_order(id).unwrap().state, "finished");
    assert_eq!(projects.dispatch_runs(10, NOW + 3).unwrap().len(), 1);
}

#[test]
fn a_push_that_loses_its_response_resumes_publication_without_another_agent_run() {
    let (_data, projects) = list();
    let known = charters(&projects, &[charter("me/app", "approve-each", 1)]);
    let id = approved(
        &projects,
        vec![suggestion("me/app", "handoff", "Build export", None)],
    )[0];
    let agent = RecordingAgent::default();
    let pass = |workspace: &FakeWorkspace<'_>, now| {
        projects
            .dispatch_once(
                workspace,
                &agent,
                &known,
                &[],
                &Preferences::default(),
                now,
                &|| now,
            )
            .unwrap()
            .unwrap()
    };
    let workspace = FakeWorkspace {
        commits: 1,
        lose_push_response: true,
        ..Default::default()
    };
    let first = pass(&workspace, NOW);
    assert_eq!(first.outcome, "failed");
    assert!(first.detail.contains("push result is unconfirmed"));
    assert_eq!(workspace.calls.borrow().last().unwrap(), "push");
    assert_eq!(agent.0.borrow().len(), 1);

    let restarted = FakeWorkspace::default();
    let resumed = pass(&restarted, NOW + 1);
    assert_eq!(resumed.id, first.id);
    assert_eq!(resumed.outcome, "published");
    assert_eq!(
        resumed.url.as_deref(),
        Some("https://github.com/me/app/pull/77")
    );
    assert_eq!(restarted.calls.borrow().len(), 1);
    assert!(restarted.calls.borrow()[0].starts_with("draft "));
    assert_eq!(agent.0.borrow().len(), 1);
    assert_eq!(projects.dispatch_runs(10, NOW + 2).unwrap().len(), 1);
    assert_eq!(projects.work_order(id).unwrap().state, "finished");
}

#[test]
fn a_git_deadline_records_failure_and_allows_the_next_dispatch_pass() {
    let (data, projects) = list();
    let known = charters(&projects, &[charter("me/app", "approve-each", 2)]);
    let id = approved(
        &projects,
        vec![suggestion("me/app", "handoff", "Build export", None)],
    )[0];
    let expired = || {
        tezcatl_lib::runner_process::output_before(
            std::process::Command::new(data.path().join("never-spawn")),
            "git",
            std::time::Instant::now(),
            1024,
            || -> Result<(), Error> { panic!("an expired command cannot acquire its start guard") },
        )
        .map(|_| ())
    };
    let agent = RecordingAgent::default();
    let pass = |workspace: &FakeWorkspace<'_>, now| {
        projects
            .dispatch_once(
                workspace,
                &agent,
                &known,
                &[],
                &Preferences::default(),
                now,
                &|| now,
            )
            .unwrap()
            .unwrap()
    };
    let failed = pass(
        &FakeWorkspace {
            before_prepare: Some(&expired),
            ..Default::default()
        },
        NOW,
    );
    assert_eq!(failed.outcome, "failed");
    assert!(failed.detail.contains("git exceeded its deadline"));
    assert!(agent.0.borrow().is_empty());
    assert_eq!(projects.work_order(id).unwrap().state, "approved");
    let next = pass(
        &FakeWorkspace {
            commits: 1,
            ..Default::default()
        },
        NOW + 1,
    );
    assert_eq!(next.outcome, "published");
    assert_ne!(next.id, failed.id);
}

#[test]
fn an_owner_decision_during_a_run_stands_and_a_cut_off_run_gives_its_order_back() {
    let (data, list) = list();
    let ids = approved(
        &list,
        vec![
            suggestion("me/app", "handoff", "Ship the beta", None),
            suggestion("me/app", "issue", "#4 Add export", None),
        ],
    );
    let known = charters(&list, &[charter("me/app", "approve-each", 5)]);
    let prefs = Preferences::default();
    let run = list
        .dispatch_once(
            &FakeWorkspace::default(),
            &OwnerFinishes(&list, ids[0]),
            &known,
            &[],
            &prefs,
            NOW,
            &|| NOW,
        )
        .unwrap()
        .unwrap();
    assert_eq!(run.outcome, "failed");
    assert_eq!(list.work_order(ids[0]).unwrap().state, "finished");

    // An abandoned claim is closed and its order is approved again.
    let started = list.decide_order(ids[1], "start", "", NOW).unwrap();
    assert_eq!(started.state, "started");
    let db = rusqlite::Connection::open(data.path().join("projects.sqlite")).unwrap();
    db.execute(
        "INSERT INTO dispatch_runs(order_id,repo,harness,started,outcome) VALUES(?1,'me/app','Codex',?2,'running')",
        rusqlite::params![ids[1], NOW],
    )
    .unwrap();
    let runs = list.dispatch_runs(10, NOW + 4 * HOUR).unwrap();
    assert_eq!(runs[0].outcome, "failed");
    let order = list.work_order(ids[1]).unwrap();
    assert_eq!(order.state, "approved");
    assert_eq!(order.reason, format!("Run {} was cut off", runs[0].id));
}

#[test]
fn a_scheduled_pass_recovers_a_recent_abandoned_claim_before_selecting_work() {
    let (data, projects) = list();
    let known = charters(&projects, &[charter("me/app", "approve-each", 2)]);
    let order = approved(
        &projects,
        vec![suggestion("me/app", "handoff", "Build export", None)],
    )[0];
    projects.dispatch_runs(0, NOW).unwrap();
    projects.decide_order(order, "start", "", NOW).unwrap();
    let db = rusqlite::Connection::open(data.path().join("projects.sqlite")).unwrap();
    db.execute(
        "INSERT INTO dispatch_runs(order_id,repo,harness,started,outcome) VALUES(?1,'me/app','Codex',?2,'running')",
        rusqlite::params![order, NOW],
    ).unwrap();
    let abandoned = db.last_insert_rowid();

    let workspace = FakeWorkspace {
        commits: 1,
        ..Default::default()
    };
    let run = projects
        .dispatch_once(
            &workspace,
            &FakeAgent(Ok("Did it.".into())),
            &known,
            &[],
            &Preferences::default(),
            NOW + 1,
            &|| NOW + 2,
        )
        .unwrap()
        .unwrap();
    assert!(run.id > abandoned);
    assert_eq!((run.order, run.outcome.as_str()), (order, "published"));
    assert_eq!(projects.work_order(order).unwrap().state, "finished");
    let runs = projects.dispatch_runs(10, NOW + 2).unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(
        (runs[1].id, runs[1].outcome.as_str(), runs[1].ended),
        (abandoned, "failed", Some(NOW + 1))
    );
    assert_eq!(workspace.published_bodies.borrow().len(), 1);
}

#[test]
fn a_live_worker_keeps_its_claim_past_the_old_abandonment_deadline() {
    struct SlowAgent<'a>(&'a dyn Fn());
    impl Agent for SlowAgent<'_> {
        fn run(
            &self,
            _: &str,
            _: &str,
            _: &Path,
            _: &str,
            launch: &dispatch::Launch<'_>,
        ) -> Result<String, Error> {
            drop(launch()?);
            (self.0)();
            Ok("Did it.".into())
        }
    }

    let (data, projects) = list();
    let known = charters(&projects, &[charter("me/app", "approve-each", 3)]);
    let orders = approved(
        &projects,
        vec![
            suggestion("me/app", "handoff", "Build export", None),
            suggestion("me/app", "handoff", "Build preview", None),
        ],
    );
    let rival = Projects::new(data.path().into()).unwrap();
    let later = NOW + 4 * HOUR;
    let competing_pass = || {
        let runs = rival.dispatch_runs(10, later).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(
            (runs[0].order, runs[0].outcome.as_str()),
            (orders[0], "running")
        );
        let workspace = FakeWorkspace::default();
        assert!(rival
            .dispatch_once(
                &workspace,
                &FakeAgent(Ok("Unexpected run".into())),
                &known,
                &[],
                &Preferences::default(),
                later,
                &|| later,
            )
            .unwrap()
            .is_none());
        assert!(workspace.calls.borrow().is_empty());
    };
    let workspace = FakeWorkspace {
        commits: 1,
        ..Default::default()
    };
    let run = projects
        .dispatch_once(
            &workspace,
            &SlowAgent(&competing_pass),
            &known,
            &[],
            &Preferences::default(),
            NOW,
            &|| later,
        )
        .unwrap()
        .unwrap();
    assert_eq!(run.outcome, "published");
    assert_eq!(workspace.published_bodies.borrow().len(), 1);
    assert_eq!(projects.work_order(orders[1]).unwrap().state, "approved");
    assert_eq!(projects.dispatch_runs(10, later).unwrap().len(), 1);
}

#[test]
fn a_run_that_leaves_nothing_against_the_default_branch_says_so() {
    let (_data, list) = list();
    let ids = approved(
        &list,
        vec![
            suggestion(
                "me/app",
                "resolve-conflict",
                "Resolve the merge conflict on #3",
                Some("https://github.com/me/app/pull/3"),
            ),
            suggestion("me/app", "handoff", "Ship the beta", None),
        ],
    );
    let known = charters(&list, &[charter("me/app", "approve-each", 5)]);
    let prefs = Preferences::default();
    let workspace = FakeWorkspace {
        commits: 1,
        same: true,
        ..Default::default()
    };
    let agent = FakeAgent(Ok("Did it.".into()));
    // The pull request is still pushed (its conflict is resolved), and the report says it can close.
    let pull = list
        .dispatch_once(&workspace, &agent, &known, &[], &prefs, NOW, &|| NOW)
        .unwrap()
        .unwrap();
    assert_eq!((pull.order, pull.outcome.as_str()), (ids[0], "published"));
    assert!(pull
        .detail
        .starts_with("Pull request #3 now has no changes against its base"));
    assert!(pull.detail.ends_with("Did it."));
    assert!(list
        .work_order(ids[0])
        .unwrap()
        .reason
        .ends_with("Close it rather than merge it."));
    // A new branch that matches the default branch gets no pull request.
    let new = list
        .dispatch_once(&workspace, &agent, &known, &[], &prefs, NOW, &|| NOW)
        .unwrap()
        .unwrap();
    assert_eq!((new.order, new.outcome.as_str()), (ids[1], "no-changes"));
    assert!(new
        .detail
        .starts_with("The run's commits leave the branch identical"));
    // Running it again cannot change that: the order is finished, not approved again.
    let order = list.work_order(ids[1]).unwrap();
    assert_eq!(order.state, "finished");
    assert!(order.reason.contains("identical to the default branch"));
    assert_eq!(workspace.calls.borrow().len(), 3);
}

#[test]
fn the_dispatched_prompt_keeps_publishing_with_tezcatl() {
    let (_data, list) = list();
    let id = approved(
        &list,
        vec![suggestion(
            "me/app",
            "fix-checks",
            "Fix the failing checks on #3",
            Some("https://github.com/me/app/pull/3"),
        )],
    )[0];
    let order = list.work_order(id).unwrap();
    let text = dispatch::prompt(&order, &dispatch::branch_of(&order).unwrap());
    assert!(
        text.starts_with("In me/app: Fix the failing checks on #3."),
        "{text}"
    );
    assert!(text.contains("branch of pull request #3 in a fresh clone"));
    assert!(text.contains("Do not push, do not rewrite its history"));
    assert!(text.ends_with("what is left."));
}

#[test]
fn the_background_schedule_runs_dispatch_every_quarter_hour() {
    let cli = Path::new("/opt/tezcatl/tezcatl-cli");
    let data = Path::new("/home/me/.local/share/net.chuckdudley.tezcatl");
    let task = dispatch::windows_task(cli, data);
    assert_eq!(task[2], "Tezcatl dispatch");
    assert_eq!(
        task[4],
        "conhost.exe --headless \"/opt/tezcatl/tezcatl-cli\" --data \"/home/me/.local/share/net.chuckdudley.tezcatl\" dispatch"
    );
    assert_eq!(task[6..9], ["MINUTE", "/MO", "15"]);
    let plist = dispatch::launchd_plist(cli, data);
    assert!(plist.contains("<string>/opt/tezcatl/tezcatl-cli</string><string>--data</string>"));
    assert!(plist.contains("<key>StartInterval</key><integer>900</integer>"));
    let (service, timer) = dispatch::systemd_units(cli, data);
    assert!(service.contains("ExecStart=\"/opt/tezcatl/tezcatl-cli\" --data \"/home/me/.local/share/net.chuckdudley.tezcatl\" dispatch"));
    assert!(timer.contains("OnUnitActiveSec=15min"));
}

struct PullStatus(tezcatl_lib::project_status::Remote);

impl tezcatl_lib::project_status::GitHubStatus for PullStatus {
    fn status(&self, _: &str) -> Result<tezcatl_lib::project_status::Remote, Error> {
        Ok(self.0.clone())
    }
}

fn poll(list: &Projects, checks: &str, head: &str, at: i64) {
    use tezcatl_lib::project_status::{Origin, Pull, Remote};
    let github = PullStatus(Remote {
        pulls: vec![Pull {
            number: 77,
            title: "Export".into(),
            url: "https://github.com/me/app/pull/77".into(),
            draft: true,
            checks: checks.into(),
            mergeable: "MERGEABLE".into(),
            merge_state: "CLEAN".into(),
            head_sha: head.into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let statuses = list
        .status(Ok(&github), &[], true, None, at, &|_| Origin::Unknown)
        .unwrap();
    list.suggest_and_draft(list.data(), &statuses, at).unwrap();
}

fn run_one(list: &Projects, commits: usize, at: i64) -> dispatch::RunRecord {
    list.dispatch_once(
        &FakeWorkspace {
            commits,
            ..Default::default()
        },
        &FakeAgent(Ok("Did it.".into())),
        &list.charters().unwrap(),
        &[],
        &Preferences::default(),
        at,
        &|| at + 1,
    )
    .unwrap()
    .unwrap()
}

#[test]
fn a_red_dispatched_pr_gets_one_same_branch_draft_for_owner_approval() {
    let (data, list) = list();
    charters(&list, &[charter("me/app", "approve-each", 4)]);
    approved(
        &list,
        vec![suggestion("me/app", "issue", "#4 Add export", None)],
    );
    let original = run_one(&list, 1, NOW);
    for time in [NOW + 10, NOW + 20] {
        poll(&list, "failing", "red-head", time);
    }
    let list = Projects::new(data.path().into()).unwrap();
    let orders = list.work_orders(&["proposed", "approved"]).unwrap();
    assert_eq!(orders.len(), 1);
    let fix = &orders[0];
    assert_eq!(fix.state, "proposed");
    assert!(fix.approval.is_none());
    assert_eq!(dispatch::branch_of(fix), Some(Branch::Pull(77)));
    let link = fix.follow_up.as_ref().unwrap();
    assert_eq!((link.parent_run_id, link.attempt), (original.id, 1));
    let prs = list.dispatched_prs().unwrap();
    assert_eq!(prs.len(), 1);
    assert_eq!(prs[0].state, dispatch::FollowState::FixQueued);
    assert_eq!(prs[0].fix_order_id, Some(fix.id));
}

#[test]
fn standing_fixes_consume_two_attempts_even_when_the_agent_makes_no_changes() {
    let (_data, list) = list();
    let mut plan = charter("me/app", "standing", 3);
    plan.standing = vec!["fix-checks".into()];
    charters(&list, &[plan]);
    approved(
        &list,
        vec![suggestion("me/app", "issue", "#4 Add export", None)],
    );
    run_one(&list, 1, NOW);
    for attempt in 1..=2 {
        let at = NOW + i64::from(attempt) * 10;
        poll(&list, "failing", "bad", at);
        let fix = list.work_orders(&["approved"]).unwrap().pop().unwrap();
        assert_eq!(fix.follow_up.as_ref().unwrap().attempt, attempt);
        assert_eq!(fix.approval.as_ref().unwrap().revision, fix.revision());
        let run = run_one(&list, 0, at + 1);
        assert_eq!(run.order, fix.id);
        assert_eq!(list.work_order(fix.id).unwrap().state, "finished");
    }
    poll(&list, "failing", "bad", NOW + 30);
    poll(&list, "failing", "bad", NOW + 25 * HOUR);
    let pr = list.dispatched_prs().unwrap().remove(0);
    assert_eq!(
        (pr.state, pr.attempt, pr.needs_decision),
        (dispatch::FollowState::LimitReached, 2, true)
    );
    assert!(list
        .work_orders(&["proposed", "approved"])
        .unwrap()
        .is_empty());
    assert_eq!(list.dispatch_runs(10, NOW + 25 * HOUR).unwrap().len(), 3);
    let at = NOW + 25 * HOUR;
    let statuses = list
        .status(
            Ok(&PullStatus(Default::default())),
            &[],
            false,
            None,
            at,
            &|_| tezcatl_lib::project_status::Origin::Unknown,
        )
        .unwrap();
    let decision = tezcatl_lib::charters::overview(&list, &statuses, 3, vec![], at)
        .unwrap()
        .asks
        .remove(0);
    assert_eq!(decision.question, "Decide on stalled dispatched PR #77");
    assert!(decision.why.contains("All 2 fix attempts") && decision.why.contains("no-changes"));
}

#[test]
fn recovery_after_a_confirmed_fix_push_finishes_the_attempt_without_another_run() {
    let (data, list) = list();
    let mut plan = charter("me/app", "standing", 3);
    plan.standing = vec!["fix-checks".into()];
    charters(&list, &[plan]);
    approved(
        &list,
        vec![suggestion("me/app", "issue", "#4 Add export", None)],
    );
    let root = run_one(&list, 1, NOW);
    poll(&list, "failing", "first", NOW + 10);
    let fix = list.work_orders(&["approved"]).unwrap().remove(0);
    list.decide_order(fix.id, "start", "", NOW + 11).unwrap();
    let db = rusqlite::Connection::open(data.path().join("projects.sqlite")).unwrap();
    db.execute("INSERT INTO dispatch_runs(order_id,repo,harness,started,outcome) VALUES(?1,'me/app','Codex',?2,'running')",
        rusqlite::params![fix.id, NOW + 11]).unwrap();
    let run = db.last_insert_rowid();
    let pushed = serde_json::json!({"run":run,"repository_id":42,"branch":"tezcatl/export","commit":"second","title":"Fix checks","body":"Tested."});
    db.execute(
        "INSERT INTO dispatch_pushes(run_id,revision,payload) VALUES(?1,?2,?3)",
        rusqlite::params![run, fix.revision(), pushed.to_string()],
    )
    .unwrap();
    let runs = list.dispatch_runs(10, NOW + 15).unwrap();
    assert_eq!(runs[0].parent_run_id, Some(root.id));
    assert_eq!(list.work_order(fix.id).unwrap().state, "finished");
    poll(&list, "failing", "first", NOW + 16);
    assert!(list
        .work_orders(&["proposed", "approved"])
        .unwrap()
        .is_empty());
    poll(&list, "passing", "second", NOW + 17);
    assert_eq!(
        list.dispatched_prs().unwrap()[0].state,
        dispatch::FollowState::ReadyForReview
    );
}

#[test]
fn a_spent_daily_budget_and_a_revoked_standing_grant_hold_the_fix() {
    let (_data, list) = list();
    let mut plan = charter("me/app", "standing", 1);
    plan.standing = vec!["fix-checks".into()];
    charters(&list, &[plan]);
    approved(
        &list,
        vec![suggestion("me/app", "issue", "#4 Add export", None)],
    );
    run_one(&list, 1, NOW);
    poll(&list, "failing", "bad", NOW + 10);
    let fix = list.work_orders(&["proposed"]).unwrap().remove(0);
    assert!(fix.approval.is_none());
    let at = NOW + 25 * HOUR;
    poll(&list, "failing", "bad", at);
    assert_eq!(list.work_order(fix.id).unwrap().state, "approved");
    list.set_charter(
        "me/app",
        &Change {
            autonomy: Some("approve-each".into()),
            ..Default::default()
        },
        None,
        3,
        at,
    )
    .unwrap();
    let known = list.charters().unwrap();
    assert!(list
        .dispatch_once(
            &FakeWorkspace::default(),
            &FakeAgent(Ok("Did it.".into())),
            &known,
            &[],
            &Preferences::default(),
            at,
            &|| at
        )
        .unwrap()
        .is_none());
}

#[test]
fn a_published_fix_waits_for_its_new_head_and_merged_prs_stop_cleanly() {
    use tezcatl_lib::project_status::{Finished, Origin, Remote};
    let (data, list) = list();
    let mut plan = charter("me/app", "standing", 6);
    plan.standing = vec!["fix-checks".into()];
    let known = charters(&list, &[plan]);
    approved(
        &list,
        vec![suggestion("me/app", "issue", "#4 Add export", None)],
    );
    let parent = run_one(&list, 1, NOW);
    poll(&list, "failing", "first", NOW + 10);
    let running = || {
        poll(&list, "failing", "first", NOW + 12);
        let status = list
            .dispatch_status(&known, &[], &Preferences::default(), NOW + 12)
            .unwrap();
        assert_eq!(status.pulls[0].state, dispatch::FollowState::FixRunning);
        assert!(dispatch::markdown(&status).contains("Fix running (attempt 1/2)"));
    };
    let fix = list
        .dispatch_once(
            &FakeWorkspace {
                commits: 1,
                after_prepare: Some(&running),
                ..Default::default()
            },
            &FakeAgent(Ok("Did it.".into())),
            &known,
            &[],
            &Preferences::default(),
            NOW + 11,
            &|| NOW + 15,
        )
        .unwrap()
        .unwrap();
    assert_eq!(fix.parent_run_id, Some(parent.id));
    for (at, head, checks) in [
        (16, "first", "failing"),
        (17, "second", "pending"),
        (18, "second", "passing"),
    ] {
        poll(&list, checks, head, NOW + at);
        assert!(list
            .work_orders(&["approved", "proposed"])
            .unwrap()
            .is_empty());
    }
    assert_eq!(
        list.dispatched_prs().unwrap()[0].state,
        dispatch::FollowState::ReadyForReview
    );
    poll(&list, "failing", "third", NOW + 19);
    let last = list.work_orders(&["approved"]).unwrap().remove(0);
    assert_eq!(last.follow_up.as_ref().unwrap().attempt, 2);
    let merged = PullStatus(Remote {
        done: vec![Finished {
            kind: "pull".into(),
            number: 77,
            ..Default::default()
        }],
        ..Default::default()
    });
    list.status(Ok(&merged), &[], true, None, NOW + 20, &|_| Origin::Unknown)
        .unwrap();
    assert_eq!(list.work_order(last.id).unwrap().state, "closed");
    // Neither replaying an older poll nor losing the recently merged listing reopens it.
    poll(&list, "failing", "older", NOW + 10);
    let restarted = Projects::new(data.path().into()).unwrap();
    let status = restarted
        .dispatch_status(&known, &[], &Preferences::default(), NOW + 21)
        .unwrap();
    assert_eq!(status.pulls.len(), 1);
    assert_eq!(status.rollup.merged, 1);
    assert!(!status.pulls[0].needs_decision);
    let cli = tezcatl_lib::cli::dispatch(data.path(), &["status".into()]).unwrap();
    assert!(
        cli.contains("1 merged") && cli.contains("#77 · Merged"),
        "{cli}"
    );
}

#[test]
fn simultaneous_polls_reserve_one_fix_and_the_milestone_boundary_revokes_it() {
    use tezcatl_lib::project_status::{Finished, Origin, Pull, Remote};
    let (data, list) = list();
    charters(&list, &[charter("me/app", "milestone", 4)]);
    list.set_charter(
        "me/app",
        &Change {
            milestone: Some("Export".into()),
            milestone_done_when: Some(vec!["#4 Add export".into()]),
            ..Default::default()
        },
        None,
        3,
        NOW,
    )
    .unwrap();
    approved(
        &list,
        vec![suggestion("me/app", "issue", "#4 Add export", None)],
    );
    run_one(&list, 1, NOW);
    let red = Pull {
        number: 77,
        draft: true,
        checks: "failing".into(),
        head_sha: "bad".into(),
        ..Default::default()
    };
    let mut github = PullStatus(Remote {
        pulls: vec![red],
        ..Default::default()
    });
    std::thread::scope(|scope| {
        let start = std::sync::Arc::new(std::sync::Barrier::new(2));
        for _ in 0..2 {
            let start = start.clone();
            let db = Projects::new(data.path().into()).unwrap();
            let gh = &github;
            scope.spawn(move || {
                start.wait();
                db.status(Ok(gh), &[], true, None, NOW + 10, &|_| Origin::Unknown)
                    .unwrap();
            });
        }
    });
    let fixes = list.work_orders(&["proposed", "approved"]).unwrap();
    assert_eq!(fixes.len(), 1);
    assert_eq!(fixes[0].state, "approved");
    github.0.done.push(Finished {
        kind: "issue".into(),
        number: 4,
        title: "Add export".into(),
        ..Default::default()
    });
    list.status(Ok(&github), &[], true, None, NOW + 11, &|_| Origin::Unknown)
        .unwrap();
    let fix = list.work_order(fixes[0].id).unwrap();
    assert_eq!(fix.state, "proposed");
    assert!(fix.approval.is_none());
}

#[test]
fn a_closed_pr_cancels_the_proposed_fix_and_stale_errors_never_draft_one() {
    use tezcatl_lib::project_status::{Origin, Pull, Remote};
    let (_data, list) = list();
    charters(&list, &[charter("me/app", "approve-each", 3)]);
    approved(
        &list,
        vec![suggestion("me/app", "issue", "#4 Add export", None)],
    );
    run_one(&list, 1, NOW);
    let github = PullStatus(Remote {
        pulls: vec![Pull {
            number: 77,
            draft: true,
            checks: "pending".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let mut statuses = list
        .status(Ok(&github), &[], true, None, NOW + 10, &|_| Origin::Unknown)
        .unwrap();
    statuses[0].remote.pulls[0].checks = "failing".into();
    statuses[0].error = Some("Network unavailable".into());
    list.reconcile_dispatched(&statuses, NOW + 11).unwrap();
    assert!(list
        .work_orders(&["proposed", "approved"])
        .unwrap()
        .is_empty());
    poll(&list, "failing", "bad", NOW + 20);
    let fix = list.work_orders(&["proposed"]).unwrap().remove(0);
    let closed = PullStatus(Remote {
        closed_pulls: vec![77],
        ..Default::default()
    });
    list.status(Ok(&closed), &[], true, None, NOW + 30, &|_| Origin::Unknown)
        .unwrap();
    assert_eq!(list.work_order(fix.id).unwrap().state, "closed");
    assert_eq!(
        list.dispatched_prs().unwrap()[0].state,
        dispatch::FollowState::Closed
    );
}
