// `tezcatl-cli mcp`: a Model Context Protocol server over stdio, so Claude Code and Codex agents
// can search past sessions, read the day's work and the latest handoff, and leave a note. One JSON-RPC
// message per line; tool failures are tool results the agent can read, not protocol errors.
use crate::{cli, extraction::error, extraction::Extraction, redaction::Redactor, vault::Error};
use serde_json::{json, Value};
use std::{
    io::{BufRead, Write},
    path::PathBuf,
};

// Newest first; a client asking for another version is offered the newest.
const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

// The charter fields an agent can set or propose.
fn charter_fields(set: bool) -> Value {
    let list = |description: &str| json!({"type":"array","items":{"type":"string"},"description":description});
    let mut fields = json!({
        "repo":{"type":"string","description":"owner/name of a tracked project."},
        "tier":{"type":"string","enum":crate::charters::TIERS},
        "rank":{"type":"integer","description":"Order within the tier, 1 first."},
        "goal":{"type":"string","description":"The end goal, in the owner's words."},
        "doneWhen":list("What finished looks like, one checkable statement each."),
        "milestone":{"type":"string","description":"The current usable step toward the goal."},
        "milestoneDoneWhen":list("How to tell the milestone is done."),
        "milestoneTarget":{"type":"string","description":"Target date, YYYY-MM-DD."},
        "attention":{"type":"string","enum":crate::charters::ATTENTION},
        "autonomy":{"type":"string","enum":crate::charters::AUTONOMY},
        "standing":list("Kinds of work pre-approved under standing autonomy."),
        "harness":{"type":"string","enum":crate::charters::HARNESSES},
        "runsPerDay":{"type":"integer","description":"Limit on unattended runs a day."},
        "notes":{"type":"string","description":"What matters, what to avoid, context an agent needs. Replaces the notes."},
        "questions":list("Open questions to ask the owner later. Replaces the list."),
        "decision":{"type":"string","description":"Something the owner decided, logged with today's date."}
    });
    if !set {
        fields["reason"] = json!({"type":"string","description":"Why, in a sentence: what the owner said or implied."});
        fields["quote"] =
            json!({"type":"string","description":"The owner's words this comes from."});
    }
    fields
}

