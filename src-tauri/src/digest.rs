// Agent work for Today in the app and as Markdown for the command line, MCP and clipboard:
// sessions that started or were last active in the chosen window, grouped by project,
// with the latest assistant message quoted rather than summarised.
use crate::{
    extraction::error,
    redaction::Redactor,
    sessions::{ActivityTotal, CatalogSession, Sessions},
    vault::Error,
};
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime};
use regex::Regex;
use serde::Serialize;
use std::{
    collections::{BTreeSet, HashMap},
    sync::LazyLock,
};

const ACTIVE_MS: i64 = 10 * 60_000;
const DAY_MS: i64 = 24 * 60 * 60_000;
// Agent worktrees belong to their repository: Claude Code uses `<repo>/.claude/worktrees/<name>`,
// Codex `.codex/worktrees/<id>/<repo>`.
static CLAUDE_WORKTREE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(.*?)[\\/]\.claude[\\/]worktrees[\\/][^\\/]+(?:[\\/].*)?$")
        .expect("valid pattern")
});
static CODEX_WORKTREE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[\\/]\.codex[\\/]worktrees[\\/][^\\/]+[\\/]([^\\/]+)$").expect("valid pattern")
});

pub enum Period {
    Today,
    Yesterday,
    Last24,
    Last7Days,
    Day(NaiveDate),
}

impl Period {
    pub fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "today" => Ok(Period::Today),
            "yesterday" => Ok(Period::Yesterday),
            "last24" => Ok(Period::Last24),
            "last7days" => Ok(Period::Last7Days),
            // Years outside 1970-9999 are refused: day arithmetic at chrono's limits panics.
            day => NaiveDate::parse_from_str(day, "%Y-%m-%d")
                .ok()
                .filter(|d| (1970..=9999).contains(&chrono::Datelike::year(d)))
                .map(Period::Day)
                .ok_or_else(|| {
                    error("--period takes today, yesterday, last24, last7days or a day as YYYY-MM-DD.")
                }),
        }
    }
}

pub struct Window {
    pub start: i64,
    pub end: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    #[serde(flatten)]
    pub row: CatalogSession,
    pub active: bool,
    pub new_since_last_look: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub key: String,
    pub name: String,
    pub path: String,
    pub last_active: i64,
    pub sessions: Vec<Row>,
    pub workers: usize,
    pub approvals: usize,
    #[serde(skip)]
    harnesses: HashMap<String, HarnessActivity>,
}

#[derive(Default)]
struct HarnessActivity {
    last_active: i64,
    workers: usize,
    approvals: usize,
}

#[derive(Serialize)]
pub struct Today {
    // When the digest was made, for "today" and "yesterday" in times.
    #[serde(skip)]
    pub now: i64,
    pub heading: String,
    pub start: i64,
    pub end: i64,
    pub groups: Vec<Group>,
}

#[derive(Serialize)]
pub struct Timeline {
    #[serde(flatten)]
    digest: Today,
    repositories: Vec<RepositoryOption>,
    harnesses: BTreeSet<String>,
}

#[derive(Serialize)]
struct RepositoryOption {
    key: String,
    name: String,
    path: String,
}

impl Today {
    pub fn filtered(mut self, repo_filter: Option<&str>, harness_filter: Option<&str>) -> Self {
        if let Some(repo) = repo_filter {
            self.groups.retain(|group| group.key == repo);
        }
        if let Some(harness) = harness_filter {
            self.groups.retain_mut(|group| {
                let Some(activity) = group.harnesses.get(harness) else {
                    return false;
                };
                group
                    .sessions
                    .retain(|session| session.row.harness == harness);
                group.last_active = activity.last_active;
                group.workers = activity.workers;
                group.approvals = activity.approvals;
                true
            });
            self.groups
                .sort_by_key(|g| std::cmp::Reverse(g.last_active));
        }
        self
    }

    pub fn timeline(self, repo_filter: Option<&str>, harness_filter: Option<&str>) -> Timeline {
        // Offer the whole window's choices, even if the current selection has no matches.
        let mut repositories = self
            .groups
            .iter()
            .filter(|group| !group.key.is_empty())
            .map(|group| RepositoryOption {
                key: group.key.clone(),
                name: group.name.clone(),
                path: group.path.clone(),
            })
            .collect::<Vec<_>>();
        repositories.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.key.cmp(&b.key)));
        let harnesses = self
            .groups
            .iter()
            .flat_map(|group| group.harnesses.keys().cloned())
            .collect();
        Timeline {
            digest: self.filtered(repo_filter, harness_filter),
            repositories,
            harnesses,
        }
    }
}

