// The portfolio status report: what moved in each tracked project since the last report, what is
// blocked, and the top suggested next work. One is made each morning the first time anything asks
// for it (the app, the command line or an agent), and on demand. Reports are kept, and each one
// compares pull requests against the previous report to say what opened, closed or changed.
use crate::{
    digest::parse_time,
    project_status::{match_sessions, ProjectStatus},
    projects::{Project, Projects},
    sessions::CatalogSession,
    suggestions::Suggestions,
    vault::Error,
};
use chrono::{Duration as Days, NaiveTime, TimeZone, Utc};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, Error>;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const TOP_SUGGESTIONS: usize = 5;

fn error(e: impl ToString) -> Error {
    Error {
        kind: "report",
        message: e.to_string(),
    }
}

// A pull request as a report saw it, to compare against the next report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeenPull {
    pub project: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub checks: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub id: i64,
    // Epoch milliseconds.
    pub created: i64,
    pub since: i64,
    pub markdown: String,
    pub pulls: Vec<SeenPull>,
}

fn local_date(ms: i64, offset: &dyn Fn(i64) -> i32) -> String {
    Utc.timestamp_millis_opt(ms + offset(ms) as i64 * 60_000)
        .single()
        .map(|t| t.format("%A, %B %-d, %Y").to_string())
        .unwrap_or_default()
}

