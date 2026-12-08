// What to work on next in each tracked project, and which harness to run it in. Work comes from
// the project's status (pull requests needing attention, the handoff's next action, issues labelled
// ready); the harness from soft, editable signals: allowance headroom read from m-dash, a fresh
// perspective after a long run in one harness, and a default. Every suggestion says why.
use crate::{
    project_status::{Issue, ProjectStatus, Pull},
    redaction::Redactor,
    vault::{Directory, Error},
};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Error>;
pub const PREFERENCES: &str = "routing.toml";
pub(crate) const DEFAULT_LOW_HEADROOM_PERCENT: f64 = 20.0;
// m-dash readings older than this are reported as stale and weigh less.
const HEADROOM_STALE_SECS: u64 = 30 * 60;
const MDASH_SNAPSHOT_LIMIT: i64 = 1024 * 1024;
const MDASH_LATEST_ACCOUNTS: usize = 128;
const MDASH_ACCOUNT_LIMIT: i64 = 1024;
const MDASH_EVENT_LIMIT: i64 = 100_000;
const DAY_SECS: u64 = 86_400;
const EXPIRING_MIN_PERCENT: f64 = 70.0;
const EXPIRING_SOON_SECS: u64 = 2 * 60 * 60;

fn error(e: impl ToString) -> Error {
    Error {
        kind: "suggestions",
        message: e.to_string(),
    }
}

const DEFAULT_PREFERENCES: &str = r#"# How Tezcatl suggests a harness for the next piece of work. Every value is optional;
# delete one to use its default. Nothing here is a hard rule: suggestions explain their reasons.

# The harnesses to choose between, as Tezcatl names them (e.g. "Codex", "Claude Code", "Antigravity").
harnesses = ["Codex", "Claude Code"]

# Used when nothing else decides.
default = "Codex"

# After this many main chats in a row on one project in the same harness, suggest the other one
# and starting with a review of the recent work. 0 turns this off.
fresh_after_sessions = 3

# A harness whose remaining allowance (from m-dash) is below this percentage is avoided.
low_headroom_percent = 20

# The portfolio report is made the first time anything asks for it after this local hour each day.
morning_report_hour = 6

# At most this many projects can be in the focus tier at once.
focus_limit = 3

# Absolute local checkout paths whose Git origins can be used to match project sessions.
project_checkouts = []

# The morning report on this day carries the weekly steering review. "" turns it off.
review_day = "Monday"

# Where project plans (your intent for each project) are kept. "local" keeps them on this computer
# only. To back them up to a private GitHub repository through the GitHub CLI, name it instead
# ("you/portfolio"), or delete the line to use <your GitHub login>/portfolio, created on first use.
portfolio_repo = "local"

# m-dash's usage database. Leave unset to use m-dash's own data folder on this computer.
# mdash_database = "C:\\Users\\you\\AppData\\Local\\net.chuckdudley.mdash\\usage.sqlite"
"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preferences {
    pub harnesses: Vec<String>,
    pub default: String,
    pub fresh_after_sessions: usize,
    pub low_headroom_percent: f64,
    pub mdash_database: Option<PathBuf>,
    pub morning_report_hour: u32,
    pub focus_limit: usize,
    pub project_checkouts: Vec<PathBuf>,
    // Only omission from a successfully parsed file selects the default GitHub repository.
    #[serde(default)]
    pub portfolio_repo: Option<String>,
    pub review_day: String,
    #[serde(skip)]
    pub load_error: Option<String>,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            harnesses: vec!["Codex".into(), "Claude Code".into()],
            default: "Codex".into(),
            fresh_after_sessions: 3,
            low_headroom_percent: DEFAULT_LOW_HEADROOM_PERCENT,
            mdash_database: None,
            morning_report_hour: 6,
            focus_limit: 3,
            project_checkouts: vec![],
            portfolio_repo: Some("local".into()),
            review_day: "Monday".into(),
            load_error: None,
        }
    }
}

fn read_routing(data: &Path, path: &Path) -> io::Result<String> {
    match std::fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // A partially written default file could look like an intentional remote opt-in.
            let mut file = tempfile::NamedTempFile::new_in(data)?;
            file.write_all(DEFAULT_PREFERENCES.as_bytes())?;
            match file.persist_noclobber(path) {
                Ok(_) => Ok(DEFAULT_PREFERENCES.into()),
                Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
                    std::fs::read_to_string(path)
                }
                Err(e) => Err(e.error),
            }
        }
        result => result,
    }
}

// Suggestion defaults remain usable when routing.toml cannot be loaded. Plan sync waits for it.
pub fn preferences(data: &Path) -> (Preferences, PathBuf, Option<String>) {
    let path = data.join(PREFERENCES);
    let text = read_routing(data, &path);
    parse_preferences(path, text)
}

