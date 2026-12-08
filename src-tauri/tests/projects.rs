use std::cell::RefCell;
use tezcatl_lib::{
    cli,
    projects::{self, Decision, GitHub, Projects, RemoteRepo, STALE_AFTER_MS},
    vault::Error,
};

fn repo(name: &str) -> RemoteRepo {
    RemoteRepo {
        name: name.into(),
        url: format!("https://github.com/{name}"),
        description: format!("About {name}"),
        private: true,
        archived: false,
        fork: false,
        pushed_at: "2026-10-12T10:00:00Z".into(),
    }
}

struct FakeGitHub {
    owned: RefCell<Result<Vec<RemoteRepo>, String>>,
    others: Vec<RemoteRepo>,
    scans: RefCell<usize>,
}
impl FakeGitHub {
    fn new(names: &[&str]) -> Self {
        Self {
            owned: RefCell::new(Ok(names.iter().map(|n| repo(n)).collect())),
            others: vec![repo("someone-else/shared-tool")],
            scans: RefCell::new(0),
        }
    }
    fn set(&self, names: &[&str]) {
        *self.owned.borrow_mut() = Ok(names.iter().map(|n| repo(n)).collect());
    }
    fn fail(&self, message: &str) {
        *self.owned.borrow_mut() = Err(message.into());
    }
}
impl GitHub for FakeGitHub {
    fn owned(&self) -> Result<Vec<RemoteRepo>, Error> {
        *self.scans.borrow_mut() += 1;
        self.owned.borrow().clone().map_err(|message| Error {
            kind: "projects",
            message,
        })
    }
    fn repo(&self, name: &str) -> Result<RemoteRepo, Error> {
        self.owned
            .borrow()
            .clone()
            .unwrap_or_default()
            .into_iter()
            .chain(self.others.clone())
            .find(|r| r.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| Error {
                kind: "projects",
                message: format!("{name} not found"),
            })
    }
}

fn names(projects: &[projects::Project]) -> Vec<&str> {
    projects.iter().map(|p| p.repo.name.as_str()).collect()
}

#[test]
fn the_first_scan_lists_everything_for_the_owner_to_choose_from() {
    let data = tempfile::tempdir().unwrap();
    let list = Projects::new(data.path().into()).unwrap();
    let github = FakeGitHub::new(&["me/tezcatl", "me/inkwell", "me/brand-kit"]);
    let status = list.scan(&github, 1_000).unwrap();
    assert_eq!((status.found, status.added), (3, 3));
    let portfolio = list.portfolio().unwrap();
    assert!(portfolio.tracked.is_empty());
    assert_eq!(
        names(&portfolio.new),
        ["me/brand-kit", "me/inkwell", "me/tezcatl"]
    );

    // The owner checks two and sets the rest aside.
    list.decide(
        &["me/tezcatl".into(), "me/inkwell".into()],
        Decision::Tracked,
        2_000,
    )
    .unwrap();
    list.decide(&["me/brand-kit".into()], Decision::Ignored, 2_000)
        .unwrap();
    let portfolio = list.portfolio().unwrap();
    assert_eq!(names(&portfolio.tracked), ["me/inkwell", "me/tezcatl"]);
    assert!(portfolio.new.is_empty());
    assert_eq!(names(&portfolio.ignored), ["me/brand-kit"]);
    assert_eq!(portfolio.tracked[0].decided, Some(2_000));
}

#[test]
fn later_scans_ask_only_about_new_repositories_and_keep_every_choice() {
    let data = tempfile::tempdir().unwrap();
    let list = Projects::new(data.path().into()).unwrap();
    let github = FakeGitHub::new(&["me/tezcatl", "me/old"]);
    list.scan(&github, 1_000).unwrap();
    list.decide(
        &["me/tezcatl".into(), "me/old".into()],
        Decision::Tracked,
        1_500,
    )
    .unwrap();

    // m-dash is new; old was deleted on GitHub; names differ only by case.
    github.set(&["me/Tezcatl", "me/m-dash"]);
    let status = list.scan(&github, 2_000).unwrap();
    assert_eq!((status.found, status.added), (2, 1));
    let portfolio = list.portfolio().unwrap();
    assert_eq!(names(&portfolio.tracked), ["me/old", "me/Tezcatl"]);
    assert_eq!(names(&portfolio.new), ["me/m-dash"]);
    assert!(portfolio.tracked[0].missing);
    assert!(!portfolio.tracked[1].missing);

    // Stopping and restarting tracking one project at a time.
    list.decide(&["me/old".into()], Decision::Ignored, 3_000)
        .unwrap();
    list.decide(&["me/m-dash".into()], Decision::Tracked, 3_000)
        .unwrap();
    assert_eq!(names(&list.tracked().unwrap()), ["me/m-dash", "me/Tezcatl"]);
}

