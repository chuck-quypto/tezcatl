// Steering the portfolio with the owner: suggested work
// weighed by the owner's intent, the few decisions only the owner can make with a recommended
// answer each, and a weekly steering review across every project.

use crate::{
    briefing::{plural, speaks_to, Briefing},
    charters::{describe, Change, Charter, DecisionSource, Entry, Overview, Proposal, Store},
    dispatch::{DispatchedPr, FollowState},
    project_status::ProjectStatus,
    projects::Projects,
    suggestions::Work,
    vault::Error,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

type Result<T> = std::result::Result<T, Error>;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
// How long an answered question stays quiet.
const SNOOZE_DAYS: i64 = 7;
// Decisions shown in the morning report; the rest are a command away.
pub const REPORT_ASKS: usize = 6;

fn error(e: impl ToString) -> Error {
    Error {
        kind: "steering",
        message: e.to_string(),
    }
}

// ---- Intent-weighted ranking ----

#[derive(Debug, Clone, PartialEq)]
pub struct Weighed {
    pub score: f64,
    pub reasons: Vec<String>,
}

fn breakage(work: &Work) -> bool {
    matches!(work.kind.as_str(), "fix-checks" | "resolve-conflict")
}

// The work's urgency weighed by what the owner wants from the project: its tier and rank, work
// that moves the current milestone, and a lift for a stalled focus project. Parked and finished
// projects surface only for real breakage (red checks, merge conflicts); None leaves it out.
pub fn weigh(
    work: &Work,
    charter: Option<&Charter>,
    briefing: Option<&Briefing>,
) -> Option<Weighed> {
    let base = work.priority as f64;
    let Some(charter) = charter else {
        return Some(Weighed {
            score: base,
            reasons: vec![],
        });
    };
    let mut reasons = vec![];
    let tier = match charter.tier.as_str() {
        "focus" => 3.0,
        "active" => 2.0,
        "maintain" => 1.0,
        "parked" | "done" if breakage(work) => 0.5,
        "parked" | "done" => return None,
        _ => 1.0,
    };
    reasons.push(format!("{} project", charter.tier));
    if matches!(charter.tier.as_str(), "parked" | "done") {
        reasons.push(format!("{} project, but something is broken", charter.tier));
    }
    // Earlier in the tier weighs a little more, never enough to jump a tier.
    let rank = charter
        .rank
        .map_or(0.0, |r| (10.0 - f64::from(r.min(10))) * 0.02);
    let mut score = base * (tier + rank);
    // The milestone's items still without evidence.
    let open = match briefing {
        Some(b) => b
            .items
            .iter()
            .filter(|i| i.evidence.is_none())
            .map(|i| i.text.clone())
            .collect::<Vec<_>>(),
        None => charter.milestone.done_when.clone(),
    };
    if open.iter().any(|item| speaks_to(item, None, &work.task)) {
        score *= 1.5;
        reasons.push(format!(
            "toward the milestone{}",
            if charter.milestone.name.is_empty() {
                String::new()
            } else {
                format!(" \"{}\"", charter.milestone.name)
            }
        ));
    }
    if charter.tier == "focus" && briefing.is_some_and(|b| b.state == "stalled") {
        score *= 1.3;
        reasons.push("a stalled focus project".into());
    }
    Some(Weighed { score, reasons })
}

// ---- Decisions only the owner can make ----

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskOption {
    // One or two words, as the owner would answer.
    pub label: String,
    // What answering this way changes in the charter; none for an answer that keeps things as
    // they are.
    pub change: Option<Change>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ask {
    pub repo: String,
    // proposal, milestone-met, at-risk, stalled, drift or focus
    pub kind: String,
    pub question: String,
    pub options: Vec<AskOption>,
    pub recommended: String,
    pub why: String,
    // The proposal it settles, for kind "proposal".
    pub proposal: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatched_pr: Option<DispatchedPr>,
    // The focus question offers several plans. Each choice refers to the plan shown with it.
    plan_revisions: BTreeMap<String, String>,
}

pub(crate) fn stale_answer() -> Error {
    error("The decision or plan changed. Review the updated options before answering.")
}

impl Ask {
    pub fn revision(&self) -> String {
        use sha2::{Digest, Sha256};
        let reviewed = serde_json::to_vec(self).expect("a decision serializes to JSON");
        format!("{:x}", Sha256::digest(reviewed))
    }

    pub(crate) fn find<'a>(asks: &'a [Self], repo: &str, kind: &str) -> Result<&'a Self> {
        let mut matching = asks
            .iter()
            .filter(|a| a.kind == kind && a.repo.eq_ignore_ascii_case(repo));
        let ask = matching
            .next()
            .ok_or_else(|| error(format!("No open {kind} decision for {repo}.")))?;
        if matching.next().is_some() {
            return Err(stale_answer());
        }
        Ok(ask)
    }

    pub(crate) fn find_reviewed<'a>(
        asks: &'a [Self],
        repo: &str,
        kind: &str,
        revision: &str,
    ) -> Result<&'a Self> {
        asks.iter()
            .find(|a| {
                a.kind == kind && a.repo.eq_ignore_ascii_case(repo) && a.revision() == revision
            })
            .ok_or_else(stale_answer)
    }
}

