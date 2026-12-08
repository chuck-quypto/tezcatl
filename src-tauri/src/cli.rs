// `tezcatl-cli`: the session index from a terminal, a hook or an agent, without the window open.
// It reads and refreshes the same app data the desktop app uses; scans are serialised between them.
use crate::{
    charters::DecisionSource,
    cross_search::{self, CrossSearchKind, CrossSearchQuery},
    digest::{self, Period},
    extraction::{error, Extraction},
    handoff::{Review, SECTIONS},
    sessions::Sessions,
    vault::Error,
};
use std::{io::Write, path::PathBuf};

type Result<T> = std::result::Result<T, Error>;

pub const USAGE: &str = "Usage: tezcatl-cli [--data DIR] <command>

Commands:
  refresh                       Index session files that changed since the last scan.
  search <words...>             Search indexed session text.
  search <words...> [--project NAME] [--harness NAME] [--kind all|sessions|handoffs|lessons]
                                [--since DAYS] [--limit N] [--json | --markdown]
                                With options, search sessions, handoffs and lessons. Defaults:
                                all kinds, all dates, 15 results, and Markdown output.
  today [--period P]            Agent work as Markdown. P: today (default), yesterday, last24,
                                last7days or YYYY-MM-DD.
  handoff [--project DIR]       The latest saved handoff for a project (default: this folder).
  teleport (<session-id> | --latest) [--project NAME] --to <claude|codex|pi|antigravity>
                                [--account LABEL] [--json] Build a local, redacted continuation.
  missions [--json]             Project goals, owner decisions and next steps across accounts.
  spend [--json]                Weekly and monthly recorded spend and token efficiency.
  route-preview --profile P [--tokens N] [--json]
                                Rank local accounts for deep_plan, heavy_build, quick_triage or research.
  velocity [--json]             Recent project sessions and stalled work across tracked repos.
  carryover [--project NAME] [--json]
                                Unfinished work from saved handoffs and later indexed sessions.
  weekly-review [--days N] [--format md|html|json]
                                Printable weekly AI operations packet across activity, spend,
                                runway, velocity and carryover.
  projects                      Tracked GitHub projects and new repositories awaiting a decision.
  projects scan                 List your GitHub repositories (through `gh`) and record new ones.
  projects track OWNER/NAME...  Track repositories, looking up any a scan has not listed.
  projects untrack OWNER/NAME...
                                Stop tracking repositories and set them aside.
  projects status [--refresh] [OWNER/NAME]
                                Where each tracked project stands: pull requests and checks,
                                issues, commits, plan or handoff, and recent harness sessions.
  projects report [--new]       The portfolio report: what moved, what is blocked, and what to do
                                next. Made each morning the first time it is asked for; --new
                                makes one now.
  projects next [--refresh]     What to work on next in each project and which harness to use,
                                with a starting prompt. Tune it in routing.toml in the data folder.
  projects charters [OWNER/NAME]
                                Your intent for each project (tier, goal, milestone, autonomy),
                                and Tezcatl's drafts for projects without a charter.
  projects briefing [OWNER/NAME]
                                Where each project with a charter stands against its milestone:
                                met, at risk, stalled, drifting or moving, with the evidence.
  projects decisions            Decisions only you can make, each with a recommended answer.
  projects answer OWNER/NAME KIND REVISION OPTION
                                Answer one: KIND, REVISION and options are listed with each decision
                                (use - as OWNER/NAME for the focus question).
  projects review               The weekly steering review across every project.
  projects orders               Work orders: drafted from the top suggestions, waiting for your
                                approval, approved and under way.
  projects order ID             One work order in full, with its prompt.
  projects order ID approve [REVISION [--unattended]]
  projects order ID start|finish
  projects order ID reject REASON...
  projects order ID FIELD VALUE...
                                Decide on a work order, or change a field before approving: task,
                                scope, acceptance (one value per check), harness, model, branch
                                or prompt.
  projects interview [N]        The next N projects that need your word, with questions and
                                recommended answers (default 3).
  projects charter OWNER/NAME FIELD VALUE...
                                Set a charter field: tier, rank, goal, done-when, milestone,
                                milestone-done-when, milestone-target, attention, autonomy,
                                standing, harness, runs-per-day, notes, questions or decision.
                                List fields take one value per item.
  projects charter OWNER/NAME up|down
                                Move a project within its tier.
  projects proposals            Charter changes agents proposed from your chats.
  projects accept|reject ID     Apply or drop a proposed charter change.
  projects sync                 Sync charters with the portfolio repository on GitHub.
  dispatch                      Start the first approved work order every gate allows (autonomy
                                approve-each, budget, headroom, one run at a time) in a fresh
                                clone, then push its branch and open a draft pull request.
  dispatch status               Approved orders, why each waits, and the latest runs.
  dispatch pause|resume         Stop or allow dispatch for every project.
  dispatch schedule on|off      Run dispatch in the background every 15 minutes (Task Scheduler,
                                launchd or a systemd user timer), or stop doing so.
  mcp                           Serve these as MCP tools over stdin/stdout for coding agents.
  hook session-start|session-end
                                Claude Code hooks: point at the latest handoff / refresh the index.

--data defaults to Tezcatl's app data folder.";

// Matches the desktop app's local data folder (Tauri's app_local_data_dir for net.chuckdudley.tezcatl).
pub fn default_data() -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    return crate::runner_process::home()
        .map(|home| home.join("Library/Application Support/net.chuckdudley.tezcatl"));
    // Tauri's Linux data folder: $XDG_DATA_HOME, else ~/.local/share.
    #[cfg(all(unix, not(target_os = "macos")))]
    return std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map_or_else(
            || crate::runner_process::home().map(|home| home.join(".local/share")),
            Ok,
        )
        .map(|base| base.join("net.chuckdudley.tezcatl"));
    #[cfg(windows)]
    std::env::var_os("LOCALAPPDATA")
        .map(|base| PathBuf::from(base).join("net.chuckdudley.tezcatl"))
        .ok_or_else(|| error("LOCALAPPDATA is not set; pass --data."))
}

