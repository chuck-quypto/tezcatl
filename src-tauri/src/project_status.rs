// Where each tracked project stands: open pull requests and their checks, open issues, recent
// commits and the repository's own plan or handoff document from GitHub, plus the owner's recent
// harness sessions on it from the session index. GitHub answers are kept in `projects.sqlite` so
// the portfolio opens instantly and still shows something when GitHub is unreachable.
use crate::{
    digest::{parse_time, project_name, project_root},
    plain::{whole_sentences, RELAY, TAG},
    projects::{GhCli, Project, Projects},
    sessions::CatalogSession,
    vault::Error,
};
use regex::Regex;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    ffi::OsStr,
    fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
    sync::LazyLock,
};

type Result<T> = std::result::Result<T, Error>;
// GitHub answers younger than this are reused unless a refresh is asked for.
pub const FRESH_FOR_MS: i64 = 15 * 60 * 1000;
// Harness sessions counted as recent work on a project.
// GitHub CLI processes run at once for a cold portfolio.
const PARALLEL_REQUESTS: usize = 6;
pub const RECENT_SESSIONS_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const GIT_POINTER_LIMIT: u64 = 4096;
pub(crate) const GIT_CONFIG_LIMIT: u64 = 1024 * 1024;
const EXCERPT_CHARS: usize = 2_000;
// Files read as the repository's plan or handoff, best first, at its root or in `docs/`.
const DOCUMENTS: [&str; 6] = [
    "handoff.md",
    "plan.md",
    "roadmap.md",
    "status.md",
    "todo.md",
    "tickets.md",
];

fn error(e: impl ToString) -> Error {
    Error {
        kind: "projects",
        message: e.to_string(),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pull {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub draft: bool,
    pub author: String,
    pub updated: String,
    // passing, failing, pending or none
    pub checks: String,
    // APPROVED, CHANGES_REQUESTED, REVIEW_REQUIRED or empty
    pub review: String,
    // MERGEABLE, CONFLICTING or UNKNOWN
    pub mergeable: String,
    // GitHub's merge readiness under branch rules and required checks: CLEAN, HAS_HOOKS,
    // UNSTABLE, BLOCKED, BEHIND, DIRTY, DRAFT, UNKNOWN, or empty when it was not read.
    #[serde(default)]
    pub merge_state: String,
    #[serde(default)]
    pub head_sha: String,
    #[serde(default)]
    pub head_branch: String,
    #[serde(default)]
    pub same_repository: bool,
    #[serde(default)]
    pub failing_checks: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub labels: Vec<String>,
    pub updated: String,
    // Another open issue blocks it (GitHub's "blocked by" dependencies).
    #[serde(default)]
    pub blocked: bool,
}
impl Issue {
    // Labelled ready to work (for example `ready-for-agent`) and not blocked by an open issue.
    pub fn ready(&self) -> bool {
        !self.blocked
            && self
                .labels
                .iter()
                .any(|l| l.to_lowercase().contains("ready"))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Commit {
    pub sha: String,
    pub message: String,
    pub author: String,
    pub date: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Document {
    pub path: String,
    pub excerpt: String,
    // The document's stated next action, from the whole file, when it names one.
    #[serde(default)]
    pub next: Option<String>,
}

static NEXT_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(?:[-*]\s+)?(?:\*\*|__)?\s*next(?:\s+(?:action|step|steps|up))?\s*(?:\*\*|__)?\s*[:：]\s*(?:\*\*|__)?\s*(.+)$")
        .expect("valid pattern")
});
static NEXT_HEADING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^#{1,6}\s+(?:the\s+)?next(?:\s+(?:action|step|steps|up))?\b")
        .expect("valid pattern")
});

// The first "Next action: …" line, or the first line under a "Next …" heading.
pub fn next_action(text: &str) -> Option<String> {
    let clean = |line: &str| {
        let line = LIST_MARKER.replace(line.trim(), "");
        let line = line.replace("**", "").replace("__", "");
        let line = line.trim().trim_matches(['*', '_']).trim();
        let line = crate::plain::plain_preview(line, 300);
        (!line.is_empty()).then_some(line)
    };
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let found = if let Some(found) = NEXT_LINE.captures(line).and_then(|c| clean(&c[1])) {
            Some(found)
        } else if NEXT_HEADING.is_match(line) {
            lines
                .by_ref()
                .take_while(|l| !l.trim_start().starts_with('#'))
                .find_map(clean)
        } else {
            continue;
        };
        // A lead-in such as "Open with the owner:" introduces the action; use the first item after
        // it.
        let found = match found {
            Some(lead) if lead.ends_with(':') => lines
                .take_while(|l| !l.trim_start().starts_with('#'))
                .find_map(clean)
                .or(Some(lead)),
            found => found,
        };
        return found.map(|action| without_trailing_lead_in(&action));
    }
    None
}

// An item that ends by introducing a list ("… for them. The proposal on the table:") is cut back
// to its last full sentence, so it never stops mid-thought.
fn without_trailing_lead_in(action: &str) -> String {
    if !action.ends_with(':') {
        return action.into();
    }
    action
        .rmatch_indices(['.', '!', '?'])
        .map(|(i, _)| i + 1)
        .find(|&end| action[end..].starts_with(' '))
        .map(|end| action[..end].into())
        .unwrap_or_else(|| action.into())
}

static LIST_MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[-*+>]|\d+[.)])\s+").expect("valid pattern"));
// A readable title for a session: harness envelopes and markup removed, and the opening request
// when the title is only a tag or a log file's name.
pub fn display_title(row: &CatalogSession) -> String {
    let readable = |text: &str| {
        let text = crate::redaction::Redactor::default().mask(text);
        let text = TAG.replace_all(&text, " ");
        let text = RELAY.replace_all(&text, " ");
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let path_like = text.ends_with(".jsonl") && !text.contains(' ');
        (!text.is_empty() && !path_like).then(|| whole_sentences(&text, 120))
    };
    readable(&row.title)
        .or_else(|| readable(&row.description))
        .unwrap_or_else(|| "Untitled session".into())
}