fn tools() -> Value {
    let project = json!({"type":"string","description":"Project folder. Defaults to the folder the agent was started in."});
    json!([
        {"name":"search_sessions","description":"Search the text of past Claude Code, Codex and Pi sessions indexed by Tezcatl. Returns up to 20 passages with project, time, role and passage id.","inputSchema":{"type":"object","properties":{"query":{"type":"string","description":"Words to search for."}},"required":["query"]}},
        {"name":"today","description":"Agent work across projects as Markdown: each session's time range, token and tool counts, and its latest assistant message (quoted, not summarised).","inputSchema":{"type":"object","properties":{"period":{"type":"string","description":"today (default), yesterday, last24, last7days, or a day as YYYY-MM-DD."}}}},
        {"name":"latest_handoff","description":"The latest handoff saved in Tezcatl for a project: objective, current state, decisions, constraints, unresolved work and next action.","inputSchema":{"type":"object","properties":{"project":project}}},
        {"name":"teleport_session","description":"Build a redacted continuation prompt and a preview-only launch command from an indexed session, live Git metadata and the local project plan.","annotations":{"readOnlyHint":true},"inputSchema":{"type":"object","additionalProperties":false,"properties":{
            "session_id":{"type":"string","description":"Catalog ID or native session ID."},
            "latest":{"type":"boolean","const":true,"description":"Select the most recently active indexed session."},
            "project":{"type":"string","description":"Optional project name or workspace path."},
            "target":{"type":"string","enum":["claude","codex","pi","antigravity"]},
            "target_account_note":{"type":"string","maxLength":120,"description":"Optional account label for the destination."}
        },"required":["target"],"oneOf":[{"required":["session_id"]},{"required":["latest"]}]}},
        {"name":"mission_board","description":"Tracked mission goals and milestones, open owner decisions, blocked checks, recent sessions and the latest Teleport session ID, suggested next work, account headroom and local model-effort calibration.","annotations":{"readOnlyHint":true},"inputSchema":{"type":"object","properties":{},"additionalProperties":false}},
        {"name":"list_projects","description":"The owner's tracked GitHub projects, and repositories new on their GitHub account that wait for the owner's decision. Scans GitHub first when the last scan is over six hours old.","inputSchema":{"type":"object","properties":{}}},
        {"name":"project_status","description":"Where each tracked GitHub project stands: open pull requests with checks, review and conflicts; open issues and those labelled ready; recent commits; the repository's plan or handoff document (its text when one repo is asked for); and the owner's harness sessions on it in the last seven days.","inputSchema":{"type":"object","properties":{"repo":{"type":"string","description":"owner/name. Omit for every tracked project."},"refresh":{"type":"boolean","description":"Ask GitHub again even if the last answer is under 15 minutes old."}}}},
        {"name":"suggest_next_work","description":"What to work on next in each tracked project, most urgent first, with the harness to run it in (Codex or Claude Code), the reasons, and a starting prompt. Uses PR and issue state, the repository's handoff next action, recent sessions, and allowance headroom from m-dash when available.","inputSchema":{"type":"object","properties":{"refresh":{"type":"boolean","description":"Ask GitHub again even if the last answer is under 15 minutes old."}}}},
        {"name":"portfolio_report","description":"The owner's portfolio status report: what moved in each tracked project since the last report (commits, pull requests opened, closed or changing checks, harness sessions), what is blocked, and the top suggested next work with harnesses. One is made each morning the first time it is asked for.","inputSchema":{"type":"object","properties":{"new":{"type":"boolean","description":"Make a new report now instead of returning this morning's."}}}},
        {"name":"set_project_tracking","description":"Track a GitHub repository in Tezcatl, or stop tracking it. Only call this after the owner has said which they want.","inputSchema":{"type":"object","properties":{"repo":{"type":"string","description":"owner/name"},"track":{"type":"boolean","description":"true to track, false to stop tracking and set it aside."}},"required":["repo","track"]}},
        {"name":"project_charters","description":"The owner's intent for each tracked project: tier (focus, active, maintain, parked, done) and rank, end goal, what finished looks like, current milestone, how often they want to hear about it, and how much may be done without asking. Projects without a charter show Tezcatl's draft, which the owner has not confirmed. Read this before suggesting or starting work on a project.","inputSchema":{"type":"object","properties":{"repo":{"type":"string","description":"owner/name for one project, with what is still to ask. Omit for all."}}}},
        {"name":"project_briefing","description":"Where each project with a confirmed charter stands against its current milestone: which done-when items have evidence (merged pull requests, closed issues, commits), when it last moved, and signals: milestone met (the next one is due), at risk (target date), stalled (no movement for longer than the owner's attention setting) and drift (work on a parked project, or work that touches none of the milestone). Read this before suggesting what to work on.","inputSchema":{"type":"object","properties":{"repo":{"type":"string","description":"owner/name for one project. Omit for all."}}}},
        {"name":"portfolio_decisions","description":"Decisions only the owner can make across the portfolio, most consequential first: dispatched PRs ready for owner review or stalled on checks or conflicts, proposed charter changes, milestones met (approve the next one), milestones at risk, stalled projects, work on parked projects or beside the milestone, and picking focus projects. Each has options and a recommended answer with its reason. Put them to the owner a few at a time and record each answer with answer_decision.","inputSchema":{"type":"object","properties":{}}},
        {"name":"answer_decision","description":"Record the owner's answer to one of portfolio_decisions. Only call this with the owner's own answer. The owner accepts proposals to change autonomy, standing permissions or the daily run budget in Tezcatl.","inputSchema":{"type":"object","properties":{"repo":{"type":"string","description":"owner/name, or \"-\" for the focus question"},"kind":{"type":"string","description":"The decision's kind, as portfolio_decisions lists it."},"revision":{"type":"string","description":"The revision after the kind in the listed answer command for the reviewed decision."},"option":{"type":"string","description":"The option the owner picked."}},"required":["repo","kind","revision","option"]}},
        {"name":"steering_review","description":"The weekly steering review across every project with a charter: milestones met, projects gone quiet, tier changes to consider and a proposed focus set for the week. Go through it with the owner and record answers with set_charter.","inputSchema":{"type":"object","properties":{}}},
        {"name":"work_orders","description":"Work orders: specific, reviewable units of work Tezcatl drafts from the top suggestions (task, scope, acceptance checks from the milestone, harness, branch, budget and a starting prompt). Lists those waiting for the owner's approval, approved, under way and finished. An approved order is started by pasting its prompt into its harness, unless the owner has turned on running approved tasks for its project, in which case Tezcatl may run it unattended. Give an id for one order in full with its prompt.","inputSchema":{"type":"object","properties":{"id":{"type":"integer","description":"One order's id, for its full prompt."}}}},
        {"name":"decide_work_order","description":"Record the owner's decision on a work order: approve, reject (with the owner's reason), start (its prompt went into the harness) or finish. Only with the owner's own decision. On a project that lets Tezcatl run approved orders unattended, only the owner can approve, in Tezcatl.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"},"action":{"type":"string","enum":["approve","reject","start","finish"]},"reason":{"type":"string","description":"Why, for reject."}},"required":["id","action"]}},
        {"name":"dispatch_status","description":"Supervised dispatch: approved work orders and why each waits (the project's autonomy, its daily budget, harness headroom, another run under way, or dispatch paused), the latest unattended runs, and dispatched PRs with check status, bounded fix attempts, review decisions, and merged counts.","inputSchema":{"type":"object","properties":{}}},
        {"name":"pause_dispatch","description":"Pause supervised dispatch for every project: no new unattended run starts until the owner resumes it in Tezcatl. Use it when the owner asks, or when a run is doing harm.","inputSchema":{"type":"object","properties":{}}},
        {"name":"charter_interview","description":"Interview the owner about their projects' charters. Returns the next projects that need the owner's word, with evidence and questions that carry recommended answers. Ask the owner a few questions at a time and record each answer with set_charter.","inputSchema":{"type":"object","properties":{"limit":{"type":"integer","description":"How many projects to cover (default 3)."}}}},
        {"name":"set_charter","description":"Record what the owner said about a project's charter. Only call this with the owner's own answer or instruction; for direction they stated in passing, use propose_charter_change instead. Autonomy, standing permissions and runs per day can only be proposed. Unset fields stay as they are; list fields replace the whole list.","inputSchema":{"type":"object","properties":charter_fields(true),"required":["repo"]}},
        {"name":"propose_charter_change","description":"Propose a charter change from something the owner said in passing (for example \"let's stop working on X until Y\"). The owner accepts or rejects it in Tezcatl; nothing changes until then.","inputSchema":{"type":"object","properties":charter_fields(false),"required":["repo","reason"]}},
        {"name":"record_note","description":"Save a Markdown note about this work into the agent-notes folder of the owner's Tezcatl notes. Secrets are masked before saving. Never overwrites.","inputSchema":{"type":"object","properties":{"title":{"type":"string"},"body":{"type":"string","description":"Markdown body."},"project":project},"required":["title","body"]}}
    ])
}

