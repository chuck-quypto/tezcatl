use super::*;
use crate::suggestions::{preferences, PREFERENCES};
use base64::Engine;
use std::{
    cell::Cell,
    fs,
    sync::{Arc, Mutex},
};

fn save_pending(projects: &Projects, name: &str, plan: &Charter) {
    let mut db = projects.charter_db().unwrap();
    let tx = db.transaction().unwrap();
    Projects::save_charter(&tx, name, plan).unwrap();
    tx.commit().unwrap();
}

fn pending_plan(projects: &Projects) -> Charter {
    let plan = Charter {
        repo: "fixture/app".into(),
        tier: "active".into(),
        goal: "Keep this synthetic plan private".into(),
        ..Default::default()
    };
    save_pending(projects, &plan.repo, &plan);
    plan
}

#[test]
fn invalid_routing_keeps_a_pending_plan_without_contacting_github() {
    let malformed = b"portfolio_repo = [".as_slice();
    for (contents, last_repo) in [
        (malformed, ""),
        (malformed, "fixture/portfolio"),
        (&[0xff], "fixture/portfolio"),
    ] {
        let data = tempfile::tempdir().unwrap();
        let projects = Projects::new(data.path().into()).unwrap();
        let plan = pending_plan(&projects);
        projects
            .save_sync(&SyncStatus {
                repo: last_repo.into(),
                ..Default::default()
            })
            .unwrap();
        fs::write(data.path().join(PREFERENCES), contents).unwrap();
        let (_, _, notice) = preferences(data.path());
        let github = Arc::new(Mutex::new(FakeGitHub::default()));
        let sync_notice =
            projects.sync_charters_if_stale(|| fake_store(data.path(), &github), SYNC_AFTER_MS);
        assert_eq!(github.lock().unwrap().calls, 0);
        assert!(notice.unwrap().contains(PREFERENCES));
        assert!(sync_notice.unwrap().contains(PREFERENCES));
        let status = projects.charter_sync_status().unwrap().unwrap();
        assert_eq!(status.repo, last_repo);
        assert_eq!(status.pending, 1);
        assert_eq!(projects.charters().unwrap()[&plan.repo].goal, plan.goal);
    }
}

#[derive(Default)]
struct FakeGitHub {
    metadata: Option<&'static str>,
    calls: usize,
    uploads: Vec<(String, Value)>,
    during_list: Option<Box<dyn FnOnce() + Send>>,
}