// Never create a fresh data folder: a mistyped path would look like an empty index.
pub fn open(data: &std::path::Path) -> Result<Sessions> {
    if !data.is_dir() {
        return Err(error(format!(
            "No Tezcatl data at {}. Open Tezcatl once and enable session sources, or pass --data.",
            data.display()
        )));
    }
    Sessions::new(data.into())
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn write(out: &mut dyn Write, text: &str) -> Result<()> {
    out.write_all(text.as_bytes()).map_err(error)
}

const ROUTE_PREVIEW_USAGE: &str = "Usage: tezcatl-cli route-preview --profile <deep_plan|heavy_build|quick_triage|research> [--tokens N] [--json]";

fn route_preview_args(rest: &[String]) -> Result<(crate::missions::RoutePreviewRequest, bool)> {
    let (mut profile, mut tokens, mut json) = (None, None, false);
    let mut at = 0;
    while at < rest.len() {
        match rest[at].as_str() {
            "--profile" => {
                if profile.is_some() {
                    return Err(error(ROUTE_PREVIEW_USAGE));
                }
                at += 1;
                let Some(value) = rest.get(at).filter(|value| !value.starts_with('-')) else {
                    return Err(error("--profile needs a value"));
                };
                profile = crate::missions::RouteProfile::parse(value);
                if profile.is_none() {
                    return Err(error(
                        "--profile must be deep_plan, heavy_build, quick_triage or research",
                    ));
                }
            }
            "--tokens" => {
                if tokens.is_some() {
                    return Err(error(ROUTE_PREVIEW_USAGE));
                }
                at += 1;
                let Some(value) = rest.get(at) else {
                    return Err(error("--tokens needs a number from 1,000 to 50,000,000"));
                };
                let parsed = value
                    .parse::<u64>()
                    .map_err(|_| error("--tokens needs a number from 1,000 to 50,000,000"))?;
                tokens = Some(parsed);
            }
            "--json" if !json => json = true,
            "--json" => return Err(error(ROUTE_PREVIEW_USAGE)),
            _ => return Err(error(ROUTE_PREVIEW_USAGE)),
        }
        at += 1;
    }
    let profile = profile.ok_or_else(|| error(ROUTE_PREVIEW_USAGE))?;
    let tokens = tokens.unwrap_or(250_000);
    let request = crate::missions::RoutePreviewRequest::new(profile, tokens)
        .ok_or_else(|| error("--tokens must be between 1,000 and 50,000,000"))?;
    Ok((request, json))
}

const WEEKLY_REVIEW_USAGE: &str =
    "Usage: tezcatl-cli weekly-review [--days N] [--format md|html|json]";

fn weekly_review_args(rest: &[String]) -> Result<crate::weekly_review::WeeklyReviewRequest> {
    let (mut days, mut format) = (None, None);
    let mut at = 0;
    while at < rest.len() {
        match rest[at].as_str() {
            "--days" => {
                if days.is_some() {
                    return Err(error(WEEKLY_REVIEW_USAGE));
                }
                at += 1;
                let Some(value) = rest.get(at).filter(|value| !value.starts_with('-')) else {
                    return Err(error("--days needs a whole number from 1 to 90"));
                };
                let parsed = value
                    .parse::<u32>()
                    .map_err(|_| error("--days must be a whole number from 1 to 90"))?;
                if !(crate::weekly_review::MIN_REVIEW_DAYS..=crate::weekly_review::MAX_REVIEW_DAYS)
                    .contains(&parsed)
                {
                    return Err(error("--days must be between 1 and 90"));
                }
                days = Some(parsed);
            }
            "--format" => {
                if format.is_some() {
                    return Err(error(WEEKLY_REVIEW_USAGE));
                }
                at += 1;
                let Some(value) = rest.get(at).filter(|value| !value.starts_with('-')) else {
                    return Err(error("--format needs a value: md, html or json"));
                };
                let parsed = crate::weekly_review::WeeklyReviewFormat::parse(value)
                    .ok_or_else(|| error("--format must be md, html or json"))?;
                format = Some(parsed);
            }
            _ => return Err(error(WEEKLY_REVIEW_USAGE)),
        }
        at += 1;
    }
    crate::weekly_review::WeeklyReviewRequest::new(
        days.unwrap_or(crate::weekly_review::DEFAULT_REVIEW_DAYS),
        format.unwrap_or_default(),
    )
}

pub fn run(args: &[String], out: &mut dyn Write) -> Result<()> {
    let mut args = args.to_vec();
    let data = match args.iter().position(|a| a == "--data") {
        Some(at) if at + 1 < args.len() => {
            let value = args.remove(at + 1);
            args.remove(at);
            PathBuf::from(value)
        }
        Some(_) => return Err(error(USAGE)),
        None => default_data()?,
    };
    let (command, rest) = match args.split_first() {
        Some((command, rest)) => (command.as_str(), rest),
        None => return Err(error(USAGE)),
    };
    if command == "search"
        && rest
            .iter()
            .any(|arg| SEARCH_OPTIONS.contains(&arg.as_str()))
    {
        return write(out, &cross_repo_search(&data, rest)?);
    }
    // These reports read existing data without initializing it.
    let data = if matches!(
        command,
        "--help"
            | "-h"
            | "help"
            | "spend"
            | "route-preview"
            | "velocity"
            | "carryover"
            | "weekly-review"
    ) {
        data
    } else {
        crate::legacy::prepare(&data, false)?
    };
    match command {
        "--help" | "-h" | "help" => write(out, &format!("{USAGE}\n")),
        "refresh" => write(out, &refresh(&open(&data)?)?),
        "search" => write(out, &search(&open(&data)?, &rest.join(" "))?),
        "today" => {
            let period = option(rest, "--period")?.unwrap_or("today");
            write(out, &today(&open(&data)?, period)?)
        }
        "handoff" => {
            let project = match option(rest, "--project")? {
                Some(project) => project.to_string(),
                None => std::env::current_dir()
                    .map_err(error)?
                    .display()
                    .to_string(),
            };
            let extraction = Extraction::new(data.clone(), open(&data)?)?;
            write(out, &handoff(&extraction, &project)?)
        }
        "teleport" => write(out, &teleport(&data, rest)?),
        "missions" if rest.is_empty() => write(out, &crate::missions::for_data(&data)?.markdown()),
        "missions" if rest == ["--json"] => {
            let board = crate::missions::for_data(&data)?;
            writeln!(
                out,
                "{}",
                serde_json::to_string_pretty(&board).map_err(error)?
            )
            .map_err(error)
        }
        "spend" if rest.is_empty() || rest == ["--json"] => {
            let summary = crate::missions::spend_for_data(&data);
            if rest.is_empty() {
                let markdown = summary.map_or_else(
                    || "# Weekly Spend & Efficiency\n\nNo usage history recorded.\n".into(),
                    |summary| summary.markdown("#"),
                );
                write(out, &markdown)
            } else {
                writeln!(
                    out,
                    "{}",
                    serde_json::to_string_pretty(&summary).map_err(error)?
                )
                .map_err(error)
            }
        }
        "route-preview" => {
            let (request, json) = route_preview_args(rest)?;
            let report = crate::missions::route_preview_for_data(&data, request);
            if json {
                writeln!(
                    out,
                    "{}",
                    serde_json::to_string_pretty(&report).map_err(error)?
                )
                .map_err(error)
            } else {
                write(out, &report.markdown)
            }
        }
        "velocity" if rest.is_empty() || rest == ["--json"] => {
            let summary = crate::missions::velocity_for_data(&data).map_err(|e| {
                error(crate::redaction::Redactor::default().mask_teleport(&e.message))
            })?;
            if rest.is_empty() {
                let markdown = summary.map_or_else(
                    || "# Portfolio Velocity & Stall Watch\n\nNo tracked projects.\n".into(),
                    |summary| summary.markdown(),
                );
                write(out, &markdown)
            } else {
                writeln!(
                    out,
                    "{}",
                    serde_json::to_string_pretty(&summary).map_err(error)?
                )
                .map_err(error)
            }
        }
        "carryover" => write(out, &carryover(&data, rest)?),
        "weekly-review" => {
            let request = weekly_review_args(rest)?;
            let packet = crate::weekly_review::for_data(&data, request)
                .map_err(|e| error(crate::weekly_review::redact_error(&e.message)))?;
            match request.format {
                crate::weekly_review::WeeklyReviewFormat::Markdown => write(out, &packet.markdown),
                crate::weekly_review::WeeklyReviewFormat::Html => write(out, &packet.html),
                crate::weekly_review::WeeklyReviewFormat::Json => writeln!(
                    out,
                    "{}",
                    serde_json::to_string_pretty(&packet).map_err(error)?
                )
                .map_err(error),
            }
        }
        "projects" => write(out, &projects(&data, rest)?),
        "dispatch" => write(out, &dispatch(&data, rest)?),
        "mcp" if rest.is_empty() => crate::mcp::serve(data, std::io::stdin().lock(), out),
        "hook" if rest.len() == 1 && HOOK_EVENTS.contains(&rest[0].as_str()) => {
            let mut input = String::new();
            if matches!(
                rest[0].as_str(),
                "session-start" | "antigravity-session-start"
            ) {
                let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut input);
            }
            write(out, &hook(&data, &rest[0], &input))
        }
        _ => Err(error(USAGE)),
    }
}

