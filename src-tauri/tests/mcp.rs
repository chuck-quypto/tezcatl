use serde_json::{json, Value};
use std::{fs, io::Cursor, path::Path};
use tezcatl_lib::{
    cli,
    extraction::Extraction,
    handoff::Input,
    mcp,
    project_status::{GitHubStatus, Origin, Remote},
    projects::Projects,
    sessions::Sessions,
    vault::Error,
};

fn data_with_sessions() -> (tempfile::TempDir, tempfile::TempDir) {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::write(
        source.path().join("log.jsonl"),
        include_bytes!("fixtures/codex.jsonl"),
    )
    .unwrap();
    Sessions::new(data.path().into())
        .unwrap()
        .enable(source.path())
        .unwrap();
    (source, data)
}

fn exchange(data: &std::path::Path, requests: &[Value]) -> Vec<Value> {
    let input = requests
        .iter()
        .map(|r| r.to_string() + "\n")
        .collect::<String>();
    let mut output = Vec::new();
    mcp::serve(data.into(), Cursor::new(input), &mut output).unwrap();
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn call(id: u64, name: &str, arguments: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}})
}

fn text(response: &Value) -> &str {
    response["result"]["content"][0]["text"].as_str().unwrap()
}

fn proposal_revisions(data: &Path) -> Vec<String> {
    let responses = exchange(data, &[call(1, "portfolio_decisions", json!({}))]);
    text(&responses[0])
        .lines()
        .filter_map(|line| {
            let (_, command) = line.split_once("projects answer me/app proposal ")?;
            Some(command.split_whitespace().next().unwrap().into())
        })
        .collect()
}

#[test]
fn mcp_requires_the_reviewed_proposal_when_two_questions_share_a_kind() {
    let data = tempfile::tempdir().unwrap();
    let list = tracked_project(data.path());
    let propose = |goal: &str| {
        list.propose_charter_change(
            "me/app",
            &serde_json::from_value(json!({"tier":"active","goal":goal})).unwrap(),
            "",
            "",
            cli::now(),
        )
        .unwrap()
    };
    let first = propose("First plan");
    propose("Second plan");
    let revisions = proposal_revisions(data.path());
    assert_eq!(revisions.len(), 2);
    assert_ne!(revisions[0], revisions[1]);
    let answer = |revision| {
        exchange(
            data.path(),
            &[call(
                1,
                "answer_decision",
                json!({
                    "repo":"me/app", "kind":"proposal", "option":"accept", "revision":revision
                }),
            )],
        )
        .remove(0)
    };
    assert_eq!(answer(None)["result"]["isError"], true);
    assert_eq!(list.charter_proposals().unwrap().len(), 2);
    assert_eq!(answer(Some(&revisions[1]))["result"]["isError"], false);
    assert_eq!(list.charters().unwrap()["me/app"].goal, "Second plan");
    assert_eq!(answer(Some(&revisions[1]))["result"]["isError"], true);
    assert_eq!(list.charter_proposals().unwrap(), [first]);
}

#[test]
fn an_agent_can_initialize_list_tools_and_search_and_read_the_day() {
    let (_source, data) = data_with_sessions();
    let responses = exchange(
        data.path(),
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"claude-code","version":"2.1.289"}}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            call(3, "search_sessions", json!({"query":"lunar navigation"})),
            call(4, "today", json!({"period":"2026-10-05"})),
            call(
                5,
                "latest_handoff",
                json!({"project":"C:/sanitized/project"}),
            ),
            json!({"jsonrpc":"2.0","id":6,"method":"ping"}),
            json!({"jsonrpc":"2.0","id":7,"method":"resources/list"}),
        ],
    );
    // The notification gets no response.
    assert_eq!(responses.len(), 7, "{responses:?}");
    assert_eq!(responses[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(responses[0]["result"]["serverInfo"]["name"], "tezcatl");
    let tools = responses[1]["result"]["tools"].as_array().unwrap();
    let names = tools
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "search_sessions",
            "today",
            "latest_handoff",
            "teleport_session",
            "mission_board",
            "list_projects",
            "project_status",
            "suggest_next_work",
            "portfolio_report",
            "set_project_tracking",
            "project_charters",
            "project_briefing",
            "portfolio_decisions",
            "answer_decision",
            "steering_review",
            "work_orders",
            "decide_work_order",
            "dispatch_status",
            "pause_dispatch",
            "charter_interview",
            "set_charter",
            "propose_charter_change",
            "record_note"
        ]
    );
    assert!(tools.iter().all(|t| t["inputSchema"]["type"] == "object"));
    // The index was never scanned; the tool refreshes it first.
    assert!(
        text(&responses[2]).contains("The moon notes describe lunar navigation."),
        "{}",
        responses[2]
    );
    assert!(
        text(&responses[3]).contains("1 session in 1 project"),
        "{}",
        responses[3]
    );
    assert!(
        text(&responses[4]).contains("No saved handoff"),
        "{}",
        responses[4]
    );
    assert_eq!(responses[5]["result"], json!({}));
    assert_eq!(responses[6]["error"]["code"], -32601);
}