// What GitHub says about one repository.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Remote {
    pub pulls: Vec<Pull>,
    pub issues: Vec<Issue>,
    pub commits: Vec<Commit>,
    pub documents: Vec<Document>,
    // The README's opening paragraph, for drafting a charter.
    #[serde(default)]
    pub readme: Option<String>,
    // Recently merged pull requests and completed issues, newest first: evidence for a
    // milestone's done-when items.
    #[serde(default)]
    pub done: Vec<Finished>,
    // Dispatched PRs confirmed closed without merging by a lookup by number.
    #[serde(default)]
    pub closed_pulls: Vec<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Finished {
    // "pull" (merged) or "issue" (closed as completed)
    pub kind: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub at: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentSession {
    pub id: String,
    pub title: String,
    pub harness: String,
    pub last_active: String,
    pub latest_message: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sessions {
    // Main chats active in the last seven days.
    pub recent: usize,
    pub harnesses: Vec<(String, usize)>,
    pub last_active: Option<String>,
    pub latest: Vec<RecentSession>,
    // Local folders whose sessions count for this project.
    pub folders: Vec<String>,
    // The harness of the latest main chat and how many main chats in a row ran in it.
    pub streak: Option<(String, usize)>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectStatus {
    pub name: String,
    pub url: String,
    pub description: String,
    pub pushed_at: String,
    // Archived on GitHub: shown, but no work is suggested for it.
    #[serde(default)]
    pub archived: bool,
    // When GitHub last answered; none before the first answer.
    pub fetched: Option<i64>,
    // Why the latest GitHub request failed, when it did; earlier answers are still shown.
    pub error: Option<String>,
    pub remote: Remote,
    pub sessions: Sessions,
}

// Sync: repositories are asked for in parallel.
pub trait GitHubStatus: Sync {
    fn status(&self, name: &str) -> Result<Remote>;

    fn status_with_pulls(&self, name: &str, _watched: &[u64]) -> Result<Remote> {
        self.status(name)
    }
}

fn check_state(item: &Value) -> &'static str {
    let state = item["conclusion"]
        .as_str()
        .filter(|c| !c.is_empty())
        .or_else(|| item["state"].as_str())
        .unwrap_or_default()
        .to_ascii_uppercase();
    let finished = item["status"]
        .as_str()
        .is_none_or(|s| s.eq_ignore_ascii_case("COMPLETED"));
    match state.as_str() {
        "FAILURE" | "ERROR" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE" => {
            "failing"
        }
        "SUCCESS" if finished => "passing",
        // Finished without showing that anything ran.
        "NEUTRAL" | "SKIPPED" if finished => "skipped",
        _ => "pending",
    }
}

// Folds a pull request's check runs and commit statuses into one word. Skipped or neutral
// results alone are not evidence that tests ran, so they leave the state at none.
pub fn checks(rollup: &Value) -> String {
    let mut state = "none";
    for item in rollup.as_array().into_iter().flatten() {
        match check_state(item) {
            "failing" => return "failing".into(),
            "pending" => state = "pending",
            "passing" if state == "none" => state = "passing",
            _ => {}
        }
    }
    state.into()
}

pub fn parse_pulls(json: &str) -> Result<Vec<Pull>> {
    let items: Vec<Value> = serde_json::from_str(json)
        .map_err(|e| error(format!("GitHub CLI returned unexpected pull requests: {e}")))?;
    Ok(items
        .iter()
        .map(|p| Pull {
            number: p["number"].as_u64().unwrap_or_default(),
            title: p["title"].as_str().unwrap_or_default().into(),
            url: p["url"].as_str().unwrap_or_default().into(),
            draft: p["isDraft"].as_bool().unwrap_or_default(),
            author: p["author"]["login"].as_str().unwrap_or_default().into(),
            updated: p["updatedAt"].as_str().unwrap_or_default().into(),
            checks: checks(&p["statusCheckRollup"]),
            review: p["reviewDecision"].as_str().unwrap_or_default().into(),
            mergeable: p["mergeable"].as_str().unwrap_or_default().into(),
            merge_state: p["mergeStateStatus"].as_str().unwrap_or_default().into(),
            head_sha: p["headRefOid"].as_str().unwrap_or_default().into(),
            head_branch: p["headRefName"].as_str().unwrap_or_default().into(),
            same_repository: p["isCrossRepository"] == false,
            failing_checks: p["statusCheckRollup"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|item| check_state(item) == "failing")
                .filter_map(|item| item["name"].as_str().or_else(|| item["context"].as_str()))
                .map(str::to_owned)
                .collect(),
        })
        .collect())
}

// `gh pr list --state merged` or `gh issue list --state closed` as finished work. Issues closed for
// any reason other than completion (not planned, duplicate) are left out.
pub fn parse_finished(kind: &str, json: &str) -> Result<Vec<Finished>> {
    let items: Vec<Value> = serde_json::from_str(json)
        .map_err(|e| error(format!("GitHub CLI returned unexpected finished work: {e}")))?;
    Ok(items
        .iter()
        .filter(|i| {
            i["stateReason"]
                .as_str()
                .is_none_or(|r| r.is_empty() || r.eq_ignore_ascii_case("COMPLETED"))
        })
        .map(|i| Finished {
            kind: kind.into(),
            number: i["number"].as_u64().unwrap_or_default(),
            title: i["title"].as_str().unwrap_or_default().into(),
            url: i["url"].as_str().unwrap_or_default().into(),
            at: i["mergedAt"]
                .as_str()
                .or_else(|| i["closedAt"].as_str())
                .unwrap_or_default()
                .into(),
        })
        .collect())
}

pub fn parse_issues(json: &str) -> Result<Vec<Issue>> {
    let items: Vec<Value> = serde_json::from_str(json)
        .map_err(|e| error(format!("GitHub CLI returned unexpected issues: {e}")))?;
    Ok(items
        .iter()
        .map(|i| Issue {
            number: i["number"].as_u64().unwrap_or_default(),
            title: i["title"].as_str().unwrap_or_default().into(),
            url: i["url"].as_str().unwrap_or_default().into(),
            labels: i["labels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l["name"].as_str().map(String::from))
                .collect(),
            updated: i["updatedAt"].as_str().unwrap_or_default().into(),
            blocked: false,
        })
        .collect())
}

// Open issues from GitHub's GraphQL API, which also says how many open issues block each one.
pub fn parse_issue_graph(json: &str) -> Result<Vec<Issue>> {
    let value: Value = serde_json::from_str(json)
        .map_err(|e| error(format!("GitHub returned unexpected issues: {e}")))?;
    let nodes = value["data"]["repository"]["issues"]["nodes"]
        .as_array()
        .ok_or_else(|| error("GitHub returned no issue list."))?;
    Ok(nodes
        .iter()
        .map(|i| Issue {
            number: i["number"].as_u64().unwrap_or_default(),
            title: i["title"].as_str().unwrap_or_default().into(),
            url: i["url"].as_str().unwrap_or_default().into(),
            labels: i["labels"]["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l["name"].as_str().map(String::from))
                .collect(),
            updated: i["updatedAt"].as_str().unwrap_or_default().into(),
            blocked: i["issueDependenciesSummary"]["blockedBy"]
                .as_u64()
                .is_some_and(|n| n > 0),
        })
        .collect())
}

const ISSUE_QUERY: &str = "query($owner:String!,$name:String!){repository(owner:$owner,name:$name){issues(states:OPEN,first:50,orderBy:{field:CREATED_AT,direction:DESC}){nodes{number title url updatedAt labels(first:20){nodes{name}} issueDependenciesSummary{blockedBy}}}}}";

// The README's first paragraph of prose, skipping headings, badges and HTML.
pub fn readme_opening(text: &str) -> Option<String> {
    let mut paragraph = vec![];
    let mut fenced = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("```") {
            fenced = !fenced;
            continue;
        }
        let skip = fenced
            || line.starts_with('#')
            || line.starts_with('<')
            || line.starts_with("[![")
            || line.starts_with("![")
            || line.starts_with('|')
            || line.starts_with("---");
        if line.is_empty() || skip {
            if !paragraph.is_empty() {
                break;
            }
            continue;
        }
        paragraph.push(line);
    }
    let text = paragraph.join(" ");
    let text = text.replace("**", "").replace('`', "");
    (!text.is_empty()).then(|| whole_sentences(&text, 400))
}

pub fn parse_commits(json: &str) -> Result<Vec<Commit>> {
    let items: Vec<Value> = serde_json::from_str(json)
        .map_err(|e| error(format!("GitHub returned unexpected commits: {e}")))?;
    Ok(items
        .iter()
        .map(|c| Commit {
            sha: c["sha"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(7)
                .collect(),
            message: c["commit"]["message"]
                .as_str()
                .unwrap_or_default()
                .lines()
                .next()
                .unwrap_or_default()
                .into(),
            author: c["author"]["login"]
                .as_str()
                .or_else(|| c["commit"]["author"]["name"].as_str())
                .unwrap_or_default()
                .into(),
            date: c["commit"]["author"]["date"]
                .as_str()
                .unwrap_or_default()
                .into(),
        })
        .collect())
}

// The plan and handoff files in a contents listing, best first.
pub fn pick_documents(listing: &str) -> Vec<String> {
    let items: Vec<Value> = serde_json::from_str(listing).unwrap_or_default();
    let mut found = items
        .iter()
        .filter(|i| i["type"] == "file")
        .filter_map(|i| {
            let name = i["name"].as_str()?.to_lowercase();
            let rank = DOCUMENTS.iter().position(|d| *d == name)?;
            Some((rank, i["path"].as_str()?.to_string()))
        })
        .collect::<Vec<_>>();
    found.sort();
    found.into_iter().map(|(_, path)| path).collect()
}

// A file from the contents API, cut to an excerpt.
pub fn parse_document(path: &str, json: &str) -> Result<Document> {
    use base64::Engine;
    let value: Value = serde_json::from_str(json).map_err(error)?;
    let encoded = value["content"]
        .as_str()
        .unwrap_or_default()
        .split_whitespace()
        .collect::<String>();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(error)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut excerpt = text.chars().take(EXCERPT_CHARS).collect::<String>();
    if text.chars().count() > EXCERPT_CHARS {
        excerpt += "…";
    }
    Ok(Document {
        path: path.into(),
        excerpt,
        next: next_action(&text),
    })
}

const PULL_FIELDS: &str =
    "number,title,url,isDraft,author,updatedAt,statusCheckRollup,reviewDecision,mergeable,mergeStateStatus,headRefOid,headRefName,isCrossRepository";

impl GitHubStatus for GhCli {
    fn status(&self, name: &str) -> Result<Remote> {
        if !crate::projects::valid_name(name) {
            return Err(error("Give a GitHub repository as owner/name."));
        }
        let pulls = parse_pulls(&self.run(&[
            "pr",
            "list",
            "-R",
            name,
            "--state",
            "open",
            "--limit",
            "30",
            "--json",
            PULL_FIELDS,
        ])?)?;
        let (owner, repo) = name.split_once('/').unwrap_or_default();
        // GraphQL says which issues are blocked; where it is refused (an older GitHub Enterprise,
        // or a schema change) the plain list is used and nothing counts as blocked.
        let issues = match self.run(&[
            "api",
            "graphql",
            "-f",
            &format!("query={ISSUE_QUERY}"),
            // -f keeps them strings: -F would send a name such as `2048` as a number.
            "-f",
            &format!("owner={owner}"),
            "-f",
            &format!("name={repo}"),
        ]) {
            Ok(json) => parse_issue_graph(&json)?,
            Err(_) => parse_issues(&self.run(&[
                "issue",
                "list",
                "-R",
                name,
                "--state",
                "open",
                "--limit",
                "50",
                "--json",
                "number,title,url,labels,updatedAt",
            ])?)?,
        };
        // An empty repository has no commits and a missing folder no contents; any other failure
        // fails the whole answer, so the last complete one is kept.
        let commits = match self.run(&["api", &format!("repos/{name}/commits?per_page=5")]) {
            Ok(json) => parse_commits(&json)?,
            Err(e) if e.message.contains("is empty") => vec![],
            Err(e) => return Err(e),
        };
        let mut paths = vec![];
        for folder in ["", "/docs"] {
            match self.run(&["api", &format!("repos/{name}/contents{folder}")]) {
                Ok(listing) => paths.extend(pick_documents(&listing)),
                Err(e) if not_found(&e) || e.message.contains("is empty") => {}
                Err(e) => return Err(e),
            }
        }
        // `docs/` before the root, matching how the owner's repositories keep them; two at most.
        paths.sort_by_key(|p| {
            let file = p.rsplit('/').next().unwrap_or(p).to_lowercase();
            (
                DOCUMENTS.iter().position(|d| *d == file).unwrap_or(99),
                !p.starts_with("docs/"),
            )
        });
        let mut documents = vec![];
        for path in paths.into_iter().take(2) {
            let json = self.run(&["api", &format!("repos/{name}/contents/{path}")])?;
            documents.push(parse_document(&path, &json)?);
        }
        // Only drafts use it; a failure leaves it out rather than failing the status.
        let readme = self
            .run(&["api", &format!("repos/{name}/readme")])
            .ok()
            .and_then(|json| parse_document("README", &json).ok())
            .and_then(|d| readme_opening(&d.excerpt));
        // Evidence only: a failure leaves it out rather than failing the status.
        let finished = |kind: &str, args: &[&str]| {
            self.run(args)
                .ok()
                .and_then(|json| parse_finished(kind, &json).ok())
                .unwrap_or_default()
        };
        let mut done = finished(
            "pull",
            &[
                "pr",
                "list",
                "-R",
                name,
                "--state",
                "merged",
                // Most recently merged or closed first, not most recently opened.
                "--search",
                "sort:updated-desc",
                "--limit",
                "20",
                "--json",
                "number,title,url,mergedAt",
            ],
        );
        done.extend(finished(
            "issue",
            &[
                "issue",
                "list",
                "-R",
                name,
                "--state",
                "closed",
                // Most recently merged or closed first, not most recently opened.
                "--search",
                "sort:updated-desc",
                "--limit",
                "20",
                "--json",
                "number,title,url,closedAt,stateReason",
            ],
        ));
        done.sort_by(|a, b| b.at.cmp(&a.at));
        Ok(Remote {
            pulls,
            issues,
            commits,
            documents,
            readme,
            done,
            closed_pulls: vec![],
        })
    }

    fn status_with_pulls(&self, name: &str, watched: &[u64]) -> Result<Remote> {
        let mut remote = self.status(name)?;
        for &number in watched {
            if remote.pulls.iter().any(|p| p.number == number)
                || remote
                    .done
                    .iter()
                    .any(|d| d.kind == "pull" && d.number == number)
            {
                continue;
            }
            // A missing row on either limited list does not establish that the PR closed.
            let answer = self.run(&[
                "pr",
                "view",
                &number.to_string(),
                "-R",
                name,
                "--json",
                &format!("{PULL_FIELDS},state,mergedAt"),
            ]);
            let json = match answer {
                Ok(json) => json,
                Err(e)
                    if not_found(&e)
                        || e.message.contains("Could not resolve to a PullRequest") =>
                {
                    continue
                }
                Err(e) => return Err(e),
            };
            let value: Value = serde_json::from_str(&json).map_err(error)?;
            if value["number"].as_u64() != Some(number) {
                return Err(error(format!("GitHub did not confirm PR #{number}.")));
            }
            let array = format!("[{json}]");
            match value["state"].as_str() {
                Some("MERGED") => remote.done.extend(parse_finished("pull", &array)?),
                Some("CLOSED") => remote.closed_pulls.push(number),
                Some("OPEN") => remote.pulls.extend(parse_pulls(&array)?),
                _ => {
                    return Err(error(format!(
                        "GitHub did not confirm the state of PR #{number}."
                    )))
                }
            }
        }
        Ok(remote)
    }
}

fn not_found(e: &Error) -> bool {
    e.message.contains("Not Found") || e.message.contains("HTTP 404")
}

// Where a session folder's checkout comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum Origin {
    // Its `origin` remote is this GitHub repository (`owner/name`).
    GitHub(String),
    // A readable folder whose `origin` is elsewhere, missing, or not a Git checkout at all.
    Other,
    // The folder cannot be read: moved, deleted or another machine's.
    Unknown,
}

pub fn origin_of(folder: &Path) -> Origin {
    let Some(folder) = local_absolute_path(folder) else {
        return Origin::Unknown;
    };
    let Ok(directory) = open_git_path(&folder) else {
        return Origin::Unknown;
    };
    if !directory.metadata().is_ok_and(|metadata| metadata.is_dir()) {
        return Origin::Unknown;
    }
    match github_origin(&folder, &directory) {
        Some(name) => Origin::GitHub(name),
        None => Origin::Other,
    }
}

#[cfg(windows)]
fn drive_letter(path: &Path) -> Option<u8> {
    match path.components().next()? {
        Component::Prefix(prefix) => match prefix.kind() {
            std::path::Prefix::Disk(letter) => Some(letter),
            _ => None,
        },
        _ => None,
    }
}

fn local_absolute_path(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() || path.to_str()?.starts_with("//") {
        return None;
    }
    #[cfg(windows)]
    drive_letter(path)?;
    let mut absolute = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => {
                let name = name.to_str()?;
                if name.contains('\\') || !crate::vault::valid_component(name) {
                    return None;
                }
                absolute.push(name);
            }
            Component::ParentDir => {
                if !absolute.pop() {
                    return None;
                }
            }
            Component::CurDir => (),
            _ => absolute.push(part.as_os_str()),
        }
    }
    Some(absolute)
}