pub fn projects(data: &std::path::Path, rest: &[String]) -> Result<String> {
    use crate::projects::{self, Decision, GhCli};
    // Same rule as the session index: never create a fresh data folder.
    if !data.is_dir() {
        return open(data).map(|_| String::new());
    }
    let list = projects::open(data)?;
    match rest.split_first() {
        None => Ok(projects::markdown(&list.portfolio()?, None)),
        Some((command, [])) if command == "scan" => {
            let status = list.scan(&GhCli::installed()?, now())?;
            let portfolio = list.portfolio()?;
            Ok(format!(
                "Found {} {} on GitHub, {} new.\n\n{}",
                status.found,
                if status.found == 1 {
                    "repository"
                } else {
                    "repositories"
                },
                status.added,
                projects::markdown(&portfolio, None)
            ))
        }
        Some((command, names)) if command == "track" && !names.is_empty() => {
            let mut text = String::new();
            for name in names {
                let project = list.add(&GhCli::installed()?, name, now())?;
                text += &format!("Tracking {}.\n", project.repo.name);
            }
            Ok(text)
        }
        Some((command, options)) if command == "report" => {
            let new = match options {
                [] => false,
                [flag] if flag == "--new" => true,
                _ => return Err(error(USAGE)),
            };
            portfolio_report(data, &list, new)
        }
        Some((command, options)) if command == "next" => {
            let refresh = match options {
                [] => false,
                [flag] if flag == "--refresh" => true,
                _ => return Err(error(USAGE)),
            };
            project_suggestions(data, &list, refresh)
        }
        Some((command, options)) if command == "status" => {
            let refresh = options.iter().any(|o| o == "--refresh");
            let only = options.iter().find(|o| *o != "--refresh");
            if options.len() > usize::from(refresh) + usize::from(only.is_some()) {
                return Err(error(USAGE));
            }
            project_status(data, &list, refresh, only.map(String::as_str))
        }
        Some((command, options)) if command == "charters" => match options {
            [] => Ok(crate::charters::markdown(&charter_overview(data, &list)?.0)),
            [repo] => charter_markdown(data, &list, repo),
            _ => Err(error(USAGE)),
        },
        Some((command, options)) if command == "briefing" => match options {
            [] => briefing(data, &list, None),
            [repo] => briefing(data, &list, Some(repo)),
            _ => Err(error(USAGE)),
        },
        Some((command, [])) if command == "decisions" => {
            let (overview, _) = charter_overview(data, &list)?;
            let drafts = overview
                .entries
                .iter()
                .filter(|e| e.draft)
                .map(|e| e.repo.as_str())
                .collect::<Vec<_>>();
            let text = crate::steering::decisions_markdown(&overview.asks, &drafts);
            Ok(if text.is_empty() {
                "Nothing needs your decision.\n".into()
            } else {
                text
            })
        }
        Some((command, [repo, kind, revision, option @ ..]))
            if command == "answer" && !option.is_empty() =>
        {
            answer(data, &list, repo, kind, revision, &option.join(" "))
        }
        Some((command, [])) if command == "review" => {
            let (overview, statuses) = charter_overview(data, &list)?;
            Ok(crate::steering::review(&overview, &statuses))
        }
        Some((command, [])) if command == "orders" => {
            Ok(crate::work_orders::markdown(&work_orders(data, &list)?))
        }
        Some((command, [id])) if command == "order" => {
            let id: i64 = id.parse().map_err(|_| error(USAGE))?;
            Ok(crate::work_orders::detail(&list.work_order(id)?))
        }
        Some((command, [id, action, rest @ ..])) if command == "order" => {
            let id: i64 = id.parse().map_err(|_| error(USAGE))?;
            let order = match action.as_str() {
                "approve" | "start" | "finish" if rest.is_empty() => {
                    list.decide_order(id, action, "", now())?
                }
                "approve" => {
                    let (revision, unattended) = match rest {
                        [revision] => (revision, false),
                        [revision, flag] if flag == "--unattended" => (revision, true),
                        _ => return Err(error(USAGE)),
                    };
                    list.approve_order(
                        id,
                        &crate::work_orders::OrderApproval {
                            revision: revision.clone(),
                            unattended,
                        },
                        now(),
                    )?
                }
                "reject" if !rest.is_empty() => {
                    list.decide_order(id, action, &rest.join(" "), now())?
                }
                field if !rest.is_empty() => {
                    let value = rest.join(" ");
                    let mut edit = crate::work_orders::OrderEdit::default();
                    match field {
                        "task" => edit.task = Some(value),
                        "scope" => edit.scope = Some(value),
                        "acceptance" => edit.acceptance = Some(rest.to_vec()),
                        "harness" => edit.harness = Some(value),
                        "model" => edit.model = Some(value),
                        "branch" => edit.branch = Some(value),
                        "prompt" => edit.prompt = Some(value),
                        _ => return Err(error(USAGE)),
                    }
                    list.edit_order(id, &edit, now())?
                }
                _ => return Err(error(USAGE)),
            };
            Ok(format!(
                "Work order #{} is {}.{}\n",
                order.id,
                order.state,
                if order.state == "started" {
                    format!(" Its prompt, for {}:\n\n{}", order.harness, order.prompt())
                } else {
                    String::new()
                }
            ))
        }
        Some((command, options)) if command == "interview" => {
            let limit = match options {
                [] => 3,
                [n] => n.parse().map_err(|_| error(USAGE))?,
                _ => return Err(error(USAGE)),
            };
            let (overview, statuses) = charter_overview(data, &list)?;
            Ok(crate::charters::interview(&overview, &statuses, limit))
        }
        Some((command, [repo, field, values @ ..])) if command == "charter" => {
            if values.is_empty() && matches!(field.as_str(), "up" | "down") {
                let store = crate::charters::store(data).ok().flatten();
                let notice = list.move_charter(repo, field == "up", store.as_deref(), now())?;
                return Ok(format!(
                    "Moved {repo} {field}.\n{}",
                    notice.map(|n| format!("{n}\n")).unwrap_or_default()
                ));
            }
            let change = change_from(field, values)?;
            set_charter(data, &list, repo, &change)
        }
        Some((command, [])) if command == "proposals" => {
            let proposals = list.charter_proposals()?;
            if proposals.is_empty() {
                return Ok("No proposed charter changes.\n".into());
            }
            Ok(proposals
                .iter()
                .map(|p| {
                    format!(
                        "- #{} {}: {}{}\n",
                        p.id,
                        p.repo,
                        crate::charters::describe(&p.change),
                        if p.quote.is_empty() {
                            String::new()
                        } else {
                            format!(" (from \"{}\")", p.quote)
                        }
                    )
                })
                .collect())
        }
        Some((command, [id])) if command == "accept" || command == "reject" => {
            let id = id
                .trim_start_matches('#')
                .parse()
                .map_err(|_| error(USAGE))?;
            let (preferences, _, _) = crate::suggestions::preferences(data);
            let store = crate::charters::store(data).ok().flatten();
            let accept = command == "accept";
            let notice = list.decide_charter_proposal(
                id,
                accept,
                store.as_deref(),
                preferences.focus_limit,
                now(),
            )?;
            Ok(format!(
                "{} proposal #{id}.\n{}",
                if accept { "Applied" } else { "Dropped" },
                notice.map(|n| format!("{n}\n")).unwrap_or_default()
            ))
        }
        Some((command, [])) if command == "sync" => {
            let status = list.sync_selected_charters(now())?;
            Ok(if status.repo.is_empty() {
                "Charters are kept on this computer only (portfolio_repo = \"local\").\n".into()
            } else {
                format!("Charters synced with {}.\n", status.repo)
            })
        }
        Some((command, names)) if command == "untrack" && !names.is_empty() => {
            let changed = list.decide(names, Decision::Ignored, now())?;
            Ok(changed
                .iter()
                .map(|name| format!("Stopped tracking {name}; it is set aside.\n"))
                .collect())
        }
        _ => Err(error(USAGE)),
    }
}

