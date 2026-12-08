use serde_json::json;
use std::{collections::HashMap, fs, path::Path, sync::Mutex};
use tezcatl_lib::{
    project_status::{self, GitHubStatus, Issue, Origin, Pull, Remote},
    projects::{Decision, GitHub, Projects, RemoteRepo},
    sessions::CatalogSession,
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
    owned: Vec<RemoteRepo>,
    answers: Mutex<HashMap<String, Result<Remote, String>>>,
    asked: Mutex<Vec<String>>,
}
impl GitHub for Fake {
    fn owned(&self) -> Result<Vec<RemoteRepo>, Error> {
        Ok(self.owned.clone())
    }
    fn repo(&self, name: &str) -> Result<RemoteRepo, Error> {
        Ok(repo(name))
    }
}
impl GitHubStatus for Fake {
    fn status(&self, name: &str) -> Result<Remote, Error> {
        self.asked.lock().unwrap().push(name.into());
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

fn tracked(names: &[&str]) -> (tempfile::TempDir, Projects, Fake) {
    let data = tempfile::tempdir().unwrap();
    let list = Projects::new(data.path().into()).unwrap();
    let fake = Fake {
        owned: names.iter().map(|n| repo(n)).collect(),
        answers: Mutex::new(HashMap::new()),
        asked: Mutex::new(vec![]),
    };
    list.scan(&fake, 0).unwrap();
    list.decide(
        &names.iter().map(|n| n.to_string()).collect::<Vec<_>>(),
        Decision::Tracked,
        0,
    )
    .unwrap();
    (data, list, fake)
}

fn session(id: &str, harness: &str, project: &str, last: &str) -> CatalogSession {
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
        latest_message: format!("Reply {id}"),
        opening_evidence: None,
        latest_evidence: None,
        passages: 12,
        fingerprint: String::new(),
        antigravity_metadata_digest: None,
    }
}

const DAY: i64 = 24 * 60 * 60 * 1000;
// 2026-10-13T12:00:00Z
const NOW: i64 = 1_791_892_800_000;

#[test]
fn pull_request_checks_fold_into_one_word() {
    let check = |items: serde_json::Value| project_status::checks(&items);
    assert_eq!(check(json!(null)), "none");
    assert_eq!(check(json!([])), "none");
    assert_eq!(
        check(
            json!([{"__typename":"CheckRun","status":"COMPLETED","conclusion":"SUCCESS"},{"__typename":"StatusContext","state":"SUCCESS"},{"status":"COMPLETED","conclusion":"SKIPPED"}])
        ),
        "passing"
    );
    assert_eq!(
        check(
            json!([{"status":"IN_PROGRESS","conclusion":""},{"status":"COMPLETED","conclusion":"SUCCESS"}])
        ),
        "pending"
    );
    assert_eq!(check(json!([{"state":"PENDING"}])), "pending");
    // Skipped or neutral results alone do not show that anything ran.
    assert_eq!(
        check(
            json!([{"status":"COMPLETED","conclusion":"SKIPPED"},{"status":"COMPLETED","conclusion":"NEUTRAL"}])
        ),
        "none"
    );
    assert_eq!(
        check(
            json!([{"status":"IN_PROGRESS","conclusion":""},{"status":"COMPLETED","conclusion":"FAILURE"}])
        ),
        "failing"
    );
    assert_eq!(check(json!([{"state":"ERROR"}])), "failing");
}

#[test]
fn github_cli_answers_are_read() {
    let pulls = project_status::parse_pulls(&json!([{"number":82,"title":"Track projects","url":"u","isDraft":true,"author":{"login":"me"},"updatedAt":"2026-10-13T19:00:00Z","statusCheckRollup":[{"state":"FAILURE","context":"Linux tests"},{"conclusion":"SUCCESS","name":"lint"}],"headRefName":"bg/track","headRefOid":"abc","isCrossRepository":false,"reviewDecision":"REVIEW_REQUIRED","mergeable":"CONFLICTING","mergeStateStatus":"DIRTY"}]).to_string()).unwrap();
    assert_eq!(
        pulls,
        [Pull {
            number: 82,
            title: "Track projects".into(),
            url: "u".into(),
            draft: true,
            author: "me".into(),
            updated: "2026-10-13T19:00:00Z".into(),
            checks: "failing".into(),
            review: "REVIEW_REQUIRED".into(),
            mergeable: "CONFLICTING".into(),
            merge_state: "DIRTY".into(),
            head_branch: "bg/track".into(),
            head_sha: "abc".into(),
            same_repository: true,
            failing_checks: vec!["Linux tests".into()],
        }]
    );
    let issues = project_status::parse_issues(&json!([{"number":5,"title":"Do it","url":"u","labels":[{"name":"ready-for-agent"}],"updatedAt":"x"},{"number":6,"title":"Later","url":"u","labels":[],"updatedAt":"x"}]).to_string()).unwrap();
    assert!(issues[0].ready() && !issues[1].ready());
    let commits = project_status::parse_commits(&json!([{"sha":"a4ea0fb1234","commit":{"message":"Fix discovery\n\nBody","author":{"name":"Sam","date":"2026-10-12T01:02:03Z"}},"author":null}]).to_string()).unwrap();
    assert_eq!(
        (
            commits[0].sha.as_str(),
            commits[0].message.as_str(),
            commits[0].author.as_str()
        ),
        ("a4ea0fb", "Fix discovery", "Sam")
    );
    let listing = json!([
        {"name":"README.md","path":"README.md","type":"file"},
        {"name":"plan.md","path":"docs/plan.md","type":"file"},
        {"name":"Handoff.md","path":"docs/Handoff.md","type":"file"},
        {"name":"handoff.md","path":"docs/handoff.md","type":"dir"}
    ]);
    assert_eq!(
        project_status::pick_documents(&listing.to_string()),
        ["docs/Handoff.md", "docs/plan.md"]
    );
    assert!(project_status::pick_documents("{\"message\":\"Not Found\"}").is_empty());
    let body = "# Handoff\n\nNext: step 2.\n";
    let file = json!({"content": "IyBIYW5kb2ZmCgpOZXh0\nOiBzdGVwIDIuCg=="});
    let document = project_status::parse_document("docs/handoff.md", &file.to_string()).unwrap();
    assert_eq!(document.excerpt, body);
}

#[test]
fn a_plan_keeps_its_next_action_beyond_the_displayed_unicode_excerpt() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let prefix = "月".repeat(2_000);
    let text = format!("{prefix}\n\n## Next step\n\n- Review the map.\n");
    let file = json!({ "content": STANDARD.encode(text) });
    let document = project_status::parse_document("docs/plan.md", &file.to_string()).unwrap();
    assert_eq!(document.excerpt, format!("{prefix}…"));
    assert_eq!(document.next.as_deref(), Some("Review the map."));
}