fn git_pointer(base: &Path, text: &str) -> Option<PathBuf> {
    let text = text.trim();
    if text.is_empty() || text.chars().any(char::is_control) {
        return None;
    }
    let target = Path::new(text);
    if target.is_absolute() {
        local_absolute_path(target)
    } else if target.has_root() || matches!(target.components().next(), Some(Component::Prefix(_)))
    {
        None
    } else {
        local_absolute_path(&base.join(target))
    }
}

fn invalid_git_metadata() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

pub(crate) fn open_git_path(path: &Path) -> io::Result<fs::File> {
    let mut parts = path.components();
    #[cfg(windows)]
    let mut file = windows_git::root(&mut parts)?;
    #[cfg(unix)]
    let mut file = fs::File::open("/")?;
    if parts.next() != Some(Component::RootDir) {
        return Err(invalid_git_metadata());
    }
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(invalid_git_metadata());
        };
        file = open_git_child(&file, name)?;
    }
    Ok(file)
}

pub(crate) fn open_git_child(parent: &fs::File, name: &OsStr) -> io::Result<fs::File> {
    if !parent.metadata()?.is_dir()
        || Path::new(name).file_name() != Some(name)
        || (cfg!(windows) && name.as_encoded_bytes().contains(&b':'))
    {
        return Err(invalid_git_metadata());
    }
    #[cfg(windows)]
    let file = windows_git::child(parent, name)?;
    #[cfg(unix)]
    let file = {
        use std::os::{
            fd::{AsRawFd, FromRawFd},
            unix::ffi::OsStrExt,
        };
        let name = std::ffi::CString::new(name.as_bytes()).map_err(|_| invalid_git_metadata())?;
        // SAFETY: the parent is open and name is one NUL-terminated component.
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: openat returned an owned descriptor.
        unsafe { fs::File::from_raw_fd(fd) }
    };
    if crate::vault::linked(&file.metadata()?) {
        return Err(invalid_git_metadata());
    }
    Ok(file)
}