pub(crate) fn read_only_preferences(data: &Path) -> (Preferences, PathBuf, Option<String>) {
    let path = data.join(PREFERENCES);
    match std::fs::read_to_string(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => (Preferences::default(), path, None),
        text => parse_preferences(path, text),
    }
}

fn parse_preferences(
    path: PathBuf,
    text: io::Result<String>,
) -> (Preferences, PathBuf, Option<String>) {
    let parsed = text
        .map_err(|e| e.to_string())
        .and_then(|text| toml::from_str::<Preferences>(&text).map_err(|e| e.message().to_owned()));
    match parsed {
        Ok(mut preferences) => {
            if preferences.harnesses.is_empty() {
                preferences.harnesses = Preferences::default().harnesses;
            }
            (preferences, path, None)
        }
        Err(reason) => {
            let message = format!("{} could not be read ({reason})", path.display());
            let notice =
                format!("{message}. Plan sync is paused. Suggestions are using the defaults.");
            let preferences = Preferences {
                load_error: Some(message),
                ..Preferences::default()
            };
            (preferences, path, Some(notice))
        }
    }
}

// What m-dash last saw of one harness's allowance.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Headroom {
    pub harness: String,
    // The tightest window's remaining percentage; 0 when a limit is reached.
    pub remaining_percent: f64,
    // That window's label and reset, as m-dash gives them.
    pub window: String,
    pub resets_at: Option<u64>,
    // Seconds since the epoch.
    pub observed_at: u64,
    pub stale: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pace_hint: Option<&'static str>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountPace {
    pub provider: &'static str,
    pub remaining_percent: Option<f64>,
    pub stale: bool,
    pub requests_7d: Option<u64>,
    pub tokens_7d: Option<u64>,
    pub cost_micros_7d: Option<u64>,
    pub requests_30d: Option<u64>,
    pub tokens_30d: Option<u64>,
    pub cost_micros_30d: Option<u64>,
    pub pace_label: Option<String>,
    #[serde(skip)]
    pub(crate) lasts_to_reset: Option<bool>,
    pub snapshot_tokens: bool,
    pub history_limited: bool,
}

// m-dash's default database: its Tauri local data folder on each platform.
pub fn mdash_default() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        crate::runner_process::home()
            .ok()
            .map(|h| h.join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                crate::runner_process::home()
                    .ok()
                    .map(|h| h.join(".local/share"))
            })
    };
    base.map(|b| b.join("net.chuckdudley.mdash").join("usage.sqlite"))
}

fn usage_provider(provider: &str) -> Option<&'static str> {
    match provider {
        "codex" => Some("Codex"),
        "claude" => Some("Claude Code"),
        "antigravity" | "gemini" | "google" | "google-gemini" => Some("Antigravity"),
        "openrouter" => Some("OpenRouter"),
        _ => None,
    }
}

