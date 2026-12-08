// Lessons from recurring patterns: correction moments found in indexed sessions, grouped by
// what they are about, ranked by what they cost the owner, and watched after a fix is adopted.
// Finding and grouping run locally with fixed rules; nothing here calls a model.
use crate::{
    extraction::{error, Extraction},
    sessions::Hit,
    vault::Error,
};
use chrono::{DateTime, Utc};
use regex::Regex;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap},
    sync::LazyLock,
};
type Result<T> = std::result::Result<T, Error>;

const DAY: i64 = 86_400;
// Signals older than this are not shown, so old habits that were fixed long ago drop out.
const WINDOW_DAYS: i64 = 60;
// A fix is judged only after this long, so one quiet day is not taken as success.
const JUDGE_DAYS: i64 = 14;
// Long user messages are usually pasted material, not the owner correcting an agent.
const PASTED: usize = 1_500;
const SHOWN_SIGNALS: usize = 12;

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Signal {
    pub kind: String,
    pub quote: String,
    pub project: String,
    pub hit: Hit,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PatternState {
    // open, watching, snoozed or wontfix
    pub state: String,
    // When the state was set, in Unix seconds.
    pub since: i64,
    // The kind of fix adopted: rule, session, setting or decision.
    pub fix: String,
    pub note: String,
    // Fixes tried before this one, oldest first, with the verdict each one reached.
    #[serde(default)]
    pub history: Vec<Tried>,
    // Signals in the 30 days before a fix was adopted, counted when it was adopted, so the
    // comparison keeps its baseline after those days leave the 60-day window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<usize>,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Tried {
    pub fix: String,
    pub note: String,
    pub since: i64,
    pub ended: i64,
    pub verdict: String,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Pattern {
    pub topic: String,
    pub title: String,
    pub about: String,
    pub count: usize,
    pub sessions: usize,
    pub projects: Vec<String>,
    pub days: usize,
    // Times the agent stopped work and waited on the owner.
    pub waits: usize,
    pub cost: usize,
    pub kinds: HashMap<String, usize>,
    pub signals: Vec<Signal>,
    pub state: PatternState,
    // For a watched fix: working, partly, notWorking or tooEarly.
    pub verdict: Option<String>,
    pub before: usize,
    pub after: usize,
    // The kind of fix to try next.
    pub suggested_fix: String,
    pub prompt: String,
}

struct Topic {
    id: &'static str,
    title: &'static str,
    about: &'static str,
    fix: &'static str,
    words: &'static [&'static str],
}

// Checked in order: the first topic whose words appear in a signal owns it.
const TOPICS: &[Topic] = &[
    Topic {
        id: "handoffs",
        title: "Agents hand blocked steps back to you",
        about: "An agent stops and asks you to approve, type, paste or run something it could not do itself.",
        fix: "session",
        words: &["permission", "approv", "allow", "paste", "one-liner", "one liner", "remote control", "sign in", "secret", "token", "run this", "type ", "terminal", "powershell", "blocked", "access"],
    },
    Topic {
        id: "waiting",
        title: "Work stalls or waits on you",
        about: "Work stops without saying so, or sits waiting for you on a step that did not need you.",
        fix: "setting",
        words: &["waiting", "stuck", "stall", "taking so long", "taking too long", "any update", "still working", "hung", "frozen", "silent", "status"],
    },
    Topic {
        id: "scope",
        title: "Work drifts outside what you asked",
        about: "An agent adds, changes or removes things you did not ask for.",
        fix: "rule",
        words: &["didn't ask", "did not ask", "not what i", "scope", "only ", "just ", "unrelated", "don't change", "do not change", "leave ", "instead of"],
    },
    Topic {
        id: "checks",
        title: "Changes break or skip checks",
        about: "Tests, builds or CI fail after a change, or a change is called done before it was checked.",
        fix: "setting",
        words: &["test", " ci", "build", "lint", "failing", "fails", "broken", "broke", "error", "crash"],
    },
    Topic {
        id: "git",
        title: "Branches, pushes and merges go wrong",
        about: "Work lands on the wrong branch, is pushed or merged too early, or a pull request is handled wrongly.",
        fix: "rule",
        words: &["branch", "merge", "push", "commit", "pull request", " pr ", " pr.", "rebase"],
    },
    Topic {
        id: "wording",
        title: "Writing is not in plain words",
        about: "Replies, docs or interface text are too long, too technical or unclear.",
        fix: "rule",
        words: &["plain", "jargon", "wording", "too long", "simpler", "confusing", "unclear", "words", "explain"],
    },
    Topic {
        id: "repeats",
        title: "You have to repeat yourself",
        about: "You give an instruction you have already given, in this chat or an earlier one.",
        fix: "rule",
        words: &["already told", "already said", "already asked", "i said", "told you", "as i said", "again", "remember"],
    },
    Topic {
        id: "other",
        title: "Other corrections",
        about: "Corrections that do not fit a known pattern yet.",
        fix: "session",
        words: &[],
    },
];

// From the lightest fix to the heaviest; a fix that did not work moves one step along.
const LADDER: &[&str] = &["rule", "session", "setting", "decision"];

static PUSHBACK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\W*(no|nope|stop|wait|hold on)\b|that'?s (not|wrong)|not what i|why (did|would) you|you (should|shouldn'?t) have|(please )?(don'?t|do not) (do|change|touch|add|remove|ask)|wrong (file|branch|place|one)").unwrap()
});
static REPEAT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bi (already|have already) (told|said|asked)|\bas i (said|asked)|\bi told you\b|\b(once|yet) again\b|\bhow many times\b").unwrap()
});
static REVERT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(undo|revert|roll ?back|put (it|that) back)\b").unwrap());
static STALL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bare you (still )?(waiting|working|stuck|there)\b|\b(any|status) update\b|what'?s taking|taking (so|too) long|\b(stalled|hung|frozen)\b|waiting (on|for) me\b|is (this|it) (still )?(running|stuck)").unwrap()
});
static HANDOFF: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(you('ll| will)? need to|please|could you|can you) (run|type|paste|approve|allow|open|click|sign in|grant|enable|go to)\b|\b(run|paste) (this|the following|these) (command|one-liner|line|in)|\bneeds? your (approval|permission|go-ahead)\b|\bi (can'?t|cannot) (do|run|reach|access) (that|this|it) from here\b|\bi don'?t have (access|permission)\b").unwrap()
});