pub(crate) fn same_git_file(a: &fs::File, b: &fs::File) -> io::Result<bool> {
    #[cfg(windows)]
    return Ok(windows_git::identity(a)? == windows_git::identity(b)?);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (a, b) = (a.metadata()?, b.metadata()?);
        Ok((a.dev(), a.ino()) == (b.dev(), b.ino()))
    }
}

#[cfg(windows)]
mod windows_git {
    use super::invalid_git_metadata;
    use std::{
        ffi::{c_void, OsStr},
        fs::File,
        io,
        os::windows::{
            ffi::OsStrExt,
            io::{AsRawHandle, FromRawHandle},
        },
        path::{Component, Components, Prefix},
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::{
        Foundation::{
            RtlNtStatusToDosError, HANDLE, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, UNICODE_STRING,
        },
        Storage::FileSystem::{
            FileIdInfo, GetFileInformationByHandleEx, QueryDosDeviceW,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_ID_INFO, FILE_SHARE_DELETE,
            FILE_SHARE_READ, FILE_SHARE_WRITE,
        },
    };

    pub(super) fn root(parts: &mut Components<'_>) -> io::Result<File> {
        let Some(Component::Prefix(prefix)) = parts.next() else {
            return Err(invalid_git_metadata());
        };
        let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
            return Err(invalid_git_metadata());
        };
        let drive = [u16::from(letter), u16::from(b':'), 0];
        let mut target = [0_u16; 1024];
        // SAFETY: the input is NUL-terminated and the output buffer holds the advertised length.
        let length =
            unsafe { QueryDosDeviceW(drive.as_ptr(), target.as_mut_ptr(), target.len() as u32) };
        let device = String::from_utf16_lossy(&target[..length as usize]);
        let device = device.split('\0').next().unwrap_or_default();
        if !device
            .strip_prefix(r"\Device\HarddiskVolume")
            .is_some_and(|number| {
                !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
            })
        {
            return Err(invalid_git_metadata());
        }
        // Open the verified device directly, so a subsequent drive-letter remap is irrelevant.
        open(null_mut(), format!("{device}\\").encode_utf16().collect())
    }