#[test]
fn a_failed_scan_is_reported_and_changes_nothing() {
    let data = tempfile::tempdir().unwrap();
    let list = Projects::new(data.path().into()).unwrap();
    let github = FakeGitHub::new(&["me/tezcatl"]);
    list.scan(&github, 1_000).unwrap();
    github.fail("The GitHub CLI is not signed in.");
    assert!(list.scan(&github, 2_000).is_err());
    let portfolio = list.portfolio().unwrap();
    assert_eq!(names(&portfolio.new), ["me/tezcatl"]);
    assert!(!portfolio.new[0].missing);
    let scan = portfolio.last_scan.unwrap();
    assert_eq!(scan.at, 2_000);
    assert_eq!(
        scan.error.as_deref(),
        Some("The GitHub CLI is not signed in.")
    );
    assert_eq!(portfolio.last_success, Some(1_000));
    let text = projects::markdown(&list.portfolio().unwrap(), None);
    assert!(text.contains("Last GitHub scan failed"), "{text}");
}

#[test]
fn a_repository_outside_the_account_can_be_added_by_name() {
    let data = tempfile::tempdir().unwrap();
    let list = Projects::new(data.path().into()).unwrap();
    let github = FakeGitHub::new(&["me/tezcatl"]);
    list.scan(&github, 1_000).unwrap();
    let added = list
        .add(
            &github,
            "https://github.com/someone-else/shared-tool.git",
            2_000,
        )
        .unwrap();
    assert_eq!(added.repo.name, "someone-else/shared-tool");
    assert_eq!(added.decision, Decision::Tracked);
    // A scan of the owner's account never lists it, and that is not "missing".
    list.scan(&github, 3_000).unwrap();
    let tracked = list.tracked().unwrap();
    assert_eq!(names(&tracked), ["someone-else/shared-tool"]);
    assert!(!tracked[0].missing);
    // A listed one is tracked without a lookup.
    list.add(&github, "me/tezcatl", 4_000).unwrap();
    assert_eq!(list.tracked().unwrap().len(), 2);

    assert!(list.add(&github, "not a repo", 5_000).is_err());
    assert!(list.add(&github, "someone/missing", 5_000).is_err());
    assert_eq!(list.tracked().unwrap().len(), 2);
}

#[test]
fn discovering_a_manually_added_repository_preserves_its_decision_and_tracks_its_presence() {
    let data = tempfile::tempdir().unwrap();
    let list = Projects::new(data.path().into()).unwrap();
    let github = FakeGitHub::new(&["me/tool"]);
    list.add(&github, "me/tool", 100).unwrap();

    github.set(&[]);
    list.scan(&github, 200).unwrap();
    assert!(!list.tracked().unwrap()[0].missing);
    github.set(&["me/Tool"]);
    assert_eq!(list.scan(&github, 300).unwrap().added, 0);
    github.set(&[]);
    list.scan(&github, 400).unwrap();

    let tracked = list.tracked().unwrap();
    assert_eq!(names(&tracked), ["me/Tool"]);
    assert_eq!(tracked[0].decided, Some(100));
    assert!(tracked[0].missing);
}

#[test]
fn an_unknown_name_is_an_error_and_no_choice_is_half_applied() {
    let data = tempfile::tempdir().unwrap();
    let list = Projects::new(data.path().into()).unwrap();
    list.scan(&FakeGitHub::new(&["me/a", "me/b"]), 1_000)
        .unwrap();
    let error = list
        .decide(&["me/a".into(), "me/typo".into()], Decision::Tracked, 2_000)
        .unwrap_err();
    assert!(error.message.contains("me/typo"), "{}", error.message);
    assert!(list.tracked().unwrap().is_empty());
    assert!(list.decide(&["me/a".into()], Decision::New, 2_000).is_err());
}

#[test]
fn a_stale_portfolio_is_rescanned_and_a_fresh_one_is_not() {
    let data = tempfile::tempdir().unwrap();
    let list = Projects::new(data.path().into()).unwrap();
    let github = FakeGitHub::new(&["me/a"]);
    assert_eq!(list.scan_if_stale(&github, 1_000), None);
    assert_eq!(*github.scans.borrow(), 1);
    assert_eq!(
        list.scan_if_stale(&github, 1_000 + STALE_AFTER_MS - 1),
        None
    );
    assert_eq!(*github.scans.borrow(), 1);
    github.fail("offline");
    let notice = list.scan_if_stale(&github, 1_000 + STALE_AFTER_MS).unwrap();
    assert!(notice.contains("offline"), "{notice}");
    assert_eq!(*github.scans.borrow(), 2);
}