#[test]
fn mission_board_tool_reads_the_board_through_stdio() {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };

    let data = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_tezcatl-cli"))
        .env("HOME", data.path())
        .env("USERPROFILE", data.path())
        .env("CODEX_HOME", data.path().join(".codex"))
        .env("LOCALAPPDATA", data.path())
        .env("XDG_DATA_HOME", data.path())
        .arg("--data")
        .arg(data.path())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        child.stdin.take().unwrap(),
        "{}",
        call(1, "mission_board", json!({}))
    )
    .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let response: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(response["result"]["isError"], false);
    assert!(text(&response).contains("# Mission Board"));
    assert!(!data.path().join("routing.toml").exists());
}

#[test]
fn a_revoked_source_stays_hidden_after_an_fts_purge_failure_and_is_retried() {
    for restart in [false, true] {
        let (source, data) = data_with_sessions();
        let other = tempfile::tempdir().unwrap();
        let fixture = include_str!("fixtures/codex.jsonl");
        fs::write(
            other.path().join("other.jsonl"),
            fixture.replace("lunar navigation", "satellite navigation"),
        )
        .unwrap();
        let sessions = Sessions::new(data.path().into()).unwrap();
        let revoked = sessions.sources().unwrap().remove(0);
        sessions.enable(other.path()).unwrap();
        sessions.refresh(|_| true).unwrap();
        let hit = sessions.search("lunar navigation").unwrap().remove(0);
        assert!(sessions.evidence(&hit.id).is_ok());
        assert!(sessions.handoff_quote(&hit, "lunar navigation").is_ok());

        let db = rusqlite::Connection::open(data.path().join("session-index.sqlite")).unwrap();
        let indexed = || {
            db.query_row(
                "SELECT count(*) FROM chunks WHERE source=?1",
                [&revoked.id],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
        };
        db.execute_batch(
            "CREATE TRIGGER fail_fts_purge BEFORE DELETE ON chunks_content
             BEGIN SELECT RAISE(ABORT, 'injected FTS purge failure'); END;",
        )
        .unwrap();
        assert!(sessions.remove(&revoked.id).is_err());
        assert!(indexed() > 0);
        assert!(!sessions.offerable(source.path()).unwrap());
        assert!(sessions.search("lunar navigation").unwrap().is_empty());
        assert!(sessions.evidence(&hit.id).is_err());
        assert!(sessions.handoff_quote(&hit, "lunar navigation").is_err());

        let responses = exchange(
            data.path(),
            &[call(1, "search_sessions", json!({"query":"navigation"}))],
        );
        assert_eq!(responses[0]["result"]["isError"], false);
        let found = text(&responses[0]);
        assert!(found.contains("Index refresh failed"), "{found}");
        assert!(found.contains("satellite navigation"), "{found}");
        assert!(!found.contains("lunar navigation"), "{found}");
        assert!(sessions.enable(source.path()).is_err());
        assert!(sessions.search("lunar navigation").unwrap().is_empty());

        db.execute_batch("DROP TRIGGER fail_fts_purge").unwrap();
        if restart {
            let scan_lock = fs::OpenOptions::new()
                .write(true)
                .open(data.path().join("session-scan.lock"))
                .unwrap();
            scan_lock.lock().unwrap();
            Sessions::new(data.path().into()).unwrap();
            assert!(indexed() > 0);
            drop(scan_lock);
            Sessions::new(data.path().into()).unwrap();
        } else {
            sessions.refresh(|_| true).unwrap();
        }
        assert_eq!(indexed(), 0, "restart={restart}");
        assert_eq!(sessions.search("satellite navigation").unwrap().len(), 1);
        assert!(!sessions.offerable(source.path()).unwrap());
        assert_eq!(
            fs::read_to_string(source.path().join("log.jsonl")).unwrap(),
            fixture
        );
        sessions.enable(source.path()).unwrap();
        assert!(sessions.search("lunar navigation").unwrap().is_empty());
        sessions.refresh(|_| true).unwrap();
        assert_eq!(sessions.search("lunar navigation").unwrap().len(), 1);
    }
}

#[test]
fn tool_errors_are_reported_to_the_agent_not_the_transport() {
    let (_source, data) = data_with_sessions();
    let responses = exchange(
        data.path(),
        &[
            call(1, "today", json!({"period":"someday"})),
            call(2, "no_such_tool", json!({})),
            call(
                3,
                "record_note",
                json!({"title":"Plan","body":"Use plan B."}),
            ),
        ],
    );
    assert_eq!(responses[0]["result"]["isError"], true);
    assert!(text(&responses[0]).contains("--period") || text(&responses[0]).contains("period"));
    assert_eq!(responses[1]["error"]["code"], -32602);
    // No notes folder has been opened in Tezcatl.
    assert_eq!(responses[2]["result"]["isError"], true);
    assert!(
        text(&responses[2]).contains("notes folder"),
        "{}",
        responses[2]
    );
}

#[cfg(unix)]
#[test]
fn record_note_requires_the_original_vault_and_a_plain_child_directory() {
    let data = tempfile::tempdir().unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("notes");
    let original = fixture.path().join("approved");
    let other = fixture.path().join("other");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&other).unwrap();
    let record = || {
        exchange(
            data.path(),
            &[call(
                1,
                "record_note",
                json!({"title":"Review","body":"Sample"}),
            )],
        )
    };
    tezcatl_lib::vault::Workspace::new(data.path().into())
        .select_vault(&root)
        .unwrap();
    fs::rename(&root, &original).unwrap();
    std::os::unix::fs::symlink(&other, &root).unwrap();
    assert_eq!(record()[0]["result"]["isError"], true);
    assert!(!other.join("agent-notes").exists());
    fs::remove_file(&root).unwrap();
    fs::rename(&original, &root).unwrap();
    std::os::unix::fs::symlink(&other, root.join("agent-notes")).unwrap();
    assert_eq!(record()[0]["result"]["isError"], true);
    assert_eq!(fs::read_dir(other).unwrap().count(), 0);
}