    pub(super) fn child(parent: &File, name: &OsStr) -> io::Result<File> {
        let file = open(parent.as_raw_handle(), name.encode_wide().collect())?;
        if identity(&file)?.0 != identity(parent)?.0 {
            return Err(invalid_git_metadata());
        }
        Ok(file)
    }

    pub(super) fn identity(file: &File) -> io::Result<(u64, [u8; 16])> {
        let mut info = FILE_ID_INFO::default();
        // SAFETY: file is open and info has the size required for FileIdInfo.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                (&mut info as *mut FILE_ID_INFO).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((info.VolumeSerialNumber, info.FileId.Identifier))
    }

    // The Win32 path open API cannot accept a directory handle. Use the NT relative open API.
    #[repr(C)]
    struct ObjectAttributes {
        length: u32,
        root: HANDLE,
        name: *const UNICODE_STRING,
        attributes: u32,
        security_descriptor: *const c_void,
        security_qos: *const c_void,
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn NtCreateFile(
            file: *mut HANDLE,
            access: u32,
            attributes: *const ObjectAttributes,
            status: *mut [usize; 2],
            allocation_size: *const i64,
            file_attributes: u32,
            share: u32,
            disposition: u32,
            options: u32,
            ea_buffer: *const c_void,
            ea_length: u32,
        ) -> i32;
    }

    fn open(parent: HANDLE, mut name: Vec<u16>) -> io::Result<File> {
        const FILE_OPEN: u32 = 1;
        const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x20;
        let bytes = u16::try_from(name.len() * 2).map_err(|_| invalid_git_metadata())?;
        if name.contains(&0) {
            return Err(invalid_git_metadata());
        }
        let name = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: name.as_mut_ptr(),
        };
        let attributes = ObjectAttributes {
            length: size_of::<ObjectAttributes>() as u32,
            root: parent,
            name: &name,
            attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
            security_descriptor: null(),
            security_qos: null(),
        };
        let mut handle = null_mut();
        let mut status_block = [0; 2];
        // SAFETY: the name and attributes outlive the call, and the output pointers are writable.
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                FILE_GENERIC_READ,
                &attributes,
                &mut status_block,
                null(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                FILE_OPEN,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                null(),
                0,
            )
        };
        if status < 0 {
            // SAFETY: conversion only consumes the numeric NT status.
            return Err(io::Error::from_raw_os_error(
                unsafe { RtlNtStatusToDosError(status) } as i32,
            ));
        }
        // SAFETY: NtCreateFile returned an owned handle.
        Ok(unsafe { File::from_raw_handle(handle) })
    }
}

pub(crate) fn read_git_file(file: &fs::File, limit: u64) -> io::Result<Vec<u8>> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(invalid_git_metadata());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(invalid_git_metadata());
    }
    Ok(bytes)
}