#[test]
fn remotes_are_read_from_https_ssh_and_worktree_checkouts() {
    for (url, name) in [
        ("https://github.com/me/tezcatl.git", Some("me/tezcatl")),
        ("git@github.com:me/m-dash.git", Some("me/m-dash")),
        ("ssh://git@github.com/me/inkwell", Some("me/inkwell")),
        ("https://gitlab.com/me/x.git", None),
        ("https://github.com/me", None),
    ] {
        assert_eq!(project_status::github_name(url).as_deref(), name, "{url}");
    }
    let root = tempfile::tempdir().unwrap();
    let root_dir = if cfg!(windows) {
        root.path().to_owned()
    } else {
        root.path().canonicalize().unwrap()
    };
    let repo = root_dir.join("checkout");
    fs::create_dir_all(repo.join(".git/worktrees/wt")).unwrap();
    fs::write(
        repo.join(".git/config"),
        "[core]\n\tbare = false\n[remote \"upstream\"]\n\turl = https://github.com/other/x\n[remote \"origin\"]\n\turl = git@github.com:me/tezcatl.git\n",
    )
    .unwrap();
    assert_eq!(
        project_status::origin_of(&repo),
        Origin::GitHub("me/tezcatl".into())
    );
    let worktree = root_dir.join("wt");
    fs::create_dir_all(&worktree).unwrap();
    fs::write(repo.join(".git/worktrees/wt/commondir"), "../..\n").unwrap();
    fs::write(
        worktree.join(".git"),
        format!("gitdir: {}\n", repo.join(".git/worktrees/wt").display()),
    )
    .unwrap();
    assert_eq!(
        project_status::origin_of(&worktree),
        Origin::GitHub("me/tezcatl".into())
    );
    assert_eq!(project_status::origin_of(&root_dir), Origin::Other);
    assert_eq!(
        project_status::origin_of(&root_dir.join("gone")),
        Origin::Unknown
    );
}