pub fn portfolio_report(
    data: &std::path::Path,
    list: &crate::projects::Projects,
    new: bool,
) -> Result<String> {
    let rows = open(data)
        .and_then(|sessions| {
            let _ = sessions.refresh(|_| true);
            sessions.catalog()
        })
        .map(|catalog| catalog.sessions)
        .unwrap_or_default();
    let github = crate::projects::GhCli::installed();
    let (report, _) = crate::report::ensure(
        data,
        list,
        &rows,
        github
            .as_ref()
            .map(|g| g as &dyn crate::project_status::GitHubStatus)
            .map_err(|e| e.message.clone()),
        new,
        now(),
        &crate::project_status::origin_of,
        &crate::local_time::offset_minutes,
    )?;
    Ok(report.markdown)
}

pub fn dispatch(data: &std::path::Path, args: &[String]) -> Result<String> {
    use crate::dispatch;
    let list = crate::projects::open(data)?;
    let status = |list: &crate::projects::Projects| -> Result<String> {
        let (charters, headroom, preferences) = dispatch::inputs(data, list)?;
        Ok(dispatch::markdown(&list.dispatch_status(
            &charters,
            &headroom,
            &preferences,
            now(),
        )?))
    };
    match args {
        [] => {
            list.recover_dispatch(now())?;
            list.refresh_dispatched(now())?;
            let (charters, headroom, preferences) = dispatch::inputs(data, &list)?;
            let workspace = dispatch::GitWorkspace::installed()?;
            let agent = dispatch::CliAgent::new(data.to_path_buf());
            match list.dispatch_once(
                &workspace,
                &agent,
                &charters,
                &headroom,
                &preferences,
                now(),
                &now,
            )? {
                Some(run) => Ok(format!(
                    "Run {} (work order #{}) {}: {}.{}\n",
                    run.id,
                    run.order,
                    run.repo,
                    run.outcome,
                    match (&run.url, run.detail.is_empty()) {
                        (Some(url), _) => format!(" {url}"),
                        (None, false) => format!("\n\n{}", run.detail),
                        (None, true) => String::new(),
                    }
                )),
                None => Ok(format!("Nothing to start.\n\n{}", status(&list)?)),
            }
        }
        [command] if command == "status" => {
            list.refresh_dispatched(now())?;
            status(&list)
        }
        [command, state] if command == "schedule" && (state == "on" || state == "off") => {
            let cli = std::env::current_exe().map_err(error)?;
            dispatch::schedule(state == "on", &cli, data)
        }
        [command] if command == "pause" || command == "resume" => {
            list.pause_dispatch(command == "pause")?;
            Ok(format!(
                "Dispatch {}.\n",
                if command == "pause" {
                    "paused"
                } else {
                    "resumed"
                }
            ))
        }
        _ => Err(error(USAGE)),
    }
}

