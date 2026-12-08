use std::collections::HashMap;
use tezcatl_lib::{
    charters::{Budget, Charter, Milestone},
    projects::{Decision, DiscoveredRepo, GitHub, Projects, RemoteRepo, RepositoryIdentity},
    suggestions::{Suggestion, Suggestions, Work},
    vault::Error,
    work_orders::{self, OrderEdit},
};

const NOW: i64 = 1_791_979_200_000;

fn suggestion(project: &str, kind: &str, task: &str) -> Suggestion {
    Suggestion {
        project: project.into(),
        work: Work {
            task: task.into(),
            reason: "The next action in docs/handoff.md.".into(),
            url: None,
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

fn suggestions(list: Vec<Suggestion>) -> Suggestions {
    Suggestions {
        suggestions: list,
        headroom: vec![],
        preferences: String::new(),
        notices: vec![],
    }
}

fn charters() -> HashMap<String, Charter> {
    let mut found = HashMap::new();
    found.insert(
        "me/app".to_string(),
        Charter {
            repo: "me/app".into(),
            tier: "focus".into(),
            milestone: Milestone {
                name: "Beta".into(),
                done_when: vec!["Beta build shipped".into(), "Docs published".into()],
                target: String::new(),
                ..Default::default()
            },
            budget: Budget { runs_per_day: 2 },
            notes: "Never touch the billing module.".into(),
            ..Default::default()
        },
    );
    found
}

struct FixtureRepository(&'static str, &'static str);

impl GitHub for FixtureRepository {
    fn owned(&self) -> Result<Vec<RemoteRepo>, Error> {
        Ok(vec![self.repo("me/app")?])
    }

    fn repo(&self, name: &str) -> Result<RemoteRepo, Error> {
        Ok(RemoteRepo {
            name: name.into(),
            url: format!("https://{}/{name}", self.0),
            description: String::new(),
            private: true,
            archived: false,
            fork: false,
            pushed_at: String::new(),
        })
    }

    fn owned_with_identity(&self) -> Result<Vec<DiscoveredRepo>, Error> {
        Ok(vec![self.repo_with_identity("me/app", None)?])
    }

    fn repo_with_identity(&self, name: &str, _: Option<&str>) -> Result<DiscoveredRepo, Error> {
        Ok(DiscoveredRepo {
            repo: self.repo(name)?,
            identity: Some(RepositoryIdentity {
                host: self.0.into(),
                id: self.1.into(),
            }),
        })
    }
}

fn list() -> (tempfile::TempDir, Projects) {
    let data = tempfile::tempdir().unwrap();
    let list = Projects::new(data.path().into()).unwrap();
    list.add(
        &FixtureRepository("github.com", "original-id"),
        "me/app",
        NOW,
    )
    .unwrap();
    (data, list)
}

#[test]
fn an_order_carries_scope_acceptance_branch_budget_and_notes() {
    let charters = charters();
    let order = work_orders::draft(
        &suggestion("me/app", "handoff", "Ship the beta build"),
        charters.get("me/app"),
        NOW,
    );
    assert_eq!(
        order.acceptance,
        [
            "Beta build shipped",
            "The repository's own checks (tests, lint, typecheck) pass"
        ]
    );
    assert_eq!(order.branch, "a new branch, bg/ship-the-beta-build");
    assert_eq!(order.runs_per_day, 2);
    let prompt = order.prompt();
    assert!(
        prompt.starts_with("In me/app: Ship the beta build.\n\nScope: Only this task"),
        "{prompt}"
    );
    assert!(prompt.contains("Done when:\n- Beta build shipped\n- The repository's own checks"));
    assert!(prompt.contains(
        "Work on a new branch, bg/ship-the-beta-build. Never push to the default branch or merge"
    ));
    assert!(
        prompt.ends_with("The owner's notes for this project:\nNever touch the billing module.")
    );

    let fix = work_orders::draft(
        &suggestion("me/other", "fix-checks", "Fix the failing checks on #3"),
        None,
        NOW,
    );
    assert_eq!(fix.acceptance, ["Every check on the pull request passes"]);
    assert_eq!(fix.branch, "the pull request's own branch");
    assert_eq!(fix.runs_per_day, 0);
    assert!(!fix.prompt().contains("owner's notes"));
    // Work on an open pull request stays on it rather than opening another.
    assert!(fix.prompt().contains(
        "own branch. Never push to the default branch or merge; push your commits there"
    ));
    assert!(!fix.prompt().contains("draft pull request"));

    let conflict = work_orders::draft(
        &suggestion(
            "me/other",
            "resolve-conflict",
            "Resolve the merge conflict on #5",
        ),
        None,
        NOW,
    );
    assert_eq!(
        conflict.acceptance,
        ["The pull request merges cleanly into its base and its checks still pass"]
    );
}

#[test]
fn a_drafted_branch_masks_the_task_and_an_edit_cannot_store_a_secret_ref() {
    let (_data, projects) = list();
    let token = format!("ghp_{}", "F".repeat(36));
    let order = projects
        .draft_orders(
            &suggestions(vec![suggestion(
                "me/app",
                "issue",
                &format!("Fix {token} export"),
            )]),
            &charters(),
            1,
        )
        .unwrap()
        .remove(0);
    assert_eq!(
        order.branch,
        "a new branch, bg/fix-redacted-github-token-export"
    );
    let error = projects
        .edit_order(
            order.id,
            &OrderEdit {
                branch: Some(format!("feature/{token}")),
                ..Default::default()
            },
            2,
        )
        .unwrap_err();
    assert!(error.message.contains("credential"));
    assert!(!error.message.contains(&token));
    assert_eq!(projects.work_order(order.id).unwrap(), order);
}

#[test]
fn orders_are_drafted_once_and_never_again_after_a_rejection() {
    let (_data, list) = list();
    let top = suggestions(vec![
        suggestion("me/app", "handoff", "Ship the beta build"),
        suggestion("me/b", "issue", "#4 Add export"),
    ]);
    let drafted = list.draft_orders(&top, &charters(), NOW).unwrap();
    assert_eq!(drafted.len(), 2);
    assert!(list
        .draft_orders(&top, &charters(), NOW)
        .unwrap()
        .is_empty());
    let b = drafted[1].id;
    let refused = list.decide_order(b, "reject", "  ", NOW).unwrap_err();
    assert!(refused.message.starts_with("Say why"));
    list.decide_order(b, "reject", "Export is not wanted", NOW)
        .unwrap();
    // Same task with different spacing and case is the same order.
    let again = suggestions(vec![suggestion("Me/B", "issue", "#4  add export")]);
    assert!(list
        .draft_orders(&again, &charters(), NOW)
        .unwrap()
        .is_empty());
    assert_eq!(list.work_order(b).unwrap().reason, "Export is not wanted");
    assert_eq!(list.work_orders(&["proposed"]).unwrap().len(), 1);
}

#[test]
fn an_order_moves_from_proposed_to_finished_and_edits_are_counted() {
    let (_data, list) = list();
    let top = suggestions(vec![
        suggestion("me/app", "handoff", "Ship the beta build"),
        suggestion("me/b", "issue", "#4 Add export"),
    ]);
    let drafted = list.draft_orders(&top, &charters(), NOW).unwrap();
    let (a, b) = (drafted[0].id, drafted[1].id);
    // No change is not an edit.
    let same = list
        .edit_order(
            a,
            &OrderEdit {
                harness: Some("Codex".into()),
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    assert!(!same.edited);
    let edited = list
        .edit_order(
            b,
            &OrderEdit {
                acceptance: Some(vec!["Export works".into(), " ".into()]),
                harness: Some("Claude Code".into()),
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    assert!(edited.edited);
    assert_eq!(edited.acceptance, ["Export works"]);
    assert!(edited.prompt().contains("Done when:\n- Export works\n"));
    // A hand-written prompt replaces the built one.
    let written = list
        .edit_order(
            b,
            &OrderEdit {
                prompt: Some("Just do it.".into()),
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    assert_eq!(written.prompt(), "Just do it.");
    let shown = work_orders::detail(&written);
    assert!(
        shown.starts_with("# Work order #2 (proposed, edited)\n\nme/b: #4 Add export\n"),
        "{shown}"
    );
    assert!(shown.ends_with("## Prompt\n\nJust do it.\n"), "{shown}");

    assert!(list.decide_order(a, "start", "", NOW).is_err());
    for action in ["approve", "start", "finish"] {
        list.decide_order(a, action, "", NOW).unwrap();
    }
    list.decide_order(b, "approve", "", NOW).unwrap();
    list.decide_order(b, "start", "", NOW).unwrap();
    let wrong = list
        .edit_order(
            b,
            &OrderEdit {
                task: Some("x".into()),
                ..Default::default()
            },
            NOW,
        )
        .unwrap_err();
    assert_eq!(
        wrong.message,
        format!("Work order {b} is started; only proposed or approved orders can change.")
    );

    let text = work_orders::markdown(&list.work_orders(&[]).unwrap());
    assert!(
        text.contains("## Under way (1)\n\n### #2 me/b: #4 Add export\n"),
        "{text}"
    );
    assert!(
        text.contains("So far: 2 run (1 finished), 1 of them without edits; 0 rejected.\n"),
        "{text}"
    );
    assert!(!text.contains("Waiting for your approval"));
}

#[test]
fn an_edited_task_reaches_the_prompt_and_its_suggestion_is_not_drafted_again() {
    let (_data, list) = list();
    let top = suggestions(vec![suggestion("me/app", "handoff", "Ship the beta build")]);
    let id = list.draft_orders(&top, &charters(), NOW).unwrap()[0].id;
    let edited = list
        .edit_order(
            id,
            &OrderEdit {
                task: Some("Ship the beta build for macOS".into()),
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    assert!(edited
        .prompt()
        .starts_with("In me/app: Ship the beta build for macOS.\n\nScope:"));
    assert!(list
        .draft_orders(&top, &charters(), NOW)
        .unwrap()
        .is_empty());
    list.decide_order(id, "approve", "ignored", NOW).unwrap();
    assert_eq!(list.work_order(id).unwrap().reason, "");
}

#[test]
fn an_unattended_approval_is_bound_to_the_reviewed_order_body() {
    let (data, list) = list();
    let top = suggestions(vec![suggestion("me/app", "handoff", "Ship the beta build")]);
    let shown = work_orders::view(list.draft_orders(&top, &charters(), NOW).unwrap().remove(0));
    let approval = work_orders::OrderApproval {
        revision: shown.revision,
        unattended: true,
    };
    let id = shown.order.id;
    let edited = list
        .edit_order(
            id,
            &OrderEdit {
                prompt: Some("Updated prompt.".into()),
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    assert_eq!(shown.order.updated, edited.updated);
    let error = list.approve_order(id, &approval, NOW).unwrap_err();
    assert!(error.message.contains("changed. Review it again"));
    assert_eq!(list.work_order(id).unwrap(), edited);
    assert_eq!(edited.state, "proposed");
    assert!(edited.approval.is_none());

    let approval = work_orders::OrderApproval {
        revision: work_orders::view(edited).revision,
        unattended: true,
    };
    list.approve_order(id, &approval, NOW).unwrap();
    let saved = Projects::new(data.path().into())
        .unwrap()
        .work_order(id)
        .unwrap();
    assert_eq!(saved.state, "approved");
    assert_eq!(saved.approval, Some(approval));
}

#[test]
fn replacing_a_same_named_repository_requires_tracking_and_a_new_review() {
    let (_data, list) = list();
    let top = suggestions(vec![suggestion("me/app", "handoff", "Ship the beta build")]);
    let order = list.draft_orders(&top, &charters(), NOW).unwrap().remove(0);
    let original = work_orders::OrderApproval {
        revision: order.revision(),
        unattended: true,
    };
    list.approve_order(order.id, &original, NOW).unwrap();

    for (host, id) in [
        ("enterprise.example", "original-id"),
        ("github.com", "replacement-id"),
    ] {
        list.scan(&FixtureRepository(host, id), NOW + 1).unwrap();
        assert!(list.tracked().unwrap().is_empty());
        list.decide(&["me/app".into()], Decision::Tracked, NOW + 2)
            .unwrap();
        let current = list.work_order(order.id).unwrap();
        assert_ne!(current.revision(), original.revision);
        assert!(list
            .approve_order(order.id, &original, NOW + 3)
            .unwrap_err()
            .message
            .contains("Review it again"));
        let approval = work_orders::OrderApproval {
            revision: current.revision(),
            unattended: true,
        };
        let result = list.approve_order(order.id, &approval, NOW + 3);
        if host == "github.com" {
            assert_eq!(result.unwrap().approval, Some(approval));
        } else {
            assert!(result.unwrap_err().message.contains("github.com identity"));
        }
    }
}

#[test]
fn a_legacy_unattended_approval_waits_for_identity_bound_review() {
    let data = tempfile::tempdir().unwrap();
    let list = Projects::new(data.path().into()).unwrap();
    let top = suggestions(vec![suggestion("me/app", "handoff", "Ship the beta build")]);
    let mut order = list.draft_orders(&top, &charters(), NOW).unwrap().remove(0);
    let legacy = work_orders::OrderApproval {
        revision: order.revision(),
        unattended: true,
    };
    order.state = "approved".into();
    order.approval = Some(legacy.clone());
    rusqlite::Connection::open(data.path().join("projects.sqlite"))
        .unwrap()
        .execute(
            "UPDATE work_orders SET body=?1,state='approved' WHERE id=?2",
            rusqlite::params![serde_json::to_string(&order).unwrap(), order.id],
        )
        .unwrap();

    assert!(list.approve_order(order.id, &legacy, NOW + 1).is_err());
    list.add(
        &FixtureRepository("github.com", "original-id"),
        "me/app",
        NOW + 1,
    )
    .unwrap();
    let shown = list.work_order(order.id).unwrap();
    assert_ne!(shown.revision(), legacy.revision);
    assert!(list.approve_order(order.id, &legacy, NOW + 2).is_err());
    let fresh = work_orders::OrderApproval {
        revision: shown.revision(),
        unattended: true,
    };
    assert_eq!(
        list.approve_order(order.id, &fresh, NOW + 2)
            .unwrap()
            .approval,
        Some(fresh)
    );
}

#[test]
fn the_cli_records_unattended_consent_only_with_an_explicit_flag_and_revision() {
    let (data, list) = list();
    let top = suggestions(vec![suggestion("me/app", "handoff", "Ship the beta build")]);
    let order = list.draft_orders(&top, &charters(), NOW).unwrap().remove(0);
    let id = order.id.to_string();
    let call = |tail: &[&str]| {
        let args = ["order", id.as_str()]
            .into_iter()
            .chain(tail.iter().copied())
            .map(str::to_string)
            .collect::<Vec<_>>();
        tezcatl_lib::cli::projects(data.path(), &args)
    };
    let revision = order.revision();
    assert!(call(&[])
        .unwrap()
        .contains(&format!("- Revision: {revision}")));
    assert!(call(&["approve", "--unattended"]).is_err());
    assert_eq!(list.work_order(order.id).unwrap().state, "proposed");
    call(&["approve"]).unwrap();
    assert!(
        !list
            .work_order(order.id)
            .unwrap()
            .approval
            .unwrap()
            .unattended
    );
    call(&["approve", &revision, "--unattended"]).unwrap();
    let approved = list.work_order(order.id).unwrap().approval.unwrap();
    assert!(approved.unattended);
    assert_eq!(approved.revision, revision);
}

#[test]
fn breakage_can_be_ordered_again_once_its_order_finished() {
    let (_data, list) = list();
    let red = suggestions(vec![suggestion(
        "me/b",
        "fix-checks",
        "Fix the failing checks on #3",
    )]);
    let plan = suggestions(vec![suggestion("me/b", "handoff", "Write the docs")]);
    let first = list.draft_orders(&red, &charters(), NOW).unwrap()[0].id;
    let docs = list.draft_orders(&plan, &charters(), NOW).unwrap()[0].id;
    for id in [first, docs] {
        for action in ["approve", "start", "finish"] {
            list.decide_order(id, action, "", NOW).unwrap();
        }
    }
    assert_eq!(list.draft_orders(&red, &charters(), NOW).unwrap().len(), 1);
    assert!(list
        .draft_orders(&red, &charters(), NOW)
        .unwrap()
        .is_empty());
    assert!(list
        .draft_orders(&plan, &charters(), NOW)
        .unwrap()
        .is_empty());
}

#[test]
fn an_order_missing_from_a_full_page_stays_open_until_that_list_is_complete() {
    use tezcatl_lib::project_status::{Issue, ProjectStatus, Pull, Remote};
    let (_data, list) = list();
    let mut pull = suggestion("me/app", "merge", "Merge #89");
    pull.work.url = Some("https://github.com/me/app/pull/89".into());
    let top = suggestions(vec![pull, suggestion("me/app", "issue", "#90 Add filter")]);
    let orders = list.draft_orders(&top, &charters(), NOW).unwrap();
    let mut status = ProjectStatus {
        name: "me/app".into(),
        url: String::new(),
        description: String::new(),
        pushed_at: String::new(),
        archived: false,
        fetched: Some(NOW),
        error: None,
        remote: Remote {
            pulls: (1..=30)
                .map(|number| Pull {
                    number,
                    ..Default::default()
                })
                .collect(),
            issues: (1..=30)
                .map(|number| Issue {
                    number,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
        sessions: Default::default(),
    };
    let close = |status: &ProjectStatus| {
        list.close_stale_orders(std::slice::from_ref(status), NOW)
            .unwrap()
    };
    assert!(close(&status).is_empty());
    assert_eq!(list.work_orders(&["proposed"]).unwrap().len(), 2);

    status.remote.pulls.pop();
    let closed = close(&status);
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].id, orders[0].id);
    assert_eq!(list.work_order(orders[1].id).unwrap().state, "proposed");
    status.remote.issues.pop();
    let closed = close(&status);
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].id, orders[1].id);
}

#[test]
fn orders_overtaken_by_events_close_themselves() {
    use tezcatl_lib::project_status::{
        Document, Finished, Issue, ProjectStatus, Pull, Remote, Sessions,
    };
    let (_data, list) = list();
    let mut merge = suggestion("me/app", "merge", "Review and merge #7 Beta");
    merge.work.url = Some("https://github.com/me/app/pull/7".into());
    let top = suggestions(vec![
        merge,
        suggestion("me/app", "handoff", "Build stage 5"),
        suggestion("me/app", "issue", "#12 Docs"),
        suggestion("me/app", "issue", "#13 Still open"),
    ]);
    list.draft_orders(&top, &charters(), NOW).unwrap();
    let status = |fetched: Option<i64>| ProjectStatus {
        name: "me/app".into(),
        url: "https://github.com/me/app".into(),
        description: String::new(),
        pushed_at: String::new(),
        archived: false,
        fetched,
        error: None,
        remote: Remote {
            issues: vec![Issue {
                number: 13,
                title: "Still open".into(),
                ..Default::default()
            }],
            documents: vec![Document {
                path: "docs/handoff.md".into(),
                next: Some("Build stage 6".into()),
                ..Default::default()
            }],
            done: vec![Finished {
                kind: "pull".into(),
                number: 7,
                title: "Beta".into(),
                url: String::new(),
                at: String::new(),
            }],
            pulls: Vec::<Pull>::new(),
            ..Default::default()
        },
        sessions: Sessions::default(),
    };
    // Nothing closes on a status GitHub has not answered.
    assert!(list
        .close_stale_orders(&[status(None)], NOW)
        .unwrap()
        .is_empty());
    let closed = list.close_stale_orders(&[status(Some(1))], NOW).unwrap();
    let reasons = closed
        .iter()
        .map(|o| (o.task.as_str(), o.reason.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        reasons,
        [
            ("#12 Docs", "Issue #12 is closed."),
            ("Build stage 5", "The project has moved past this step."),
            ("Review and merge #7 Beta", "Pull request #7 was merged."),
        ]
    );
    let left = list.work_orders(&["proposed"]).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].task, "#13 Still open");
    // A closed task is not drafted again.
    assert!(list
        .draft_orders(&top, &charters(), NOW)
        .unwrap()
        .is_empty());
}