#[test]
fn oversized_git_metadata_cannot_supply_a_worktree_origin() {
    let root = tempfile::tempdir().unwrap();
    let root_dir = if cfg!(windows) {
        root.path().to_owned()
    } else {
        root.path().canonicalize().unwrap()
    };
    let git = root_dir.join("checkout/.git");
    let worktree = root_dir.join("wt");
    let target = git.join("worktrees/wt");
    fs::create_dir_all(&target).unwrap();
    fs::create_dir(&worktree).unwrap();
    let dot_git = worktree.join(".git");
    let common = target.join("commondir");
    let config = git.join("config");
    let pointer = "gitdir: ../checkout/.git/worktrees/wt\n";
    let remote = "[remote \"origin\"]\nurl = https://github.com/me/fixture.git\n";
    fs::write(&config, remote).unwrap();
    fs::write(&common, "../..\n").unwrap();
    fs::write(&dot_git, format!("{pointer}{}", " ".repeat(4096))).unwrap();
    assert_eq!(project_status::origin_of(&worktree), Origin::Other);

    fs::write(&dot_git, pointer).unwrap();
    fs::write(&common, format!("../..\n{}", " ".repeat(4096))).unwrap();
    assert_eq!(project_status::origin_of(&worktree), Origin::Other);

    fs::write(&common, "../..\n").unwrap();
    fs::write(&config, format!("{remote}{}", " ".repeat(1024 * 1024))).unwrap();
    assert_eq!(project_status::origin_of(&worktree), Origin::Other);

    fs::write(&config, remote).unwrap();
    assert_eq!(
        project_status::origin_of(&worktree),
        Origin::GitHub("me/fixture".into())
    );
}

