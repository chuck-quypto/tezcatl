// Where each project with a charter stands against its milestone: which done-when items have
// evidence, when it last moved, and the signals the owner cannot see across dozens of projects
// (milestone met, at risk, stalled, drifting). Deterministic: built from the project's status and
// charter only.

use crate::charters::Charter;
use crate::project_status::ProjectStatus;
use serde::Serialize;
use std::collections::HashSet;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
// A milestone whose target is this close and not met is at risk.
const AT_RISK_DAYS: i64 = 7;
// Recent work that touches none of the milestone's items, over this window, is drift.
const DRIFT_WINDOW_DAYS: i64 = 14;
const DRIFT_MIN_MERGED: usize = 3;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Evidence {
    pub what: String,
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub text: String,
    pub evidence: Option<Evidence>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Signal {
    // met, at-risk, stalled or drift
    pub kind: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Briefing {
    pub repo: String,
    pub tier: String,
    // met, at-risk, stalled, drifting, moving, quiet or no-milestone
    pub state: String,
    pub signals: Vec<Signal>,
    pub milestone: String,
    pub target: String,
    pub items: Vec<Item>,
    // When anything last happened: a push, a merge or a harness session.
    pub last_moved: Option<String>,
    pub idle_days: Option<i64>,
    pub recent_sessions: usize,
    pub open_pulls: usize,
    pub failing_pulls: usize,
    pub blocked_issues: usize,
    // The latest finished work and harness sessions, as short lines.
    pub latest: Vec<String>,
}

const STOP: [&str; 24] = [
    "with", "that", "this", "from", "have", "when", "each", "every", "into", "them", "they",
    "been", "will", "should", "their", "there", "than", "then", "which", "where", "while", "also",
    "only", "about",
];

// Significant words, cut to a short stem so "merges", "merged" and "merge" meet.
fn stems(text: &str) -> HashSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 4 && !STOP.contains(w))
        .map(|w| w.chars().take(5).collect())
        .collect()
}

fn references(text: &str) -> Vec<u64> {
    text.split('#')
        .skip(1)
        .filter_map(|rest| {
            let digits = rest
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>();
            digits.parse().ok()
        })
        .collect()
}

// The owner can tick an item off in the charter itself.
fn ticked(item: &str) -> Option<&str> {
    let item = item.trim();
    ["[x]", "[X]", "✓", "✔"]
        .iter()
        .find_map(|mark| item.strip_prefix(mark))
        .map(str::trim)
}

// Whether a piece of finished work speaks to a done-when item: it names the same issue or pull
// request, or shares most of the item's significant words (at least two).
pub fn speaks_to(item: &str, number: Option<u64>, text: &str) -> bool {
    let refs = references(item);
    if !refs.is_empty() {
        return number.is_some_and(|n| refs.contains(&n))
            || references(text).iter().any(|n| refs.contains(n));
    }
    let wanted = stems(item);
    if wanted.is_empty() {
        return false;
    }
    let shared = wanted.intersection(&stems(text)).count();
    shared >= 2 && shared * 2 >= wanted.len()
}

fn evidence(item: &str, status: &ProjectStatus) -> Option<Evidence> {
    if ticked(item).is_some() {
        return Some(Evidence {
            what: "ticked off in the charter".into(),
            url: None,
        });
    }
    let remote = &status.remote;
    if let Some(done) = remote
        .done
        .iter()
        .find(|d| speaks_to(item, Some(d.number), &d.title))
    {
        let what = if done.kind == "pull" {
            "merged"
        } else {
            "closed"
        };
        return Some(Evidence {
            what: format!("{what} #{}: {}", done.number, done.title),
            url: Some(done.url.clone()),
        });
    }
    if let Some(commit) = remote
        .commits
        .iter()
        .find(|c| speaks_to(item, None, c.message.lines().next().unwrap_or_default()))
    {
        return Some(Evidence {
            what: format!(
                "commit {}: {}",
                commit.sha.chars().take(7).collect::<String>(),
                commit.message.lines().next().unwrap_or_default()
            ),
            url: Some(format!(
                "{}/commit/{}",
                status.url.trim_end_matches('/'),
                commit.sha
            )),
        });
    }
    None
}