// Every work order, after drafting orders for the top suggestions that have none.
pub fn work_orders(
    data: &std::path::Path,
    list: &crate::projects::Projects,
) -> Result<Vec<crate::work_orders::WorkOrder>> {
    let (_, statuses) = statuses(data, list, false, None)?;
    list.suggest_and_draft(data, &statuses, now())?;
    list.work_orders(&[])
}

pub fn project_suggestions(
    data: &std::path::Path,
    list: &crate::projects::Projects,
    refresh: bool,
) -> Result<String> {
    let statuses = statuses(data, list, refresh, None)?;
    let suggestions = crate::suggestions::for_data(data, &statuses.1, &list.charters()?)?;
    Ok(statuses.0 + &crate::suggestions::markdown(&suggestions))
}

// Session rows come from the index as last refreshed; GitHub answers from `gh` when stale. A
// missing `gh` still shows cached answers and sessions.
pub fn project_status(
    data: &std::path::Path,
    list: &crate::projects::Projects,
    refresh: bool,
    only: Option<&str>,
) -> Result<String> {
    let (notice, statuses) = statuses(data, list, refresh, only)?;
    let charters = list.charters()?;
    Ok(notice + &crate::project_status::markdown_with(&statuses, only.is_some(), Some(&charters)))
}

// Each tracked project's status, with a notice when `gh` is unavailable (cached answers and
// sessions are still shown).
fn statuses(
    data: &std::path::Path,
    list: &crate::projects::Projects,
    refresh: bool,
    only: Option<&str>,
) -> Result<(String, Vec<crate::project_status::ProjectStatus>)> {
    use crate::project_status::{origin_of, GitHubStatus};
    // Agents run when the app is closed; bring the index up to date first, as `today` does.
    let rows = open(data)
        .and_then(|sessions| {
            let _ = sessions.refresh(|_| true);
            sessions.catalog()
        })
        .map(|catalog| catalog.sessions)
        .unwrap_or_default();
    let github = crate::projects::GhCli::installed();
    let notice = github
        .as_ref()
        .err()
        .map(|e| format!("{}\n\n", e.message))
        .unwrap_or_default();
    let statuses = list.status(
        github
            .as_ref()
            .map(|g| g as &dyn GitHubStatus)
            .map_err(|e| e.message.clone()),
        &rows,
        refresh,
        only,
        now(),
        &origin_of,
    )?;
    Ok((notice, statuses))
}

// The command line's `FIELD VALUE...` as a charter change.
pub fn change_from(field: &str, values: &[String]) -> Result<crate::charters::Change> {
    use crate::charters::Change;
    let one = || -> Result<String> {
        match values {
            [] => Err(error(format!("Give a value for {field}."))),
            _ => Ok(values.join(" ")),
        }
    };
    let many = || values.to_vec();
    let number = || -> Result<u32> {
        one()?
            .parse()
            .map_err(|_| error(format!("{field} takes a whole number.")))
    };
    let mut change = Change::default();
    match field {
        "tier" => change.tier = Some(one()?),
        "rank" => change.rank = Some(number()?),
        "goal" => change.goal = Some(one()?),
        "done-when" => change.done_when = Some(many()),
        "milestone" => change.milestone = Some(one()?),
        "milestone-done-when" => change.milestone_done_when = Some(many()),
        "milestone-target" => change.milestone_target = Some(one()?),
        "attention" => change.attention = Some(one()?),
        "autonomy" => change.autonomy = Some(one()?),
        "standing" => change.standing = Some(many()),
        "harness" => change.harness = Some(one()?),
        "runs-per-day" => change.runs_per_day = Some(number()?),
        "notes" => change.notes = Some(one()?),
        "questions" => change.questions = Some(many()),
        "decision" => change.decision = Some(one()?),
        _ => return Err(error(USAGE)),
    }
    Ok(change)
}

// Charters with drafts for the rest, after syncing when the last sync is stale. Statuses come
// from the cache unless stale, as `projects status` does.
pub fn charter_overview(
    data: &std::path::Path,
    list: &crate::projects::Projects,
) -> Result<(
    crate::charters::Overview,
    Vec<crate::project_status::ProjectStatus>,
)> {
    let (preferences, _, notice) = crate::suggestions::preferences(data);
    let mut notices = notice.into_iter().collect::<Vec<_>>();
    notices.extend(list.sync_charters_if_stale(|| crate::charters::store(data), now()));
    let (gh, statuses) = statuses(data, list, false, None)?;
    if !gh.is_empty() {
        notices.push(gh.trim().into());
    }
    let overview =
        crate::charters::overview(list, &statuses, preferences.focus_limit, notices, now())?;
    Ok((overview, statuses))
}

// Answers one of the owner's decisions; `-` names the focus question, which has no project.
pub fn answer(
    data: &std::path::Path,
    list: &crate::projects::Projects,
    repo: &str,
    kind: &str,
    revision: &str,
    option: &str,
) -> Result<String> {
    answer_as(
        data,
        list,
        repo,
        kind,
        revision,
        option,
        DecisionSource::Owner,
    )
}

pub(crate) fn answer_as(
    data: &std::path::Path,
    list: &crate::projects::Projects,
    repo: &str,
    kind: &str,
    revision: &str,
    option: &str,
    source: DecisionSource,
) -> Result<String> {
    let (overview, _) = charter_overview(data, list)?;
    let (preferences, _, _) = crate::suggestions::preferences(data);
    let repo = if repo == "-" { "" } else { repo };
    let ask = crate::steering::Ask::find_reviewed(&overview.asks, repo, kind, revision)?;
    let store = crate::charters::store(data)?;
    let notice = list.answer_option(
        ask,
        option,
        source,
        store.as_deref(),
        preferences.focus_limit,
        now(),
    )?;
    Ok(format!(
        "Answered \"{option}\".{}\n",
        notice.map(|n| format!(" {n}")).unwrap_or_default()
    ))
}