#[test]
fn sessions_are_matched_by_origin_or_folder_name_and_summarised() {
    let (data, list, fake) = tracked(&["me/tezcatl", "me/inkwell"]);
    let root = tempfile::tempdir().unwrap();
    let path = |folder| root.path().join(folder).to_string_lossy().into_owned();
    let checkouts = [path("work-copy"), path("elsewhere"), path("gitlab/inkwell")];
    fs::write(
        data.path().join("routing.toml"),
        format!("project_checkouts = {}\n", json!(checkouts)),
    )
    .unwrap();
    let origins = |path: &Path| {
        if path == Path::new(&checkouts[0]) {
            Origin::GitHub("me/tezcatl".into())
        } else if path == Path::new(&checkouts[1]) {
            Origin::GitHub("someone/tezcatl".into())
        }
        // A readable checkout from elsewhere is never matched by its name.
        else if path == Path::new(&checkouts[2]) {
            Origin::Other
        } else {
            panic!("probed an unconfigured checkout {path:?}")
        }
    };
    let rows = vec![
        session("a", "Codex", &checkouts[0], "2026-10-13T10:00:00Z"),
        session(
            "b",
            "Claude Code",
            &path("tezcatl/.claude/worktrees/x"),
            "2026-10-12T10:00:00Z",
        ),
        session("c", "Codex", &path("Tezcatl"), "2026-10-11T10:00:00Z"),
        // Another owner's fork with the same name is not this project.
        session("d", "Codex", &checkouts[1], "2026-10-13T11:00:00Z"),
        // Older than a week: shown as latest but not counted as recent.
        session("e", "Codex", &path("inkwell"), "2026-09-01T10:00:00Z"),
        session("g", "Codex", &checkouts[2], "2026-10-13T09:00:00Z"),
    ];
    let statuses = list
        .status(
            Ok(&fake as &dyn GitHubStatus),
            &rows,
            false,
            None,
            NOW,
            &origins,
        )
        .unwrap();
    let named = |name: &str| &statuses.iter().find(|s| s.name == name).unwrap().sessions;
    let tezcatl = named("me/tezcatl");
    assert_eq!(tezcatl.recent, 3);
    assert_eq!(
        tezcatl.harnesses,
        [("Codex".to_string(), 2), ("Claude Code".to_string(), 1)]
    );
    assert_eq!(tezcatl.last_active.as_deref(), Some("2026-10-13T10:00:00Z"));
    assert_eq!(
        tezcatl
            .latest
            .iter()
            .map(|s| s.title.as_str())
            .collect::<Vec<_>>(),
        ["Chat a", "Chat b", "Chat c"]
    );
    assert_eq!(
        tezcatl.folders,
        [path("Tezcatl"), path("tezcatl"), checkouts[0].clone()]
    );
    let inkwell = named("me/inkwell");
    assert_eq!((inkwell.recent, inkwell.latest.len()), (0, 1));
}

#[test]
fn github_answers_are_cached_refreshed_and_kept_through_failures() {
    let (_data, list, fake) = tracked(&["me/a", "me/b"]);
    let none = |_: &Path| Origin::Unknown;
    let answer = Remote {
        pulls: vec![Pull {
            number: 1,
            title: "Fix".into(),
            checks: "failing".into(),
            ..Default::default()
        }],
        issues: vec![Issue {
            number: 2,
            title: "Ready one".into(),
            labels: vec!["ready-for-agent".into()],
            ..Default::default()
        }],
        ..Default::default()
    };
    fake.answers
        .lock()
        .unwrap()
        .insert("me/a".into(), Ok(answer.clone()));
    let first = list
        .status(Ok(&fake as &dyn GitHubStatus), &[], false, None, NOW, &none)
        .unwrap();
    // Asked in parallel, so in any order.
    let mut asked = fake.asked.lock().unwrap().clone();
    asked.sort();
    assert_eq!(asked, ["me/a", "me/b"]);
    assert_eq!(first[0].remote, answer);
    assert_eq!(first[0].fetched, Some(NOW));

    // Fresh answers are reused; one project can be asked for alone.
    let again = list
        .status(
            Ok(&fake as &dyn GitHubStatus),
            &[],
            false,
            Some("ME/A"),
            NOW + 60_000,
            &none,
        )
        .unwrap();
    assert_eq!(fake.asked.lock().unwrap().len(), 2);
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].remote, answer);

    // A failed refresh keeps the last answer and says why.
    fake.answers
        .lock()
        .unwrap()
        .insert("me/a".into(), Err("rate limited".into()));
    let failed = list
        .status(
            Ok(&fake as &dyn GitHubStatus),
            &[],
            true,
            Some("me/a"),
            NOW + 120_000,
            &none,
        )
        .unwrap();
    assert_eq!(failed[0].remote, answer);
    assert_eq!(failed[0].fetched, Some(NOW));
    assert_eq!(failed[0].error.as_deref(), Some("rate limited"));
    let text = project_status::markdown(&failed, true);
    assert!(
        text.contains("GitHub request failed: rate limited Showing the last answer."),
        "{text}"
    );
    assert!(
        text.contains("- Pull requests: 1 open (1 failing checks)"),
        "{text}"
    );
    assert!(
        text.contains("- Issues: 1 open, 1 labelled ready and unblocked\n  - #2 Ready one"),
        "{text}"
    );

    // Without gh, the cache is still shown.
    let offline = list
        .status(
            Err("The GitHub CLI (gh) is not installed.".into()),
            &[],
            true,
            None,
            NOW + DAY,
            &none,
        )
        .unwrap();
    assert_eq!(offline[0].remote, answer);
    assert_eq!(offline[1].fetched, Some(NOW));
    // A missing gh is reported for every project that needed asking.
    assert_eq!(
        offline[0].error.as_deref(),
        Some("The GitHub CLI (gh) is not installed.")
    );

    assert!(list
        .status(
            Ok(&fake as &dyn GitHubStatus),
            &[],
            false,
            Some("me/zzz"),
            NOW,
            &none
        )
        .is_err());
}