struct Server {
    data: PathBuf,
    client: String,
}

pub fn serve(data: PathBuf, input: impl BufRead, out: &mut dyn Write) -> Result<(), Error> {
    crate::legacy::prepare(&data, false)?;
    let mut server = Server {
        data,
        client: "unknown agent".into(),
    };
    let mut input = input;
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        if input.read_until(b'\n', &mut bytes).map_err(error)? == 0 {
            break;
        }
        // A bad line is answered, never fatal: the agent keeps its tools.
        let line = String::from_utf8_lossy(&bytes);
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(&line) {
            Ok(Value::Array(_)) => Some(failure(Value::Null, -32600, "Batches are not supported")),
            Ok(request) => server.handle(&request),
            Err(_) => Some(failure(Value::Null, -32700, "Parse error")),
        };
        if let Some(response) = response {
            writeln!(out, "{response}").map_err(error)?;
            out.flush().map_err(error)?;
        }
    }
    Ok(())
}

fn failure(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

impl Server {
    fn handle(&mut self, request: &Value) -> Option<Value> {
        // Notifications carry no id, and responses from the client no method; neither is answered.
        let id = request.get("id")?.clone();
        request.get("method")?;
        let params = &request["params"];
        let result = match request["method"].as_str().unwrap_or_default() {
            "initialize" => {
                if let Some(name) = params["clientInfo"]["name"].as_str() {
                    self.client = name.chars().take(80).collect();
                }
                let asked = params["protocolVersion"].as_str().unwrap_or_default();
                let version = VERSIONS
                    .iter()
                    .find(|v| **v == asked)
                    .unwrap_or(&VERSIONS[0]);
                json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"tezcatl","version":env!("CARGO_PKG_VERSION")},
                    "instructions":"Tezcatl indexes the owner's Claude Code, Codex, Pi and Antigravity sessions. Use mission_board for goals, open decisions and suggested next work, latest_handoff when resuming a project, search_sessions to find earlier decisions, and today for what happened recently."})
            }
            "ping" => json!({}),
            "tools/list" => json!({"tools":tools()}),
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or_default();
                if !tools().as_array()?.iter().any(|t| t["name"] == name) {
                    return Some(failure(id, -32602, &format!("Unknown tool: {name}")));
                }
                let (text, is_error) = match self.call(name, &params["arguments"]) {
                    Ok(text) => (text, false),
                    Err(e) => (e.message, true),
                };
                let text = Redactor::default().mask(&text);
                json!({"content":[{"type":"text","text":text}],"isError":is_error})
            }
            _ => return Some(failure(id, -32601, "Method not found")),
        };
        Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
    }

    fn call(&self, name: &str, arguments: &Value) -> Result<String, Error> {
        let text = |key: &str| arguments[key].as_str().unwrap_or_default().to_string();
        let project = || -> Result<String, Error> {
            match arguments["project"].as_str() {
                Some(project) if !project.trim().is_empty() => Ok(project.into()),
                _ => Ok(std::env::current_dir()
                    .map_err(error)?
                    .display()
                    .to_string()),
            }
        };
        match name {
            "teleport_session" => {
                let request = serde_json::from_value(arguments.clone()).map_err(|_| error(
                    "Supply a session_id or latest, a supported target and optional project and target_account_note."
                ))?;
                Ok(crate::teleport::build(&cli::open(&self.data)?, &request)?.markdown())
            }
            "record_note" => self.record_note(&text("title"), &text("body"), &project()?),
            "mission_board" => Ok(crate::missions::for_data(&self.data)?.markdown()),
            "list_projects" => self.list_projects(),
            "portfolio_report" => {
                let list = crate::projects::open(&self.data)?;
                cli::portfolio_report(
                    &self.data,
                    &list,
                    arguments["new"].as_bool().unwrap_or(false),
                )
            }
            "suggest_next_work" => {
                let list = crate::projects::open(&self.data)?;
                let refresh = arguments["refresh"].as_bool().unwrap_or(false);
                cli::project_suggestions(&self.data, &list, refresh)
            }
            "project_status" => {
                let list = crate::projects::open(&self.data)?;
                let repo = arguments["repo"].as_str().filter(|r| !r.trim().is_empty());
                let refresh = arguments["refresh"].as_bool().unwrap_or(false);
                cli::project_status(&self.data, &list, refresh, repo)
            }
            "project_charters" => {
                let list = crate::projects::open(&self.data)?;
                match arguments["repo"].as_str().filter(|r| !r.trim().is_empty()) {
                    Some(repo) => cli::projects(&self.data, &["charters".into(), repo.into()]),
                    None => Ok(crate::charters::markdown(
                        &cli::charter_overview(&self.data, &list)?.0,
                    )),
                }
            }
            "project_briefing" => {
                let list = crate::projects::open(&self.data)?;
                let repo = arguments["repo"].as_str().filter(|r| !r.trim().is_empty());
                cli::briefing(&self.data, &list, repo)
            }
            "portfolio_decisions" => cli::projects(&self.data, &["decisions".into()]),
            "answer_decision" => {
                let list = crate::projects::open(&self.data)?;
                let field = |key: &str| {
                    arguments[key]
                        .as_str()
                        .unwrap_or_default()
                        .trim()
                        .to_string()
                };
                if field("repo").is_empty() {
                    return Err(error(
                        "Give repo as owner/name, or \"-\" for the focus question.",
                    ));
                }
                let revision = field("revision");
                if revision.is_empty() {
                    return Err(error("Give the revision listed for the reviewed decision."));
                }
                cli::answer_as(
                    &self.data,
                    &list,
                    &field("repo"),
                    &field("kind"),
                    &revision,
                    &field("option"),
                    crate::charters::DecisionSource::Mcp,
                )
            }
            "steering_review" => cli::projects(&self.data, &["review".into()]),
            "work_orders" => match arguments["id"].as_i64() {
                Some(id) => cli::projects(&self.data, &["order".into(), id.to_string()]),
                None => cli::projects(&self.data, &["orders".into()]),
            },
            "dispatch_status" => cli::dispatch(&self.data, &["status".into()]),
            "pause_dispatch" => cli::dispatch(&self.data, &["pause".into()]),
            "decide_work_order" => {
                let list = crate::projects::open(&self.data)?;
                let id = arguments["id"]
                    .as_i64()
                    .ok_or_else(|| error("Give the work order's id."))?;
                let action = arguments["action"].as_str().unwrap_or_default();
                // An approval that lets Tezcatl run the order unattended is the owner's alone: an
                // agent's word for it is not enough.
                if action == "approve" {
                    let order = list.work_order(id)?;
                    if list
                        .charters()?
                        .get(&order.repo.to_lowercase())
                        .is_some_and(|c| crate::dispatch::dispatches(&c.autonomy))
                    {
                        return Err(error(format!(
                            "{} lets Tezcatl run approved orders unattended, so the owner approves #{id} in Tezcatl (Projects) or with `tezcatl-cli projects order {id} approve REVISION --unattended` after reviewing the order.",
                            order.repo
                        )));
                    }
                }
                let order = list.decide_order(
                    id,
                    arguments["action"].as_str().unwrap_or_default(),
                    arguments["reason"].as_str().unwrap_or_default(),
                    cli::now(),
                )?;
                Ok(format!(
                    "Work order #{} is {}.{}",
                    order.id,
                    order.state,
                    if order.state == "started" {
                        format!(" Its prompt:\n\n{}", order.prompt())
                    } else {
                        String::new()
                    }
                ))
            }
            "charter_interview" => {
                let list = crate::projects::open(&self.data)?;
                let (overview, statuses) = cli::charter_overview(&self.data, &list)?;
                let limit = arguments["limit"].as_u64().unwrap_or(3).clamp(1, 20) as usize;
                Ok(crate::charters::interview(&overview, &statuses, limit))
            }
            "set_charter" | "propose_charter_change" => {
                let list = crate::projects::open(&self.data)?;
                let mut fields = arguments.clone();
                for key in ["repo", "reason", "quote"] {
                    if let Some(map) = fields.as_object_mut() {
                        map.remove(key);
                    }
                }
                let change: crate::charters::Change = serde_json::from_value(fields)
                    .map_err(|e| error(format!("The charter fields do not fit: {e}")))?;
                if name == "set_charter" {
                    // How much Tezcatl may do unattended is the owner's to set in Tezcatl; an
                    // agent proposes it instead.
                    if change.requires_owner() {
                        return Err(error("Autonomy, standing permissions and the daily run budget are set by the owner in Tezcatl. Use propose_charter_change, and the owner accepts it there."));
                    }
                    cli::set_charter(&self.data, &list, &text("repo"), &change)
                } else {
                    let proposal = list.propose_charter_change(
                        &text("repo"),
                        &change,
                        &text("reason"),
                        &text("quote"),
                        cli::now(),
                    )?;
                    Ok(format!(
                        "Proposed #{} for {}: {}. The owner will accept or reject it in Tezcatl (Projects) or with `tezcatl-cli projects accept {}`.",
                        proposal.id,
                        proposal.repo,
                        crate::charters::describe(&proposal.change),
                        proposal.id
                    ))
                }
            }
            "set_project_tracking" => {
                let repo = text("repo");
                match arguments["track"].as_bool() {
                    Some(true) => cli::projects(&self.data, &["track".into(), repo]),
                    Some(false) => cli::projects(&self.data, &["untrack".into(), repo]),
                    None => Err(error("Say whether to track the project (true or false).")),
                }
            }
            _ => {
                let sessions = cli::open(&self.data)?;
                match name {
                    "latest_handoff" => {
                        cli::handoff(&Extraction::new(self.data.clone(), sessions)?, &project()?)
                    }
                    other => {
                        // Agents run when the app is closed; bring the index up to date first. A
                        // scan already running elsewhere covers the same files.
                        let stale = match sessions.refresh(|_| true) {
                            Ok(_) => String::new(),
                            Err(e) => format!(
                                "Index refresh failed ({}); showing the last indexed state.\n\n",
                                e.message
                            ),
                        };
                        let answer = if other == "today" {
                            let period = arguments["period"].as_str().unwrap_or("today");
                            cli::today(&sessions, period)?
                        } else {
                            cli::search(&sessions, &text("query"))?
                        };
                        Ok(stale + &answer)
                    }
                }
            }
        }
    }

    fn list_projects(&self) -> Result<String, Error> {
        if !self.data.is_dir() {
            return cli::open(&self.data).map(|_| String::new());
        }
        let projects = crate::projects::open(&self.data)?;
        let notice = match crate::projects::GhCli::installed() {
            Ok(github) => projects.scan_if_stale(&github, cli::now()),
            Err(e) => Some(e.message),
        };
        Ok(crate::projects::markdown(
            &projects.portfolio()?,
            notice.as_deref(),
        ))
    }

    // Notes go to `agent-notes/` in the notes folder Tezcatl last opened, under a new name each
    // time, with secrets masked in every field.
    fn record_note(&self, title: &str, body: &str, project: &str) -> Result<String, Error> {
        if title.trim().is_empty()
            || body.trim().is_empty()
            || title.len() > 200
            || body.len() > 65_536
        {
            return Err(error(
                "A note needs a title (up to 200 bytes) and a body (up to 64 KiB).",
            ));
        }
        let (root, directory) =
            crate::vault::Workspace::new(self.data.clone()).last_notes_directory()?;
        let mut redactor = Redactor::default();
        let title = redactor.mask(
            title
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .as_str(),
        );
        let body = redactor.mask(body);
        let project = redactor.mask(project);
        let agent = redactor.mask(&self.client);
        let offset = crate::local_time::offset_minutes;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let local = chrono::DateTime::from_timestamp_millis(now + offset(now) as i64 * 60_000)
            .unwrap_or_default()
            .naive_utc();
        let created = chrono::DateTime::from_timestamp_millis(now)
            .unwrap_or_default()
            .to_rfc3339();
        // JSON strings are valid YAML scalars, so metadata cannot add fields or end the header.
        let quoted = |value: &str| Value::from(value).to_string();
        let text = format!(
            "---\nagent: {}\nproject: {}\ncreated: {created}\n---\n\n# {title}\n\n{}\n",
            quoted(&agent),
            quoted(&project),
            body.trim_end()
        );
        let folder = directory
            .agent_notes()
            .map_err(|e| error(format!("Cannot open agent-notes: {e}")))?;
        let stem = format!("{}-{}", local.format("%Y-%m-%d"), slug(&title));
        let name = write_new(&folder, &stem, &text)?;
        let relative = format!("agent-notes/{name}");
        Ok(match redactor.notice() {
            Some(notice) => format!(
                "Saved {relative} in {}. {}",
                root.display(),
                notice.replacen("before sending", "before saving", 1)
            ),
            None => format!("Saved {relative} in {}.", root.display()),
        })
    }
}