#[test]
fn the_github_cli_listing_is_read() {
    let json = r#"[{"description":null,"isArchived":true,"isFork":false,"isPrivate":false,"nameWithOwner":"me/old","pushedAt":"2025-01-02T03:04:05Z","url":"https://github.com/me/old"},
        {"description":"Usage limits","isArchived":false,"isFork":true,"isPrivate":true,"nameWithOwner":"me/m-dash","pushedAt":null,"url":"https://github.com/me/m-dash"}]"#;
    let repos = projects::parse_repo_list(json).unwrap();
    assert_eq!(repos.len(), 2);
    assert_eq!(repos[0].description, "");
    assert!(repos[0].archived && !repos[0].private);
    assert_eq!(repos[1].name, "me/m-dash");
    assert!(repos[1].fork && repos[1].private);
    assert_eq!(repos[1].pushed_at, "");
    assert!(projects::parse_repo_list("{\"message\":\"Bad credentials\"}").is_err());
    assert_eq!(
        projects::parse_repo(&json[1..json.find('}').unwrap() + 1])
            .unwrap()
            .name,
        "me/old"
    );
}

#[test]
fn names_are_checked_before_reaching_the_github_cli() {
    for good in ["me/repo", "Some-Org/repo.name_2"] {
        assert!(projects::valid_name(good), "{good}");
    }
    for bad in [
        "me",
        "me/",
        "/repo",
        "me/repo/x",
        "../repo",
        "me/..",
        "--json/x",
        "me/re po",
    ] {
        assert!(!projects::valid_name(bad), "{bad}");
    }
}

#[test]
fn the_command_line_lists_and_untracks_projects() {
    let data = tempfile::tempdir().unwrap();
    let list = Projects::new(data.path().into()).unwrap();
    list.scan(&FakeGitHub::new(&["me/a", "me/b", "me/c"]), 1_000)
        .unwrap();
    list.decide(&["me/a".into(), "me/b".into()], Decision::Tracked, 1_000)
        .unwrap();
    let mut out = Vec::new();
    let args = |a: &[&str]| {
        let mut v = vec!["--data".to_string(), data.path().display().to_string()];
        v.extend(a.iter().map(|s| s.to_string()));
        v
    };
    cli::run(&args(&["projects"]), &mut out).unwrap();
    let text = String::from_utf8(std::mem::take(&mut out)).unwrap();
    assert!(
        text.contains("## Tracked projects\n\n- me/a (private): About me/a\n- me/b"),
        "{text}"
    );
    assert!(
        text.contains("awaiting the owner's decision") && text.contains("- me/c"),
        "{text}"
    );

    cli::run(&args(&["projects", "untrack", "me/b"]), &mut out).unwrap();
    let text = String::from_utf8(std::mem::take(&mut out)).unwrap();
    assert_eq!(text, "Stopped tracking me/b; it is set aside.\n");
    assert_eq!(names(&list.tracked().unwrap()), ["me/a"]);
    assert!(cli::run(&args(&["projects", "untrack"]), &mut out).is_err());
    assert!(cli::run(&args(&["projects", "frobnicate"]), &mut out).is_err());

    let missing = data.path().join("nowhere");
    let error = cli::run(
        &[
            "--data".into(),
            missing.display().to_string(),
            "projects".into(),
        ],
        &mut out,
    )
    .unwrap_err();
    assert!(
        error.message.contains("No Tezcatl data"),
        "{}",
        error.message
    );
    assert!(!missing.exists());
}

#[test]
fn archived_repositories_are_never_asked_about_but_can_be_tracked() {
    let data = tempfile::tempdir().unwrap();
    let list = Projects::new(data.path().into()).unwrap();
    let github = FakeGitHub::new(&["me/live"]);
    let mut old = repo("me/old");
    old.archived = true;
    github.owned.borrow_mut().as_mut().unwrap().push(old);
    list.scan(&github, 1_000).unwrap();
    let portfolio = list.portfolio().unwrap();
    assert_eq!(names(&portfolio.new), ["me/live"]);
    assert_eq!(names(&portfolio.ignored), ["me/old"]);
    list.decide(&["me/old".into()], Decision::Tracked, 2_000)
        .unwrap();
    assert_eq!(names(&list.portfolio().unwrap().tracked), ["me/old"]);
}