#[test]
fn a_project_never_answered_says_so() {
    let (_data, list, _fake) = tracked(&["me/a"]);
    let statuses = list
        .status(Err("no gh".into()), &[], false, None, NOW, &|_| {
            Origin::Unknown
        })
        .unwrap();
    let text = project_status::markdown(&statuses, false);
    assert!(
        text.starts_with("## me/a\n\n- GitHub request failed: no gh\n- No harness sessions found"),
        "{text}"
    );
    assert!(project_status::markdown(&[], false).starts_with("No tracked projects."));
}

#[test]
fn session_titles_drop_harness_envelopes_and_log_file_names() {
    let mut row = session("x", "Claude Code", "/w", "2026-10-13T10:00:00Z");
    row.title = "<relay from=\"coordinator\" session=\"s\" reason=\"spawn\">".into();
    row.description = "<note>Run the end-to-end check</note> on Windows".into();
    assert_eq!(
        project_status::display_title(&row),
        "Run the end-to-end check on Windows"
    );
    row.title = "C--Users-me-m-dash/4dd61828-d599.jsonl".into();
    row.description = "Plan the usage dashboard".into();
    assert_eq!(
        project_status::display_title(&row),
        "Plan the usage dashboard"
    );
    row.description = String::new();
    assert_eq!(project_status::display_title(&row), "Untitled session");
    row.title = "Fix <b>bold</b> parsing".into();
    assert_eq!(project_status::display_title(&row), "Fix bold parsing");
    // A coordinating session's relay preamble says nothing about the work.
    row.title = "The note below was written by the coordinator session, a Claude session, not by your user. Install Tezcatl main".into();
    assert_eq!(project_status::display_title(&row), "Install Tezcatl main");
}

#[test]
fn project_status_masks_native_and_fallback_titles_before_shortening() {
    let mut row = session("chat", "Codex", "/w", "2026-10-13T10:00:00Z");
    let title = format!("ghp_{} deploy", "c".repeat(140));
    row.title = title.clone();
    assert_eq!(
        project_status::display_title(&row),
        "[REDACTED:github-token] deploy"
    );
    row.title = "session.jsonl".into();
    row.description = title;
    assert_eq!(
        project_status::display_title(&row),
        "[REDACTED:github-token] deploy"
    );
}

#[test]
fn issues_blocked_by_open_issues_are_never_ready() {
    let issues = project_status::parse_issue_graph(&json!({"data":{"repository":{"issues":{"nodes":[
        {"number":7,"title":"Next slice","url":"u7","updatedAt":"x","labels":{"nodes":[{"name":"ready-for-agent"}]},"issueDependenciesSummary":{"blockedBy":0}},
        {"number":8,"title":"After it","url":"u8","updatedAt":"x","labels":{"nodes":[{"name":"ready-for-agent"}]},"issueDependenciesSummary":{"blockedBy":1}}
    ]}}}}).to_string()).unwrap();
    assert_eq!(
        issues
            .iter()
            .map(|i| (i.number, i.blocked, i.ready()))
            .collect::<Vec<_>>(),
        [(7, false, true), (8, true, false)]
    );
    assert!(
        project_status::parse_issue_graph(&json!({"errors":[{"message":"no"}]}).to_string())
            .is_err()
    );
    let text = project_status::markdown(
        &[project_status::ProjectStatus {
            name: "me/a".into(),
            url: "u".into(),
            description: String::new(),
            pushed_at: String::new(),
            archived: false,
            fetched: Some(NOW),
            error: None,
            remote: Remote {
                issues,
                ..Default::default()
            },
            sessions: Default::default(),
        }],
        false,
    );
    assert!(text
        .contains("- Issues: 2 open, 1 labelled ready and unblocked, 1 blocked by other issues\n"));
}