// The GitHub repository (`owner/name`) a local checkout's `origin` points at, following worktree
// `.git` files to the repository's own config.
fn github_origin(folder: &Path, directory: &fs::File) -> Option<String> {
    let dot_git = open_git_child(directory, ".git".as_ref()).ok()?;
    let git_dir = if dot_git.metadata().ok()?.is_dir() {
        dot_git
    } else {
        let text = String::from_utf8(read_git_file(&dot_git, GIT_POINTER_LIMIT).ok()?).ok()?;
        let target = git_pointer(folder, text.strip_prefix("gitdir:")?)?;
        let target_dir = open_git_path(&target).ok()?;
        match open_git_child(&target_dir, "commondir".as_ref()) {
            Ok(common) => {
                let text =
                    String::from_utf8(read_git_file(&common, GIT_POINTER_LIMIT).ok()?).ok()?;
                open_git_path(&git_pointer(&target, &text)?).ok()?
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => target_dir,
            Err(_) => return None,
        }
    };
    let config = open_git_child(&git_dir, "config".as_ref()).ok()?;
    let config = String::from_utf8(read_git_file(&config, GIT_CONFIG_LIMIT).ok()?).ok()?;
    let mut in_origin = false;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            in_origin = line == "[remote \"origin\"]";
        } else if in_origin {
            if let Some(url) = line.strip_prefix("url").map(|r| r.trim_start()) {
                return github_name(url.strip_prefix('=')?.trim());
            }
        }
    }
    None
}

// `owner/name` from a GitHub remote URL in https, ssh or scp form.
pub fn github_name(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))
        .or_else(|| url.strip_prefix("git@github.com:"))?;
    let name = rest.trim_end_matches('/').trim_end_matches(".git");
    crate::projects::valid_name(name).then(|| name.to_string())
}

// Main chats match by their workspace label. Independently configured checkouts can also be
// matched by their Git origin.
pub fn sessions_by_project(
    tracked: &[Project],
    rows: &[CatalogSession],
    now: i64,
    checkouts: &[PathBuf],
    origin: &dyn Fn(&Path) -> Origin,
) -> HashMap<String, Sessions> {
    let (mut result, mut folders) = match_sessions(tracked, rows, checkouts, origin);
    summarise(&mut result, &mut folders, now)
}

// Indexed passages at or below which a main chat is a quick exchange (a test prompt, a greeting,
// a hook probe such as "Reply with OK") rather than work on the project: a system prompt, one
// request, one reply and perhaps one injected note.
pub const QUICK_EXCHANGE_PASSAGES: u64 = 4;

// Hook and connection probes ("Reply with the single word OK") can collect a few extra injected
// passages, so they are recognised by their request as well.
static PROBE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(?:please\s+)?(?:reply|respond|answer|say)\s+(?:with\s+)?(?:only\s+|just\s+)?(?:the\s+)?(?:single\s+|one\s+)?word\b")
        .expect("valid pattern")
});

// Whether a request is a hook or connection probe rather than work.
pub fn probe(text: &str) -> bool {
    PROBE.is_match(&TAG.replace_all(text, " "))
}

fn worked(row: &CatalogSession) -> bool {
    let probe = [&row.title, &row.description]
        .iter()
        .any(|text| probe(text));
    row.passages > QUICK_EXCHANGE_PASSAGES && !probe
}

fn checkout_key(path: &str) -> String {
    if cfg!(windows) {
        crate::digest::project_key(path)
    } else {
        path.into()
    }
}

// Main chats per tracked repository (lower-cased `owner/name`), and the folders they came from.
// Quick exchanges are left out.
#[allow(clippy::type_complexity)]
pub fn match_sessions<'a>(
    tracked: &[Project],
    rows: &'a [CatalogSession],
    checkouts: &[PathBuf],
    origin: &dyn Fn(&Path) -> Origin,
) -> (
    HashMap<String, Vec<&'a CatalogSession>>,
    HashMap<String, Vec<String>>,
) {
    let mut origins = checkouts
        .iter()
        .filter_map(|path| {
            let path = local_absolute_path(path)?;
            Some((checkout_key(path.to_str()?), (path, None)))
        })
        .collect::<HashMap<_, _>>();
    let mut result: HashMap<String, Vec<&CatalogSession>> = HashMap::new();
    let mut folders: HashMap<String, Vec<String>> = HashMap::new();
    for row in rows.iter().filter(|r| r.kind == "main" && worked(r)) {
        let root = project_root(&row.project);
        if root.is_empty() {
            continue;
        }
        let remote: &Origin = match origins.get_mut(&checkout_key(&root)) {
            Some((path, cached)) => cached.get_or_insert_with(|| origin(path)),
            None => &Origin::Unknown,
        };
        let folder = project_name(&root).to_lowercase();
        let owner = tracked.iter().find(|p| match remote {
            Origin::GitHub(remote) => remote.eq_ignore_ascii_case(&p.repo.name),
            Origin::Other => false,
            Origin::Unknown => p
                .repo
                .name
                .rsplit('/')
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case(&folder)),
        });
        if let Some(project) = owner {
            let key = project.repo.name.to_lowercase();
            let list = folders.entry(key.clone()).or_default();
            if !list.contains(&root) {
                list.push(root.clone());
            }
            result.entry(key).or_default().push(row);
        }
    }
    (result, folders)
}

pub(crate) fn summarise(
    result: &mut HashMap<String, Vec<&CatalogSession>>,
    folders: &mut HashMap<String, Vec<String>>,
    now: i64,
) -> HashMap<String, Sessions> {
    result
        .iter_mut()
        .map(|(key, rows)| {
            rows.sort_by_key(|r| std::cmp::Reverse(parse_time(&r.last_active)));
            let recent = rows
                .iter()
                .filter(|r| now - parse_time(&r.last_active) <= RECENT_SESSIONS_MS)
                .collect::<Vec<_>>();
            let mut harnesses: Vec<(String, usize)> = vec![];
            for row in &recent {
                match harnesses.iter_mut().find(|(h, _)| *h == row.harness) {
                    Some((_, n)) => *n += 1,
                    None => harnesses.push((row.harness.clone(), 1)),
                }
            }
            harnesses.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            let latest = rows
                .iter()
                .take(3)
                .map(|r| RecentSession {
                    id: r.id.clone(),
                    title: display_title(r),
                    harness: r.harness.clone(),
                    last_active: r.last_active.clone(),
                    latest_message: crate::redaction::Redactor::default()
                        .mask(&r.latest_message)
                        .chars()
                        .take(300)
                        .collect(),
                })
                .collect();
            let mut list = folders.remove(key).unwrap_or_default();
            list.sort();
            // Counted over the same seven days as the session counts.
            let streak = recent.first().map(|first| {
                let count = recent
                    .iter()
                    .take_while(|r| r.harness == first.harness)
                    .count();
                (first.harness.clone(), count)
            });
            let status = Sessions {
                streak,
                recent: recent.len(),
                harnesses,
                last_active: rows.first().map(|r| r.last_active.clone()),
                latest,
                folders: list,
            };
            (key.clone(), status)
        })
        .collect()
}