// One project's briefing, or every confirmed charter's, most pressing first.
pub fn briefing(
    data: &std::path::Path,
    list: &crate::projects::Projects,
    repo: Option<&str>,
) -> Result<String> {
    let (overview, _) = charter_overview(data, list)?;
    let notices = overview
        .notices
        .iter()
        .map(|n| format!("{n}\n\n"))
        .collect::<String>();
    if let Some(repo) = repo {
        let entry = overview
            .entries
            .iter()
            .find(|e| e.repo.eq_ignore_ascii_case(repo))
            .ok_or_else(|| error(format!("{repo} is not a tracked project.")))?;
        return Ok(notices
            + &match &entry.briefing {
                Some(b) => crate::briefing::markdown(b),
                None => format!(
                "{} has no confirmed charter yet, so there is no milestone to measure against.\n",
                entry.repo
            ),
            });
    }
    let briefings = overview
        .entries
        .iter()
        .filter_map(|e| e.briefing.clone())
        .collect::<Vec<_>>();
    let drafts = overview.entries.iter().filter(|e| e.draft).count();
    Ok(notices + &crate::briefing::portfolio_markdown(&briefings, drafts))
}

fn charter_markdown(
    data: &std::path::Path,
    list: &crate::projects::Projects,
    repo: &str,
) -> Result<String> {
    let (overview, _) = charter_overview(data, list)?;
    let entry = overview
        .entries
        .iter()
        .find(|e| e.repo.eq_ignore_ascii_case(repo))
        .ok_or_else(|| error(format!("{repo} is not a tracked project.")))?;
    let mut text = format!(
        "# {}{}\n\n{}",
        entry.repo,
        if entry.draft {
            " (draft: no charter yet)"
        } else {
            ""
        },
        crate::charters::summary(&entry.charter)
    );
    if !entry.questions.is_empty() {
        text += "\nStill to ask:\n";
        for q in &entry.questions {
            text += &format!("- {}", q.ask);
            if !q.recommended.is_empty() {
                text += &format!(" Recommended: {}.", q.recommended);
            }
            text += "\n";
        }
    }
    Ok(text)
}

pub fn set_charter(
    data: &std::path::Path,
    list: &crate::projects::Projects,
    repo: &str,
    change: &crate::charters::Change,
) -> Result<String> {
    let (preferences, _, _) = crate::suggestions::preferences(data);
    // Saved here even when GitHub cannot be reached; the next sync pushes it.
    let (store, unavailable) = match crate::charters::store(data) {
        Ok(store) => (store, None),
        Err(e) => (None, Some(e.message)),
    };
    let (charter, notice) = list.set_charter(
        repo,
        change,
        store.as_deref(),
        preferences.focus_limit,
        now(),
    )?;
    let mut text = format!(
        "Saved the {} charter.\n\n{}",
        charter.repo,
        crate::charters::summary(&charter)
    );
    if let Some(notice) = notice.or(unavailable
        .map(|e| format!("Saved on this computer; it goes to GitHub on the next sync ({e}).")))
    {
        text += &format!("\n{notice}\n");
    }
    Ok(text)
}

fn carryover(data: &std::path::Path, args: &[String]) -> Result<String> {
    let usage = || error("Usage: carryover [--project NAME] [--json]");
    let mut project = None;
    let mut json = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" if !json => json = true,
            "--project" if project.is_none() => {
                project = Some(
                    args.next()
                        .map(|name| name.trim())
                        .filter(|name| !name.is_empty() && !name.starts_with('-'))
                        .ok_or_else(usage)?,
                );
            }
            _ => return Err(usage()),
        }
    }
    let summary = crate::missions::carryover_for_data(data, project)
        .map_err(|e| error(crate::redaction::Redactor::default().mask_teleport(&e.message)))?;
    if json {
        Ok(serde_json::to_string_pretty(&summary).map_err(error)? + "\n")
    } else {
        Ok(summary.map_or_else(
            || "# Handoff Carryover\n\nNo actionable saved handoffs.\n".into(),
            |summary| summary.markdown("#", usize::MAX),
        ))
    }
}

fn teleport(data: &std::path::Path, args: &[String]) -> Result<String> {
    use crate::teleport::{build, Request};
    let usage = || {
        error("Usage: teleport (<session-id> | --latest) [--project NAME] --to <claude|codex|pi|antigravity> [--account LABEL] [--json]")
    };
    let (mut session_id, mut project, mut target, mut account) = (None, None, None, None);
    let (mut latest, mut json) = (false, false);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .filter(|v| !v.starts_with('-') && !v.trim().is_empty())
                .cloned()
                .ok_or_else(usage)
        };
        match arg.as_str() {
            "--latest" if !latest => latest = true,
            "--json" if !json => json = true,
            "--to" if target.is_none() => {
                target = Some(
                    serde_json::from_value(serde_json::Value::String(value()?))
                        .map_err(|_| usage())?,
                );
            }
            "--project" if project.is_none() => project = Some(value()?),
            "--account" if account.is_none() => account = Some(value()?),
            id if !id.starts_with('-') && session_id.is_none() => session_id = Some(id.into()),
            _ => return Err(usage()),
        }
    }
    let request = Request {
        session_id,
        latest,
        project,
        target: target.ok_or_else(usage)?,
        target_account_note: account,
    };
    let packet = build(&open(data)?, &request)?;
    if json {
        Ok(serde_json::to_string_pretty(&packet).map_err(error)? + "\n")
    } else {
        Ok(packet.markdown())
    }
}

fn option<'a>(rest: &'a [String], name: &str) -> Result<Option<&'a str>> {
    match rest {
        [] => Ok(None),
        [flag, value] if flag == name => Ok(Some(value)),
        _ => Err(error(USAGE)),
    }
}

pub fn refresh(sessions: &Sessions) -> Result<String> {
    let report = sessions.refresh(|_| true)?;
    let catalog = sessions.catalog()?;
    let count = |kind: &str| catalog.sessions.iter().filter(|s| s.kind == kind).count();
    let mut text = format!(
        "Refreshed {} changed files ({} failed) in {:.1} s. {}, {}, {}.\n",
        report.refreshed,
        report.failed,
        report.elapsed_ms / 1000.0,
        digest::plural(count("main"), "main chat"),
        digest::plural(count("worker"), "worker log"),
        digest::plural(count("approval"), "approval log"),
    );
    for diagnostic in report
        .diagnostics
        .iter()
        .filter(|d| d.contains("already scanning"))
    {
        text += &format!("{diagnostic}\n");
    }
    Ok(text)
}