#[test]
fn a_recorded_note_is_masked_and_never_overwrites() {
    let (_source, data) = data_with_sessions();
    let vault = tempfile::tempdir().unwrap();
    tezcatl_lib::vault::Workspace::new(data.path().into())
        .select_vault(vault.path())
        .unwrap();
    let note = json!({"title":"Deploy notes: plan/B","body":"Use plan B. Token ghp_abcdefghijklmnopqrstuvwxyz0123456789 must stay secret.","project":"C:/p/tezcatl"});
    let responses = exchange(
        data.path(),
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","clientInfo":{"name":"codex-mcp-client"}}}),
            call(2, "record_note", note.clone()),
            call(3, "record_note", note),
        ],
    );
    assert_eq!(responses[0]["result"]["protocolVersion"], "2025-03-26");
    assert!(
        text(&responses[1]).contains("agent-notes"),
        "{}",
        responses[1]
    );
    assert!(text(&responses[1]).contains("Masked"), "{}", responses[1]);
    let mut files = fs::read_dir(vault.path().join("agent-notes"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect::<Vec<_>>();
    files.sort_by_key(|f| f.to_string_lossy().len());
    assert_eq!(files.len(), 2, "the second note gets its own file");
    let saved = fs::read_to_string(&files[0]).unwrap();
    assert!(
        !saved.contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
        "{saved}"
    );
    assert!(saved.contains("[REDACTED:"), "{saved}");
    assert!(saved.contains("# Deploy notes: plan/B"), "{saved}");
    assert!(saved.contains("agent: \"codex-mcp-client\""), "{saved}");
    assert!(saved.contains("project: \"C:/p/tezcatl\""), "{saved}");
    let name = files[0].file_name().unwrap().to_str().unwrap();
    assert!(name.ends_with("-deploy-notes-plan-b.md"), "{name}");
}

#[test]
fn malformed_input_never_stops_the_server() {
    let (_source, data) = data_with_sessions();
    let mut input = b"\xff\xfe not utf-8\n".to_vec();
    input.extend_from_slice(b"[{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}]\n");
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":9,\"result\":{}}\n");
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n");
    let mut output = Vec::new();
    mcp::serve(data.path().into(), Cursor::new(input), &mut output).unwrap();
    let responses = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    // Parse error, batch refusal, nothing for the stray response, then the ping.
    assert_eq!(responses.len(), 3, "{responses:?}");
    assert_eq!(responses[0]["error"]["code"], -32700);
    assert_eq!(responses[1]["error"]["code"], -32600);
    assert_eq!(responses[2]["id"], 2);
}