fn kind(hit: &Hit) -> Option<&'static str> {
    if hit.role == "assistant" {
        return HANDOFF.is_match(&hit.text).then_some("handoff");
    }
    if hit.text.chars().count() > PASTED {
        return None;
    }
    let text = &hit.text;
    if REPEAT.is_match(text) {
        Some("repeat")
    } else if STALL.is_match(text) {
        Some("stall")
    } else if REVERT.is_match(text) {
        Some("revert")
    } else if PUSHBACK.is_match(text) {
        Some("pushback")
    } else {
        None
    }
}

fn topic(text: &str) -> &'static Topic {
    let text = format!(" {} ", text.to_lowercase());
    TOPICS
        .iter()
        .find(|topic| topic.words.iter().any(|word| text.contains(word)))
        .unwrap_or(&TOPICS[TOPICS.len() - 1])
}

fn seconds(timestamp: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(timestamp)
        .ok()
        .map(|time| time.with_timezone(&Utc).timestamp())
}

// The sentence or two around the correction, masked like any outbound text.
fn quote(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut short: String = flat.chars().take(280).collect();
    if flat.chars().count() > 280 {
        short.push('…');
    }
    crate::redaction::Redactor::default().mask(&short)
}

fn project_name(project: &str) -> String {
    project
        .replace('\\', "/")
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_owned()
}

fn next_fix(fix: &str) -> &'static str {
    let at = LADDER.iter().position(|step| *step == fix).unwrap_or(0);
    LADDER[(at + 1).min(LADDER.len() - 1)]
}

fn fix_name(fix: &str) -> &'static str {
    match fix {
        "rule" => "a written rule",
        "session" => "a root-cause session",
        "setting" => "a setting or tool change",
        _ => "a decision from you",
    }
}