fn keep(label: &str) -> AskOption {
    AskOption {
        label: label.into(),
        change: None,
    }
}

fn set(label: &str, change: Change) -> AskOption {
    AskOption {
        label: label.into(),
        change: Some(change),
    }
}

fn tier(tier: &str, decision: String) -> Change {
    Change {
        tier: Some(tier.into()),
        decision: Some(decision),
        ..Default::default()
    }
}

fn signal<'a>(briefing: &'a Briefing, kind: &str) -> Option<&'a str> {
    briefing
        .signals
        .iter()
        .find(|s| s.kind == kind)
        .map(|s| s.why.as_str())
}

// The handoff's next action, as a candidate for the next milestone.
fn next_action(status: Option<&ProjectStatus>) -> Option<String> {
    status?
        .remote
        .documents
        .iter()
        .find_map(|d| d.next.clone())
        .map(|n| n.chars().take(120).collect())
}

fn proposal_ask(p: &Proposal) -> Ask {
    let why = match (p.reason.is_empty(), p.quote.is_empty()) {
        (true, true) => "proposed by an agent from one of your chats".to_string(),
        (_, true) => p.reason.clone(),
        (true, _) => format!("you said \"{}\"", p.quote),
        _ => format!("{} You said \"{}\"", p.reason, p.quote),
    };
    Ask {
        repo: p.repo.clone(),
        kind: "proposal".into(),
        question: format!("Change {}'s charter: {}?", p.repo, describe(&p.change)),
        options: vec![keep("accept"), keep("reject")],
        recommended: "accept".into(),
        why,
        proposal: Some(p.id),
        dispatched_pr: None,
        plan_revisions: BTreeMap::new(),
    }
}