#[test]
fn note_metadata_cannot_forge_front_matter_and_odd_folders_are_refused() {
    let (_source, data) = data_with_sessions();
    let vault = tempfile::tempdir().unwrap();
    let mut workspace = tezcatl_lib::vault::Workspace::new(data.path().into());
    workspace.select_vault(vault.path()).unwrap();
    let responses = exchange(
        data.path(),
        &[call(
            1,
            "record_note",
            json!({"title":"T","body":"B","project":"x\ncreated: forged\n---"}),
        )],
    );
    assert_eq!(responses[0]["result"]["isError"], false, "{}", responses[0]);
    let file = fs::read_dir(vault.path().join("agent-notes"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved = fs::read_to_string(file).unwrap();
    let header = saved.split("\n---\n").next().unwrap();
    let fields = header.lines().skip(1).collect::<Vec<_>>();
    assert_eq!(fields.len(), 3, "{saved}");
    assert!(fields[1].starts_with("project: \""), "{saved}");
    assert_eq!(
        fields.iter().filter(|l| l.starts_with("created:")).count(),
        1,
        "{saved}"
    );
    let other = tempfile::tempdir().unwrap();
    workspace.select_vault(other.path()).unwrap();
    fs::write(other.path().join("agent-notes"), "a file").unwrap();
    let responses = exchange(
        data.path(),
        &[call(1, "record_note", json!({"title":"T","body":"B"}))],
    );
    assert_eq!(responses[0]["result"]["isError"], true);
    assert!(
        text(&responses[0]).contains("agent-notes"),
        "{}",
        responses[0]
    );
}

#[test]
fn an_agent_can_stop_tracking_a_project_only_by_its_listed_name() {
    let (_source, data) = data_with_sessions();
    let list = tezcatl_lib::projects::Projects::new(data.path().into()).unwrap();
    let responses = exchange(
        data.path(),
        &[
            call(
                1,
                "set_project_tracking",
                json!({"repo":"me/unknown","track":false}),
            ),
            call(2, "set_project_tracking", json!({"repo":"me/unknown"})),
        ],
    );
    assert_eq!(responses[0]["result"]["isError"], true);
    assert!(text(&responses[0]).contains("not in the project list"));
    assert_eq!(responses[1]["result"]["isError"], true);
    assert!(list.tracked().unwrap().is_empty());
}

struct Account;
impl tezcatl_lib::projects::GitHub for Account {
    fn owned(&self) -> Result<Vec<tezcatl_lib::projects::RemoteRepo>, tezcatl_lib::vault::Error> {
        Ok(vec![tezcatl_lib::projects::RemoteRepo {
            name: "me/app".into(),
            url: "https://github.com/me/app".into(),
            description: "An app".into(),
            private: true,
            archived: false,
            fork: false,
            pushed_at: String::new(),
        }])
    }
    fn repo(
        &self,
        _: &str,
    ) -> Result<tezcatl_lib::projects::RemoteRepo, tezcatl_lib::vault::Error> {
        unreachable!()
    }
}

impl GitHubStatus for Account {
    fn status(&self, _: &str) -> Result<Remote, Error> {
        Ok(Remote::default())
    }
}

fn tracked_project(data: &Path) -> Projects {
    fs::write(data.join("routing.toml"), "portfolio_repo = \"local\"\n").unwrap();
    let list = Projects::new(data.into()).unwrap();
    list.scan(&Account, 0).unwrap();
    list.decide(
        &["me/app".into()],
        tezcatl_lib::projects::Decision::Tracked,
        0,
    )
    .unwrap();
    // Answer MCP's status reads from the synthetic account's cache.
    list.status(Ok(&Account), &[], false, None, cli::now(), &|_| {
        Origin::Unknown
    })
    .unwrap();
    list
}

#[test]
fn an_agent_records_what_the_owner_says_and_proposes_what_they_imply() {
    let (_source, data) = data_with_sessions();
    let list = tracked_project(data.path());
    let responses = exchange(
        data.path(),
        &[
            call(1, "charter_interview", json!({})),
            call(
                2,
                "set_charter",
                json!({"repo":"me/app","tier":"focus","goal":"Ship the app","doneWhen":["In the store"],"decision":"Focus until launch"}),
            ),
            call(3, "set_charter", json!({"repo":"me/app","tier":"urgent"})),
            call(
                4,
                "propose_charter_change",
                json!({"repo":"me/app","milestone":"Beta","reason":"The owner said beta comes first.","quote":"beta first"}),
            ),
            call(5, "project_charters", json!({})),
            call(6, "set_charter", json!({"repo":"me/app","colour":"red"})),
            call(
                7,
                "set_charter",
                json!({"repo":"me/app","autonomy":"approve-each"}),
            ),
            call(8, "set_charter", json!({"repo":"me/app","runsPerDay":10})),
        ],
    );
    assert!(text(&responses[0]).contains("## me/app (no charter yet)"));
    assert!(text(&responses[0]).contains("Recommended: An app (its GitHub description)."));
    assert!(
        text(&responses[1]).contains("- Goal: Ship the app\n"),
        "{}",
        text(&responses[1])
    );
    assert_eq!(responses[2]["result"]["isError"], true);
    assert!(text(&responses[3]).starts_with("Proposed #1 for me/app: milestone → Beta."));
    let listing = text(&responses[4]);
    assert!(listing.contains("Charters are kept on this computer only."));
    assert!(listing.contains("- Tier: focus #1\n"));
    assert!(listing.contains("- Decided "));
    assert!(listing.contains("- #1 me/app: milestone → Beta (from \"beta first\")"));
    assert_eq!(responses[5]["result"]["isError"], true);
    assert!(text(&responses[5]).contains("colour"));
    // How much may run unattended is never an agent's to set.
    for response in &responses[6..8] {
        assert_eq!(response["result"]["isError"], true);
        assert!(text(response).contains("propose_charter_change"));
    }
    let charter = &list.charters().unwrap()["me/app"];
    assert_ne!(charter.autonomy, "approve-each");
    assert_ne!(charter.budget.runs_per_day, 10);
    assert_eq!(charter.milestone.name, "");
    assert_eq!(charter.done_when, ["In the store"]);
}

#[test]
fn mcp_leaves_protected_charter_proposals_for_owner_approval() {
    let data = tempfile::tempdir().unwrap();
    let list = tracked_project(data.path());
    let propose = |fields| {
        list.propose_charter_change(
            "me/app",
            &serde_json::from_value(fields).unwrap(),
            "Owner review",
            "",
            cli::now(),
        )
        .unwrap()
    };
    let answer = |option| {
        let revisions = proposal_revisions(data.path());
        assert_eq!(revisions.len(), 1);
        exchange(
            data.path(),
            &[call(
                1,
                "answer_decision",
                json!({
                    "repo":"ME/App", "kind":"proposal", "option":option, "revision":revisions[0]
                }),
            )],
        )
        .remove(0)
    };

    propose(json!({"tier":"active", "goal":"Ship the app"}));
    let accepted = answer("accept");
    assert_eq!(accepted["result"]["isError"], false, "{accepted}");
    assert_eq!(list.charters().unwrap()["me/app"].goal, "Ship the app");

    for fields in [
        json!({"autonomy":"standing", "goal":"Ship the update"}),
        json!({"standing":["Run tests"]}),
        json!({"runsPerDay":4}),
    ] {
        let before = list.charters().unwrap();
        let proposal = propose(fields);
        let refused = answer(" ACCEPT ");
        assert_eq!(refused["result"]["isError"], true, "{refused}");
        assert!(text(&refused).contains("owner"), "{refused}");
        assert_eq!(list.charters().unwrap(), before);
        assert_eq!(
            list.charter_proposals().unwrap(),
            std::slice::from_ref(&proposal)
        );

        list.decide_charter_proposal(proposal.id, true, None, 3, cli::now())
            .unwrap();
        assert!(list.charter_proposals().unwrap().is_empty());
    }
    let approved = &list.charters().unwrap()["me/app"];
    assert_eq!(approved.goal, "Ship the update");
    assert_eq!(approved.autonomy, "standing");
    assert_eq!(approved.standing, ["Run tests"]);
    assert_eq!(approved.budget.runs_per_day, 4);

    propose(json!({"runsPerDay":0}));
    let rejected = answer("reject");
    assert_eq!(rejected["result"]["isError"], false, "{rejected}");
    assert!(list.charter_proposals().unwrap().is_empty());
    assert_eq!(&list.charters().unwrap()["me/app"], approved);
}

#[test]
fn session_text_reaches_agents_with_secrets_masked() {
    let source = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let fixture = String::from_utf8(include_bytes!("fixtures/codex.jsonl").to_vec()).unwrap();
    let token = format!("ghp_{}", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8");
    fs::write(
        source.path().join("log.jsonl"),
        fixture.replace("lunar navigation", &format!("lunar navigation {token}")),
    )
    .unwrap();
    Sessions::new(data.path().into())
        .unwrap()
        .enable(source.path())
        .unwrap();
    let responses = exchange(
        data.path(),
        &[call(
            1,
            "search_sessions",
            json!({"query":"lunar navigation"}),
        )],
    );
    let found = text(&responses[0]);
    assert!(found.contains("lunar navigation"), "{found}");
    assert!(!found.contains(&token), "{found}");
}

#[test]
fn latest_handoff_masks_draft_and_prepared_text_and_keeps_the_local_original() {
    let (source, data) = data_with_sessions();
    let token = format!("ghp_{}", "x".repeat(36));
    // Preparing the export adds the source filename to the Markdown.
    fs::rename(
        source.path().join("log.jsonl"),
        source
            .path()
            .join(format!("evidence-{token}_source_{token}.jsonl")),
    )
    .unwrap();
    let sessions = Sessions::new(data.path().into()).unwrap();
    sessions.scan(|_| true).unwrap();
    let hit = sessions.search("lunar navigation").unwrap().remove(0);
    let project = hit.project.clone();
    let extraction = Extraction::new(data.path().into(), sessions).unwrap();
    let ids = [hit.id];
    let preview = extraction.preview(&ids).unwrap();
    let draft = extraction.create_handoff(&ids, &preview.id).unwrap();
    let mut sections = draft.sections;
    sections[0].text = format!("Rotate {token} before launch.");
    let input = Input {
        title: format!("Launch notes for {token}"),
        sections,
        included: draft.included,
    };
    let saved = extraction
        .save_handoff(&draft.id, draft.revision, input)
        .unwrap();

    let check = |original: &str, occurrences| {
        assert_eq!(original.matches(&token).count(), occurrences);
        let responses = exchange(
            data.path(),
            &[call(1, "latest_handoff", json!({"project":project}))],
        );
        assert_eq!(responses[0]["result"]["isError"], false, "{}", responses[0]);
        let masked = original.replace(&token, "[REDACTED:github-token]");
        assert_eq!(text(&responses[0]), masked);
        assert_eq!(cli::handoff(&extraction, &project).unwrap(), masked);
    };
    let (_, local_draft) = cli::latest_handoff(&extraction, &project).unwrap().unwrap();
    check(&local_draft, 2);
    let prepared = extraction
        .prepare_handoff(&saved.id, saved.revision)
        .unwrap();
    let local_prepared = prepared.markdown.unwrap();
    assert_eq!(
        cli::latest_handoff(&extraction, &project)
            .unwrap()
            .unwrap()
            .1,
        local_prepared
    );
    check(&local_prepared, 4);
}

#[test]
fn search_masks_both_edges_of_an_excerpt_and_a_token_split_between_index_chunks() {
    let (source, data) = data_with_sessions();
    let token = format!("ghp_{}", "c".repeat(100));
    let request = format!("rightedge {} {token} leftedge", "界".repeat(217));
    let reply = format!("{} {token} nextchunk", "界".repeat(32_754));
    let key = format!(
        "{}-----BEGIN PRIVATE KEY----- {} insidekey -----END PRIVATE KEY----- afterkey",
        "padding ".repeat(65),
        "z".repeat(120)
    );
    let log = include_str!("fixtures/codex.jsonl")
        .replace("Research the moon and 日本語 navigation.", &request)
        .replace("The moon notes describe lunar navigation.", &reply)
        .replace(
            "Reference result: moon observations in a local report.",
            &key,
        );
    fs::write(source.path().join("log.jsonl"), log).unwrap();
    let queries = ["rightedge", "leftedge", "nextchunk"];
    let calls = queries.map(|query| call(1, "search_sessions", json!({"query":query})));
    for (query, response) in queries.iter().zip(exchange(data.path(), &calls)) {
        let found = text(&response);
        assert_eq!(response["result"]["isError"], false);
        assert!(found.contains(query), "{found}");
        assert!(
            !found.contains("cccc") && !found.contains("ghp_"),
            "{found}"
        );
    }
    let responses = exchange(
        data.path(),
        &[call(1, "search_sessions", json!({"query":"insidekey"}))],
    );
    assert!(text(&responses[0]).contains("[REDACTED:private-key] afterkey"));
}

#[test]
fn today_masks_the_opening_title_and_latest_reply_before_markdown_or_shortening() {
    let (source, data) = data_with_sessions();
    let token = format!("ghp_{}", "c".repeat(700));
    let log = include_str!("fixtures/codex.jsonl")
        .replace(
            "C:/sanitized/project",
            &format!("C:/{}/{token}", "p".repeat(992)),
        )
        .replace(
            "Research the moon and 日本語 navigation.",
            &format!("{token} opening"),
        )
        .replace(
            "The moon notes describe lunar navigation.",
            &format!("{token} reply"),
        );
    fs::write(source.path().join("log.jsonl"), log).unwrap();
    let responses = exchange(
        data.path(),
        &[call(1, "today", json!({"period":"2026-10-05"}))],
    );
    let day = text(&responses[0]);
    assert!(day.contains("opening") && day.contains("reply"), "{day}");
    assert!(day.contains(r"## \[REDACTED:github-token\]"), "{day}");
    assert_eq!(day.matches("REDACTED:github-token").count(), 3, "{day}");
    assert!(!day.contains("cccc"), "{day}");
}

#[test]
fn mcp_masks_tool_results_and_errors_before_serializing_them() {
    let (_source, data) = data_with_sessions();
    let token = format!("ghp_{}", "c".repeat(36));
    let request = call(
        1,
        "latest_handoff",
        json!({"project": format!("fixture/{token}")}),
    );
    let ok = exchange(data.path(), std::slice::from_ref(&request)).remove(0);
    let error = exchange(&data.path().join(&token), &[request]).remove(0);
    for (response, is_error) in [(ok, false), (error, true)] {
        assert_eq!(response["result"]["isError"], is_error);
        assert!(text(&response).contains("[REDACTED:github-token]"));
        assert!(!text(&response).contains("cccc"));
    }
}

#[path = "fixtures/dispatched_pr.rs"]
mod legacy_dispatch;

#[test]
fn dispatch_status_returns_the_same_pr_rollup_as_the_cli() {
    let data = tempfile::tempdir().unwrap();
    legacy_dispatch::published(data.path(), "me/app", 77, cli::now() - 1_000);
    let _list = tracked_project(data.path());
    let printed = cli::dispatch(data.path(), &["status".into()]).unwrap();
    let responses = exchange(data.path(), &[call(1, "dispatch_status", json!({}))]);
    assert_eq!(text(&responses[0]), printed);
    assert!(printed.contains("## Dispatched PRs") && printed.contains("#77 · Awaiting PR"));
}