fn day(seconds: i64) -> String {
    DateTime::from_timestamp(seconds, 0)
        .map(|time| time.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

// The opening prompt for a session that works the pattern through to its root cause.
fn prompt(pattern: &Pattern) -> String {
    let mut text = format!(
        "I want to fix a recurring problem at its root, not one incident at a time.\n\nPattern: {}\n{}\nSeen {} times in {} chats across {} ({} on separate days).\n\nEvidence, quoted from my sessions:\n",
        pattern.title,
        pattern.about,
        pattern.count,
        pattern.sessions,
        if pattern.projects.is_empty() { "unknown projects".into() } else { pattern.projects.join(", ") },
        pattern.days,
    );
    for signal in pattern.signals.iter().take(8) {
        let who = if signal.hit.role == "assistant" {
            "agent"
        } else {
            "me"
        };
        text.push_str(&format!(
            "- {} · {} · {}: \"{}\"\n",
            signal
                .hit
                .timestamp
                .get(..10)
                .unwrap_or(&signal.hit.timestamp),
            if signal.project.is_empty() {
                "unknown project"
            } else {
                &signal.project
            },
            who,
            signal.quote
        ));
    }
    for tried in &pattern.state.history {
        text.push_str(&format!(
            "\nAlready tried: {} from {} to {}{}. Result: {}.",
            fix_name(&tried.fix),
            day(tried.since),
            day(tried.ended),
            if tried.note.is_empty() {
                String::new()
            } else {
                format!(" ({})", tried.note)
            },
            verdict_words(&tried.verdict)
        ));
    }
    if pattern.state.state == "watching" {
        text.push_str(&format!(
            "\nCurrently trying: {} since {}{}.",
            fix_name(&pattern.state.fix),
            day(pattern.state.since),
            if pattern.state.note.is_empty() {
                String::new()
            } else {
                format!(" ({})", pattern.state.note)
            },
        ));
    }
    text.push_str(&format!(
        "\n\nPlease:\n1. Read the evidence and name the root cause: what keeps causing this, not what happened in any one case.\n2. Say what has already been tried and why it did not hold.\n3. Propose the smallest fix that removes the cause. I suggest starting with {}. Prefer, in order: a change to settings, permissions or tools; one short rule and exactly where it lives (a project's AGENTS.md, a shared skill or a plan); decisions only I can make, as questions with a recommended answer.\n4. Ask me those questions before changing anything, and change nothing until I approve.\n",
        fix_name(&pattern.suggested_fix)
    ));
    text
}

fn verdict_words(verdict: &str) -> &'static str {
    match verdict {
        "working" => "it stopped or dropped well below its old rate",
        "partly" => "it happened less, but still cost time",
        "notWorking" => "it kept happening at its old rate",
        _ => "too early to judge",
    }
}

// Signals per day in each window decide whether a watched fix holds.
fn judge(before: usize, before_days: i64, after: usize, after_days: i64) -> &'static str {
    if after_days < JUDGE_DAYS {
        return "tooEarly";
    }
    let old = before as f64 / before_days.max(1) as f64;
    let new = after as f64 / after_days.max(1) as f64;
    if after == 0 || new <= old * 0.3 {
        "working"
    } else if new < old * 0.75 {
        "partly"
    } else {
        "notWorking"
    }
}