type Offset<'a> = &'a dyn Fn(i64) -> i32;

pub(crate) fn local(millis: i64, offset: Offset) -> NaiveDateTime {
    let shifted = millis + offset(millis) as i64 * 60_000;
    DateTime::from_timestamp_millis(shifted)
        .unwrap_or_default()
        .naive_utc()
}

// The first UTC instant of the local date, including a skipped or repeated midnight.
fn midnight(day: NaiveDate, offset: Offset) -> i64 {
    let naive = day
        .and_hms_opt(0, 0, 0)
        .unwrap_or_default()
        .and_utc()
        .timestamp_millis();
    let before = naive - i64::from(offset(naive - DAY_MS)) * 60_000;
    let after = naive - i64::from(offset(naive + DAY_MS)) * 60_000;
    let (mut first, mut last) = (before.min(after), before.max(after));
    if first == last || local(first, offset).date() == day {
        return first;
    }
    while first < last {
        let mid = first + (last - first) / 2;
        if local(mid, offset).date() < day {
            first = mid + 1;
        } else {
            last = mid;
        }
    }
    first
}

pub(crate) fn rolling_window(days: u32, now: i64, offset: Offset) -> Window {
    let days = i64::from(days.max(1));
    let today = local(now, offset).date();
    Window {
        start: midnight(today - Duration::days(days - 1), offset),
        end: midnight(today + Duration::days(1), offset),
    }
}

pub fn window(period: &Period, now: i64, offset: Offset) -> Window {
    let today = local(now, offset).date();
    let (first, last) = match period {
        Period::Last24 => {
            return Window {
                start: now - DAY_MS,
                end: now,
            }
        }
        Period::Today => (today, today),
        Period::Yesterday => {
            let yesterday = today - Duration::days(1);
            (yesterday, yesterday)
        }
        Period::Last7Days => return rolling_window(7, now, offset),
        Period::Day(day) => (*day, *day),
    };
    Window {
        start: midnight(first, offset),
        end: midnight(last + Duration::days(1), offset),
    }
}

pub fn heading(period: &Period, window: &Window, offset: Offset) -> String {
    let start = local(window.start, offset);
    let date = start.format("%A, %B %-d, %Y");
    match period {
        Period::Last24 => format!(
            "Last 24 hours to {}",
            local(window.end, offset).format("%b %-d, %-I:%M %p")
        ),
        Period::Last7Days => format!(
            "Last 7 days · {} – {}",
            start.format("%b %-d, %Y"),
            local(window.end - 1, offset).format("%b %-d, %Y")
        ),
        Period::Today => format!("Today, {date}"),
        Period::Yesterday => format!("Yesterday, {date}"),
        Period::Day(_) => date.to_string(),
    }
}

pub fn parse_time(value: &str) -> i64 {
    DateTime::parse_from_rfc3339(value)
        .map(|t| t.timestamp_millis())
        .unwrap_or(0)
}

// Windows project folders compare case-insensitively, with either separator.
pub fn project_key(project: &str) -> String {
    project
        .trim()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase()
}

pub fn project_name(project: &str) -> String {
    project
        .split(['\\', '/'])
        .rfind(|part| !part.is_empty())
        .unwrap_or("Project unavailable")
        .to_string()
}

// The repository folder a session belongs to, following agent worktrees back to it where the path
// says so. A Codex worktree only names its repository, so it stays a separate path here.
pub fn project_root(project: &str) -> String {
    let path = project.trim().trim_end_matches(['\\', '/']);
    CLAUDE_WORKTREE
        .captures(path)
        .map(|c| c[1].to_string())
        .unwrap_or_else(|| path.to_string())
}

// Whether a session folder belongs to the project folder `target` (or a folder inside it). Claude
// worktrees count as their repository; a Codex worktree, which only names its repository, matches
// a project folder of that name.
pub fn same_project(session: &str, target: &str) -> bool {
    let root = project_root(session);
    let target = project_key(&project_root(target));
    let key = project_key(&root);
    match CODEX_WORKTREE.captures(&root) {
        Some(c) => project_name(&target).to_lowercase() == c[1].to_lowercase(),
        None => target == key || target.starts_with(&format!("{key}/")),
    }
}