#[test]
fn the_readme_opening_paragraph_is_kept() {
    let readme = "<p align=\"center\"><img src=\"x\"></p>\n\n# Tezcatl\n\n[![CI](badge)](ci)\n\nTezcatl connects **everyday notes** with knowledge from\n`coding sessions`.\n\nSecond paragraph.";
    assert_eq!(
        project_status::readme_opening(readme).as_deref(),
        Some("Tezcatl connects everyday notes with knowledge from coding sessions.")
    );
    assert_eq!(project_status::readme_opening("# Only a title\n"), None);
    // A long opening keeps whole sentences.
    let long = format!(
        "{}. Second sentence runs on {}",
        "A".repeat(300),
        "and on ".repeat(30)
    );
    assert_eq!(
        project_status::readme_opening(&long),
        Some(format!("{}.", "A".repeat(300)))
    );
    let unbroken = "word ".repeat(100);
    let cut = project_status::readme_opening(&unbroken).unwrap();
    assert!(
        cut.ends_with("word…") && cut.chars().count() <= 401,
        "{cut}"
    );
}

#[test]
fn quick_exchanges_are_not_counted_as_work() {
    let tracked_project = tezcatl_lib::projects::Project {
        repo: repo("me/tezcatl"),
        decision: Decision::Tracked,
        decided: Some(0),
        missing: false,
    };
    let mut probe = session("p", "Pi", "/gone/tezcatl", "2026-10-13T10:00:00Z");
    probe.passages = 4;
    // A hook probe that collected injected notes is still a probe.
    let mut hook = session("h", "Pi", "/gone/tezcatl", "2026-10-13T11:00:00Z");
    hook.passages = 6;
    hook.title = "<user>Reply with the single word OK</user>".into();
    let real = session("r", "Pi", "/gone/tezcatl", "2026-10-13T09:00:00Z");
    let unknown = |_: &Path| Origin::Unknown;
    let found = project_status::sessions_by_project(
        &[tracked_project],
        &[probe, hook, real],
        NOW,
        &[],
        &unknown,
    );
    let sessions = &found["me/tezcatl"];
    assert_eq!(sessions.recent, 1);
    assert_eq!(sessions.latest[0].title, "Chat r");
}

#[test]
fn workspace_labels_from_every_harness_do_not_trigger_origin_probes() {
    let (data, projects, fake) = tracked(&["me/fixture"]);
    let labels = [
        r"C:\synthetic\fixture",
        r"\\synthetic.invalid\share\fixture",
        r"\\?\C:\synthetic\fixture",
        "//synthetic.invalid/share/fixture",
        r"C:relative\fixture",
    ];
    let rows = ["Codex", "Claude Code", "Pi", "Antigravity"]
        .into_iter()
        .flat_map(|harness| labels.map(move |label| (harness, label)))
        .enumerate()
        .map(|(i, (harness, label))| {
            session(&i.to_string(), harness, label, "2026-10-13T09:00:00Z")
        })
        .collect::<Vec<_>>();
    let status = || {
        projects
            .status(Ok(&fake), &rows, false, None, NOW, &|path| {
                panic!("probed untrusted workspace label {path:?}")
            })
            .unwrap()
            .remove(0)
            .sessions
    };
    assert_eq!(status().recent, rows.len());
    // An owner entry must still name an ordinary absolute local path before it can be probed.
    fs::write(
        data.path().join("routing.toml"),
        format!("project_checkouts = {}\n", json!(&labels[1..])),
    )
    .unwrap();
    assert_eq!(status().recent, rows.len());
}