impl Extraction {
    fn pattern_db(&self) -> Result<rusqlite::Connection> {
        let db = self.db()?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS lesson_patterns(topic TEXT PRIMARY KEY,value TEXT NOT NULL);",
        )?;
        Ok(db)
    }

    fn pattern_states(&self) -> Result<HashMap<String, PatternState>> {
        let db = self.pattern_db()?;
        let mut stmt = db.prepare("SELECT topic,value FROM lesson_patterns")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut states = HashMap::new();
        for row in rows {
            let (topic, value) = row?;
            states.insert(topic, serde_json::from_str(&value).map_err(error)?);
        }
        Ok(states)
    }

    // Correction moments from main chats in the last 60 days, oldest first.
    pub fn correction_signals(&self, now: i64) -> Result<Vec<(Signal, &'static str)>> {
        let since = DateTime::from_timestamp(now - WINDOW_DAYS * DAY, 0)
            .ok_or_else(|| error("Invalid time."))?
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let catalog = self.sessions.catalog()?;
        let chats: HashMap<(String, String), String> = catalog
            .sessions
            .into_iter()
            .filter(|row| matches!(row.kind.as_str(), "main" | "unknown"))
            .map(|row| ((row.source, row.path), row.project))
            .collect();
        let mut found = Vec::new();
        // Where each chat last handed a step to the owner, by passage number.
        let mut handed: HashMap<(String, String), usize> = HashMap::new();
        for (at, hit) in self
            .sessions
            .passages_since(&since)?
            .into_iter()
            .enumerate()
        {
            let chat = (hit.source.clone(), hit.path.clone());
            let Some(project) = chats.get(&chat) else {
                continue;
            };
            let Some(kind) = kind(&hit) else { continue };
            let mut topic = topic(&hit.text).id;
            // A nudge or pushback right after a hand-off is about that hand-off.
            if kind == "handoff" {
                handed.insert(chat, at);
            } else if matches!(topic, "waiting" | "repeats" | "other")
                && handed.get(&chat).is_some_and(|start| at - start <= 4)
            {
                topic = "handoffs";
            }
            found.push((
                Signal {
                    kind: kind.into(),
                    quote: quote(&hit.text),
                    project: project_name(if hit.project.is_empty() {
                        project
                    } else {
                        &hit.project
                    }),
                    hit,
                },
                topic,
            ));
        }
        Ok(found)
    }

    // Recurring patterns, costliest first. A pattern needs signals from two chats or two days,
    // except one with a watched fix, which stays listed so its verdict can be seen.
    pub fn lesson_patterns(&self, now: i64) -> Result<Vec<Pattern>> {
        let states = self.pattern_states()?;
        let mut grouped: HashMap<&str, Vec<Signal>> = HashMap::new();
        for (signal, topic) in self.correction_signals(now)? {
            grouped.entry(topic).or_default().push(signal);
        }
        let mut patterns = Vec::new();
        for topic in TOPICS {
            let watched = states.get(topic.id).is_some_and(|s| s.state == "watching");
            let signals = grouped.remove(topic.id).unwrap_or_default();
            let sessions = signals
                .iter()
                .map(|s| (s.hit.source.clone(), s.hit.path.clone()))
                .collect::<BTreeSet<_>>()
                .len();
            let days = signals
                .iter()
                .filter_map(|s| s.hit.timestamp.get(..10))
                .collect::<BTreeSet<_>>()
                .len();
            if sessions < 2 && days < 2 && !watched {
                continue;
            }
            let projects = signals
                .iter()
                .map(|s| s.project.clone())
                .filter(|p| !p.is_empty())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>();
            let mut kinds = HashMap::new();
            for signal in &signals {
                *kinds.entry(signal.kind.clone()).or_insert(0) += 1;
            }
            let waits = signals
                .iter()
                .filter(|s| matches!(s.kind.as_str(), "handoff" | "stall"))
                .count();
            let state = states
                .get(topic.id)
                .cloned()
                .unwrap_or_else(|| PatternState {
                    state: "open".into(),
                    ..Default::default()
                });
            if state.state == "snoozed" && state.since > now {
                continue;
            }
            let (mut verdict, mut before, mut after) = (None, 0, 0);
            if state.state == "watching" {
                let start = state.since - WINDOW_DAYS / 2 * DAY;
                for signal in &signals {
                    match seconds(&signal.hit.timestamp) {
                        Some(t) if t >= state.since => after += 1,
                        Some(t) if t >= start => before += 1,
                        _ => {}
                    }
                }
                before = state.baseline.unwrap_or(before);
                // Only the last 60 days of signals are read, so the rate since adoption is
                // taken over at most that long.
                let watched = ((now - state.since) / DAY).min(WINDOW_DAYS);
                verdict = Some(judge(before, WINDOW_DAYS / 2, after, watched).to_owned());
            }
            let tried = state.history.last().map(|t| t.fix.as_str());
            let suggested_fix = match (verdict.as_deref(), state.state.as_str(), tried) {
                (Some("notWorking" | "partly"), _, _) => next_fix(&state.fix),
                (_, "watching", _) => LADDER
                    .iter()
                    .find(|f| **f == state.fix)
                    .copied()
                    .unwrap_or("rule"),
                (_, _, Some(fix)) => next_fix(fix),
                _ => topic.fix,
            }
            .to_owned();
            let count = signals.len();
            let cost = count + waits + 2 * projects.len().saturating_sub(1) + days;
            let mut shown = signals;
            shown.reverse();
            shown.truncate(SHOWN_SIGNALS);
            let mut pattern = Pattern {
                topic: topic.id.into(),
                title: topic.title.into(),
                about: topic.about.into(),
                count,
                sessions,
                projects,
                days,
                waits,
                cost,
                kinds,
                signals: shown,
                state,
                verdict,
                before,
                after,
                suggested_fix,
                prompt: String::new(),
            };
            pattern.prompt = prompt(&pattern);
            patterns.push(pattern);
        }
        patterns.sort_by(|a, b| {
            let wontfix = |p: &Pattern| p.state.state == "wontfix";
            wontfix(a)
                .cmp(&wontfix(b))
                .then(b.cost.cmp(&a.cost))
                .then(a.topic.cmp(&b.topic))
        });
        Ok(patterns)
    }

    // Records what the owner decided about a pattern. Adopting a new fix while one is watched
    // keeps the old one in the history with the verdict it reached.
    pub fn set_lesson_pattern(
        &self,
        topic: &str,
        state: &str,
        fix: &str,
        note: &str,
        until: Option<i64>,
        now: i64,
    ) -> Result<PatternState> {
        if !TOPICS.iter().any(|t| t.id == topic) {
            return Err(error("Unknown pattern."));
        }
        if !matches!(state, "open" | "watching" | "snoozed" | "wontfix") {
            return Err(error("Unknown pattern state."));
        }
        if state == "watching" && !LADDER.contains(&fix) {
            return Err(error("Choose the kind of fix you adopted."));
        }
        if note.len() > 2_000 {
            return Err(error("Keep the note under 2,000 characters."));
        }
        let previous = self.pattern_states()?.remove(topic).unwrap_or_default();
        let mut history = previous.history.clone();
        if previous.state == "watching" {
            let verdict = self
                .lesson_patterns(now)?
                .into_iter()
                .find(|p| p.topic == topic)
                .and_then(|p| p.verdict)
                .unwrap_or_else(|| "tooEarly".into());
            history.push(Tried {
                fix: previous.fix.clone(),
                note: previous.note.clone(),
                since: previous.since,
                ended: now,
                verdict,
            });
        }
        let baseline = if state == "watching" {
            let start = now - WINDOW_DAYS / 2 * DAY;
            Some(
                self.correction_signals(now)?
                    .iter()
                    .filter(|(signal, at)| {
                        *at == topic
                            && seconds(&signal.hit.timestamp).is_some_and(|t| t >= start && t < now)
                    })
                    .count(),
            )
        } else {
            None
        };
        let value = PatternState {
            state: state.into(),
            since: if state == "snoozed" {
                until.unwrap_or(now + 7 * DAY)
            } else {
                now
            },
            fix: if state == "watching" {
                fix.into()
            } else {
                String::new()
            },
            note: crate::redaction::Redactor::default().mask(note),
            history,
            baseline,
        };
        self.pattern_db()?.execute(
            "INSERT INTO lesson_patterns(topic,value) VALUES(?1,?2) ON CONFLICT(topic) DO UPDATE SET value=excluded.value",
            params![topic, serde_json::to_string(&value).map_err(error)?],
        )?;
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(role: &str, text: &str) -> Hit {
        serde_json::from_value(serde_json::json!({
            "id":"x","source":"s","path":"p","offset":0,"length":0,"line":1,"digest":"d",
            "session":"a","project":"","timestamp":"","role":role,"text":text
        }))
        .unwrap()
    }

    #[test]
    fn corrections_are_told_apart_from_ordinary_requests() {
        assert_eq!(
            kind(&hit("user", "No, that's the wrong branch.")),
            Some("pushback")
        );
        assert_eq!(
            kind(&hit("user", "I already told you to keep it local.")),
            Some("repeat")
        );
        assert_eq!(
            kind(&hit("user", "Are you still waiting on me?")),
            Some("stall")
        );
        assert_eq!(
            kind(&hit("user", "Please revert the icon change.")),
            Some("revert")
        );
        assert_eq!(
            kind(&hit(
                "assistant",
                "You'll need to run this one-liner in PowerShell."
            )),
            Some("handoff")
        );
        assert_eq!(kind(&hit("user", "Add a settings page for sources.")), None);
        assert_eq!(kind(&hit("assistant", "I added the settings page.")), None);
        assert_eq!(
            kind(&hit(
                "assistant",
                "You can open the pull request to review it."
            )),
            None
        );
        assert_eq!(
            kind(&hit(
                "assistant",
                "I can't find that file, so I searched the tests."
            )),
            None
        );
        assert_eq!(
            kind(&hit("user", &format!("No. {}", "pasted ".repeat(400)))),
            None
        );
    }

    #[test]
    fn signals_group_by_what_they_are_about() {
        assert_eq!(topic("Please approve the permission prompt").id, "handoffs");
        assert_eq!(topic("Are you stuck?").id, "waiting");
        assert_eq!(topic("I already told you twice").id, "repeats");
        assert_eq!(topic("hmm, no").id, "other");
    }

    #[test]
    fn a_fix_is_judged_only_after_two_weeks_and_by_its_rate() {
        assert_eq!(judge(10, 30, 0, 3), "tooEarly");
        assert_eq!(judge(10, 30, 0, 14), "working");
        assert_eq!(judge(30, 30, 8, 14), "partly");
        assert_eq!(judge(30, 30, 14, 14), "notWorking");
        assert_eq!(next_fix("rule"), "session");
        assert_eq!(next_fix("decision"), "decision");
    }
}