// Sessions that started or were last active in the window, grouped by project. Worker and approval
// logs are counted with their project rather than listed.
// `last_look` marks sessions active after it as new.
pub fn groups(
    sessions: &[CatalogSession],
    window: &Window,
    now: i64,
    last_look: Option<i64>,
) -> Vec<Group> {
    let within = |time: i64| time >= window.start && time < window.end;
    let mut groups: Vec<Group> = Vec::new();
    let add = |groups: &mut Vec<Group>,
               key: String,
               row: &CatalogSession,
               path: &str,
               show_path: bool| {
        let last_active = parse_time(&row.last_active);
        let index = groups.iter().position(|g| g.key == key).unwrap_or_else(|| {
            groups.push(Group {
                key,
                name: String::new(),
                path: String::new(),
                last_active: 0,
                sessions: Vec::new(),
                workers: 0,
                approvals: 0,
                harnesses: HashMap::new(),
            });
            groups.len() - 1
        });
        let group = &mut groups[index];
        if show_path && last_active >= group.last_active {
            group.path = path.into();
            group.name = project_name(&Redactor::default().mask(path));
        }
        group.last_active = group.last_active.max(last_active);
        let activity = group.harnesses.entry(row.harness.clone()).or_default();
        activity.last_active = activity.last_active.max(last_active);
        match row.kind.as_str() {
            "worker" => {
                group.workers += 1;
                activity.workers += 1;
            }
            "approval" => {
                group.approvals += 1;
                activity.approvals += 1;
            }
            _ => group.sessions.push(Row {
                row: row.clone(),
                active: now - last_active < ACTIVE_MS,
                new_since_last_look: last_look.is_some_and(|look| last_active > look),
            }),
        }
    };
    let mut codex_worktrees = Vec::new();
    for row in sessions {
        let last_active = parse_time(&row.last_active);
        if last_active == 0 || !(within(last_active) || within(parse_time(&row.started))) {
            continue;
        }
        // A chat with no request and no reply (an interrupted /login, an opened-and-closed
        // window) has nothing to show.
        if row.kind == "main" && row.description.is_empty() && row.latest_message.is_empty() {
            continue;
        }
        let root = project_root(&row.project);
        match CODEX_WORKTREE.captures(&root).map(|c| c[1].to_string()) {
            Some(repository) => codex_worktrees.push((row, root, repository)),
            None => add(&mut groups, project_key(&root), row, &root, true),
        }
    }
    // A Codex worktree joins the only project with its repository's name, or stands alone.
    for (row, root, repository) in codex_worktrees {
        let matches = groups
            .iter()
            .filter(|g| project_name(&g.path).to_lowercase() == repository.to_lowercase())
            .map(|g| g.key.clone())
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [key] => add(&mut groups, key.clone(), row, &root, false),
            _ => add(
                &mut groups,
                format!("codex-worktree:{}", project_key(&root)),
                row,
                &root,
                true,
            ),
        }
    }
    for group in &mut groups {
        group
            .sessions
            .sort_by_key(|s| std::cmp::Reverse(parse_time(&s.row.last_active)));
    }
    groups.sort_by_key(|g| std::cmp::Reverse(g.last_active));
    groups
}

// The period's window, heading and project groups.
pub fn today(
    sessions: &[CatalogSession],
    period: &Period,
    now: i64,
    last_look: Option<i64>,
    offset: Offset,
) -> Today {
    let window = window(period, now, offset);
    Today {
        now,
        heading: heading(period, &window, offset),
        groups: groups(sessions, &window, now, last_look),
        start: window.start,
        end: window.end,
    }
}

// Activity, generated handoffs, packages and lessons all read Codex, Claude Code and Antigravity main chats.
pub fn has_activity(row: &CatalogSession) -> bool {
    matches!(
        row.harness.as_str(),
        "Codex" | "Claude Code" | "Antigravity"
    ) && row.kind == "main"
}

pub fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

pub fn compact_count(value: u64) -> String {
    match value {
        0..1000 => value.to_string(),
        1000..1_000_000 => format!("{:.1}k", value as f64 / 1000.0),
        _ => format!("{:.1}M", value as f64 / 1_000_000.0),
    }
}

fn counts_text(total: &ActivityTotal) -> String {
    let calls = plural(total.tool_calls, "tool call");
    match total.tokens {
        Some(tokens) => format!("{} tokens · {calls}", compact_count(tokens)),
        None => calls,
    }
}