fn open_mdash(database: &Path) -> Option<Connection> {
    #[cfg(windows)]
    if !matches!(database.components().next(), Some(std::path::Component::Prefix(prefix))
        if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
    {
        return None;
    }
    let name = database.file_name()?;
    let directory = Directory::open(database.parent()?).ok()?;
    directory.read_child(name).ok()?;
    // SQLite can open these files alongside the database.
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = name.to_os_string();
        sidecar.push(suffix);
        if directory
            .read_child(&sidecar)
            .is_err_and(|error| error.kind() != io::ErrorKind::NotFound)
        {
            return None;
        }
    }
    let db = Connection::open_with_flags(
        database,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .ok()?;
    let _ = db.busy_timeout(std::time::Duration::from_secs(2));
    Some(db)
}

// The newest reading with allowance windows still speaks for each harness.
pub fn read_mdash(database: &Path, now_secs: u64) -> Vec<Headroom> {
    let Some(db) = open_mdash(database) else {
        return vec![];
    };
    read_mdash_latest(&db, now_secs, |_, _, _| {})
        .into_iter()
        .map(|(room, _)| room)
        .collect()
}

fn read_mdash_latest(
    db: &Connection,
    now_secs: u64,
    mut account_snapshot: impl FnMut(Option<&str>, &'static str, &Value),
) -> Vec<(Headroom, Option<bool>)> {
    let query = |account: &str| {
        db.prepare(&format!(
            "SELECT observed_at, snapshot, {account} FROM latest
             WHERE length(CAST(snapshot AS BLOB)) <= ?1
             ORDER BY observed_at DESC, snapshot COLLATE BINARY"
        ))
    };
    let account_column = format!(
        "CASE WHEN length(CAST(account AS BLOB)) <= {MDASH_ACCOUNT_LIMIT} THEN account END"
    );
    let Ok(mut stmt) = query(&account_column).or_else(|_| query("NULL")) else {
        return vec![];
    };
    let Ok(rows) = stmt.query_map([MDASH_SNAPSHOT_LIMIT], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2).unwrap_or_default(),
        ))
    }) else {
        return vec![];
    };
    let mut found: Vec<(Headroom, Option<bool>)> = vec![];
    for (observed, snapshot, account) in rows.flatten() {
        let Ok(snapshot) = serde_json::from_str::<Value>(&snapshot) else {
            continue;
        };
        let Some(provider) = snapshot["provider"].as_str().and_then(usage_provider) else {
            continue;
        };
        let account = account
            .as_deref()
            .or_else(|| snapshot["accountId"].as_str())
            .filter(|id| !id.is_empty() && id.len() <= MDASH_ACCOUNT_LIMIT as usize);
        account_snapshot(account, provider, &snapshot);
        // OpenRouter tracks usage without allowance windows. For harnesses, the newest reading speaks.
        if provider == "OpenRouter" || found.iter().any(|(room, _)| room.harness == provider) {
            continue;
        }
        let tightest = snapshot["windows"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|w| {
                let remaining = if w["blocked"].as_bool() == Some(true) {
                    0.0
                } else {
                    w["remainingPercent"].as_f64()?
                };
                Some((remaining, w))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let Some((remaining, window)) = tightest else {
            continue;
        };
        let observed = observed.max(0) as u64;
        let resets_at = window["resetsAt"].as_u64();
        let stale = now_secs.saturating_sub(observed) > HEADROOM_STALE_SECS
            || resets_at.is_some_and(|reset| reset <= now_secs);
        let pace_hint = (!stale
            && remaining >= EXPIRING_MIN_PERCENT
            && resets_at
                .is_some_and(|reset| reset > now_secs && reset - now_secs <= EXPIRING_SOON_SECS))
        .then_some("Plenty of expiring allowance before reset");
        let remaining_percent = remaining.clamp(0.0, 100.0);
        let lasts_to_reset = (!stale && observed <= now_secs)
            .then_some(())
            .and_then(|()| {
                let duration = window["durationMins"].as_u64()?.checked_mul(60)?;
                let left = resets_at?.checked_sub(observed)?;
                let elapsed = duration.checked_sub(left)?;
                // Like m-dash's window-average forecast, wait for a tenth of the window to pass.
                (duration > 0 && elapsed >= duration.div_ceil(10))
                    .then(|| remaining_percent >= 100.0 * left as f64 / duration as f64)
            });
        found.push((
            Headroom {
                harness: provider.into(),
                remaining_percent,
                window: Redactor::default()
                    .mask_teleport(window["label"].as_str().unwrap_or_default())
                    .chars()
                    .take(80)
                    .collect(),
                resets_at,
                observed_at: observed,
                stale,
                pace_hint,
            },
            lasts_to_reset,
        ));
    }
    found
}

#[derive(Default)]
struct ObservedUsage {
    requests: u64,
    tokens: Option<u64>,
    cost_micros: Option<u64>,
}

fn add_observed(total: &mut Option<u64>, amount: Option<u64>) {
    if let Some(amount) = amount {
        *total = Some(total.unwrap_or_default().saturating_add(amount));
    }
}

struct AccountSnapshot {
    provider: &'static str,
    daily_tokens: [Option<u64>; 30],
    event_token_days: [bool; 30],
}

type ProviderUsage = BTreeMap<&'static str, [ObservedUsage; 2]>;

fn read_usage_events(
    db: &Connection,
    accounts: &mut BTreeMap<String, AccountSnapshot>,
    now: u64,
) -> Option<(ProviderUsage, bool)> {
    let mut schema = db
        .prepare("SELECT name FROM pragma_table_info('usage_events')")
        .ok()?;
    let present = schema
        .query_map([], |row| row.get::<_, String>(0))
        .ok()?
        .collect::<rusqlite::Result<Vec<_>>>()
        .ok()?;
    let metrics = [
        "input",
        "output",
        "cache_read",
        "cache_write",
        "cost_micros",
        "source",
        "surface",
    ]
    .map(|column| {
        if present.iter().any(|name| name.eq_ignore_ascii_case(column)) {
            column
        } else {
            "NULL"
        }
    })
    .join(", ");
    let mut stmt = db.prepare(&format!(
        "SELECT CASE WHEN length(CAST(account AS BLOB)) <= ?1 THEN account END, occurred_at, {metrics}
         FROM usage_events WHERE typeof(occurred_at) = 'integer' AND occurred_at BETWEEN ?2 AND ?3
         ORDER BY occurred_at DESC, rowid DESC LIMIT ?4"
    )).ok()?;
    let week_start = now.saturating_sub(7 * DAY_SECS);
    let month_start = now.saturating_sub(30 * DAY_SECS);
    let mut rows = stmt
        .query([
            MDASH_ACCOUNT_LIMIT,
            i64::try_from(month_start).ok()?,
            i64::try_from(now).unwrap_or(i64::MAX),
            MDASH_EVENT_LIMIT + 1,
        ])
        .ok()?;
    let mut usage = ProviderUsage::new();
    'events: for _ in 0..MDASH_EVENT_LIMIT {
        let Some(row) = rows.next().ok()? else {
            return Some((usage, false));
        };
        let at = row.get::<_, i64>(1).ok()? as u64;
        let Ok(account) = row.get::<_, String>(0) else {
            continue;
        };
        let snapshot = accounts.get_mut(&account);
        let provider = match &snapshot {
            Some(snapshot) => Some(snapshot.provider),
            None => usage_provider(account.split(':').next().unwrap_or_default()).or_else(|| {
                let is_text = |column: usize, value: &[u8]| {
                    matches!(row.get_ref(column), Ok(rusqlite::types::ValueRef::Text(bytes)) if bytes == value)
                };
                // Codex IDs can be opaque, including for events relayed from another device.
                (is_text(7, b"codex_rollout") || is_text(8, b"codex")).then_some("Codex")
            }),
        };
        let Some(provider) = provider else {
            continue;
        };
        // m-dash counts cache tokens separately and includes reasoning in output.
        let mut tokens = None;
        for column in 2..6 {
            match row.get::<_, Option<i64>>(column) {
                Ok(Some(amount)) if amount >= 0 => add_observed(&mut tokens, Some(amount as u64)),
                Ok(None) => (),
                _ => continue 'events,
            }
        }
        let cost = row
            .get::<_, i64>(6)
            .ok()
            .and_then(|amount| u64::try_from(amount).ok());
        let age_in_days = (now / DAY_SECS - at / DAY_SECS) as usize;
        if let Some(observed) =
            snapshot.and_then(|snapshot| snapshot.event_token_days.get_mut(age_in_days))
        {
            *observed |= tokens.is_some();
        }
        let [week, month] = usage.entry(provider).or_default();
        for totals in std::iter::once(month).chain((at >= week_start).then_some(week)) {
            totals.requests = totals.requests.saturating_add(1);
            add_observed(&mut totals.tokens, tokens);
            add_observed(&mut totals.cost_micros, cost);
        }
    }
    Some((usage, rows.next().ok()?.is_some()))
}