fn charter_asks(
    entry: &Entry,
    briefing: &Briefing,
    status: Option<&ProjectStatus>,
    today: &str,
) -> Vec<Ask> {
    let repo = &entry.repo;
    let charter = &entry.charter;
    let ask =
        |kind: &str, question: String, options: Vec<AskOption>, recommended: &str, why: &str| Ask {
            repo: repo.clone(),
            kind: kind.into(),
            question,
            options,
            recommended: recommended.into(),
            why: why.into(),
            proposal: None,
            dispatched_pr: None,
            plan_revisions: BTreeMap::from([(repo.clone(), charter.revision())]),
        };
    let milestone = if charter.milestone.name.is_empty() {
        "the milestone".to_string()
    } else {
        format!("\"{}\"", charter.milestone.name)
    };
    let mut found = vec![];
    // A finished project has no next milestone to set; its met milestone is expected.
    let met = signal(briefing, "met").filter(|_| charter.tier != "done");
    if let Some(why) = met {
        let mut options = vec![];
        let next = next_action(status);
        if let Some(next) = &next {
            options.push(set(
                "next",
                Change {
                    milestone: Some(next.clone()),
                    milestone_done_when: Some(vec![]),
                    milestone_target: Some(String::new()),
                    decision: Some(format!(
                        "{} met on {today}; next milestone: {next}",
                        charter.milestone.name
                    )),
                    ..Default::default()
                },
            ));
        }
        options.push(set(
            "done",
            tier(
                "done",
                format!("{repo} finished with {} on {today}", charter.milestone.name),
            ),
        ));
        options.push(keep("not yet"));
        found.push(ask(
            "milestone-met",
            match &next {
                Some(next) => {
                    format!("{repo} met {milestone}. Make \"{next}\" the next milestone?")
                }
                None => format!("{repo} met {milestone}. What is the next milestone?"),
            },
            options,
            if next.is_some() { "next" } else { "not yet" },
            why,
        ));
    }
    if let Some(why) = signal(briefing, "at-risk") {
        let passed = why.contains("has passed");
        found.push(ask(
            "at-risk",
            format!("{repo}'s {milestone} is at risk. Move the target or cut scope?"),
            vec![
                set(
                    "clear target",
                    Change {
                        milestone_target: Some(String::new()),
                        decision: Some(format!(
                            "Dropped the {} target on {today}",
                            charter.milestone.target
                        )),
                        ..Default::default()
                    },
                ),
                keep("keep"),
            ],
            if passed { "clear target" } else { "keep" },
            why,
        ));
    }
    // A parked or finished project is expected to sit still.
    let stalled =
        signal(briefing, "stalled").filter(|_| !matches!(charter.tier.as_str(), "parked" | "done"));
    if let Some(why) = stalled {
        let (options, recommended) = if charter.tier == "focus" {
            (
                vec![
                    keep("keep"),
                    set(
                        "active",
                        tier("active", format!("Moved out of focus on {today}: stalled")),
                    ),
                    set(
                        "park",
                        tier("parked", format!("Parked on {today}: stalled in focus")),
                    ),
                ],
                "active",
            )
        } else if charter.tier == "maintain" {
            (
                vec![
                    keep("keep"),
                    set(
                        "park",
                        tier("parked", format!("Parked on {today}: stalled")),
                    ),
                ],
                "park",
            )
        } else {
            (
                vec![
                    keep("keep"),
                    set(
                        "maintain",
                        tier("maintain", format!("Moved to maintain on {today}: stalled")),
                    ),
                    set(
                        "park",
                        tier("parked", format!("Parked on {today}: stalled")),
                    ),
                ],
                "maintain",
            )
        };
        found.push(ask(
            "stalled",
            format!("{repo} has stalled. Keep it {}?", charter.tier),
            options,
            recommended,
            why,
        ));
    }
    if let Some(why) = signal(briefing, "drift") {
        if matches!(charter.tier.as_str(), "parked" | "done") {
            found.push(ask(
                "drift",
                format!("{repo} is {} but being worked on. Unpark it?", charter.tier),
                vec![
                    set(
                        "unpark",
                        tier("active", format!("Unparked on {today}: work resumed")),
                    ),
                    keep("keep parked"),
                ],
                if briefing.recent_sessions >= 3 {
                    "unpark"
                } else {
                    "keep parked"
                },
                why,
            ));
        } else {
            found.push(ask(
                "drift",
                format!("Recent work on {repo} is not toward {milestone}. Is that what you want?"),
                vec![
                    keep("yes"),
                    set(
                        "refocus",
                        Change {
                            decision: Some(format!(
                                "Refocus on {} ({today})",
                                charter.milestone.name
                            )),
                            ..Default::default()
                        },
                    ),
                ],
                "refocus",
                why,
            ));
        }
    }
    found
}