fn slug(title: &str) -> String {
    let mut slug = String::new();
    for c in title.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').chars().take(60).collect::<String>();
    if slug.is_empty() {
        "note".into()
    } else {
        slug.trim_end_matches('-').into()
    }
}

// Creates `stem.md`, or `stem-2.md` and so on, without ever replacing an existing file.
fn write_new(folder: &crate::vault::Directory, stem: &str, text: &str) -> Result<String, Error> {
    for n in 1..1000 {
        let name = if n == 1 {
            format!("{stem}.md")
        } else {
            format!("{stem}-{n}.md")
        };
        match folder.create_new(&name) {
            Ok(mut file) => {
                file.write_all(text.as_bytes())?;
                return Ok(name);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(error("Too many notes with this title today."))
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[test]
    fn an_open_windows_notes_directory_keeps_its_identity_after_a_rename() {
        use std::fs;
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("notes");
        let moved = fixture.path().join("moved");
        fs::create_dir(&root).unwrap();
        let mut workspace = crate::vault::Workspace::new(fixture.path().join("data"));
        workspace.select_vault(&root).unwrap();
        let (_, directory) = workspace.last_notes_directory().unwrap();
        fs::rename(&root, &moved).unwrap();
        let folder = directory.agent_notes().unwrap();
        let name = super::write_new(&folder, "review", "synthetic note").unwrap();
        assert_eq!(
            fs::read(moved.join("agent-notes").join(name)).unwrap(),
            b"synthetic note"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_renamed_after_authorization_cannot_redirect_the_pending_note() {
        use std::{fs, os::unix::fs::symlink};
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("notes");
        let moved = fixture.path().join("original");
        let other = fixture.path().join("other");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&other).unwrap();
        let mut workspace = crate::vault::Workspace::new(fixture.path().join("data"));
        workspace.select_vault(&root).unwrap();
        let (_, directory) = workspace.last_notes_directory().unwrap();
        fs::rename(&root, &moved).unwrap();
        symlink(&other, &root).unwrap();
        let folder = directory.agent_notes().unwrap();
        let original_notes = moved.join("original-agent-notes");
        fs::rename(moved.join("agent-notes"), &original_notes).unwrap();
        symlink(&other, moved.join("agent-notes")).unwrap();
        super::write_new(&folder, "review", "fixture note").unwrap();
        assert_eq!(
            fs::read(original_notes.join("review.md")).unwrap(),
            b"fixture note"
        );
        assert_eq!(fs::read_dir(other).unwrap().count(), 0);
    }
}