fn daily_tokens(snapshot: &Value, now: u64) -> [Option<u64>; 30] {
    let mut tokens = [None; 30];
    let days = snapshot["dailyUsage"].as_array().into_iter().flatten();
    for day in days {
        let date = day["date"]
            .as_str()
            .and_then(|date| chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok());
        let Some(at) = date
            .and_then(|date| date.and_hms_opt(0, 0, 0))
            .and_then(|time| u64::try_from(time.and_utc().timestamp()).ok())
        else {
            continue;
        };
        let Some(age) = (now / DAY_SECS).checked_sub(at / DAY_SECS) else {
            continue;
        };
        if age < 30 {
            add_observed(&mut tokens[age as usize], day["tokens"].as_u64());
        }
    }
    tokens
}

/// Read headroom and provider rollups from the same read-only m-dash snapshot.
pub fn read_mdash_pace(database: &Path, now_secs: u64) -> (Vec<Headroom>, Vec<AccountPace>) {
    let Some(mut db) = open_mdash(database) else {
        return (vec![], vec![]);
    };
    let Ok(db) = db.transaction() else {
        return (vec![], vec![]);
    };
    let mut accounts = BTreeMap::new();
    let mut accounts_limited = false;
    let readings = read_mdash_latest(&db, now_secs, |account, provider, snapshot| {
        if let Some(id) = account {
            if accounts.len() >= MDASH_LATEST_ACCOUNTS {
                accounts_limited = true;
                return;
            }
            accounts
                .entry(id.to_owned())
                .or_insert_with(|| AccountSnapshot {
                    provider,
                    daily_tokens: daily_tokens(snapshot, now_secs),
                    event_token_days: [false; 30],
                });
        }
    });
    let events = read_usage_events(&db, &mut accounts, now_secs);
    let mut daily = BTreeMap::<_, [Option<u64>; 2]>::new();
    // Daily buckets fill days with no event tokens for the same account.
    for snapshot in accounts.into_values() {
        let [week, month] = daily.entry(snapshot.provider).or_default();
        for (age, (amount, observed)) in snapshot
            .daily_tokens
            .into_iter()
            .zip(snapshot.event_token_days)
            .enumerate()
        {
            if events.is_some() && observed {
                continue;
            }
            add_observed(month, amount);
            if age < 7 {
                add_observed(week, amount);
            }
        }
    }
    let (mut usage, history_limited) = events.unwrap_or_default();
    let pace = ["Claude Code", "Codex", "Antigravity", "OpenRouter"]
        .into_iter()
        .filter_map(|provider| {
            let reading = readings.iter().find(|(room, _)| room.harness == provider);
            let room = reading.map(|(room, _)| room);
            let [week, month] = usage.remove(provider).unwrap_or_default();
            let [daily_week, daily_month] = daily.remove(provider).unwrap_or_default();
            let snapshot_tokens = daily_month.is_some();
            let mut tokens_7d = week
                .tokens
                .or((week.requests == 0 && month.tokens.is_some()).then_some(0));
            let mut tokens_30d = month.tokens;
            add_observed(&mut tokens_7d, daily_week);
            add_observed(&mut tokens_30d, daily_month);
            if room.is_none() && month.requests == 0 && !snapshot_tokens {
                return None;
            }
            let pace_label = room.filter(|room| !room.stale).and_then(|room| {
                room.pace_hint.map(str::to_owned).or_else(|| {
                    let seconds = room.resets_at?.checked_sub(now_secs)?;
                    (seconds > 0).then(|| {
                        format!(
                            "{:.1}% allowance per hour until reset",
                            room.remaining_percent * 3_600.0 / seconds as f64
                        )
                    })
                })
            });
            Some(AccountPace {
                provider,
                remaining_percent: room.map(|room| room.remaining_percent),
                stale: room.is_some_and(|room| room.stale),
                requests_7d: (month.requests > 0).then_some(week.requests),
                tokens_7d,
                cost_micros_7d: week.cost_micros,
                requests_30d: (month.requests > 0).then_some(month.requests),
                tokens_30d,
                cost_micros_30d: month.cost_micros,
                pace_label,
                lasts_to_reset: reading.and_then(|(_, lasts)| *lasts),
                snapshot_tokens,
                history_limited: accounts_limited || history_limited,
            })
        })
        .collect();
    (readings.into_iter().map(|(room, _)| room).collect(), pace)
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Work {
    pub task: String,
    pub reason: String,
    pub url: Option<String>,
    // fix-checks, resolve-conflict, address-review, merge, handoff, issue, continue-draft, plan
    pub kind: String,
    pub priority: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    pub project: String,
    pub work: Work,
    pub alternatives: Vec<Work>,
    pub harness: String,
    pub harness_reasons: Vec<String>,
    pub review_first: bool,
    // A starting prompt for the suggested harness.
    pub prompt: String,
    // Urgency weighed by the owner's intent; suggestions are ordered by it.
    pub score: f64,
    // Why the owner's intent moved it: tier and rank, the milestone, a stalled focus project.
    pub intent: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Suggestions {
    pub suggestions: Vec<Suggestion>,
    pub headroom: Vec<Headroom>,
    pub preferences: String,
    pub notices: Vec<String>,
}

fn pull_work(pull: &Pull) -> Option<Work> {
    let work = |kind: &str, priority, task: String, reason: &str| Work {
        task,
        reason: reason.into(),
        url: Some(pull.url.clone()),
        kind: kind.into(),
        priority,
    };
    let name = format!("#{} {}", pull.number, pull.title);
    Some(if pull.checks == "failing" {
        work(
            "fix-checks",
            100,
            format!("Fix the failing checks on {name}"),
            "An open pull request is red.",
        )
    } else if pull.mergeable == "CONFLICTING" {
        work(
            "resolve-conflict",
            90,
            format!("Resolve the merge conflict on {name}"),
            "An open pull request no longer merges.",
        )
    } else if pull.review == "CHANGES_REQUESTED" {
        work(
            "address-review",
            80,
            format!("Address the requested changes on {name}"),
            "A reviewer asked for changes.",
        )
    } else if !pull.draft && pull.checks != "pending" {
        work(
            "merge",
            70,
            format!("Review and merge {name}"),
            if pull.review == "APPROVED" {
                "It is approved and its checks are done."
            } else {
                "It is ready for review and its checks are done."
            },
        )
    } else if pull.draft {
        work(
            "continue-draft",
            40,
            format!("Finish the draft {name}"),
            "Work in progress is waiting.",
        )
    } else {
        return None;
    })
}

fn issue_work(issue: &Issue, ready: bool) -> Work {
    Work {
        task: format!("#{} {}", issue.number, issue.title),
        reason: if ready {
            "The issue is labelled ready.".into()
        } else {
            "The most recently updated open issue.".into()
        },
        url: Some(issue.url.clone()),
        kind: "issue".into(),
        priority: if ready { 50 } else { 20 },
    }
}

// Candidate work for one project, best first.
pub fn candidates(status: &ProjectStatus) -> Vec<Work> {
    if status.archived {
        return vec![];
    }
    let remote = &status.remote;
    let mut work = remote
        .pulls
        .iter()
        .filter_map(pull_work)
        .collect::<Vec<_>>();
    if let Some((document, next)) = remote
        .documents
        .iter()
        .find_map(|d| d.next.as_ref().map(|n| (d, n)))
    {
        work.push(Work {
            task: next.clone(),
            reason: format!("The next action in {}.", document.path),
            url: Some(format!(
                "{}/blob/HEAD/{}",
                status.url.trim_end_matches('/'),
                document.path
            )),
            kind: "handoff".into(),
            priority: 60,
        });
    }
    // Lowest numbers first among ready issues: usually the earliest planned slice.
    let mut ready = remote
        .issues
        .iter()
        .filter(|i| i.ready())
        .collect::<Vec<_>>();
    ready.sort_by_key(|i| i.number);
    work.extend(ready.iter().take(3).map(|i| issue_work(i, true)));
    if work.is_empty() {
        let mut other = remote
            .issues
            .iter()
            .filter(|i| !i.blocked)
            .collect::<Vec<_>>();
        other.sort_by(|a, b| b.updated.cmp(&a.updated));
        work.extend(other.first().map(|i| issue_work(i, false)));
    }
    if work.is_empty() && status.fetched.is_some() {
        work.push(Work {
            task: "Write the next plan: nothing is queued".into(),
            reason: "No open pull requests, ready issues or handoff next action.".into(),
            url: Some(status.url.clone()),
            kind: "plan".into(),
            priority: 10,
        });
    }
    work.sort_by_key(|w| std::cmp::Reverse(w.priority));
    work
}

// m-dash's window label as words: "5h" is the 5-hour allowance, "Weekly" the weekly one.
fn allowance(window: &str) -> String {
    let window = window.trim();
    if window.is_empty() {
        return "tightest".into();
    }
    match window
        .strip_suffix(['h', 'H'])
        .and_then(|n| n.parse::<u32>().ok())
    {
        Some(hours) => format!("{hours}-hour"),
        None => match window
            .strip_suffix(['d', 'D'])
            .and_then(|n| n.parse::<u32>().ok())
        {
            Some(7) => "weekly".into(),
            Some(days) => format!("{days}-day"),
            None => window.to_lowercase(),
        },
    }
}

// Picks a harness for one project's work and says why.
pub fn choose_harness(
    status: &ProjectStatus,
    work: &Work,
    headroom: &[Headroom],
    preferences: &Preferences,
) -> (String, Vec<String>, bool) {
    let harnesses = &preferences.harnesses;
    let mut scores = vec![0.0_f64; harnesses.len()];
    let mut reasons: Vec<Vec<String>> = vec![vec![]; harnesses.len()];
    let index = |name: &str| harnesses.iter().position(|h| h.eq_ignore_ascii_case(name));
    if let Some(i) = index(&preferences.default) {
        scores[i] += 1.0;
        reasons[i].push("your default".into());
    }
    for (i, harness) in harnesses.iter().enumerate() {
        let Some(room) = headroom
            .iter()
            .find(|h| h.harness.eq_ignore_ascii_case(harness))
        else {
            continue;
        };
        let weight = if room.stale { 0.5 } else { 1.0 };
        let stale = if room.stale {
            ", last reading is old"
        } else {
            ""
        };
        if room.remaining_percent < preferences.low_headroom_percent {
            scores[i] -= 6.0 * weight;
        } else {
            scores[i] += room.remaining_percent / 50.0 * weight;
        }
        reasons[i].push(format!(
            "{:.0}% of its {} allowance left{stale}",
            room.remaining_percent,
            allowance(&room.window),
        ));
        if let Some(hint) = room
            .pace_hint
            .filter(|_| !room.stale && room.remaining_percent >= preferences.low_headroom_percent)
        {
            scores[i] += 1.0;
            reasons[i].push(hint.into());
        }
    }
    let mut review_first = false;
    if let Some((last, run)) = &status.sessions.streak {
        if let Some(i) = index(last) {
            let fresh = preferences.fresh_after_sessions;
            if fresh > 0 && *run >= fresh && harnesses.len() > 1 {
                review_first = true;
                for (j, reason) in reasons.iter_mut().enumerate() {
                    if j != i {
                        scores[j] += 3.0;
                        reason.push(format!(
                            "fresh perspective after {run} {last} sessions in a row"
                        ));
                    }
                }
            } else if work.kind == "merge" && harnesses.len() > 1 {
                // A different harness reviews what the last one wrote.
                for (j, reason) in reasons.iter_mut().enumerate() {
                    if j != i {
                        scores[j] += 1.5;
                        reason.push(format!("a second opinion on {last}'s recent work"));
                    }
                }
            }
        }
    }
    let best = (0..harnesses.len())
        .max_by(|a, b| scores[*a].total_cmp(&scores[*b]).then(b.cmp(a)))
        .unwrap_or(0);
    let mut why = std::mem::take(&mut reasons[best]);
    for (j, harness) in harnesses.iter().enumerate() {
        if j != best {
            if let Some(low) = headroom.iter().find(|h| {
                h.harness.eq_ignore_ascii_case(harness)
                    && h.remaining_percent < preferences.low_headroom_percent
            }) {
                why.push(format!(
                    "{harness} is low ({:.0}% left)",
                    low.remaining_percent
                ));
            }
        }
    }
    (harnesses[best].clone(), why, review_first)
}

pub fn prompt(status: &ProjectStatus, work: &Work, review_first: bool) -> String {
    let mut text = format!(
        "In {} ({}): {}.",
        status.name,
        status.url,
        work.task.trim_end_matches('.')
    );
    text += &format!(" {}", work.reason);
    if let Some(url) = &work.url {
        if work.kind != "plan" {
            text += &format!(" See {url}.");
        }
    }
    if let Some(document) = status.remote.documents.first() {
        text += &format!(" Read {} first for the current state.", document.path);
    }
    if review_first {
        text += " Start with a review of the recent work on this project and note what you find for your final report before you start.";
    }
    text
}

// `charters` holds the owner's confirmed charters by lower-cased repository name; work on a
// project without one keeps its plain urgency.
pub fn suggest(
    statuses: &[ProjectStatus],
    charters: &std::collections::HashMap<String, crate::charters::Charter>,
    headroom: Vec<Headroom>,
    preferences: &Preferences,
    preferences_path: &Path,
    mut notices: Vec<String>,
    now: i64,
) -> Suggestions {
    let mut suggestions = statuses
        .iter()
        .filter_map(|status| {
            let charter = charters.get(&status.name.to_lowercase());
            let briefing = charter.map(|c| crate::briefing::brief(c, status, now));
            let mut work = candidates(status)
                .into_iter()
                .filter_map(|w| {
                    crate::steering::weigh(&w, charter, briefing.as_ref())
                        .map(|weighed| (w, weighed))
                })
                .collect::<Vec<_>>();
            if work.is_empty() {
                return None;
            }
            work.sort_by(|a, b| b.1.score.total_cmp(&a.1.score));
            let (first, weighed) = work.remove(0);
            let work = work.into_iter().map(|(w, _)| w).collect::<Vec<_>>();
            let (harness, harness_reasons, review_first) =
                choose_harness(status, &first, &headroom, preferences);
            Some((
                status.sessions.recent,
                Suggestion {
                    project: status.name.clone(),
                    prompt: prompt(status, &first, review_first),
                    work: first,
                    alternatives: work.into_iter().take(2).collect(),
                    harness,
                    harness_reasons,
                    review_first,
                    score: weighed.score,
                    intent: weighed.reasons,
                },
            ))
        })
        .collect::<Vec<_>>();
    // Most pressing for the owner first; among equals, projects with recent momentum.
    suggestions.sort_by(|a, b| {
        b.1.score
            .total_cmp(&a.1.score)
            .then(b.0.cmp(&a.0))
            .then(a.1.project.cmp(&b.1.project))
    });
    if headroom.is_empty() {
        notices.push(
            "No m-dash usage readings found; harness suggestions ignore allowance headroom.".into(),
        );
    }
    Suggestions {
        suggestions: suggestions.into_iter().map(|(_, s)| s).collect(),
        headroom,
        preferences: preferences_path.display().to_string(),
        notices,
    }
}

pub fn markdown(suggestions: &Suggestions) -> String {
    let mut text = String::from("# Suggested next work\n\n");
    for notice in &suggestions.notices {
        text += &format!("{notice}\n\n");
    }
    if !suggestions.headroom.is_empty() {
        text += "Allowance (m-dash): ";
        text += &suggestions
            .headroom
            .iter()
            .map(|h| {
                format!(
                    "{} {:.0}% left{}",
                    h.harness,
                    h.remaining_percent,
                    if h.stale { " (old reading)" } else { "" }
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        text += "\n\n";
    }
    if suggestions.suggestions.is_empty() {
        text += "Nothing to suggest yet: track projects and check their status first.\n";
    }
    for (n, s) in suggestions.suggestions.iter().enumerate() {
        text += &format!(
            "{}. **{}**: {}\n   - Why: {}{}\n   - Where: {}{}{}\n   - Prompt: {}\n",
            n + 1,
            s.project,
            s.work.task,
            s.work.reason,
            if s.intent.is_empty() {
                String::new()
            } else {
                format!(" Priority: {}.", s.intent.join("; "))
            },
            s.harness,
            if s.harness_reasons.is_empty() {
                String::new()
            } else {
                format!(" ({})", s.harness_reasons.join("; "))
            },
            if s.review_first {
                ", starting with a review"
            } else {
                ""
            },
            s.prompt
        );
        for alternative in &s.alternatives {
            text += &format!("   - Also: {} ({})\n", alternative.task, alternative.reason);
        }
    }
    text += &format!("\nRouting preferences: {}\n", suggestions.preferences);
    text
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

// Status plus headroom plus preferences, for the CLI, MCP and the app.
pub fn for_data(
    data: &Path,
    statuses: &[ProjectStatus],
    charters: &std::collections::HashMap<String, crate::charters::Charter>,
) -> Result<Suggestions> {
    if !data.is_dir() {
        return Err(error("Tezcatl has no data folder yet."));
    }
    let (preferences, path, notice) = preferences(data);
    let database = preferences.mdash_database.clone().or_else(mdash_default);
    let headroom = database
        .map(|db| read_mdash(&db, now_secs()))
        .unwrap_or_default();
    Ok(suggest(
        statuses,
        charters,
        headroom,
        &preferences,
        &path,
        notice.into_iter().collect(),
        now_secs() as i64 * 1000,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn google_provider_aliases_surface_only_fresh_allowance_about_to_expire() {
        let folder = tempfile::tempdir().unwrap();
        let database = folder.path().canonicalize().unwrap().join("usage.sqlite");
        let db = Connection::open(&database).unwrap();
        db.execute_batch("CREATE TABLE latest (observed_at INTEGER, snapshot TEXT);")
            .unwrap();
        let now = 10_000;
        for provider in ["antigravity", "gemini", "google", "google-gemini"] {
            db.execute("DELETE FROM latest", []).unwrap();
            db.execute(
                "INSERT INTO latest VALUES (?1,?2)",
                rusqlite::params![
                    now as i64 - 60,
                    json!({"provider":provider,"windows":[
                        {"label":"Gemini","remainingPercent":80,"resetsAt":now+600},
                        {"label":"Weekly","remainingPercent":90,"resetsAt":now+86_400}
                    ]})
                    .to_string()
                ],
            )
            .unwrap();
            let rooms = read_mdash(&database, now);
            assert_eq!(rooms.len(), 1, "{provider}");
            let room = &rooms[0];
            assert_eq!(room.harness, "Antigravity");
            assert_eq!(room.remaining_percent, 80.0);
            assert_eq!(room.resets_at, Some(now + 600));
            assert_eq!(
                room.pace_hint,
                Some("Plenty of expiring allowance before reset")
            );
            let codex = Headroom {
                harness: "Codex".into(),
                remaining_percent: 60.0,
                resets_at: None,
                pace_hint: None,
                ..room.clone()
            };
            let status = ProjectStatus {
                name: "me/example".into(),
                url: String::new(),
                description: String::new(),
                pushed_at: String::new(),
                archived: false,
                fetched: Some(now as i64 * 1000),
                error: None,
                remote: Default::default(),
                sessions: Default::default(),
            };
            let preferences = Preferences {
                harnesses: vec!["Codex".into(), "Antigravity".into()],
                ..Preferences::default()
            };
            let (harness, reasons, _) = choose_harness(
                &status,
                &candidates(&status)[0],
                &[codex, room.clone()],
                &preferences,
            );
            assert_eq!(harness, "Antigravity");
            assert!(reasons
                .iter()
                .any(|reason| reason == "Plenty of expiring allowance before reset"));
            assert!(read_mdash(&database, now + 600)[0].pace_hint.is_none());
            db.execute("UPDATE latest SET observed_at=?1", [now as i64 - 3_600])
                .unwrap();
            assert!(read_mdash(&database, now)[0].pace_hint.is_none());
        }
    }
}