// Asks only the owner can answer, most consequential first. `snoozed` holds (repo, kind) pairs
// the owner recently left as they were.
pub fn asks(
    entries: &[Entry],
    proposals: &[Proposal],
    statuses: &[ProjectStatus],
    focus_limit: usize,
    snoozed: &HashSet<(String, String)>,
    now: i64,
) -> Vec<Ask> {
    let today = chrono::DateTime::from_timestamp_millis(now)
        .map(|t| t.format("%Y-%m-%d").to_string())
        .unwrap_or_default();
    let by_name = statuses
        .iter()
        .map(|s| (s.name.to_lowercase(), s))
        .collect::<HashMap<_, _>>();
    let mut found = proposals.iter().map(proposal_ask).collect::<Vec<_>>();
    let order = ["milestone-met", "at-risk", "stalled", "drift"];
    let mut charter_found = entries
        .iter()
        .filter_map(|e| Some((e, e.briefing.as_ref()?)))
        .flat_map(|(e, b)| charter_asks(e, b, by_name.get(&e.repo.to_lowercase()).copied(), &today))
        .collect::<Vec<_>>();
    charter_found.sort_by_key(|a| order.iter().position(|o| *o == a.kind));
    found.extend(charter_found);
    // Nothing in focus while charters exist: offer the most active projects.
    let confirmed = entries.iter().filter(|e| !e.draft).collect::<Vec<_>>();
    if !confirmed.is_empty() && confirmed.iter().all(|e| e.charter.tier != "focus") {
        let mut active = confirmed
            .iter()
            .filter(|e| e.charter.tier == "active")
            .collect::<Vec<_>>();
        active.sort_by_key(|e| {
            (
                std::cmp::Reverse(e.briefing.as_ref().map_or(0, |b| b.recent_sessions)),
                e.charter.rank.unwrap_or(u32::MAX),
            )
        });
        let picks = active.iter().take(focus_limit.max(1)).collect::<Vec<_>>();
        if !picks.is_empty() {
            found.push(Ask {
                repo: String::new(),
                kind: "focus".into(),
                question: "Nothing is in focus. Which projects matter most now?".into(),
                options: picks
                    .iter()
                    .map(|e| set(&e.repo, tier("focus", format!("Put in focus on {today}"))))
                    .collect(),
                recommended: picks
                    .iter()
                    .map(|e| e.repo.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                why: "the active projects with the most harness sessions this week".into(),
                proposal: None,
                dispatched_pr: None,
                plan_revisions: picks
                    .iter()
                    .map(|e| (e.repo.clone(), e.charter.revision()))
                    .collect(),
            });
        }
    }
    found.retain(|a| !snoozed.contains(&(a.repo.to_lowercase(), a.kind.clone())));
    found
}

impl Projects {
    pub(crate) fn dispatched_asks(
        &self,
        entries: &[Entry],
        snoozed: &HashSet<(String, String)>,
    ) -> Result<Vec<Ask>> {
        let mut asks = vec![];
        for pr in self
            .dispatched_prs()?
            .into_iter()
            .filter(|pr| pr.needs_decision)
        {
            let Some(number) = pr.pr_number else {
                continue;
            };
            let Some(entry) = entries
                .iter()
                .find(|e| e.repo.eq_ignore_ascii_case(&pr.repo))
            else {
                continue;
            };
            let ready = pr.state == FollowState::ReadyForReview;
            let kind = format!(
                "dispatch-{}-{number}",
                if ready { "review" } else { "stalled" }
            );
            if snoozed.contains(&(pr.repo.to_lowercase(), kind.clone())) {
                continue;
            }
            let action = if pr.merge_ready {
                "Open PR to merge"
            } else if ready {
                "Open PR to review"
            } else {
                "Open PR to inspect"
            };
            let question = if ready {
                "Review dispatched PR"
            } else {
                "Decide on stalled dispatched PR"
            };
            let mut why = format!(
                "{}. {} {}",
                pr.task.trim_end_matches('.'),
                pr.changes,
                pr.detail
            );
            if pr.state == FollowState::LimitReached {
                why += &format!(" All {} fix attempts have been used.", pr.max_attempts);
            }
            asks.push(Ask {
                repo: pr.repo.clone(),
                kind,
                question: format!("{question} #{number}"),
                options: vec![keep(action), keep("Snooze"), keep("Close order")],
                recommended: action.into(),
                why,
                proposal: None,
                dispatched_pr: Some(pr.clone()),
                plan_revisions: BTreeMap::from([(pr.repo, entry.charter.revision())]),
            });
        }
        asks.sort_by_key(|a| {
            a.dispatched_pr
                .as_ref()
                .is_some_and(|pr| pr.state == FollowState::ReadyForReview)
        });
        Ok(asks)
    }

    fn steering_db(&self) -> Result<rusqlite::Connection> {
        let db = self.db()?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS steering_snoozes(repo TEXT NOT NULL COLLATE NOCASE,kind TEXT NOT NULL,until INTEGER NOT NULL,PRIMARY KEY(repo,kind));")?;
        Ok(db)
    }

    // Questions the owner answered by keeping things as they are, quiet until their time is up.
    pub fn snoozed_asks(&self, now: i64) -> Result<HashSet<(String, String)>> {
        let db = self.steering_db()?;
        let mut stmt = db.prepare("SELECT repo,kind FROM steering_snoozes WHERE until > ?1")?;
        let rows = stmt.query_map([now], |r| {
            Ok((
                r.get::<_, String>(0)?.to_lowercase(),
                r.get::<_, String>(1)?,
            ))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn answer_reviewed_ask(
        &self,
        asks: &[Ask],
        reviewed: &Ask,
        label: &str,
        store: Option<&dyn Store>,
        focus_limit: usize,
        now: i64,
    ) -> Result<Option<String>> {
        let current = asks
            .iter()
            .find(|a| *a == reviewed)
            .ok_or_else(stale_answer)?;
        self.answer_option(
            current,
            label,
            DecisionSource::Owner,
            store,
            focus_limit,
            now,
        )
    }

    // Answers one of the owner's decisions with the option they picked: the charter changes as
    // that option says (an answer that keeps things as they are is logged as a decision), a
    // proposal is accepted or rejected, and any other answered question stays quiet for a week. Returns a notice when the change is not on
    // GitHub yet.
    #[allow(clippy::too_many_arguments)]
    pub fn answer_ask(
        &self,
        asks: &[Ask],
        repo: &str,
        kind: &str,
        label: &str,
        store: Option<&dyn Store>,
        focus_limit: usize,
        now: i64,
    ) -> Result<Option<String>> {
        let ask = Ask::find(asks, repo, kind)?;
        self.answer_option(ask, label, DecisionSource::Owner, store, focus_limit, now)
    }

    pub(crate) fn answer_option(
        &self,
        ask: &Ask,
        label: &str,
        source: DecisionSource,
        store: Option<&dyn Store>,
        focus_limit: usize,
        now: i64,
    ) -> Result<Option<String>> {
        let option = ask
            .options
            .iter()
            .find(|o| o.label.eq_ignore_ascii_case(label.trim()))
            .ok_or_else(|| {
                error(format!(
                    "Answer with one of: {}.",
                    ask.options
                        .iter()
                        .map(|o| o.label.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            })?;
        if let Some(id) = ask.proposal {
            return self.decide_charter_proposal_as(
                source,
                id,
                option.label == "accept",
                store,
                focus_limit,
                now,
            );
        }
        let repo = if ask.kind == "focus" {
            &option.label
        } else {
            &ask.repo
        };
        let mut db = self.steering_db()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some(pr) = &ask.dispatched_pr {
            Self::answer_dispatched(&tx, pr, option.label == "Close order", now)?;
        }
        if !repo.is_empty() {
            let revision = ask.plan_revisions.get(repo).ok_or_else(stale_answer)?;
            let name = Self::tracked_name(&tx, repo)?;
            let change = option.change.clone().unwrap_or_else(|| Change {
                decision: Some(format!("{}: answered \"{}\"", ask.question, option.label)),
                ..Default::default()
            });
            Self::change_in(&tx, &name, &change, Some(revision), focus_limit, now)?;
        }
        // An answered question stays quiet for a week even when its signal persists: a
        // "refocus" logs a decision but cannot undo the drift that raised it.
        tx.execute(
            "INSERT INTO steering_snoozes(repo,kind,until) VALUES(?1,?2,?3) ON CONFLICT(repo,kind) DO UPDATE SET until=excluded.until",
            rusqlite::params![ask.repo, ask.kind, now + SNOOZE_DAYS * DAY_MS],
        )?;
        tx.commit()?;
        let notice = self.sync_saved(store.filter(|_| !repo.is_empty()), now);
        let url = ask.dispatched_pr.as_ref().and_then(|pr| pr.url.as_deref());
        Ok(match url.filter(|_| option.label.starts_with("Open PR")) {
            Some(url) => Some(format!(
                "{url}{}",
                notice.map_or(String::new(), |n| format!("\n{n}"))
            )),
            None => notice,
        })
    }
}

// The decisions as the report and the CLI show them, at most `limit`, with how to answer.
pub fn asks_markdown(asks: &[Ask], drafts: &[&str], limit: usize) -> String {
    format_asks(asks, drafts, limit, false)
}

pub(crate) fn decisions_markdown(asks: &[Ask], drafts: &[&str]) -> String {
    format_asks(asks, drafts, usize::MAX, true)
}

fn format_asks(
    asks: &[Ask],
    drafts: &[&str],
    limit: usize,
    include_proposal_revisions: bool,
) -> String {
    if asks.is_empty() && drafts.is_empty() {
        return String::new();
    }
    let mut text = String::from("## Decisions needed\n\n");
    for ask in asks.iter().take(limit) {
        let command = match ask.proposal.filter(|_| !include_proposal_revisions) {
            Some(id) => format!("tezcatl-cli projects accept|reject {id}"),
            None => format!(
                "tezcatl-cli projects answer {} {} {} \"<option>\"",
                if ask.repo.is_empty() { "-" } else { &ask.repo },
                ask.kind,
                ask.revision()
            ),
        };
        let link = ask
            .dispatched_pr
            .as_ref()
            .and_then(|pr| pr.url.as_ref().map(|url| format!(" [{}]({url})", pr.repo)))
            .unwrap_or_default();
        text += &format!(
            "- {}{link} **Recommended: {}** ({}). Options: {}. Answer: `{command}`.\n",
            ask.question,
            ask.recommended,
            ask.why.trim_end_matches('.'),
            ask.options
                .iter()
                .map(|o| o.label.as_str())
                .collect::<Vec<_>>()
                .join(" / "),
        );
    }
    if asks.len() > limit {
        text += &format!(
            "- {} more {}: `tezcatl-cli projects decisions`.\n",
            asks.len() - limit,
            if asks.len() - limit == 1 {
                "decision"
            } else {
                "decisions"
            }
        );
    }
    if !drafts.is_empty() {
        text += &format!(
            "- {} without a charter, so Tezcatl cannot tell what you want from them: {}. Confirm the drafts in Projects, or ask an agent for the charter interview.\n",
            plural(drafts.len(), "project", "projects"),
            drafts.join(", ")
        );
    }
    text + "\n"
}

// ---- Weekly steering review ----

pub fn review(overview: &Overview, statuses: &[ProjectStatus]) -> String {
    let by_name = statuses
        .iter()
        .map(|s| (s.name.to_lowercase(), s))
        .collect::<HashMap<_, _>>();
    let confirmed = overview
        .entries
        .iter()
        .filter_map(|e| Some((e, e.briefing.as_ref()?)))
        .collect::<Vec<_>>();
    let mut text = String::from("## Weekly steering review\n\n");
    if confirmed.is_empty() {
        text += "No project has a confirmed charter yet; confirm the drafts first.\n\n";
        return text;
    }
    let names = |list: &[String]| {
        if list.is_empty() {
            "none".to_string()
        } else {
            list.join("; ")
        }
    };
    let met = confirmed
        .iter()
        .filter(|(_, b)| b.state == "met")
        .map(|(e, b)| format!("{} ({})", e.repo, b.milestone))
        .collect::<Vec<_>>();
    let quiet = confirmed
        .iter()
        .filter(|(e, b)| {
            matches!(e.charter.tier.as_str(), "focus" | "active")
                && b.idle_days.is_none_or(|d| d > 14)
        })
        .map(|(e, b)| {
            format!(
                "{} ({}, {})",
                e.repo,
                e.charter.tier,
                b.idle_days
                    .map_or("no movement found".into(), |d| format!("{d} days still"))
            )
        })
        .collect::<Vec<_>>();
    let mut changes = vec![];
    for (entry, b) in &confirmed {
        let idle = b.idle_days.unwrap_or(i64::MAX);
        let moving = b.recent_sessions > 0 || idle <= 7;
        let suggestion = match entry.charter.tier.as_str() {
            "parked" | "done" if moving => Some(("active", "work happened this week")),
            "active" if idle > 60 => Some(("maintain", "nothing moved for over 60 days")),
            "maintain" if idle > 120 => Some(("parked", "nothing moved for over 120 days")),
            "maintain" if b.recent_sessions >= 3 => {
                Some(("active", "3 or more harness sessions this week"))
            }
            _ => None,
        };
        if let Some((to, why)) = suggestion {
            changes.push(format!(
                "{} {} → {to} ({why}; `tezcatl-cli projects charter {} tier {to}`)",
                entry.repo, entry.charter.tier, entry.repo
            ));
        }
    }
    // Proposed focus: current focus projects still moving, then the most active active ones.
    let mut focus = confirmed
        .iter()
        .filter(|(e, b)| e.charter.tier == "focus" && b.state != "stalled")
        .map(|(e, _)| e.repo.clone())
        .collect::<Vec<_>>();
    let mut active = confirmed
        .iter()
        .filter(|(e, b)| e.charter.tier == "active" && b.state != "stalled")
        .collect::<Vec<_>>();
    active.sort_by_key(|(e, b)| {
        (
            std::cmp::Reverse(b.recent_sessions),
            e.charter.rank.unwrap_or(u32::MAX),
        )
    });
    for (e, _) in active {
        if focus.len() >= overview.focus_limit {
            break;
        }
        focus.push(e.repo.clone());
    }
    let open = confirmed
        .iter()
        .map(|(e, b)| {
            let done = b.items.iter().filter(|i| i.evidence.is_some()).count();
            let pulls = by_name
                .get(&e.repo.to_lowercase())
                .map_or(0, |s| s.remote.pulls.len());
            format!(
                "| {} | {} | {} | {} | {} |",
                e.repo,
                e.charter.tier,
                crate::briefing::state_words(&b.state),
                if b.items.is_empty() {
                    "-".to_string()
                } else {
                    format!("{done}/{}", b.items.len())
                },
                pulls
            )
        })
        .collect::<Vec<_>>();
    text += &format!("- Milestones met: {}.\n", names(&met));
    text += &format!("- Gone quiet: {}.\n", names(&quiet));
    text += &format!("- Tier changes to consider: {}.\n", names(&changes));
    text += &format!(
        "- Proposed focus for the week (at most {}): {}.\n",
        overview.focus_limit,
        names(&focus)
    );
    text += "\n| Project | Tier | State | Milestone done | Open PRs |\n| --- | --- | --- | --- | --- |\n";
    text += &open.join("\n");
    text += "\n\nRecord each answer with set_charter (or `tezcatl-cli projects charter`); use `decision` for anything that is not a field, so it is not asked again.\n\n";
    text
}

// Whether the morning report made at `now` carries the weekly review: on the owner's review day,
// by local time. An empty or unknown day turns the review off.
pub fn review_day(day: &str, now: i64, offset: &dyn Fn(i64) -> i32) -> bool {
    let local = chrono::DateTime::from_timestamp_millis(now + i64::from(offset(now)) * 60_000);
    let Some(local) = local else { return false };
    let weekday = local.format("%A").to_string();
    !day.trim().is_empty() && weekday.eq_ignore_ascii_case(day.trim())
}