impl FakeGitHub {
    fn run(&mut self, args: &[&str]) -> Result<String> {
        self.calls += 1;
        match args {
            ["api", "user", "--jq", ".login"] => Ok("fixture\n".into()),
            ["api", "repos/fixture/portfolio/git/trees/HEAD?recursive=1"
            | "repos/team/plans/git/trees/HEAD?recursive=1"] => {
                if let Some(edit) = self.during_list.take() {
                    edit();
                }
                Ok(r#"{"tree":[]}"#.into())
            }
            ["api", "repos/team/plans"] => {
                Ok(r#"{"full_name":"team/plans","visibility":"private"}"#.into())
            }
            ["api", "repos/fixture/portfolio"] => self
                .metadata
                .map(String::from)
                .ok_or_else(|| error("offline")),
            ["api", "-X", "PUT", path, "--input", body]
                if path.starts_with("repos/fixture/portfolio/contents/charters/fixture/")
                    || path.starts_with("repos/team/plans/contents/charters/fixture/") =>
            {
                self.uploads.push((
                    (*path).into(),
                    serde_json::from_slice(&fs::read(body)?).unwrap(),
                ));
                Ok(r#"{"content":{"sha":"saved"}}"#.into())
            }
            _ => panic!("unexpected GitHub command: {args:?}"),
        }
    }
}

fn fake_store(data: &Path, github: &Arc<Mutex<FakeGitHub>>) -> Result<MaybeStore> {
    store_with(data, || {
        let cli = Arc::clone(github);
        Ok(Box::new(move |args| cli.lock().unwrap().run(args)))
    })
}

#[test]
fn removing_the_configured_repository_sends_the_next_edit_to_the_current_login() {
    let data = tempfile::tempdir().unwrap();
    let projects = Projects::new(data.path().into()).unwrap();
    let routing = data.path().join(PREFERENCES);
    let github = Arc::new(Mutex::new(FakeGitHub {
        metadata: Some(r#"{"full_name":"fixture/portfolio","visibility":"private"}"#),
        ..Default::default()
    }));
    let sync = |now| {
        let notice = projects.sync_charters_if_stale(|| fake_store(data.path(), &github), now);
        assert!(notice.is_none(), "{notice:?}");
    };

    fs::write(&routing, "portfolio_repo = 'team/plans'").unwrap();
    let mut plan = pending_plan(&projects);
    sync(0);
    fs::write(&routing, "focus_limit = 2").unwrap();
    plan.goal = "A personal portfolio edit".into();
    save_pending(&projects, &plan.repo, &plan);
    sync(SYNC_AFTER_MS);

    let github = github.lock().unwrap();
    let paths: Vec<_> = github
        .uploads
        .iter()
        .map(|(path, _)| path.as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "repos/team/plans/contents/charters/fixture/app.md",
            "repos/fixture/portfolio/contents/charters/fixture/app.md",
        ]
    );
    assert_eq!(
        github.uploads[1].1["content"],
        base64::engine::general_purpose::STANDARD.encode(plan.to_text())
    );
}

#[test]
fn switching_to_local_while_listing_keeps_both_pending_and_new_plans_off_github() {
    let data = tempfile::tempdir().unwrap();
    let projects = Projects::new(data.path().into()).unwrap();
    let writer = Projects::new(data.path().into()).unwrap();
    let existing = pending_plan(&projects);
    let routing = data.path().join(PREFERENCES);
    fs::write(&routing, "portfolio_repo = 'team/plans'").unwrap();
    let github = Arc::new(Mutex::new(FakeGitHub {
        during_list: Some(Box::new(move || {
            fs::write(&routing, "portfolio_repo = 'local'").unwrap();
            assert!(
                store_with(writer.data(), || panic!("local routing opened GitHub"))
                    .unwrap()
                    .is_none()
            );
            let local = Charter {
                repo: "fixture/local".into(),
                goal: "Only on this computer".into(),
                ..Default::default()
            };
            save_pending(&writer, &local.repo, &local);
        })),
        ..Default::default()
    }));
    let store = fake_store(data.path(), &github).unwrap().unwrap();
    let result = projects.sync_charters(Some(store.as_ref()), 0);
    assert!(github.lock().unwrap().uploads.is_empty());
    assert!(result.unwrap_err().message.contains("destination changed"));
    let plans = projects.charters().unwrap();
    assert_eq!(plans[&existing.repo], existing);
    assert_eq!(plans["fixture/local"].goal, "Only on this computer");
}

#[test]
fn routing_changed_during_the_visibility_check_stops_the_put() {
    let data = tempfile::tempdir().unwrap();
    let routing = data.path().join(PREFERENCES);
    fs::write(&routing, "portfolio_repo = 'team/plans'").unwrap();
    let projects = Projects::new(data.path().into()).unwrap();
    let plan = pending_plan(&projects);
    let github = Arc::new(Mutex::new(FakeGitHub::default()));
    let store = store_with(data.path(), || {
        let cli = Arc::clone(&github);
        Ok(Box::new(move |args| {
            let reply = cli.lock().unwrap().run(args)?;
            if args == ["api", "repos/team/plans"] {
                fs::write(&routing, "portfolio_repo = 'fixture/portfolio'")?;
            }
            Ok(reply)
        }))
    })
    .unwrap()
    .unwrap();

    let err = projects.sync_charters(Some(store.as_ref()), 0).unwrap_err();
    assert!(err.message.contains("destination changed"));
    assert!(github.lock().unwrap().uploads.is_empty());
    assert_eq!(projects.charter_sync_status().unwrap().unwrap().pending, 1);
    assert_eq!(projects.charters().unwrap()[&plan.repo], plan);
}

#[test]
fn a_sync_defers_plans_added_or_revised_during_its_listing() {
    let data = tempfile::tempdir().unwrap();
    let projects = Projects::new(data.path().into()).unwrap();
    let writer = Projects::new(data.path().into()).unwrap();
    let mut plan = pending_plan(&projects);
    fs::write(
        data.path().join(PREFERENCES),
        "portfolio_repo = 'team/plans'",
    )
    .unwrap();
    let github = Arc::new(Mutex::new(FakeGitHub {
        during_list: Some(Box::new(move || {
            plan.goal = "New revision".into();
            save_pending(&writer, &plan.repo, &plan);
            plan.repo = "fixture/new".into();
            save_pending(&writer, &plan.repo, &plan);
        })),
        ..Default::default()
    }));
    let store = fake_store(data.path(), &github).unwrap().unwrap();
    let sync = || projects.sync_charters(Some(store.as_ref()), 0).unwrap();
    assert_eq!(sync().pending, 2);
    assert!(github.lock().unwrap().uploads.is_empty());
    assert_eq!(sync().pending, 0);
    let github = github.lock().unwrap();
    assert_eq!(github.uploads.len(), 2);
    let plans = projects.charters().unwrap();
    for repo in ["fixture/app", "fixture/new"] {
        let path = format!("repos/team/plans/contents/charters/{repo}.md");
        let (_, body) = github.uploads.iter().find(|(p, _)| p == &path).unwrap();
        assert_eq!(plans[repo].goal, "New revision");
        assert_eq!(
            body["content"],
            base64::engine::general_purpose::STANDARD.encode(plans[repo].to_text())
        );
    }
}

#[test]
fn uploads_wait_for_current_private_visibility_of_the_exact_destination() {
    let data = tempfile::tempdir().unwrap();
    let projects = Projects::new(data.path().into()).unwrap();
    let mut plan = pending_plan(&projects);
    assert_eq!(projects.sync_charters(None, 0).unwrap().pending, 0);
    fs::write(data.path().join(PREFERENCES), "focus_limit = 2\n").unwrap();
    let (_, _, notice) = preferences(data.path());
    assert!(notice.is_none());
    let github = Arc::new(Mutex::new(FakeGitHub::default()));
    let store = fake_store(data.path(), &github).unwrap().unwrap();
    assert_eq!(store.name(), "fixture/portfolio");
    let sync = || projects.sync_charters(Some(store.as_ref()), 0);

    const PUBLIC: &str = r#"{"full_name":"fixture/portfolio","visibility":"public"}"#;
    for metadata in [
        Some(PUBLIC),
        Some(r#"{"full_name":"fixture/portfolio","visibility":"internal","private":true}"#),
        Some(r#"{"full_name":"fixture/portfolio","visibility":"unknown"}"#),
        Some(r#"{"full_name":"fixture/portfolio","private":true}"#),
        Some(r#"{"full_name":"other/portfolio","visibility":"private"}"#),
        Some(r#"{"visibility":"private"}"#),
        Some("invalid JSON"),
        None,
    ] {
        github.lock().unwrap().metadata = metadata;
        assert!(sync().is_err(), "{metadata:?}");
        assert!(github.lock().unwrap().uploads.is_empty(), "{metadata:?}");
        assert_eq!(projects.charter_sync_status().unwrap().unwrap().pending, 1);
        assert_eq!(projects.charters().unwrap()[&plan.repo].goal, plan.goal);
    }

    github.lock().unwrap().metadata =
        Some(r#"{"full_name":"Fixture/Portfolio","visibility":"private"}"#);
    assert_eq!(sync().unwrap().pending, 0);
    let content = base64::engine::general_purpose::STANDARD.encode(plan.to_text());
    assert_eq!(
        github.lock().unwrap().uploads[0].0,
        "repos/fixture/portfolio/contents/charters/fixture/app.md"
    );
    assert_eq!(github.lock().unwrap().uploads[0].1["content"], content);

    // Visibility may change after a successful upload, even on the same store instance.
    plan.goal = "An edit after the first upload".into();
    save_pending(&projects, &plan.repo, &plan);
    github.lock().unwrap().metadata = Some(PUBLIC);
    assert!(sync().is_err());
    assert_eq!(github.lock().unwrap().uploads.len(), 1);
    assert_eq!(projects.charter_sync_status().unwrap().unwrap().pending, 1);
    assert_eq!(projects.charters().unwrap()[&plan.repo].goal, plan.goal);
}

#[test]
fn a_goal_edit_preserves_concurrent_owner_revocation() {
    const REPO: &str = "me/app";
    let data = tempfile::tempdir().unwrap();
    let projects = Projects::new(data.path().into()).unwrap();
    let owner = projects.charter_db().unwrap();
    let mut editor = projects.charter_db().unwrap();
    let mut reduced = Projects::update_charter(
        &mut editor,
        REPO,
        &Change {
            tier: Some("active".into()),
            autonomy: Some("standing".into()),
            standing: Some(vec!["Run tests".into()]),
            runs_per_day: Some(4),
            ..Default::default()
        },
        3,
        0,
    )
    .unwrap();

    reduced.autonomy = "suggest".into();
    reduced.standing.clear();
    reduced.budget.runs_per_day = 0;
    owner.execute_batch("BEGIN IMMEDIATE").unwrap();
    owner
        .execute(
            "UPDATE charters SET text=?1 WHERE repo=?2",
            params![reduced.to_text(), REPO],
        )
        .unwrap();
    // Commit the owner's revocation precisely when the goal edit first needs the write lock.
    thread_local! { static OWNER: Cell<Option<Connection>> = const { Cell::new(None) }; }
    OWNER.set(Some(owner));
    editor
        .busy_handler(Some(|_| {
            OWNER
                .take()
                .is_some_and(|db| db.execute_batch("COMMIT").is_ok())
        }))
        .unwrap();

    let goal = Change {
        goal: Some("Ship the update".into()),
        ..Default::default()
    };
    Projects::update_charter(&mut editor, REPO, &goal, 3, 0).unwrap();
    assert!(OWNER.take().is_none(), "the two writers must contend");
    reduced.goal = "Ship the update".into();
    assert_eq!(
        Projects::stored_charter(&editor, REPO).unwrap(),
        Some(reduced)
    );
}

#[test]
fn only_a_portfolio_the_signed_in_account_owns_alone_can_authorize_unattended_work() {
    const OWN: &str = r#"{"full_name":"fixture/portfolio","visibility":"private","id":7,"owner":{"login":"fixture","type":"User"}}"#;
    const ORG: &str = r#"{"full_name":"fixture/portfolio","visibility":"private","id":7,"owner":{"login":"fixture","type":"Organization"}}"#;
    const OTHER: &str = r#"{"full_name":"fixture/portfolio","visibility":"private","id":7,"owner":{"login":"someone","type":"User"}}"#;
    for (metadata, collaborators, allowed) in [
        (OWN, r#"[{"login":"Fixture"}]"#, true),
        (OWN, r#"[{"login":"fixture"},{"login":"writer"}]"#, false),
        (OWN, r#"{"message":"odd"}"#, false),
        (ORG, r#"[{"login":"fixture"}]"#, false),
        (OTHER, r#"[{"login":"fixture"}]"#, false),
        (
            r#"{"full_name":"fixture/portfolio","visibility":"private","id":7}"#,
            r#"[{"login":"fixture"}]"#,
            false,
        ),
    ] {
        let data = tempfile::tempdir().unwrap();
        fs::write(data.path().join(PREFERENCES), "focus_limit = 2").unwrap();
        let store = connect_store(data.path(), || {
            Ok(Box::new(move |args: &[&str]| match args {
                ["api", "user", "--jq", ".login"] => Ok("fixture\n".into()),
                ["api", "repos/fixture/portfolio"] => Ok(metadata.into()),
                ["api", "repos/fixture/portfolio/collaborators?affiliation=all&per_page=100"] => {
                    Ok(collaborators.into())
                }
                _ => panic!("unexpected GitHub command: {args:?}"),
            }))
        })
        .unwrap()
        .unwrap();
        // Storage still works for a shared repository; only authority is refused.
        assert!(store.check_destination().is_ok());
        assert_eq!(
            store.check_authority().is_ok(),
            allowed,
            "{metadata} {collaborators}"
        );
    }
}