impl Projects {
    pub(crate) fn status_table(&self) -> Result<rusqlite::Connection> {
        let db = self.db()?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS status(name TEXT PRIMARY KEY COLLATE NOCASE,value TEXT,fetched INTEGER,error TEXT);",
        )?;
        Ok(db)
    }

    // Each tracked project's status. GitHub is asked again for projects whose last answer is older
    // than FRESH_FOR_MS, or for all of them when `refresh` is set; a failure keeps the last answer
    // and says why. `only` limits the list to one repository.
    pub fn status(
        &self,
        github: std::result::Result<&dyn GitHubStatus, String>,
        rows: &[CatalogSession],
        refresh: bool,
        only: Option<&str>,
        now: i64,
        origin: &dyn Fn(&Path) -> Origin,
    ) -> Result<Vec<ProjectStatus>> {
        let tracked = self.tracked()?;
        let chosen = tracked
            .iter()
            .filter(|p| only.is_none_or(|o| o.eq_ignore_ascii_case(&p.repo.name)))
            .collect::<Vec<_>>();
        if let Some(only) = only {
            if chosen.is_empty() {
                return Err(error(format!("{only} is not a tracked project.")));
            }
        }
        let (preferences, _, _) = crate::suggestions::preferences(self.data());
        let mut sessions =
            sessions_by_project(&tracked, rows, now, &preferences.project_checkouts, origin);
        let db = self.status_table()?;
        // Stale repositories are asked for together, a few at a time, so a cold portfolio takes
        // about as long as its slowest repositories rather than all of them in turn.
        let mut answers: HashMap<String, Result<Remote>> = HashMap::new();
        let mut stale = vec![];
        {
            for project in &chosen {
                let fetched: Option<Option<i64>> = db
                    .query_row(
                        "SELECT fetched FROM status WHERE name=?1",
                        [&project.repo.name],
                        |r| r.get(0),
                    )
                    .optional()?;
                if refresh || fetched.flatten().is_none_or(|at| now - at >= FRESH_FOR_MS) {
                    stale.push(project.repo.name.clone());
                }
            }
        }
        if let Ok(github) = github {
            let watched = self.watched_prs()?;
            for batch in stale.chunks(PARALLEL_REQUESTS) {
                std::thread::scope(|scope| {
                    let handles = batch
                        .iter()
                        .map(|name| {
                            let numbers = watched
                                .get(&name.to_lowercase())
                                .map_or(&[][..], Vec::as_slice);
                            (
                                name,
                                scope.spawn(move || github.status_with_pulls(name, numbers)),
                            )
                        })
                        .collect::<Vec<_>>();
                    for (name, handle) in handles {
                        let answer = handle
                            .join()
                            .unwrap_or_else(|_| Err(error("The GitHub request failed.")));
                        answers.insert(name.clone(), answer);
                    }
                });
            }
        }
        let mut statuses = vec![];
        for project in chosen {
            let name = &project.repo.name;
            let mut status = ProjectStatus::cached(
                &db,
                project,
                sessions.remove(&name.to_lowercase()).unwrap_or_default(),
            )?;
            if let (Err(unavailable), true) = (&github, stale.contains(name)) {
                // Not saved: the last answer stays, and the next call with `gh` asks again.
                status.error = Some(unavailable.clone());
            }
            if let Some(answer) = answers.remove(name) {
                match answer {
                    Ok(answer) => {
                        db.execute(
                            "INSERT OR REPLACE INTO status VALUES(?1,?2,?3,NULL)",
                            params![name, serde_json::to_string(&answer).map_err(error)?, now],
                        )?;
                        (status.remote, status.fetched, status.error) = (answer, Some(now), None);
                    }
                    Err(e) => {
                        db.execute(
                            "INSERT INTO status VALUES(?1,NULL,NULL,?2) ON CONFLICT(name) DO UPDATE SET error=?2",
                            params![name, e.message],
                        )?;
                        status.error = Some(e.message);
                    }
                }
            }
            statuses.push(status);
        }
        self.reconcile_dispatched(&statuses, now)?;
        Ok(statuses)
    }
}