pub fn search(sessions: &Sessions, query: &str) -> Result<String> {
    if query.trim().is_empty() {
        return Err(error("Give words to search for."));
    }
    let hits = sessions.search_masked(query)?;
    if hits.is_empty() {
        return Ok("No indexed session text matches.\n".into());
    }
    Ok(hits
        .iter()
        .map(|hit| {
            let text = hit.text.split_whitespace().collect::<Vec<_>>().join(" ");
            format!(
                "- {} · {} · {} · {}\n  > {}\n",
                hit.project, hit.timestamp, hit.role, hit.id, text
            )
        })
        .collect())
}

const SEARCH_OPTIONS: &[&str] = &[
    "--project",
    "--harness",
    "--kind",
    "--since",
    "--limit",
    "--json",
    "--markdown",
];

fn cross_repo_search(data: &std::path::Path, args: &[String]) -> Result<String> {
    let mut query = CrossSearchQuery::default();
    let mut words = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        if !arg.starts_with("--") {
            words.push(arg);
            continue;
        }
        if !SEARCH_OPTIONS.contains(&arg) {
            return Err(error("Unknown search option. See tezcatl-cli --help."));
        }
        if !seen.insert(arg) {
            return Err(error(format!("Give {arg} only once.")));
        }
        if matches!(arg, "--json" | "--markdown") {
            continue;
        }
        let value = args
            .next()
            .map(str::trim)
            .filter(|value| !value.is_empty() && !value.starts_with("--"))
            .ok_or_else(|| error(format!("{arg} needs a value.")))?;
        match arg {
            "--project" => query.project = Some(value.into()),
            "--harness" => query.harness = Some(value.into()),
            "--kind" => {
                query.kind = serde_json::from_value::<CrossSearchKind>(value.into())
                    .map_err(|_| error("--kind must be all, sessions, handoffs or lessons."))?
            }
            "--since" => {
                query.since_days = Some(
                    value
                        .parse()
                        .map_err(|_| error("--since must be a whole number from 1 to 3650."))?,
                )
            }
            "--limit" => {
                query.limit = value
                    .parse()
                    .map_err(|_| error("--limit must be a whole number from 1 to 50."))?
            }
            _ => unreachable!(),
        }
    }
    let json = seen.contains("--json");
    if json && seen.contains("--markdown") {
        return Err(error("Choose either --json or --markdown."));
    }
    query.query = words.join(" ");
    let result = cross_search::for_data(data, query)?;
    if json {
        Ok(serde_json::to_string_pretty(&result).map_err(error)? + "\n")
    } else {
        Ok(result.markdown)
    }
}

pub fn today(sessions: &Sessions, period: &str) -> Result<String> {
    let period = Period::parse(period)?;
    // Quoted assistant messages can carry secrets; agents read this through MCP.
    Ok(crate::redaction::Redactor::default().mask(&work_log(
        sessions,
        &sessions.catalog()?.sessions,
        &period,
    )))
}

// The period's work log as Markdown with token and tool-call counts, for the command line, MCP and
// Copy Work Digest in the app.
pub fn work_log(
    sessions: &Sessions,
    rows: &[crate::sessions::CatalogSession],
    period: &Period,
) -> String {
    let offset = crate::local_time::offset_minutes;
    let today = digest::today(rows, period, now(), None, &offset);
    digest::indexed_work_log(sessions, &today, &offset)
}

// The newest handoff whose cited passages come from the project folder or one it is inside (agent
// worktrees count as their repository). Reviewed handoffs print their exported Markdown; drafts
// print their sections.
pub fn latest_handoff(extraction: &Extraction, project: &str) -> Result<Option<(Review, String)>> {
    let found = extraction.handoffs()?.into_iter().find(|review| {
        review
            .draft
            .excerpts
            .iter()
            .any(|hit| digest::same_project(&hit.project, project))
    });
    Ok(found.map(|review| {
        let text = review
            .markdown
            .clone()
            .unwrap_or_else(|| draft_markdown(&review));
        (review, text)
    }))
}

fn draft_markdown(review: &Review) -> String {
    let draft = &review.draft;
    let mut text = format!(
        "# {}\n\n_Saved handoff draft, {}; not yet reviewed._\n",
        draft.title, draft.created
    );
    for (key, label) in SECTIONS {
        if let Some(section) = draft
            .sections
            .iter()
            .find(|s| s.key == key && s.included && !s.text.trim().is_empty())
        {
            text += &format!("\n## {label}\n\n{}\n", section.text.trim());
        }
    }
    text
}

pub fn handoff(extraction: &Extraction, project: &str) -> Result<String> {
    let text = match latest_handoff(extraction, project)? {
        Some((_, text)) => text,
        None => format!("No saved handoff for {project}.\n"),
    };
    Ok(crate::redaction::Redactor::default().mask(&text))
}

// Agent hooks (Claude Code, Codex, and Antigravity). They never fail or slow a session down:
// any problem prints nothing (or `{}` for Antigravity's JSON hook contract).
// `session-start` / `antigravity-session-start` adds a one-line pointer to the project's latest
// handoff; `session-end` / `antigravity-stop` refreshes changed session files in a detached process.
pub const HOOK_EVENTS: [&str; 4] = [
    "session-start",
    "session-end",
    "antigravity-session-start",
    "antigravity-stop",
];