// One-line literal text: no emphasis, links, HTML or leading block marker when pasted into Markdown.
pub fn literal(text: &str) -> String {
    static SPECIAL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\\`*_\[\]<>|]").expect("valid pattern"));
    static BLOCK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^([#>+-])").expect("valid pattern"));
    static ORDERED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(\d+)([.)])").expect("valid pattern"));
    let text = Redactor::default().mask(text);
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let escaped = SPECIAL.replace_all(&line, r"\$0");
    let escaped = BLOCK.replace(&escaped, r"\$1");
    ORDERED.replace(&escaped, r"$1\$2").into_owned()
}

// A session spanning local days shows both days.
fn time_range(row: &CatalogSession, now: i64, offset: Offset) -> String {
    let start = if row.started.is_empty() {
        &row.last_active
    } else {
        &row.started
    };
    crate::plain::time_range(parse_time(start), parse_time(&row.last_active), now, offset)
}

fn other_logs(workers: usize, approvals: usize) -> String {
    [(workers, "background run"), (approvals, "approval check")]
        .iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, noun)| plural(*count, noun))
        .collect::<Vec<_>>()
        .join(" and ")
}

pub(crate) fn indexed_work_log(sessions: &Sessions, today: &Today, offset: Offset) -> String {
    let ids = today
        .groups
        .iter()
        .flat_map(|g| &g.sessions)
        .filter(|s| has_activity(&s.row))
        .map(|s| s.row.id.clone())
        .collect::<Vec<_>>();
    let totals = sessions
        .activity_totals(&ids, Some(today.start), Some(today.end))
        .into_iter()
        .map(|total| (total.id.clone(), total))
        .collect();
    work_log(today, &totals, offset)
}

pub fn work_log(today: &Today, totals: &HashMap<String, ActivityTotal>, offset: Offset) -> String {
    let mut redactor = Redactor::default();
    let mut safe = |text: &str| literal(&redactor.mask_teleport(text));
    let (groups, heading) = (&today.groups, &today.heading);
    // Projects with only worker or approval logs (automation folders, review sandboxes) fold
    // into one line after the listed projects.
    let (listed, quiet): (Vec<&Group>, Vec<&Group>) =
        groups.iter().partition(|g| !g.sessions.is_empty());
    let shown = groups.iter().flat_map(|g| &g.sessions).collect::<Vec<_>>();
    let counting = shown
        .iter()
        .filter(|s| has_activity(&s.row))
        .collect::<Vec<_>>();
    let counted = counting
        .iter()
        .filter_map(|s| totals.get(&s.row.id))
        .collect::<Vec<_>>();
    let active = shown.iter().filter(|s| s.active).count();
    let mut summary = format!(
        "{} in {}",
        plural(shown.len(), "session"),
        plural(listed.len(), "project")
    );
    if active > 0 {
        summary += &format!(" · {active} active now");
    }
    if !counted.is_empty() {
        let tokens = counted.iter().filter_map(|t| t.tokens).sum::<u64>();
        let calls = counted.iter().map(|t| t.tool_calls).sum::<usize>();
        let partial = counted.len() < counting.len() || counted.iter().any(|t| t.tokens.is_none());
        summary += &format!(
            " · {} tokens · {}{}",
            compact_count(tokens),
            plural(calls, "tool call"),
            if partial { " (partial)" } else { "" }
        );
    }
    let mut lines = vec![
        format!("# Agent work · {}", safe(heading)),
        String::new(),
        summary,
        String::new(),
    ];
    for group in &listed {
        lines.push(format!("## {}", safe(&group.name)));
        lines.push(String::new());
        for session in &group.sessions {
            let row = &session.row;
            let counts = totals
                .get(&row.id)
                .map(|t| format!(" · {}", counts_text(t)))
                .unwrap_or_default();
            let active = if session.active { " · active now" } else { "" };
            lines.push(format!(
                "- **{}** · {} · {}{active}{counts}",
                safe(&row.title),
                safe(&row.harness),
                time_range(row, today.now, offset)
            ));
            if !row.latest_message.is_empty() {
                lines.push(format!("  > {}", safe(&row.latest_message)));
            }
        }
        let logs = other_logs(group.workers, group.approvals);
        if !logs.is_empty() {
            lines.push(format!("- Also {logs}"));
        }
        lines.push(String::new());
    }
    if !quiet.is_empty() {
        let logs = other_logs(
            quiet.iter().map(|g| g.workers).sum(),
            quiet.iter().map(|g| g.approvals).sum(),
        );
        lines.push(format!(
            "- Also {logs} in {}",
            plural(quiet.len(), "other project")
        ));
        lines.push(String::new());
    }
    let mut note =
        "_Quoted from indexed session text; these are not generated summaries.".to_string();
    if !counted.is_empty() {
        note += " Token and tool counts cover Codex, Claude Code and Antigravity main chats, for turns that started in this period; worker and subagent logs are not counted.";
    }
    lines.push(note + "_");
    lines.push(String::new());
    lines.join("\n")
}