impl ProjectStatus {
    pub(crate) fn cached(
        db: &rusqlite::Connection,
        project: &Project,
        sessions: Sessions,
    ) -> Result<Self> {
        let (value, fetched, error): (Option<String>, Option<i64>, Option<String>) = db
            .query_row(
                "SELECT value,fetched,error FROM status WHERE name=?1",
                [&project.repo.name],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .unwrap_or_default();
        Ok(Self {
            name: project.repo.name.clone(),
            url: project.repo.url.clone(),
            description: project.repo.description.clone(),
            pushed_at: project.repo.pushed_at.clone(),
            archived: project.repo.archived,
            fetched,
            error,
            remote: value
                .and_then(|v| serde_json::from_str(&v).ok())
                .unwrap_or_default(),
            sessions,
        })
    }
}

fn day(value: &str) -> &str {
    value.get(..10).unwrap_or(value)
}

// The portfolio's status as Markdown, for the command line and MCP. With `full`, document
// excerpts are included.
pub fn markdown(statuses: &[ProjectStatus], full: bool) -> String {
    markdown_with(statuses, full, None)
}

// As `markdown`, with each project's charter (by lower-cased name) under its heading, and a note
// where a project has none.
pub fn markdown_with(
    statuses: &[ProjectStatus],
    full: bool,
    charters: Option<&HashMap<String, crate::charters::Charter>>,
) -> String {
    if statuses.is_empty() {
        return "No tracked projects. Choose them in Tezcatl's Projects view or with `tezcatl-cli projects track OWNER/NAME`.\n".into();
    }
    let mut text = String::new();
    for status in statuses {
        text += &format!("## {}\n\n", status.name);
        if !status.description.trim().is_empty() {
            text += &format!("{}\n\n", status.description.trim());
        }
        match charters.map(|c| c.get(&status.name.to_lowercase())) {
            None => {}
            Some(Some(charter)) if full => text += &crate::charters::summary(charter),
            Some(Some(charter)) => {
                text += &format!(
                    "- Charter: {}{}{}{}\n",
                    charter.tier,
                    charter.rank.map(|r| format!(" #{r}")).unwrap_or_default(),
                    if charter.goal.is_empty() {
                        String::new()
                    } else {
                        format!(" · goal: {}", charter.goal)
                    },
                    if charter.milestone.name.is_empty() {
                        String::new()
                    } else {
                        format!(" · milestone: {}", charter.milestone.name)
                    }
                )
            }
            Some(None) => {
                text += "- Charter: none yet (the owner has not said what they want from it)\n"
            }
        }
        if let Some(e) = &status.error {
            text += &format!(
                "- GitHub request failed: {e}{}\n",
                if status.fetched.is_some() {
                    " Showing the last answer."
                } else {
                    ""
                }
            );
        }
        let remote = &status.remote;
        if status.fetched.is_some() {
            let failing = remote
                .pulls
                .iter()
                .filter(|p| p.checks == "failing")
                .count();
            let conflicts = remote
                .pulls
                .iter()
                .filter(|p| p.mergeable == "CONFLICTING")
                .count();
            let mut notes = vec![];
            if failing > 0 {
                notes.push(format!("{failing} failing checks"));
            }
            if conflicts > 0 {
                notes.push(format!("{conflicts} with conflicts"));
            }
            text += &format!(
                "- Pull requests: {} open{}\n",
                remote.pulls.len(),
                if notes.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", notes.join(", "))
                }
            );
            for pull in &remote.pulls {
                let mut flags = vec![format!("checks {}", pull.checks)];
                if pull.draft {
                    flags.push("draft".into());
                }
                if !pull.review.is_empty() {
                    flags.push(pull.review.to_lowercase().replace('_', " "));
                }
                if pull.mergeable == "CONFLICTING" {
                    flags.push("merge conflict".into());
                }
                text += &format!(
                    "  - #{} {} ({}, updated {})\n",
                    pull.number,
                    pull.title,
                    flags.join(", "),
                    day(&pull.updated)
                );
            }
            let ready = remote
                .issues
                .iter()
                .filter(|i| i.ready())
                .collect::<Vec<_>>();
            let blocked = remote.issues.iter().filter(|i| i.blocked).count();
            text += &format!(
                "- Issues: {} open, {} labelled ready and unblocked{}\n",
                remote.issues.len(),
                ready.len(),
                if blocked > 0 {
                    format!(", {blocked} blocked by other issues")
                } else {
                    String::new()
                }
            );
            for issue in ready.iter().take(5) {
                text += &format!("  - #{} {}\n", issue.number, issue.title);
            }
            if !remote.commits.is_empty() {
                text += "- Recent commits:\n";
                for commit in &remote.commits {
                    text += &format!(
                        "  - {} {} ({}, {})\n",
                        commit.sha,
                        commit.message,
                        commit.author,
                        day(&commit.date)
                    );
                }
            }
            if remote.documents.is_empty() {
                text += "- No plan or handoff document found.\n";
            }
            for document in &remote.documents {
                if full {
                    text += &format!(
                        "- {}:\n\n{}\n\n",
                        document.path,
                        document
                            .excerpt
                            .lines()
                            .map(|l| format!("    {l}"))
                            .collect::<Vec<_>>()
                            .join("\n")
                    );
                } else {
                    text += &format!("- Plan or handoff: {}\n", document.path);
                }
            }
        } else if status.error.is_none() {
            text += "- GitHub has not been asked yet.\n";
        }
        let sessions = &status.sessions;
        match &sessions.last_active {
            None => text += "- No harness sessions found for this project.\n",
            Some(last) => {
                let harnesses = sessions
                    .harnesses
                    .iter()
                    .map(|(h, n)| format!("{h} {n}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                text += &format!(
                    "- Harness sessions in the last 7 days: {}{}; last active {}\n",
                    sessions.recent,
                    if harnesses.is_empty() {
                        String::new()
                    } else {
                        format!(" ({harnesses})")
                    },
                    day(last)
                );
                for session in &sessions.latest {
                    text += &format!(
                        "  - {} · {} · {}\n",
                        session.harness,
                        day(&session.last_active),
                        session.title
                    );
                }
            }
        }
        text += "\n";
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{git_pointer, open_git_child, open_git_path, read_git_file};
    use std::path::Path;

    #[test]
    fn worktree_pointers_reject_network_device_and_drive_relative_paths() {
        let base = Path::new(if cfg!(windows) {
            r"C:\fixture\worktree"
        } else {
            "/fixture/worktree"
        });
        for pointer in [
            r"\\synthetic.invalid\share\fixture",
            "//synthetic.invalid/share/fixture",
            r"\\?\C:\fixture\metadata",
            r"\\.\C:\fixture\metadata",
            r"C:fixture\metadata",
            "metadata\nsecond path",
        ] {
            assert!(git_pointer(base, pointer).is_none(), "{pointer:?}");
        }
    }

    #[test]
    fn metadata_reads_stay_with_the_open_directory_and_file() {
        let fixture = tempfile::tempdir().unwrap();
        let original = fixture.path().canonicalize().unwrap().join("git-dir");
        std::fs::create_dir(&original).unwrap();
        std::fs::write(original.join("config"), "original").unwrap();
        let open_directory = open_git_path(&original).unwrap();

        let retained = original.with_file_name("retained");
        std::fs::rename(&original, &retained).unwrap();
        std::fs::create_dir(&original).unwrap();
        std::fs::write(original.join("config"), "replacement").unwrap();
        let file = open_git_child(&open_directory, "config".as_ref()).unwrap();

        std::fs::rename(retained.join("config"), retained.join("previous")).unwrap();
        std::fs::write(retained.join("config"), "another entry").unwrap();
        assert_eq!(read_git_file(&file, 32).unwrap(), b"original");
    }
}