// The most recent local `hour`:00 at or before `now`, in epoch milliseconds.
pub fn morning(now: i64, hour: u32, offset: &dyn Fn(i64) -> i32) -> i64 {
    let shift = offset(now) as i64 * 60_000;
    let local = Utc
        .timestamp_millis_opt(now + shift)
        .single()
        .unwrap_or_default()
        .naive_utc();
    let at = NaiveTime::from_hms_opt(hour.min(23), 0, 0).unwrap_or_default();
    let mut boundary = local.date().and_time(at);
    if boundary > local {
        boundary -= Days::days(1);
    }
    let guess = boundary.and_utc().timestamp_millis() - shift;
    // Daylight saving may differ between now and the boundary; use the boundary's own offset.
    boundary.and_utc().timestamp_millis() - offset(guess) as i64 * 60_000
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

#[allow(clippy::too_many_arguments)]
pub fn compose(
    statuses: &[ProjectStatus],
    tracked: &[Project],
    rows: &[CatalogSession],
    suggestions: &Suggestions,
    dispatched: &[crate::dispatch::DispatchedPr],
    previous: Option<&Report>,
    now: i64,
    checkouts: &[PathBuf],
    origin: &dyn Fn(&Path) -> crate::project_status::Origin,
    offset: &dyn Fn(i64) -> i32,
) -> (String, i64, Vec<SeenPull>) {
    let since = previous.map_or(now - DAY_MS, |p| p.created);
    let (sessions, _) = match_sessions(tracked, rows, checkouts, origin);
    let earlier: HashMap<(String, u64), &SeenPull> = previous
        .map(|p| {
            p.pulls
                .iter()
                .map(|s| ((s.project.to_lowercase(), s.number), s))
                .collect()
        })
        .unwrap_or_default();
    let mut pulls = vec![];
    let mut moved = String::new();
    let mut quiet = vec![];
    let mut blocked = vec![];
    for status in statuses {
        let key = status.name.to_lowercase();
        let mut lines = vec![];
        if status.fetched.is_some() {
            let remote = &status.remote;
            let commits = remote
                .commits
                .iter()
                .filter(|c| parse_time(&c.date) >= since)
                .collect::<Vec<_>>();
            if !commits.is_empty() {
                // Only the latest five are fetched; all of them in the window means maybe more.
                let more = if commits.len() == remote.commits.len() && commits.len() >= 5 {
                    " (or more)"
                } else {
                    ""
                };
                lines.push(format!(
                    "{}{more}: {}",
                    plural(commits.len(), "commit", "commits"),
                    commits
                        .iter()
                        .map(|c| c.message.as_str())
                        .collect::<Vec<_>>()
                        .join("; ")
                ));
            }
            for pull in &remote.pulls {
                pulls.push(SeenPull {
                    project: status.name.clone(),
                    number: pull.number,
                    title: pull.title.clone(),
                    url: pull.url.clone(),
                    checks: pull.checks.clone(),
                });
                match earlier.get(&(key.clone(), pull.number)) {
                    None if previous.is_some() => {
                        lines.push(format!("Opened #{} {}", pull.number, pull.title))
                    }
                    Some(before) if before.checks != pull.checks && pull.checks != "pending" => {
                        lines.push(format!(
                            "#{} checks went from {} to {}",
                            pull.number, before.checks, pull.checks
                        ))
                    }
                    _ if parse_time(&pull.updated) >= since => {
                        lines.push(format!("Updated #{} {}", pull.number, pull.title))
                    }
                    _ => {}
                }
                let name = format!("{}: #{} {}", status.name, pull.number, pull.title);
                if pull.checks == "failing" {
                    blocked.push(format!("{name} has failing checks"));
                }
                if pull.mergeable == "CONFLICTING" {
                    blocked.push(format!("{name} has a merge conflict"));
                }
                if pull.review == "CHANGES_REQUESTED" {
                    blocked.push(format!("{name} has requested changes"));
                }
            }
            for gone in earlier.values().filter(|s| {
                s.project.eq_ignore_ascii_case(&status.name)
                    && !remote.pulls.iter().any(|p| p.number == s.number)
            }) {
                lines.push(format!("Merged or closed #{} {}", gone.number, gone.title));
            }
        } else {
            // Keep earlier pull requests in the record until GitHub answers again.
            pulls.extend(
                earlier
                    .values()
                    .filter(|s| s.project.eq_ignore_ascii_case(&status.name))
                    .map(|s| (*s).clone()),
            );
        }
        if let Some(e) = &status.error {
            blocked.push(format!("{}: GitHub could not be read ({e})", status.name));
        }
        let worked = sessions
            .get(&key)
            .map(|rows| {
                let mut rows = rows
                    .iter()
                    .filter(|r| parse_time(&r.last_active) >= since)
                    .collect::<Vec<_>>();
                rows.sort_by_key(|r| std::cmp::Reverse(parse_time(&r.last_active)));
                rows
            })
            .unwrap_or_default();
        if !worked.is_empty() {
            let mut harnesses: Vec<(String, usize)> = vec![];
            for row in &worked {
                match harnesses.iter_mut().find(|(h, _)| *h == row.harness) {
                    Some((_, n)) => *n += 1,
                    None => harnesses.push((row.harness.clone(), 1)),
                }
            }
            lines.push(format!(
                "{} ({}): {}",
                plural(worked.len(), "harness session", "harness sessions"),
                harnesses
                    .iter()
                    .map(|(h, n)| format!("{h} {n}"))
                    .collect::<Vec<_>>()
                    .join(", "),
                worked
                    .iter()
                    .take(3)
                    .map(|r| crate::project_status::display_title(r))
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
        }
        if lines.is_empty() {
            quiet.push(status.name.clone());
        } else {
            moved += &format!("### {}\n\n", status.name);
            moved += &lines.iter().map(|l| format!("- {l}\n")).collect::<String>();
            moved += "\n";
        }
    }
    let mut text = format!(
        "# Portfolio report · {}\n\nSince {}.\n\n",
        local_date(now, offset),
        if previous.is_some() {
            "the last report"
        } else {
            "24 hours ago"
        }
    );
    if !suggestions.headroom.is_empty() {
        text += &format!(
            "Allowance (m-dash): {}.\n\n",
            suggestions
                .headroom
                .iter()
                .map(|h| format!("{} {:.0}% left", h.harness, h.remaining_percent))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    text += "## What moved\n\n";
    if moved.is_empty() {
        text += "Nothing moved in the tracked projects.\n\n";
    }
    text += &moved;
    if !quiet.is_empty() {
        text += &format!("Quiet: {}.\n\n", quiet.join(", "));
    }
    text += &format!(
        "## Dispatched PRs\n\n{}\n\n",
        crate::dispatch::PrRollup::since(dispatched, since)
    );
    text += "## Blocked\n\n";
    if blocked.is_empty() {
        text += "Nothing is blocked.\n\n";
    }
    text += &blocked
        .iter()
        .map(|b| format!("- {b}\n"))
        .collect::<String>();
    if !blocked.is_empty() {
        text += "\n";
    }
    text += "## Next\n\n";
    if suggestions.suggestions.is_empty() {
        text += "Nothing to suggest.\n";
    }
    for (n, s) in suggestions
        .suggestions
        .iter()
        .take(TOP_SUGGESTIONS)
        .enumerate()
    {
        text += &format!(
            "{}. **{}**: {} ({}{})\n",
            n + 1,
            s.project,
            s.work.task,
            s.harness,
            if s.review_first {
                ", start with a review"
            } else {
                ""
            }
        );
    }
    (text, since, pulls)
}

// What only the owner can settle, first in the report: decisions with a recommended answer each
// (proposed charter changes, milestones met, at risk, stalled, drifting) and projects with no
// charter; on the owner's review day, the weekly steering review follows.
pub fn owner_input(
    projects: &Projects,
    statuses: &[ProjectStatus],
    preferences: &crate::suggestions::Preferences,
    now: i64,
    offset: &dyn Fn(i64) -> i32,
) -> Result<String> {
    let overview =
        crate::charters::overview(projects, statuses, preferences.focus_limit, vec![], now)?;
    let drafts = overview
        .entries
        .iter()
        .filter(|e| e.draft)
        .map(|e| e.repo.as_str())
        .collect::<Vec<_>>();
    let mut text =
        crate::steering::asks_markdown(&overview.asks, &drafts, crate::steering::REPORT_ASKS);
    let waiting = projects.work_orders(&["proposed"])?.len();
    if waiting > 0 {
        let line = format!(
            "- {} for your approval: Projects, or `tezcatl-cli projects orders`.\n",
            plural(waiting, "work order waits", "work orders wait")
        );
        text = if text.is_empty() {
            format!("## Decisions needed\n\n{line}\n")
        } else {
            format!("{}\n{line}\n", text.trim_end())
        };
    }
    if crate::steering::review_day(&preferences.review_day, now, offset) {
        text += &crate::steering::review(&overview, statuses);
    }
    Ok(text)
}

impl Projects {
    fn report_table(&self) -> Result<rusqlite::Connection> {
        let db = self.db()?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS reports(id INTEGER PRIMARY KEY AUTOINCREMENT,created INTEGER NOT NULL,since INTEGER NOT NULL,markdown TEXT NOT NULL,pulls TEXT NOT NULL);")?;
        Ok(db)
    }

    pub fn latest_report(&self) -> Result<Option<Report>> {
        let db = self.report_table()?;
        db.query_row(
            "SELECT id,created,since,markdown,pulls FROM reports ORDER BY id DESC LIMIT 1",
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?
        .map(|(id, created, since, markdown, pulls)| {
            Ok(Report {
                id,
                created,
                since,
                markdown,
                pulls: serde_json::from_str(&pulls).map_err(error)?,
            })
        })
        .transpose()
    }

    pub fn save_report(
        &self,
        created: i64,
        since: i64,
        markdown: &str,
        pulls: &[SeenPull],
    ) -> Result<Report> {
        let db = self.report_table()?;
        db.execute(
            "INSERT INTO reports(created,since,markdown,pulls) VALUES(?1,?2,?3,?4)",
            params![
                created,
                since,
                markdown,
                serde_json::to_string(pulls).map_err(error)?
            ],
        )?;
        Ok(Report {
            id: db.last_insert_rowid(),
            created,
            since,
            markdown: markdown.into(),
            pulls: pulls.to_vec(),
        })
    }
}

// Whether the latest report already covers this morning.
pub fn current(latest: Option<&Report>, now: i64, hour: u32, offset: &dyn Fn(i64) -> i32) -> bool {
    latest.is_some_and(|r| r.created >= morning(now, hour, offset))
}

// Today's report, made now when none covers this morning yet or when `new` asks for one. A fresh
// report asks GitHub again for every project. Returns the report and whether it was just made.
#[allow(clippy::too_many_arguments)]
pub fn ensure(
    data: &Path,
    projects: &Projects,
    rows: &[CatalogSession],
    github: std::result::Result<&dyn crate::project_status::GitHubStatus, String>,
    new: bool,
    now: i64,
    origin: &dyn Fn(&Path) -> crate::project_status::Origin,
    offset: &dyn Fn(i64) -> i32,
) -> Result<(Report, bool)> {
    let (preferences, _, _) = crate::suggestions::preferences(data);
    let latest = projects.latest_report()?;
    if !new
        && current(
            latest.as_ref(),
            now,
            preferences.morning_report_hour,
            offset,
        )
    {
        if let Some(report) = latest {
            return Ok((report, false));
        }
    }
    let statuses = projects.status(github, rows, true, None, now, origin)?;
    let suggestions = projects.suggest_and_draft(data, &statuses, now)?;
    let tracked = projects.tracked()?;
    let (markdown, since, pulls) = compose(
        &statuses,
        &tracked,
        rows,
        &suggestions,
        &projects.dispatched_prs()?,
        latest.as_ref(),
        now,
        &preferences.project_checkouts,
        origin,
        offset,
    );
    let input = owner_input(projects, &statuses, &preferences, now, offset)?;
    let markdown = markdown.replacen("## What moved", &format!("{input}## What moved"), 1);
    Ok((projects.save_report(now, since, &markdown, &pulls)?, true))
}