pub fn hook(data: &std::path::Path, event: &str, input: &str) -> String {
    let antigravity_json = matches!(event, "antigravity-session-start" | "antigravity-stop");
    let Ok(sessions) = open(data) else {
        return if antigravity_json {
            "{}\n".into()
        } else {
            String::new()
        };
    };
    match event {
        "session-end" => {
            if !refresh_detached(data) {
                let _ = sessions.refresh(|_| true);
            }
            String::new()
        }
        "antigravity-stop" => {
            if !refresh_detached(data) {
                let _ = sessions.refresh(|_| true);
            }
            "{}\n".into()
        }
        "session-start" => {
            let cwd = serde_json::from_str::<serde_json::Value>(input)
                .ok()
                .and_then(|v| {
                    v["cwd"].as_str().map(String::from).or_else(|| {
                        v["workspacePaths"]
                            .as_array()
                            .and_then(|arr| arr.iter().find_map(|item| item.as_str()))
                            .map(String::from)
                    })
                });
            cwd.and_then(|cwd| {
                let extraction = Extraction::new(data.into(), sessions).ok()?;
                latest_handoff(&extraction, &cwd).ok()?
            })
            .map(|(review, _)| handoff_pointer(&review))
            .unwrap_or_default()
        }
        "antigravity-session-start" => {
            let paths: Vec<String> = serde_json::from_str::<serde_json::Value>(input)
                .ok()
                .map(|v| {
                    let mut out: Vec<String> = v["workspacePaths"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|item| item.as_str().map(String::from))
                        .collect();
                    if out.is_empty() {
                        if let Some(cwd) = v["cwd"].as_str() {
                            out.push(cwd.to_owned());
                        }
                    }
                    out
                })
                .unwrap_or_default();
            let pointer = Extraction::new(data.into(), sessions)
                .ok()
                .and_then(|extraction| {
                    paths.iter().find_map(|cwd| {
                        latest_handoff(&extraction, cwd)
                            .ok()
                            .flatten()
                            .map(|(review, _)| handoff_pointer(&review))
                    })
                });
            match pointer {
                Some(message) => {
                    let payload = serde_json::json!({
                        "injectSteps": [
                            {
                                "systemMessage": {
                                    "systemMessage": message.trim_end()
                                }
                            }
                        ]
                    });
                    format!("{payload}\n")
                }
                None => "{}\n".into(),
            }
        }
        _ => String::new(),
    }
}

// The pointer carries no model-written text: hooks place it in a system or context channel, and
// an unreviewed title can hold instructions that no punctuation filter makes inert. The agent
// reads the handoff itself through the MCP tool, which returns it as data.
fn handoff_pointer(review: &Review) -> String {
    let state = if review.markdown.is_some() {
        "reviewed"
    } else {
        "draft"
    };
    let day = review
        .draft
        .created
        .chars()
        .take(10)
        .filter(|c| c.is_ascii_digit() || *c == '-')
        .collect::<String>();
    format!("Tezcatl has a saved handoff for this project ({state}, {day}). If you are resuming this work, read it with the tezcatl latest_handoff MCP tool.\n")
}

// Runs `refresh` in a detached copy of this program. Only the installed CLI does this; elsewhere
// (tests, the app) the caller refreshes in place.
fn refresh_detached(data: &std::path::Path) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    if exe.file_stem().and_then(|s| s.to_str()) != Some("tezcatl-cli") {
        return false;
    }
    let mut command = std::process::Command::new(exe);
    command
        .arg("--data")
        .arg(data)
        .arg("refresh")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW
        command.creation_flags(0x0000_0008 | 0x0000_0200 | 0x0800_0000);
    }
    command.spawn().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{fs, path::Path};

    fn spend_fixture(data: &Path) -> PathBuf {
        let database = data.canonicalize().unwrap().join("usage.sqlite");
        let path = toml::Value::String(database.to_str().unwrap().into());
        fs::write(
            data.join(crate::suggestions::PREFERENCES),
            format!("mdash_database = {path}\n"),
        )
        .unwrap();
        database
    }

    fn spend_output(data: &Path, flags: &[&str]) -> String {
        let mut args = vec![
            "--data".into(),
            data.to_str().unwrap().into(),
            "spend".into(),
        ];
        args.extend(flags.iter().map(|flag| (*flag).to_owned()));
        let mut out = Vec::new();
        run(&args, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn spend_outputs_markdown_and_json_without_writing_to_the_data_folder() {
        let folder = tempfile::tempdir().unwrap();
        let database = spend_fixture(folder.path());
        let db = rusqlite::Connection::open(&database).unwrap();
        db.execute_batch(
            "CREATE TABLE usage_events (account TEXT, occurred_at INTEGER, input INTEGER, cost_micros INTEGER);",
        )
        .unwrap();
        let now = now() / 1_000;
        for (at, tokens, cost) in [
            (now - 60, 2_000_000, 4_000_000),
            (now - 12 * 86_400, 1_000_000, 6_000_000),
        ] {
            db.execute(
                "INSERT INTO usage_events VALUES ('openrouter:owner@example.test', ?1, ?2, ?3)",
                rusqlite::params![at, tokens, cost],
            )
            .unwrap();
        }
        drop(db);
        let before = fs::read(&database).unwrap();
        let prefs_file = folder.path().join(crate::suggestions::PREFERENCES);
        let prefs_before = fs::read(&prefs_file).unwrap();

        let markdown = spend_output(folder.path(), &[]);
        assert!(markdown.starts_with("# Weekly Spend & Efficiency\n"));
        assert!(markdown.contains("7d spend $4.00 · 30d spend $10.00 · 7d share of 30d 40.0%"));
        assert!(markdown.contains("**OpenRouter** · Accelerating"));
        assert!(markdown.contains("2000000 tokens/req · $2.00 / 1M tokens"));
        let json_output = spend_output(folder.path(), &["--json"]);
        let report: serde_json::Value = serde_json::from_str(&json_output).unwrap();
        assert_eq!(report["totalCostUsd7d"], 4.0);
        assert_eq!(report["totalCostUsd30d"], 10.0);
        assert_eq!(report["weekShareOf30dPct"], 40.0);
        assert_eq!(report["totalTokens7d"], 2_000_000);
        assert_eq!(report["totalRequests7d"], 1);
        assert_eq!(report["accounts"][0]["provider"], "OpenRouter");
        assert_eq!(report["accounts"][0]["trend"], "accelerating");
        for output in [markdown, json_output] {
            assert!(!output.contains("owner@example.test"));
        }
        assert_eq!(fs::read(&database).unwrap(), before);
        assert_eq!(fs::read(&prefs_file).unwrap(), prefs_before);
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
    }

    #[test]
    fn spend_outputs_empty_notice_and_json_null_without_initializing_data() {
        let folder = tempfile::tempdir().unwrap();
        spend_fixture(folder.path());
        assert_eq!(
            spend_output(folder.path(), &[]),
            "# Weekly Spend & Efficiency\n\nNo usage history recorded.\n"
        );
        let report: serde_json::Value =
            serde_json::from_str(&spend_output(folder.path(), &["--json"])).unwrap();
        assert_eq!(report, json!(null));
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
    }
}