// How long a project may sit still before it counts as stalled, from the owner's attention
// setting, or from its tier when they have not said.
fn patience_days(charter: &Charter) -> Option<i64> {
    match charter.attention.as_str() {
        "daily" => Some(3),
        "weekly" => Some(10),
        "monthly" => Some(35),
        "only-when-blocked" => None,
        _ => match charter.tier.as_str() {
            "focus" => Some(7),
            "active" => Some(14),
            _ => None,
        },
    }
}

fn day(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| t.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

// Whole days from today (UTC) to a YYYY-MM-DD target: 0 on the day itself, negative once past.
fn days_left(target: &str, now: i64) -> Option<i64> {
    let target = chrono::NaiveDate::parse_from_str(target.trim(), "%Y-%m-%d").ok()?;
    let today = chrono::DateTime::from_timestamp_millis(now)?.date_naive();
    Some((target - today).num_days())
}

pub(crate) fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub fn brief(charter: &Charter, status: &ProjectStatus, now: i64) -> Briefing {
    let parse = crate::digest::parse_time;
    let remote = &status.remote;
    let items = charter
        .milestone
        .done_when
        .iter()
        .map(|text| Item {
            text: ticked(text)
                .or_else(|| text.trim().strip_prefix("[ ]").map(str::trim))
                .unwrap_or(text)
                .to_string(),
            evidence: evidence(text, status),
        })
        .collect::<Vec<_>>();
    let finished = items.iter().filter(|i| i.evidence.is_some()).count();

    let moved = [
        parse(&status.pushed_at),
        status
            .sessions
            .last_active
            .as_deref()
            .map(parse)
            .unwrap_or_default(),
        remote
            .done
            .first()
            .map(|d| parse(&d.at))
            .unwrap_or_default(),
    ]
    .into_iter()
    .max()
    .filter(|t| *t > 0);
    let idle_days = moved.map(|t| ((now - t) / DAY_MS).max(0));
    let merged_since = |days: i64| {
        remote
            .done
            .iter()
            .filter(|d| d.kind == "pull" && now - parse(&d.at) <= days * DAY_MS)
            .collect::<Vec<_>>()
    };

    let mut signals = vec![];
    let mut signal = |kind: &str, why: String| {
        signals.push(Signal {
            kind: kind.into(),
            why,
        })
    };
    let met = !items.is_empty() && finished == items.len();
    if met {
        signal(
            "met",
            format!(
                "every done-when item has evidence ({}), so the next milestone is due",
                plural(items.len(), "item", "items")
            ),
        );
    }
    // Some(Some(idle)) when idle past patience, Some(None) when nothing has ever been seen.
    let patience = patience_days(charter);
    let stalled = match (patience, idle_days) {
        (Some(patience), Some(idle)) if idle > patience => Some(Some(idle)),
        (Some(_), None) => Some(None),
        _ => None,
    };
    if !met {
        if let Some(left) = days_left(&charter.milestone.target, now) {
            let progress = if items.is_empty() {
                String::new()
            } else {
                format!(" with {finished} of {} done", items.len())
            };
            if left < 0 {
                signal(
                    "at-risk",
                    format!(
                        "the target {} has passed{progress}",
                        charter.milestone.target
                    ),
                );
            } else if left <= AT_RISK_DAYS {
                let when = if left == 0 {
                    "today".to_string()
                } else {
                    format!("in {}", plural(left as usize, "day", "days"))
                };
                signal("at-risk", format!("due {when}{progress}"));
            } else if stalled.is_some() {
                signal(
                    "at-risk",
                    format!(
                        "due {} but nothing is moving{progress}",
                        charter.milestone.target
                    ),
                );
            }
        }
    }
    if let Some(idle) = stalled {
        let why = match idle {
            None => "no changes or sessions found yet".to_string(),
            Some(idle) => format!(
                "no changes in {}. {}",
                plural(idle as usize, "day", "days"),
                if matches!(charter.attention.as_str(), "daily" | "weekly" | "monthly") {
                    format!("You asked to hear about it {}", charter.attention)
                } else {
                    format!(
                        "It has been left alone for over {} days",
                        patience.unwrap_or_default()
                    )
                }
            ),
        };
        signal("stalled", why);
    }
    match charter.tier.as_str() {
        "parked" | "done" => {
            let merged = merged_since(7).len();
            let mut parts = vec![];
            if status.sessions.recent > 0 {
                parts.push(plural(
                    status.sessions.recent,
                    "harness session",
                    "harness sessions",
                ));
            }
            if merged > 0 {
                parts.push(plural(
                    merged,
                    "merged pull request",
                    "merged pull requests",
                ));
            }
            if !parts.is_empty() {
                signal(
                    "drift",
                    format!(
                        "{} this week on a project you marked {}",
                        parts.join(" and "),
                        charter.tier
                    ),
                );
            }
        }
        "focus" | "active" if !items.is_empty() && !met => {
            // Only work merged since the milestone was set can drift from it. A milestone from
            // before `since` was recorded counts from the charter's last change.
            let set = match charter.milestone.since.as_str() {
                "" => charter.updated.as_str(),
                since => since,
            };
            let set = parse(&format!("{set}T00:00:00Z"));
            let merged = merged_since(DRIFT_WINDOW_DAYS)
                .into_iter()
                .filter(|d| set == 0 || parse(&d.at) >= set)
                .collect::<Vec<_>>();
            let toward = merged.iter().any(|d| {
                charter
                    .milestone
                    .done_when
                    .iter()
                    .any(|item| speaks_to(item, Some(d.number), &d.title))
            });
            if merged.len() >= DRIFT_MIN_MERGED && !toward {
                signal(
                    "drift",
                    format!(
                        "{} merged in {DRIFT_WINDOW_DAYS} days, none toward the milestone",
                        plural(merged.len(), "pull request", "pull requests")
                    ),
                );
            }
        }
        _ => {}
    }

    let has = |kind: &str| signals.iter().any(|s| s.kind == kind);
    let state = if has("met") {
        "met"
    } else if has("at-risk") {
        "at-risk"
    } else if has("stalled") {
        "stalled"
    } else if has("drift") {
        "drifting"
    } else if matches!(charter.tier.as_str(), "focus" | "active")
        && charter.milestone.name.is_empty()
        && items.is_empty()
    {
        "no-milestone"
    } else if idle_days.is_some_and(|d| d <= DRIFT_WINDOW_DAYS) {
        "moving"
    } else {
        "quiet"
    };

    let mut latest = remote
        .done
        .iter()
        .take(3)
        .map(|d| {
            format!(
                "{} {} #{}: {}",
                d.at.get(..10).unwrap_or(&d.at),
                if d.kind == "pull" { "merged" } else { "closed" },
                d.number,
                d.title
            )
        })
        .collect::<Vec<_>>();
    latest.extend(status.sessions.latest.iter().take(3).map(|s| {
        format!(
            "{} {}: {}",
            s.last_active.get(..10).unwrap_or(&s.last_active),
            s.harness,
            s.title
        )
    }));

    Briefing {
        repo: status.name.clone(),
        tier: charter.tier.clone(),
        state: state.into(),
        signals,
        milestone: charter.milestone.name.clone(),
        target: charter.milestone.target.clone(),
        items,
        last_moved: moved.map(day),
        idle_days,
        recent_sessions: status.sessions.recent,
        open_pulls: remote.pulls.len(),
        failing_pulls: remote
            .pulls
            .iter()
            .filter(|p| p.checks == "failing")
            .count(),
        blocked_issues: remote.issues.iter().filter(|i| i.blocked).count(),
        latest,
    }
}

pub fn state_words(state: &str) -> &'static str {
    match state {
        "met" => "milestone met",
        "at-risk" => "at risk",
        "stalled" => "stalled",
        "drift" | "drifting" => "drifting",
        "moving" => "moving",
        "no-milestone" => "no milestone set",
        _ => "quiet",
    }
}

pub fn markdown(briefing: &Briefing) -> String {
    let mut text = format!(
        "## {} ({}): {}\n\n",
        briefing.repo,
        briefing.tier,
        state_words(&briefing.state)
    );
    for s in &briefing.signals {
        text += &format!("- **{}**: {}.\n", state_words(&s.kind), s.why);
    }
    if !briefing.milestone.is_empty() || !briefing.items.is_empty() {
        let done = briefing
            .items
            .iter()
            .filter(|i| i.evidence.is_some())
            .count();
        text += &format!(
            "- Milestone: {}{}{}\n",
            if briefing.milestone.is_empty() {
                "(unnamed)"
            } else {
                &briefing.milestone
            },
            if briefing.target.is_empty() {
                String::new()
            } else {
                format!(", target {}", briefing.target)
            },
            if briefing.items.is_empty() {
                "; no done-when items yet".to_string()
            } else {
                format!("; {done} of {} done", briefing.items.len())
            }
        );
        for item in &briefing.items {
            text += &match &item.evidence {
                Some(e) => format!(
                    "  - [x] {} ({}{})\n",
                    item.text,
                    e.what,
                    e.url.as_ref().map(|u| format!(", {u}")).unwrap_or_default()
                ),
                None => format!("  - [ ] {}\n", item.text),
            };
        }
    }
    text += &format!(
        "- Last moved: {}; {} this week; {} open{}{}\n",
        match (&briefing.last_moved, briefing.idle_days) {
            (Some(day), Some(idle)) =>
                format!("{day} ({} ago)", plural(idle as usize, "day", "days")),
            _ => "never seen".into(),
        },
        plural(
            briefing.recent_sessions,
            "harness session",
            "harness sessions"
        ),
        plural(briefing.open_pulls, "pull request", "pull requests"),
        if briefing.failing_pulls > 0 {
            format!(", {} failing", briefing.failing_pulls)
        } else {
            String::new()
        },
        if briefing.blocked_issues > 0 {
            format!(
                "; {} blocked",
                plural(briefing.blocked_issues, "issue", "issues")
            )
        } else {
            String::new()
        }
    );
    if !briefing.latest.is_empty() {
        text += "- Latest:\n";
        for line in &briefing.latest {
            text += &format!("  - {line}\n");
        }
    }
    text + "\n"
}

// Briefings for every confirmed charter, most pressing first, and a line for drafts.
pub fn portfolio_markdown(briefings: &[Briefing], drafts: usize) -> String {
    let mut text = String::from("# Where each project stands\n\n");
    if briefings.is_empty() {
        text += "No project has a confirmed charter yet, so there is no milestone to measure against. Confirm charters in Projects, or run the charter interview.\n";
        return text;
    }
    let order = [
        "met",
        "at-risk",
        "stalled",
        "drifting",
        "no-milestone",
        "moving",
        "quiet",
    ];
    let mut sorted = briefings.iter().collect::<Vec<_>>();
    sorted.sort_by_key(|b| {
        order
            .iter()
            .position(|o| *o == b.state)
            .unwrap_or(order.len())
    });
    for briefing in sorted {
        text += &markdown(briefing);
    }
    if drafts > 0 {
        text += &format!(
            "{} without a confirmed charter {} not briefed.\n",
            plural(drafts, "project", "projects"),
            if drafts == 1 { "is" } else { "are" }
        );
    }
    text
}
