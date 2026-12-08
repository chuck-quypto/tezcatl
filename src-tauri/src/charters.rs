// The owner's intent for each tracked project: a charter with its tier, goal, what finished
// looks like, the current milestone and how much Tezcatl may do on its own. Charters are
// Markdown files with TOML front matter in a private GitHub repository the owner owns (by default
// `<login>/portfolio`), so the same intent is seen on every computer and by any agent. A local
// copy in `projects.sqlite` keeps them readable offline; edits made offline are pushed on the
// next sync and merged field by field with edits made elsewhere.
//
// A project without a charter gets a draft made from what GitHub and the session index show.
// Drafts are never written to the repository: only what the owner confirmed or said is.
use crate::{
    project_status::ProjectStatus,
    projects::{GhCli, Projects, GITHUB_HOST},
    redaction::{self, Redactor},
    vault::Error,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::OnceLock,
};

#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, Error>;
// Charters synced longer ago than this are fetched again before they are read.
pub const SYNC_AFTER_MS: i64 = 15 * 60 * 1000;
const RETRY_AFTER_MS: i64 = 2 * 60 * 1000;
const FOLDER: &str = "charters";
const MAX_TEXT: usize = 16 * 1024;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

pub const TIERS: [&str; 5] = ["focus", "active", "maintain", "parked", "done"];
pub const ATTENTION: [&str; 4] = ["daily", "weekly", "monthly", "only-when-blocked"];
pub const AUTONOMY: [&str; 4] = ["suggest", "approve-each", "standing", "milestone"];
pub const HARNESSES: [&str; 3] = ["any", "codex", "claude"];

fn error(e: impl ToString) -> Error {
    Error {
        kind: "charters",
        message: e.to_string(),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct Milestone {
    pub name: String,
    pub done_when: Vec<String>,
    // A date, YYYY-MM-DD.
    pub target: String,
    // When the owner set this milestone, YYYY-MM-DD: work before it was not aimed at it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub since: String,
}
impl Milestone {
    fn is_empty(&self) -> bool {
        self.name.is_empty() && self.done_when.is_empty() && self.target.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct Budget {
    // Unattended runs a day; 0 means none.
    pub runs_per_day: u32,
}

// The front matter. Every field is optional in the file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
struct Front {
    repo: String,
    tier: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    rank: Option<u32>,
    goal: String,
    done_when: Vec<String>,
    attention: String,
    autonomy: String,
    standing: Vec<String>,
    harness: String,
    updated: String,
    #[serde(skip_serializing_if = "Milestone::is_empty")]
    milestone: Milestone,
    #[serde(skip_serializing_if = "is_zero_budget")]
    budget: Budget,
}
fn is_zero_budget(budget: &Budget) -> bool {
    budget.runs_per_day == 0
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    pub date: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Charter {
    pub repo: String,
    // focus, active, maintain, parked or done
    pub tier: String,
    // Order within the tier, 1 first.
    pub rank: Option<u32>,
    pub goal: String,
    pub done_when: Vec<String>,
    pub milestone: Milestone,
    // daily, weekly, monthly or only-when-blocked; empty until the owner says.
    pub attention: String,
    // suggest, approve-each, standing or milestone; suggest until the owner raises it.
    pub autonomy: String,
    pub standing: Vec<String>,
    // any, codex or claude
    pub harness: String,
    pub budget: Budget,
    pub updated: String,
    // What the owner cares about, what to avoid, context an agent needs.
    pub notes: String,
    pub decisions: Vec<Decision>,
    // What Tezcatl or an agent should ask the owner next.
    pub questions: Vec<String>,
}

// The charter body's own headings, in order. Notes may hold other headings of their own.
const SECTIONS: [&str; 3] = ["Notes", "Decisions", "Open questions"];

fn heading(line: &str) -> Option<usize> {
    let title = line.trim().strip_prefix("## ")?.trim();
    SECTIONS.iter().position(|s| s.eq_ignore_ascii_case(title))
}

// A section's text: up to the next of the charter's own headings that follows it.
fn section(body: &str, name: &str) -> String {
    let at = SECTIONS.iter().position(|s| *s == name).unwrap_or(0);
    let mut lines = body.lines();
    let mut found = vec![];
    while let Some(line) = lines.next() {
        if heading(line) == Some(at) {
            for line in lines.by_ref() {
                if heading(line).is_some_and(|h| h > at) {
                    break;
                }
                found.push(line);
            }
            break;
        }
    }
    found.join("\n").trim().to_string()
}

fn items(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("- ").map(|i| i.trim().to_string()))
        .filter(|i| !i.is_empty())
        .collect()
}

impl Charter {
    fn parse_for(repo: &str, text: &str) -> Result<Self> {
        let mut plan = Self::parse(text)?;
        plan.check_repo(repo)?;
        if plan.repo.is_empty() {
            plan.repo = repo.into();
        }
        Ok(plan)
    }

    fn check_repo(&self, repo: &str) -> Result<()> {
        if !self.repo.is_empty() && !self.repo.eq_ignore_ascii_case(repo) {
            return Err(error(format!(
                "The charter at {} names a different repository.",
                path_of(repo)
            )));
        }
        Ok(())
    }

    pub(crate) fn revision(&self) -> String {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(self.to_text().as_bytes()))
    }

    pub fn parse(text: &str) -> Result<Charter> {
        let text = text.replace("\r\n", "\n");
        let rest = text
            .strip_prefix("+++\n")
            .ok_or_else(|| error("A charter starts with +++ front matter."))?;
        let end = rest
            .find("\n+++")
            .ok_or_else(|| error("The charter's front matter has no closing +++."))?;
        let front: Front = toml::from_str(&rest[..end]).map_err(|e| {
            error(format!(
                "The charter's front matter does not parse: {}",
                e.message()
            ))
        })?;
        let body = rest[end + 4..].trim_start_matches('\n');
        let decisions = items(&section(body, "Decisions"))
            .into_iter()
            .map(|item| match item.split_once(": ") {
                Some((date, text))
                    if date.len() == 10 && date.chars().all(|c| c.is_ascii_digit() || c == '-') =>
                {
                    Decision {
                        date: date.into(),
                        text: text.into(),
                    }
                }
                _ => Decision {
                    date: String::new(),
                    text: item,
                },
            })
            .collect();
        Ok(Charter {
            repo: front.repo,
            tier: front.tier,
            rank: front.rank,
            goal: front.goal,
            done_when: front.done_when,
            milestone: front.milestone,
            attention: front.attention,
            autonomy: front.autonomy,
            standing: front.standing,
            harness: front.harness,
            budget: front.budget,
            updated: front.updated,
            notes: section(body, "Notes"),
            decisions,
            questions: items(&section(body, "Open questions")),
        })
    }

    pub fn to_text(&self) -> String {
        let front = Front {
            repo: self.repo.clone(),
            tier: self.tier.clone(),
            rank: self.rank,
            goal: self.goal.clone(),
            done_when: self.done_when.clone(),
            attention: self.attention.clone(),
            autonomy: self.autonomy.clone(),
            standing: self.standing.clone(),
            harness: self.harness.clone(),
            updated: self.updated.clone(),
            milestone: self.milestone.clone(),
            budget: self.budget.clone(),
        };
        let mut text = format!(
            "+++\n{}+++\n\n# {}\n\n## Notes\n\n",
            toml::to_string(&front).unwrap_or_default(),
            self.repo
        );
        if !self.notes.trim().is_empty() {
            // A line in the notes that reads like one of the charter's own headings is demoted,
            // so it can never end the notes early.
            let notes = self
                .notes
                .trim()
                .lines()
                .map(|l| {
                    if heading(l).is_some() {
                        format!("#{l}")
                    } else {
                        l.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            text += &format!("{notes}\n\n");
        }
        text += "## Decisions\n\n";
        for decision in &self.decisions {
            text += &if decision.date.is_empty() {
                format!("- {}\n", decision.text)
            } else {
                format!("- {}: {}\n", decision.date, decision.text)
            };
        }
        if !self.decisions.is_empty() {
            text += "\n";
        }
        text += "## Open questions\n\n";
        for question in &self.questions {
            text += &format!("- {question}\n");
        }
        text
    }

    fn fields(&self) -> serde_json::Map<String, Value> {
        match serde_json::to_value(self) {
            Ok(Value::Object(map)) => map,
            _ => Default::default(),
        }
    }

    fn permissions_review(&self, allowed: &Self) -> Change {
        Change {
            autonomy: (self.autonomy != allowed.autonomy
                && AUTONOMY.contains(&self.autonomy.as_str()))
            .then(|| self.autonomy.clone()),
            standing: (self.standing != allowed.standing).then(|| self.standing.clone()),
            runs_per_day: (self.budget != allowed.budget).then_some(self.budget.runs_per_day),
            ..Default::default()
        }
    }

    pub(crate) fn unattended_runs(&self) -> u32 {
        if crate::dispatch::dispatches(&self.autonomy) {
            self.budget.runs_per_day
        } else {
            0
        }
    }

    fn restrict_permissions(&mut self) -> Change {
        let restricted = Self {
            autonomy: if self.autonomy.is_empty() {
                ""
            } else {
                "suggest"
            }
            .into(),
            ..Default::default()
        };
        let review = self.permissions_review(&restricted);
        self.autonomy = restricted.autonomy;
        self.standing.clear();
        self.budget = Budget::default();
        review
    }
}

// Keep both sides' decisions and prefer local edits to planning fields.
pub fn merge(base: &Charter, ours: &Charter, theirs: &Charter) -> Charter {
    merge_with_review(Some(base), ours, theirs).0
}

fn concurrent_change<T: PartialEq>(base: &T, ours: &T, theirs: &T) -> bool {
    ours != theirs && ours != base && theirs != base
}

fn merge_with_review(
    base: Option<&Charter>,
    ours: &Charter,
    theirs: &Charter,
) -> (Charter, Change) {
    let default = Charter::default();
    let (base_fields, our_fields) = (base.unwrap_or(&default).fields(), ours.fields());
    let mut merged = theirs.fields();
    for (key, value) in our_fields {
        if key != "decisions" && base_fields.get(&key) != Some(&value) {
            merged.insert(key, value);
        }
    }
    let mut charter: Charter =
        serde_json::from_value(Value::Object(merged)).unwrap_or_else(|_| theirs.clone());
    charter.decisions = theirs.decisions.clone();
    for decision in &ours.decisions {
        if !charter.decisions.contains(decision) {
            charter.decisions.push(decision.clone());
        }
    }
    let mut review = Change::default();
    if let Some(base) = base {
        if concurrent_change(&base.budget, &ours.budget, &theirs.budget) {
            let (ours, theirs) = (ours.budget.runs_per_day, theirs.budget.runs_per_day);
            charter.budget.runs_per_day = ours.min(theirs);
            review.runs_per_day = Some(ours.max(theirs));
        }
        if concurrent_change(&base.autonomy, &ours.autonomy, &theirs.autonomy) {
            let (ours, theirs) = (ours.autonomy.as_str(), theirs.autonomy.as_str());
            let permits = crate::dispatch::dispatches;
            let restricted = if !permits(theirs) {
                theirs
            } else if !permits(ours) {
                ours
            } else {
                "approve-each"
            };
            charter.autonomy = restricted.into();
            review.autonomy = [ours, theirs]
                .into_iter()
                .find(|level| *level != restricted && permits(level))
                .map(String::from);
        }
        if concurrent_change(&base.standing, &ours.standing, &theirs.standing) {
            charter
                .standing
                .retain(|entry| theirs.standing.contains(entry));
            let mut requested = ours.standing.clone();
            requested.extend(
                theirs
                    .standing
                    .iter()
                    .filter(|entry| !ours.standing.contains(entry))
                    .cloned(),
            );
            if requested
                .iter()
                .any(|entry| !charter.standing.contains(entry))
            {
                review.standing = Some(requested);
            }
        }
    } else {
        // Without a common base, only the destination can establish permissions.
        charter.autonomy.clone_from(&theirs.autonomy);
        charter.standing.clone_from(&theirs.standing);
        charter.budget.clone_from(&theirs.budget);
        review = ours.permissions_review(theirs);
    }
    if charter.unattended_runs() > ours.unattended_runs().max(theirs.unattended_runs()) {
        if crate::dispatch::dispatches(&theirs.autonomy) {
            review
                .runs_per_day
                .get_or_insert(charter.budget.runs_per_day);
            charter.budget = theirs.budget.clone();
        } else {
            review
                .autonomy
                .get_or_insert_with(|| charter.autonomy.clone());
            charter.autonomy.clone_from(&theirs.autonomy);
        }
    }
    (charter, review)
}

// A change the owner made or stated. Unset fields are left as they are.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Change {
    pub tier: Option<String>,
    pub rank: Option<u32>,
    pub goal: Option<String>,
    pub done_when: Option<Vec<String>>,
    pub milestone: Option<String>,
    pub milestone_done_when: Option<Vec<String>>,
    pub milestone_target: Option<String>,
    pub attention: Option<String>,
    pub autonomy: Option<String>,
    pub standing: Option<Vec<String>>,
    pub harness: Option<String>,
    pub runs_per_day: Option<u32>,
    pub notes: Option<String>,
    pub questions: Option<Vec<String>>,
    // Logged in the charter's decisions with the date, so nobody asks again.
    pub decision: Option<String>,
}

fn one_of(field: &str, value: &str, allowed: &[&str]) -> Result<String> {
    let value = value.trim().to_lowercase();
    if allowed.contains(&value.as_str()) {
        Ok(value)
    } else {
        Err(error(format!(
            "{field} must be one of {}; got \"{value}\".",
            allowed.join(", ")
        )))
    }
}

fn date_ok(value: &str) -> bool {
    value.is_empty() || chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok()
}

pub(crate) enum DecisionSource {
    Owner,
    Mcp,
}

impl Change {
    pub fn is_empty(&self) -> bool {
        self == &Change::default()
    }

    pub(crate) fn requires_owner(&self) -> bool {
        self.autonomy.is_some() || self.standing.is_some() || self.runs_per_day.is_some()
    }

    fn masked(&self, redactor: &mut Redactor) -> Self {
        let mut clean = |text: &String| redactor.mask(text.trim());
        let mut list = |items: &Vec<String>| {
            items
                .iter()
                .map(&mut clean)
                .filter(|i| !i.is_empty())
                .collect()
        };
        Self {
            done_when: self.done_when.as_ref().map(&mut list),
            milestone_done_when: self.milestone_done_when.as_ref().map(&mut list),
            standing: self.standing.as_ref().map(&mut list),
            questions: self.questions.as_ref().map(list),
            goal: self.goal.as_ref().map(&mut clean),
            milestone: self.milestone.as_ref().map(&mut clean),
            notes: self.notes.as_ref().map(&mut clean),
            decision: self.decision.as_ref().map(clean),
            ..self.clone()
        }
    }

    // Applies the change, masking secrets in free text: charters are pushed to GitHub.
    pub fn apply(&self, charter: &mut Charter, today: &str) -> Result<()> {
        self.masked(&mut Redactor::default())
            .apply_masked(charter, today)
    }

    fn apply_masked(&self, charter: &mut Charter, today: &str) -> Result<()> {
        if let Some(tier) = &self.tier {
            charter.tier = one_of("tier", tier, &TIERS)?;
        }
        if let Some(rank) = self.rank {
            charter.rank = (rank > 0).then_some(rank);
        }
        if let Some(attention) = &self.attention {
            charter.attention = one_of("attention", attention, &ATTENTION)?;
        }
        if let Some(autonomy) = &self.autonomy {
            charter.autonomy = one_of("autonomy", autonomy, &AUTONOMY)?;
        }
        if let Some(harness) = &self.harness {
            charter.harness = one_of("harness", harness, &HARNESSES)?;
        }
        if let Some(target) = &self.milestone_target {
            let target = target.trim();
            if !date_ok(target) {
                return Err(error("A milestone target is a date, YYYY-MM-DD."));
            }
            charter.milestone.target = target.into();
        }
        if let Some(runs) = self.runs_per_day {
            charter.budget.runs_per_day = runs.min(50);
        }
        if let Some(done_when) = &self.done_when {
            charter.done_when.clone_from(done_when);
        }
        if let Some(done_when) = &self.milestone_done_when {
            charter.milestone.done_when.clone_from(done_when);
        }
        if let Some(standing) = &self.standing {
            charter.standing.clone_from(standing);
        }
        if let Some(questions) = &self.questions {
            charter.questions.clone_from(questions);
        }
        if let Some(goal) = &self.goal {
            charter.goal.clone_from(goal);
        }
        if let Some(name) = &self.milestone {
            if name != &charter.milestone.name {
                charter.milestone.since = if name.is_empty() {
                    String::new()
                } else {
                    today.into()
                };
            }
            charter.milestone.name.clone_from(name);
        }
        if let Some(notes) = &self.notes {
            charter.notes.clone_from(notes);
        }
        if let Some(decision) = &self.decision {
            if !decision.is_empty() {
                charter.decisions.push(Decision {
                    date: today.into(),
                    text: decision.clone(),
                });
            }
        }
        charter.updated = today.into();
        if charter.to_text().len() > MAX_TEXT {
            return Err(error("A charter is limited to 16 KiB; shorten the notes."));
        }
        Ok(())
    }
}

// Where charters are kept: the owner's portfolio repository on GitHub, or a fake in tests.
pub trait Store {
    // The repository (owner/name) charters live in.
    fn name(&self) -> String;
    // The identity that owns the bases and SHAs from this listing.
    fn sync_identity(&self) -> Result<String> {
        Ok(self.name())
    }
    fn check_current(&self) -> Result<()> {
        Ok(())
    }
    fn check_destination(&self) -> Result<()> {
        self.check_current()
    }
    // Charters read from here may authorize unattended work: only a repository the signed-in
    // account owns, with no other collaborators, can do that.
    fn check_authority(&self) -> Result<()> {
        self.check_destination()
    }
    // Every charter file: path and blob SHA. Creates the repository first when it is missing.
    fn list(&self) -> Result<Vec<(String, String)>>;
    // A dispatch is read-only with respect to the portfolio.
    fn list_existing(&self) -> Result<Vec<(String, String)>> {
        self.list()
    }
    fn read(&self, path: &str, sha: &str) -> Result<String>;
    // Remote preflight runs before the caller locks the local revision for submission.
    fn prepare_write(&self) -> Result<()> {
        self.check_destination()
    }
    // Writes a file, replacing the version `sha` names (none for a new file), and returns the new
    // blob SHA. A conflict is an error whose message contains "conflict".
    fn write(&self, path: &str, text: &str, sha: Option<&str>, message: &str) -> Result<String>;
}

pub fn path_of(repo: &str) -> String {
    format!("{FOLDER}/{repo}.md")
}

fn repo_of(path: &str) -> Option<String> {
    let name = path
        .strip_prefix(&format!("{FOLDER}/"))?
        .strip_suffix(".md")?;
    crate::projects::valid_name(name).then(|| name.to_string())
}

type GhCommand = dyn Fn(&[&str]) -> Result<String> + Send + Sync;

#[derive(PartialEq)]
enum PortfolioRepo {
    Login,
    Named(String),
}

impl PortfolioRepo {
    fn selected(data: &Path) -> Result<Option<Self>> {
        let (preferences, _, _) = crate::suggestions::preferences(data);
        if let Some(reason) = preferences.load_error {
            return Err(error(reason));
        }
        Ok(match preferences.portfolio_repo.as_deref().map(str::trim) {
            Some("local" | "") => None,
            Some(name) => Some(Self::Named(name.into())),
            None => Some(Self::Login),
        })
    }

    fn resolve(&self, login: &str) -> Result<String> {
        let repo = match self {
            Self::Named(name) => name.clone(),
            Self::Login => format!("{login}/portfolio"),
        };
        if !crate::projects::valid_name(&repo) {
            return Err(error(format!(
                "portfolio_repo must be owner/name; got \"{repo}\"."
            )));
        }
        Ok(repo)
    }
}

// The GitHub CLI against the owner's portfolio repository.
struct GitHubStore {
    gh: Box<GhCommand>,
    repo: String,
    data: PathBuf,
    selection: PortfolioRepo,
    account: String,
    identity: OnceLock<String>,
}

fn upload_secret(repo: &str, text: &str) -> Option<Error> {
    let kind = redaction::outbound_secret(text)?;
    let field = Charter::parse(text)
        .ok()
        .and_then(|plan| {
            plan.fields().into_iter().find_map(|(name, value)| {
                let contains_secret = match value.as_str() {
                    Some(text) => redaction::outbound_secret(text),
                    None => redaction::outbound_secret(&value.to_string()),
                };
                contains_secret.map(|_| name)
            })
        })
        .or_else(|| {
            let (front, _) = text.strip_prefix("+++")?.split_once("\n+++")?;
            redaction::outbound_secret(front).map(|_| "front matter".into())
        })
        .unwrap_or_else(|| "file text".into());
    Some(error(format!(
        "The {repo} charter has an unmasked {} in {field}. Remove it before syncing this plan.",
        redaction::label(kind)
    )))
}

fn not_found(e: &Error) -> bool {
    e.message.contains("Not Found") || e.message.contains("HTTP 404")
}

fn github_login(gh: &GhCommand) -> Result<String> {
    let login = gh(&["api", "user", "--jq", ".login"])?;
    let login = login.trim();
    if !crate::projects::valid_name(&format!("{login}/portfolio")) {
        return Err(error("GitHub did not confirm the signed-in account."));
    }
    Ok(login.into())
}

impl GitHubStore {
    fn check_account(&self) -> Result<()> {
        self.check_current()?;
        let account = github_login(self.gh.as_ref())?;
        if !self.account.eq_ignore_ascii_case(&account) {
            return Err(error("The signed-in GitHub account changed."));
        }
        self.check_current()
    }

    fn verify_repository(&self) -> Result<()> {
        self.check_current()?;
        let repo = &self.repo;
        let metadata: Value =
            serde_json::from_str(&(self.gh)(&["api", &format!("repos/{repo}")])?).map_err(error)?;
        if metadata["visibility"] != "private" {
            return Err(error(format!(
                "GitHub did not confirm that {GITHUB_HOST}/{repo} is private."
            )));
        }
        let id = crate::projects::repository_id(repo, &metadata)?;
        self.check_account()?;
        let destination = format!(
            "{GITHUB_HOST}/{}#{id}@{}",
            repo.to_ascii_lowercase(),
            self.account.to_ascii_lowercase(),
        );
        if self.identity.get_or_init(|| destination.clone()) != &destination {
            return Err(sync_changed());
        }
        Ok(())
    }

    fn list_files(&self) -> Result<Vec<(String, String)>> {
        let repo = &self.repo;
        let tree = match (self.gh)(&["api", &format!("repos/{repo}/git/trees/HEAD?recursive=1")]) {
            Ok(tree) => tree,
            Err(e) if e.message.contains("is empty") || e.message.contains("HTTP 409") => {
                return Ok(vec![])
            }
            Err(e) => return Err(e),
        };
        let tree: Value = serde_json::from_str(&tree).map_err(error)?;
        if tree["truncated"] == true {
            return Err(error("GitHub returned an incomplete charter listing."));
        }
        let entries = tree["tree"]
            .as_array()
            .ok_or_else(|| error("GitHub did not return a charter listing."))?;
        Ok(entries
            .iter()
            .filter(|e| e["type"] == "blob")
            .filter_map(|e| {
                let path = e["path"].as_str()?;
                repo_of(path)?;
                Some((path.to_string(), e["sha"].as_str()?.to_string()))
            })
            .collect())
    }
}

impl Store for GitHubStore {
    fn name(&self) -> String {
        self.repo.clone()
    }

    fn sync_identity(&self) -> Result<String> {
        self.identity.get().cloned().ok_or_else(sync_changed)
    }

    fn check_current(&self) -> Result<()> {
        if PortfolioRepo::selected(&self.data)?.as_ref() != Some(&self.selection) {
            return Err(sync_changed());
        }
        Ok(())
    }

    fn check_destination(&self) -> Result<()> {
        self.verify_repository()
    }

    fn check_authority(&self) -> Result<()> {
        self.verify_repository()?;
        let repo = &self.repo;
        let account = &self.account;
        let metadata: Value =
            serde_json::from_str(&(self.gh)(&["api", &format!("repos/{repo}")])?).map_err(error)?;
        let owner = &metadata["owner"];
        if owner["type"] != "User"
            || !owner["login"]
                .as_str()
                .is_some_and(|login| login.eq_ignore_ascii_case(account))
        {
            return Err(error(format!(
                "{GITHUB_HOST}/{repo} is not owned by the signed-in account {account}, so its charters cannot authorize unattended work."
            )));
        }
        let collaborators: Value = serde_json::from_str(&(self.gh)(&[
            "api",
            &format!("repos/{repo}/collaborators?affiliation=all&per_page=100"),
        ])?)
        .map_err(error)?;
        let collaborators = collaborators
            .as_array()
            .ok_or_else(|| error("GitHub did not return the portfolio's collaborators."))?;
        if collaborators.len() >= 100
            || collaborators.iter().any(|person| {
                !person["login"]
                    .as_str()
                    .is_some_and(|login| login.eq_ignore_ascii_case(account))
            })
        {
            return Err(error(format!(
                "{GITHUB_HOST}/{repo} has other collaborators who could change its charters, so they cannot authorize unattended work. Remove them, or keep charters in a portfolio only you can write."
            )));
        }
        self.verify_repository()
    }

    fn list(&self) -> Result<Vec<(String, String)>> {
        match self.verify_repository() {
            Err(e) if self.identity.get().is_none() && not_found(&e) => {
                self.check_account()?;
                (self.gh)(&[
                    "repo",
                    "create",
                    &self.repo,
                    "--private",
                    "--description",
                    "Project charters: intent, priority and autonomy for each project, kept by Tezcatl.",
                ])?;
                self.verify_repository()?;
            }
            result => result?,
        }
        self.list_files()
    }

    fn list_existing(&self) -> Result<Vec<(String, String)>> {
        self.verify_repository()?;
        self.list_files()
    }

    fn read(&self, _path: &str, sha: &str) -> Result<String> {
        use base64::Engine;
        let blob: Value = serde_json::from_str(&(self.gh)(&[
            "api",
            &format!("repos/{}/git/blobs/{sha}", self.repo),
        ])?)
        .map_err(error)?;
        let encoded = blob["content"]
            .as_str()
            .unwrap_or_default()
            .split_whitespace()
            .collect::<String>();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(error)?;
        String::from_utf8(bytes).map_err(error)
    }

    fn write(&self, path: &str, text: &str, sha: Option<&str>, message: &str) -> Result<String> {
        use base64::Engine;
        let project = repo_of(path).ok_or_else(|| error("The charter upload path is invalid."))?;
        if let Some(problem) = upload_secret(&project, text) {
            return Err(problem);
        }
        let repo = &self.repo;
        let mut body = serde_json::json!({
            "message": message,
            "content": base64::engine::general_purpose::STANDARD.encode(text),
        });
        if let Some(sha) = sha {
            body["sha"] = sha.into();
        }
        let mut file = tempfile::NamedTempFile::new()?;
        std::io::Write::write_all(&mut file, body.to_string().as_bytes())?;
        // Check the login again after preparing the request body under the write reservation.
        self.check_account()?;
        let answer = (self.gh)(&[
            "api",
            "-X",
            "PUT",
            &format!("repos/{repo}/contents/{path}"),
            "--input",
            &file.path().to_string_lossy(),
        ])
        .map_err(|e| {
            if e.message.contains("HTTP 409") || e.message.contains("does not match") {
                error(format!("conflict: {path} changed on GitHub."))
            } else {
                e
            }
        })?;
        let answer: Value = serde_json::from_str(&answer).map_err(error)?;
        answer["content"]["sha"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| error("GitHub did not return the saved charter."))
    }
}

// Where this computer keeps charters, from routing.toml: the portfolio repository through the
// GitHub CLI, or none ("local").
// A store, or none when charters are kept on this computer only.
pub type MaybeStore = Option<Box<dyn Store>>;

pub(crate) fn check_destination(data: &Path, store: Option<&dyn Store>) -> Result<()> {
    match store {
        Some(store) => store.check_destination(),
        None if PortfolioRepo::selected(data)?.is_none() => Ok(()),
        None => Err(sync_changed()),
    }
}

pub(crate) fn local_storage(data: &Path) -> Result<bool> {
    Ok(PortfolioRepo::selected(data)?.is_none())
}

pub fn store(data: &Path) -> Result<MaybeStore> {
    connect_store(data, || {
        let gh = GhCli::installed()?;
        Ok(Box::new(move |args| gh.run_on_github(args)))
    })
}

fn connect_store(
    data: &Path,
    connect: impl FnOnce() -> Result<Box<GhCommand>>,
) -> Result<MaybeStore> {
    let Some(selected) = PortfolioRepo::selected(data)? else {
        return Ok(None);
    };
    let gh = connect()?;
    let account = github_login(gh.as_ref())?;
    let repo = selected.resolve(&account)?;
    Ok(Some(Box::new(GitHubStore {
        repo,
        gh,
        data: data.into(),
        selection: selected,
        account,
        identity: OnceLock::new(),
    })))
}

#[cfg(test)]
pub(crate) fn store_with(
    data: &Path,
    connect: impl FnOnce() -> Result<Box<GhCommand>>,
) -> Result<MaybeStore> {
    connect_store(data, || {
        let gh = connect()?;
        Ok(Box::new(move |args| {
            // Older CLI fixtures only provided the repository name and visibility, and model a
            // portfolio the signed-in owner holds alone.
            if let ["api", path] = args {
                if let Some(repo) = path.strip_prefix("repos/").and_then(|path| {
                    path.strip_suffix("/collaborators?affiliation=all&per_page=100")
                }) {
                    let owner = repo.split('/').next().unwrap_or_default();
                    return Ok(serde_json::json!([{ "login": owner }]).to_string());
                }
            }
            let response = gh(args)?;
            if !matches!(args, ["api", path] if path.starts_with("repos/") && path.matches('/').count() == 2)
            {
                return Ok(response);
            }
            let owner = match args {
                ["api", path] => path
                    .trim_start_matches("repos/")
                    .split('/')
                    .next()
                    .unwrap_or_default(),
                _ => "",
            };
            match serde_json::from_str::<Value>(&response) {
                Ok(Value::Object(mut metadata)) => {
                    metadata
                        .entry("owner")
                        .or_insert(serde_json::json!({ "login": owner, "type": "User" }));
                    metadata.entry("id").or_insert(Value::from(1));
                    Ok(Value::Object(metadata).to_string())
                }
                _ => Ok(response),
            }
        }))
    })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub at: i64,
    // owner/name, or empty when charters are kept on this computer only.
    pub repo: String,
    pub error: Option<String>,
    // Local changes not yet on GitHub.
    pub pending: usize,
    // While syncing is off, the stored bases and SHAs still belong to this destination.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_repo: Option<String>,
}

fn sync_changed() -> Error {
    error("The plan storage destination changed or another sync started during sync.")
}

fn selection(data: &Path) -> std::result::Result<Option<PortfolioRepo>, String> {
    PortfolioRepo::selected(data).map_err(|e| e.message)
}

struct SyncRun<'a> {
    data: &'a Path,
    selection: std::result::Result<Option<PortfolioRepo>, String>,
    revision: i64,
    base_repo: Option<String>,
}

impl SyncRun<'_> {
    fn check(&self, db: &Connection) -> Result<()> {
        let current: i64 = db.query_row(
            "SELECT revision FROM charter_sync_runs WHERE id=1",
            [],
            |row| row.get(0),
        )?;
        if current != self.revision || selection(self.data) != self.selection {
            return Err(sync_changed());
        }
        Ok(())
    }

    fn transaction<'db>(&self, db: &'db mut Connection) -> Result<Transaction<'db>> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.check(&tx)?;
        Ok(tx)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Proposal {
    pub id: i64,
    pub repo: String,
    pub change: Change,
    pub reason: String,
    // The owner's words the change comes from.
    pub quote: String,
    pub created: i64,
}

pub fn today(now: i64) -> String {
    chrono::DateTime::from_timestamp_millis(now)
        .map(|t| t.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

impl Projects {
    pub(crate) fn charter_db(&self) -> Result<Connection> {
        let db = self.db()?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS charters(repo TEXT PRIMARY KEY COLLATE NOCASE,text TEXT NOT NULL,base TEXT,sha TEXT,pending INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS charter_sync(id INTEGER PRIMARY KEY CHECK(id=1),value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS charter_sync_runs(id INTEGER PRIMARY KEY CHECK(id=1),revision INTEGER NOT NULL,base_repo TEXT);
             CREATE TABLE IF NOT EXISTS charter_proposals(id INTEGER PRIMARY KEY AUTOINCREMENT,repo TEXT NOT NULL,change TEXT NOT NULL,reason TEXT NOT NULL,quote TEXT NOT NULL,created INTEGER NOT NULL,state TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS charter_local_grants(repo TEXT PRIMARY KEY COLLATE NOCASE);",
        )?;
        Ok(db)
    }

    // Every confirmed charter, by lower-cased repository name.
    pub fn charters(&self) -> Result<HashMap<String, Charter>> {
        Self::read_charters(&self.charter_db()?)
    }

    pub(crate) fn read_charters(db: &Connection) -> Result<HashMap<String, Charter>> {
        let mut stmt = db.prepare("SELECT repo,text FROM charters")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut found = HashMap::new();
        for row in rows {
            let (repo, text) = row?;
            // A file broken by a hand edit is skipped, not fatal; sync reports it.
            if let Ok(charter) = Charter::parse_for(&repo, &text) {
                found.insert(repo.to_lowercase(), charter);
            }
        }
        Ok(found)
    }

    pub fn charter_sync_status(&self) -> Result<Option<SyncStatus>> {
        let db = self.charter_db()?;
        let mut status = Self::read_sync(&db)?;
        if status.is_none() {
            // Even a superseded first sync can leave local work queued for the current route.
            let pending = db.query_row(
                "SELECT count(*) FROM charters WHERE pending=1 AND EXISTS(SELECT 1 FROM charter_sync_runs)",
                [],
                |r| r.get::<_, i64>(0),
            )? as usize;
            return Ok((pending > 0).then_some(SyncStatus {
                pending,
                ..Default::default()
            }));
        }
        if let Some(status) = status
            .as_mut()
            .filter(|s| !s.repo.is_empty() || s.error.is_some())
        {
            // A plan kept locally has no SHA until its first upload to the selected repository.
            status.pending = db.query_row(
                "SELECT count(*) FROM charters WHERE pending=1 OR (base IS NULL AND sha IS NULL AND ?1)",
                [!status.repo.is_empty()],
                |r| r.get::<_, i64>(0),
            )? as usize;
        }
        Ok(status)
    }

    fn read_sync(db: &Connection) -> Result<Option<SyncStatus>> {
        let value: Option<String> = db
            .query_row("SELECT value FROM charter_sync WHERE id=1", [], |r| {
                r.get(0)
            })
            .optional()?;
        value
            .map(|v| serde_json::from_str::<SyncStatus>(&v).map_err(error))
            .transpose()
    }

    #[cfg(test)]
    fn save_sync(&self, status: &SyncStatus) -> Result<()> {
        Self::save_sync_in(&self.charter_db()?, status)
    }

    fn save_sync_in(db: &Connection, status: &SyncStatus) -> Result<()> {
        db.execute(
            "INSERT OR REPLACE INTO charter_sync VALUES(1,?1)",
            [serde_json::to_string(status).map_err(error)?],
        )?;
        Ok(())
    }

    fn begin_sync(&self) -> Result<SyncRun<'_>> {
        let mut db = self.charter_db()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let selection = selection(self.data());
        let previous_repo = Self::read_sync(&tx)?.and_then(|s| {
            s.base_repo
                .or_else(|| (!s.repo.is_empty()).then_some(s.repo))
        });
        let (revision, base_repo) = tx.query_row(
            "INSERT INTO charter_sync_runs VALUES(1,1,?1)
             ON CONFLICT(id) DO UPDATE SET revision=revision+1 RETURNING revision,base_repo",
            [previous_repo],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        tx.commit()?;
        Ok(SyncRun {
            data: self.data(),
            selection,
            revision,
            base_repo,
        })
    }

    fn finish_sync(&self, run: &SyncRun<'_>, status: &SyncStatus) -> Result<()> {
        let mut db = self.charter_db()?;
        let tx = run.transaction(&mut db)?;
        if matches!(run.selection, Ok(None)) && status.repo.is_empty() && status.error.is_none() {
            Self::review_local_grants(&tx, status.at)?;
        }
        Self::save_sync_in(&tx, status)?;
        run.check(&tx)?;
        tx.commit()?;
        Ok(())
    }

    // Brings the local copy and the repository together: new and changed files come in, local
    // edits go out, and both sides' edits to one charter are merged. A failure is recorded and
    // leaves local edits pending for the next sync.
    pub fn sync_charters(&self, store: Option<&dyn Store>, now: i64) -> Result<SyncStatus> {
        self.sync_attempt(&self.begin_sync()?, store, now)
    }

    pub(crate) fn sync_selected_charters(&self, now: i64) -> Result<SyncStatus> {
        let run = self.begin_sync()?;
        let store = store(self.data())?;
        self.sync_attempt(&run, store.as_deref(), now)
    }

    fn sync_attempt(
        &self,
        run: &SyncRun<'_>,
        store: Option<&dyn Store>,
        now: i64,
    ) -> Result<SyncStatus> {
        let Some(store) = store else {
            if !matches!(run.selection, Ok(None)) {
                return Err(sync_changed());
            }
            let status = SyncStatus {
                at: now,
                base_repo: run.base_repo.clone(),
                ..Default::default()
            };
            self.finish_sync(run, &status)?;
            return Ok(status);
        };
        store.check_current()?;
        let repo = store.name();
        let result = self.sync_with(run, store, now);
        store.check_current()?;
        let status = SyncStatus {
            at: now,
            repo,
            error: result.as_ref().err().map(|e| e.message.clone()),
            pending: 0,
            base_repo: None,
        };
        self.finish_sync(run, &status)?;
        result?;
        Ok(self.charter_sync_status()?.unwrap_or(status))
    }

    fn sync_with(&self, run: &SyncRun<'_>, store: &dyn Store, now: i64) -> Result<()> {
        let mut db = self.charter_db()?;
        run.check(&db)?;
        // Only revisions present before the first remote call belong to this sync.
        let mut local = {
            let mut stmt = db.prepare(
                "SELECT repo,text,base,sha,pending OR (base IS NOT NULL AND text<>base) FROM charters",
            )?;
            let rows = stmt.query_map([], |r| {
                let name: String = r.get(0)?;
                Ok((
                    name.to_lowercase(),
                    (
                        name,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, bool>(4)?,
                    ),
                ))
            })?;
            rows.collect::<rusqlite::Result<HashMap<_, _>>>()?
        };
        let listing = store.list()?;
        let destination = store.sync_identity()?;
        let trusted = run
            .base_repo
            .as_ref()
            .is_some_and(|repo| repo.eq_ignore_ascii_case(&destination));
        let mut remote = Vec::new();
        for (path, sha) in listing {
            let Some(repo) = repo_of(&path) else { continue };
            let known = local
                .get(&repo.to_lowercase())
                .filter(|_| trusted)
                .and_then(|(name, _, base, sha, _)| {
                    Charter::parse_for(name, base.as_deref()?).ok()?;
                    sha.as_ref()
                });
            let text = if known == Some(&sha) {
                None
            } else {
                let text = store.read(&path, &sha)?;
                // Keep reporting malformed files through the existing charter diagnostics.
                if let Ok(plan) = Charter::parse(&text) {
                    plan.check_repo(&repo)?;
                }
                Some(text)
            };
            remote.push((repo, sha, text));
        }
        let tx = run.transaction(&mut db)?;
        store.check_destination()?;
        tx.execute("DELETE FROM charter_local_grants", [])?;
        // Older local-only syncs sometimes cleared pending even when the base differed.
        tx.execute(
            "UPDATE charters SET pending=1 WHERE pending=0 AND base IS NOT NULL AND text<>base",
            [],
        )?;
        if !trusted {
            // A SHA of unknown origin cannot establish a deletion or authorize an update.
            // Keep evidence of prior sync even for revisions edited during the remote listing.
            tx.execute(
                "UPDATE charters SET base=COALESCE(base,text),sha=NULL WHERE sha IS NOT NULL",
                [],
            )?;
        }
        let mut uploads = Vec::new();
        let listed_charters = !remote.is_empty();
        for (repo, sha, theirs) in remote {
            let Some((name, text, base, known, pending)) = local.remove(&repo.to_lowercase())
            else {
                if let Some(text) = theirs {
                    tx.execute(
                        "INSERT INTO charters VALUES(?1,?2,?2,?3,0) ON CONFLICT(repo) DO NOTHING",
                        params![repo, text, sha],
                    )?;
                }
                continue;
            };
            let known = known.filter(|_| trusted);
            let Some(theirs) = theirs else {
                if pending {
                    uploads.push((name, text, known));
                }
                continue;
            };
            let base = known
                .as_ref()
                .and(base.as_deref())
                .and_then(|b| Charter::parse_for(&name, b).ok());
            let mut review = Change::default();
            let merged = if pending || base.is_none() {
                let ours = Charter::parse_for(&name, &text)?;
                let remote = Charter::parse_for(&name, &theirs)?;
                let (merged, proposed) = merge_with_review(base.as_ref(), &ours, &remote);
                review = proposed;
                if merged == remote {
                    theirs.clone()
                } else {
                    merged.to_text()
                }
            } else {
                theirs.clone()
            };
            let differs = merged != theirs;
            let updated = tx.execute(
                "UPDATE charters SET text=?2,base=?3,sha=?4,pending=?5
                 WHERE repo=?1 AND text=?6 AND sha IS ?7 AND pending=?8",
                params![name, merged, theirs, sha, differs, text, known, pending],
            )?;
            if updated == 1 {
                let reason = if base.is_some() {
                    "Review conflicting permissions. Sync kept the more restrictive settings."
                } else {
                    "Review permissions from the local plan before applying them to this portfolio."
                };
                Self::queue_permissions_review(&tx, &name, &review, reason, now)?;
                if differs {
                    uploads.push((name, merged, Some(sha)));
                }
            }
        }
        for (name, text, base, sha, pending) in local.into_values() {
            let previously_synced = base.is_some() || sha.is_some();
            let sha = sha.filter(|_| trusted);
            if !pending && listed_charters && sha.is_some() {
                // A nonempty listing can remove a clean plan only if it is still that revision.
                tx.execute(
                    "DELETE FROM charters WHERE repo=?1 AND text=?2 AND sha=?3 AND pending=0",
                    params![name, text, sha],
                )?;
                continue;
            }
            if trusted && !pending && sha.is_none() && base.is_some() {
                // Retained planning text from an earlier empty listing.
                continue;
            }
            if !previously_synced {
                uploads.push((name, text, None));
                continue;
            }
            let mut plan = Charter::parse_for(&name, &text)?;
            let review = plan.restrict_permissions();
            let migrated = if review.is_empty() {
                text.clone()
            } else {
                plan.to_text()
            };
            // Keep a clean local plan after an empty listing without re-creating the remote file.
            let retain = !pending && sha.is_some();
            if tx.execute(
                "UPDATE charters SET text=?2,sha=NULL,pending=NOT ?6,
                 base=CASE WHEN ?6 THEN ?2 ELSE base END
                 WHERE repo=?1 AND text=?3 AND sha IS ?4 AND pending=?5",
                params![name, migrated, text, sha, pending, retain],
            )? == 1
            {
                Self::queue_permissions_review(
                    &tx,
                    &name,
                    &review,
                    "This portfolio has no charter for the project. Review the previous plan's permissions before restoring them.",
                    now,
                )?;
                if !retain {
                    uploads.push((name, migrated, None));
                }
            }
        }
        tx.execute(
            "UPDATE charter_sync_runs SET base_repo=?1 WHERE id=1",
            [destination],
        )?;
        run.check(&tx)?;
        tx.commit()?;

        let mut blocked_upload = None;
        for (repo, text, sha) in uploads {
            run.check(&db)?;
            store.prepare_write()?;
            // Hold the write reservation across the PUT, so neither a plan edit nor a new sync
            // can supersede the revision between this final check and submission.
            let tx = run.transaction(&mut db)?;
            store.check_current()?;
            let current: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM charters WHERE repo=?1 AND text=?2 AND sha IS ?3
                 AND (pending=1 OR sha IS NULL))",
                params![repo, text, sha],
                |row| row.get(0),
            )?;
            if !current {
                continue;
            }
            if let Some(problem) = upload_secret(&repo, &text) {
                blocked_upload.get_or_insert(problem);
                continue;
            }
            Charter::parse_for(&repo, &text)?;
            store.check_destination()?;
            let saved_sha = store.write(
                &path_of(&repo),
                &text,
                sha.as_deref(),
                &format!("Update the {repo} charter"),
            )?;
            store.check_current()?;
            tx.execute(
                "UPDATE charters SET base=?2,sha=?4,pending=0 WHERE repo=?1 AND text=?2 AND sha IS ?3",
                params![repo, text, sha, saved_sha],
            )?;
            run.check(&tx)?;
            tx.commit()?;
        }
        blocked_upload.map_or(Ok(()), Err)
    }

    fn queue_permissions_review(
        db: &Connection,
        repo: &str,
        review: &Change,
        reason: &str,
        now: i64,
    ) -> Result<()> {
        if !review.is_empty() {
            let review = review.masked(&mut Redactor::default());
            db.execute(
                "INSERT INTO charter_proposals(repo,change,reason,quote,created,state)
                 VALUES(?1,?2,?3,'',?4,'open')",
                params![
                    repo,
                    serde_json::to_string(&review).map_err(error)?,
                    reason,
                    now
                ],
            )?;
        }
        Ok(())
    }

    fn review_local_grants(db: &Connection, now: i64) -> Result<()> {
        const REASON: &str = "Review the portfolio grant before using it for local dispatch.";
        let mut stmt = db.prepare(
            "SELECT c.repo,c.text FROM charters c JOIN repos r ON r.name=c.repo
             WHERE r.decision='tracked' AND (c.base IS NOT NULL OR c.sha IS NOT NULL)
             AND NOT EXISTS(SELECT 1 FROM charter_local_grants g WHERE g.repo=c.repo)",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (repo, text) = row?;
            let Ok(mut plan) = Charter::parse_for(&repo, &text) else {
                continue;
            };
            if plan.unattended_runs() != 0 {
                let review = plan.restrict_permissions().masked(&mut Redactor::default());
                let change = serde_json::to_string(&review).map_err(error)?;
                db.execute(
                    "INSERT INTO charter_proposals(repo,change,reason,quote,created,state)
                     SELECT ?1,?2,?3,'',?4,'open' WHERE NOT EXISTS(
                         SELECT 1 FROM charter_proposals
                         WHERE repo=?1 AND change=?2 AND reason=?3 AND state<>'accepted')",
                    params![repo, change, REASON, now],
                )?;
            }
        }
        Ok(())
    }

    // Syncs when the last sync is older than SYNC_AFTER_MS. A failure becomes a notice; the local
    // copy is still shown.
    pub fn sync_charters_if_stale(
        &self,
        store: impl FnOnce() -> Result<MaybeStore>,
        now: i64,
    ) -> Option<String> {
        let last = self.charter_sync_status().ok().flatten();
        // A failed sync is retried sooner, but not on every call while GitHub is unreachable.
        let wait = |s: &SyncStatus| {
            if s.error.is_some() {
                RETRY_AFTER_MS
            } else {
                SYNC_AFTER_MS
            }
        };
        if last.as_ref().is_some_and(|s| now - s.at < wait(s)) {
            return None;
        }
        let result = self.begin_sync().and_then(|run| match store() {
            Ok(store) => self.sync_attempt(&run, store.as_deref(), now),
            Err(e) => {
                // Recorded, so the failure shows and is not retried on every call.
                self.finish_sync(
                    &run,
                    &SyncStatus {
                        at: now,
                        error: Some(e.message.clone()),
                        ..last.unwrap_or_default()
                    },
                )?;
                Err(e)
            }
        });
        result.err().map(|e| {
            format!(
                "Charters could not be synced with GitHub ({}); showing the copy on this computer.",
                e.message
            )
        })
    }

    // The repository the last sync used, if any.
    pub fn charter_repo(&self) -> Option<String> {
        self.charter_sync_status()
            .ok()
            .flatten()
            .map(|s| s.repo)
            .filter(|r| !r.is_empty())
    }

    // A charter's saved text, parsed; an error when a hand edit broke it, so it is never
    // silently replaced.
    pub(crate) fn stored_charter(db: &Connection, name: &str) -> Result<Option<Charter>> {
        let row: Option<(String, String)> = db
            .query_row(
                "SELECT repo,text FROM charters WHERE repo=?1",
                [name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        row.map(|(repo, text)| {
            Charter::parse_for(&repo, &text).map_err(|e| {
                error(format!(
                    "The {name} charter does not read ({}). Fix or delete {} in the portfolio repository first.",
                    e.message,
                    path_of(name)
                ))
            })
        })
        .transpose()
    }

    fn save_charter(tx: &Transaction<'_>, name: &str, charter: &Charter) -> Result<()> {
        tx.execute(
            "INSERT INTO charters VALUES(?1,?2,NULL,NULL,1) ON CONFLICT(repo) DO UPDATE SET text=?2,pending=1",
            params![name, charter.to_text()],
        )?;
        Ok(())
    }

    pub(crate) fn tracked_name(db: &Connection, repo: &str) -> Result<String> {
        db.query_row(
            "SELECT name FROM repos WHERE name=?1 AND decision='tracked'",
            [repo.trim()],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| error(format!("{repo} is not a tracked project.")))
    }

    // Applies a change to a tracked project's charter (starting one when it has none) and tries to
    // push it. Returns the charter and a notice when it is saved here but not yet on GitHub.
    pub fn set_charter(
        &self,
        repo: &str,
        change: &Change,
        store: Option<&dyn Store>,
        focus_limit: usize,
        now: i64,
    ) -> Result<(Charter, Option<String>)> {
        let (mut saved, notice) = self.set_charters(
            &[(repo.to_string(), change.clone())],
            store,
            focus_limit,
            now,
        )?;
        Ok((saved.remove(0), notice))
    }

    // Several changes, each saved as it is applied, then one sync. The first one that fails stops
    // the rest; those before it stay saved.
    pub fn set_charters(
        &self,
        changes: &[(String, Change)],
        store: Option<&dyn Store>,
        focus_limit: usize,
        now: i64,
    ) -> Result<(Vec<Charter>, Option<String>)> {
        let mut saved = vec![];
        let mut failure = None;
        for (repo, change) in changes {
            match self.apply_change(repo, change, focus_limit, now) {
                Ok(charter) => saved.push(charter),
                Err(e) => {
                    failure = Some(e);
                    break;
                }
            }
        }
        let notice = self.sync_saved(store.filter(|_| !saved.is_empty()), now);
        match failure {
            Some(e) => Err(e),
            None => Ok((saved, notice)),
        }
    }

    pub(crate) fn sync_saved(&self, store: Option<&dyn Store>, now: i64) -> Option<String> {
        self.sync_charters(Some(store?), now).err().map(|e| {
            format!(
                "Saved on this computer; it goes to GitHub on the next sync ({}).",
                e.message
            )
        })
    }

    fn apply_change(
        &self,
        repo: &str,
        change: &Change,
        focus_limit: usize,
        now: i64,
    ) -> Result<Charter> {
        if change.is_empty() {
            return Err(error("Say what to change in the charter."));
        }
        let mut db = self.charter_db()?;
        let name = Self::tracked_name(&db, repo)?;
        Self::update_charter(&mut db, &name, change, focus_limit, now)
    }

    fn update_charter(
        db: &mut Connection,
        name: &str,
        change: &Change,
        focus_limit: usize,
        now: i64,
    ) -> Result<Charter> {
        // Acquire the write lock before reading the permissions this edit must preserve.
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let charter = Self::change_in(&tx, name, change, None, focus_limit, now)?;
        tx.commit()?;
        Ok(charter)
    }

    pub(crate) fn change_in(
        tx: &Transaction<'_>,
        name: &str,
        change: &Change,
        reviewed_revision: Option<&str>,
        focus_limit: usize,
        now: i64,
    ) -> Result<Charter> {
        let stored = Self::stored_charter(tx, name)?;
        if let Some(revision) = reviewed_revision {
            if stored
                .as_ref()
                .is_none_or(|plan| plan.revision() != revision)
            {
                return Err(crate::steering::stale_answer());
            }
        }
        if stored.is_none() && change.tier.is_none() {
            return Err(error(format!(
                "{name} has no charter yet: start it with its tier (focus, active, maintain, parked or done), asking the owner how important it is now."
            )));
        }
        let mut charter = stored.unwrap_or(Charter {
            repo: name.into(),
            autonomy: "suggest".into(),
            harness: "any".into(),
            ..Default::default()
        });
        let was = charter.tier.clone();
        change.apply(&mut charter, &today(now))?;
        if charter.tier != was {
            let charters = Self::read_charters(tx)?;
            if charter.tier == "focus" {
                let mut focus = charters
                    .values()
                    .filter(|c| c.tier == "focus" && !c.repo.eq_ignore_ascii_case(name))
                    .map(|c| c.repo.clone())
                    .collect::<Vec<_>>();
                focus.sort();
                if focus.len() >= focus_limit {
                    return Err(error(format!(
                        "Focus is limited to {focus_limit} projects ({}). Move one to active first, or raise focus_limit in routing.toml.",
                        focus.join(", ")
                    )));
                }
            }
            if change.rank.is_none() {
                // Joins the end of its new tier.
                let last = charters
                    .values()
                    .filter(|c| c.tier == charter.tier && !c.repo.eq_ignore_ascii_case(name))
                    .filter_map(|c| c.rank)
                    .max()
                    .unwrap_or(0);
                charter.rank = Some(last + 1);
            }
        }
        Self::save_charter(tx, name, &charter)?;
        Ok(charter)
    }

    // Moves a tracked project one place up (or down) among the tracked projects in its tier, and
    // renumbers them. Charters of projects not tracked on this computer keep their ranks.
    pub fn move_charter(
        &self,
        repo: &str,
        up: bool,
        store: Option<&dyn Store>,
        now: i64,
    ) -> Result<Option<String>> {
        let tracked = self
            .tracked()?
            .into_iter()
            .map(|p| p.repo.name.to_lowercase())
            .collect::<Vec<_>>();
        let mut db = self.charter_db()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let charters = Self::read_charters(&tx)?;
        let charter = charters
            .get(&repo.to_lowercase())
            .filter(|_| tracked.contains(&repo.to_lowercase()))
            .ok_or_else(|| error(format!("{repo} has no charter yet.")))?;
        let mut tier = charters
            .iter()
            .filter(|(key, c)| c.tier == charter.tier && tracked.contains(key))
            .map(|(key, c)| (key.clone(), c.clone()))
            .collect::<Vec<_>>();
        tier.sort_by_key(|(key, c)| (c.rank.unwrap_or(u32::MAX), key.clone()));
        let at = tier
            .iter()
            .position(|(key, _)| key.eq_ignore_ascii_case(repo))
            .unwrap_or(0);
        let to = if up {
            at.checked_sub(1)
        } else {
            (at + 1 < tier.len()).then_some(at + 1)
        };
        let Some(to) = to else { return Ok(None) };
        tier.swap(at, to);
        let today = today(now);
        for (n, (key, charter)) in tier.iter_mut().enumerate() {
            let rank = Some(n as u32 + 1);
            if charter.rank != rank {
                charter.rank = rank;
                charter.updated = today.clone();
                Self::save_charter(&tx, key, charter)?;
            }
        }
        tx.commit()?;
        Ok(self.sync_saved(store, now))
    }

    pub fn propose_charter_change(
        &self,
        repo: &str,
        change: &Change,
        reason: &str,
        quote: &str,
        now: i64,
    ) -> Result<Proposal> {
        if change.is_empty() {
            return Err(error("A proposal needs at least one change."));
        }
        // Checked now so a bad value is reported to the agent, not to the owner later.
        let mut redactor = Redactor::default();
        let change = change.masked(&mut redactor);
        change.apply_masked(&mut Charter::default(), &today(now))?;
        let (reason, quote) = (redactor.mask(reason.trim()), redactor.mask(quote.trim()));
        let db = self.charter_db()?;
        let name = Self::tracked_name(&db, repo)?;
        db.execute(
            "INSERT INTO charter_proposals(repo,change,reason,quote,created,state) VALUES(?1,?2,?3,?4,?5,'open')",
            params![name, serde_json::to_string(&change).map_err(error)?, reason, quote, now],
        )?;
        Ok(Proposal {
            id: db.last_insert_rowid(),
            repo: name,
            change,
            reason,
            quote,
            created: now,
        })
    }

    pub fn charter_proposals(&self) -> Result<Vec<Proposal>> {
        Self::open_proposals(&self.charter_db()?, None)
    }

    fn open_proposals(db: &Connection, id: Option<i64>) -> Result<Vec<Proposal>> {
        let mut stmt = db.prepare("SELECT id,repo,change,reason,quote,created FROM charter_proposals WHERE state='open' AND (?1 IS NULL OR id=?1) ORDER BY id")?;
        let rows = stmt.query_map([id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })?;
        let mut found = vec![];
        for (id, repo, body, reason, quote, created) in
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        {
            let mut change: Change = serde_json::from_str(&body).map_err(error)?;
            // Older versions saved the unmasked change even though the preview was masked.
            let mut redactor = Redactor::default();
            let masked = change.masked(&mut redactor);
            if redactor.total() > 0 {
                change = masked;
                db.execute(
                    "UPDATE charter_proposals SET change=?2 WHERE id=?1 AND change=?3",
                    params![id, serde_json::to_string(&change).map_err(error)?, body],
                )?;
            }
            found.push(Proposal {
                id,
                repo,
                change,
                reason,
                quote,
                created,
            });
        }
        Ok(found)
    }

    // Accepting applies the change (and logs its reason as a decision); rejecting drops it.
    pub fn decide_charter_proposal(
        &self,
        id: i64,
        accept: bool,
        store: Option<&dyn Store>,
        focus_limit: usize,
        now: i64,
    ) -> Result<Option<String>> {
        self.decide_charter_proposal_as(DecisionSource::Owner, id, accept, store, focus_limit, now)
    }

    pub(crate) fn decide_charter_proposal_as(
        &self,
        source: DecisionSource,
        id: i64,
        accept: bool,
        store: Option<&dyn Store>,
        focus_limit: usize,
        now: i64,
    ) -> Result<Option<String>> {
        let mut db = self.charter_db()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let closed = || error("That proposal is no longer open.");
        let proposal = Self::open_proposals(&tx, Some(id))?
            .pop()
            .ok_or_else(closed)?;
        if accept {
            let mut change = proposal.change;
            if matches!(source, DecisionSource::Mcp) && change.requires_owner() {
                return Err(error(format!(
                    "Only the owner can accept proposal #{id} in Tezcatl (Projects) because it changes autonomy, standing permissions or the daily run budget."
                )));
            }
            if change.decision.is_none() && !proposal.reason.is_empty() {
                change.decision = Some(proposal.reason);
            }
            let name = Self::tracked_name(&tx, &proposal.repo)?;
            Self::change_in(&tx, &name, &change, None, focus_limit, now)?;
            if change.autonomy.is_some()
                && change.runs_per_day.is_some()
                && store.is_none()
                && local_storage(self.data())?
            {
                tx.execute(
                    "INSERT OR IGNORE INTO charter_local_grants VALUES(?1)",
                    [&name],
                )?;
            }
        }
        if tx.execute(
            "UPDATE charter_proposals SET state=?2 WHERE id=?1 AND state='open'",
            params![id, if accept { "accepted" } else { "rejected" }],
        )? != 1
        {
            return Err(closed());
        }
        tx.commit()?;
        Ok(self.sync_saved(store.filter(|_| accept), now))
    }
}

// What a draft charter is made from: one tracked project's status.
fn drafted_tier(status: &ProjectStatus, now: i64) -> (&'static str, String) {
    let pushed = crate::digest::parse_time(&status.pushed_at);
    let days = if pushed > 0 {
        (now - pushed) / DAY_MS
    } else {
        i64::MAX
    };
    if status.archived {
        ("done", "it is archived on GitHub".into())
    } else if status.sessions.recent > 0 {
        (
            "active",
            format!(
                "{} harness sessions on it this week",
                status.sessions.recent
            ),
        )
    } else if days <= 14 {
        ("active", format!("pushed {days} days ago"))
    } else if days <= 90 {
        ("maintain", format!("last pushed {days} days ago"))
    } else if pushed > 0 {
        ("parked", format!("no pushes for {days} days"))
    } else {
        ("parked", "no activity found".into())
    }
}

// The README's opening is preferred: it is usually kept closer to the project than the GitHub
// description, which is written once and forgotten.
fn drafted_goal(status: &ProjectStatus) -> (String, &'static str) {
    match &status.remote.readme {
        Some(readme) if !readme.trim().is_empty() => (readme.clone(), "its README"),
        _ => (status.description.trim().into(), "its GitHub description"),
    }
}

// A charter Tezcatl proposes for a project the owner has not described yet.
pub fn draft(status: &ProjectStatus, now: i64) -> Charter {
    let (tier, _) = drafted_tier(status, now);
    Charter {
        repo: status.name.clone(),
        tier: tier.into(),
        goal: drafted_goal(status).0,
        autonomy: "suggest".into(),
        harness: "any".into(),
        ..Default::default()
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    // The Change field the answer goes into.
    pub field: String,
    pub ask: String,
    // Tezcatl's recommended answer, when it has one, and why.
    pub recommended: String,
    pub why: String,
}

// What to ask the owner next about one project, most important first.
pub fn questions(charter: Option<&Charter>, status: &ProjectStatus, now: i64) -> Vec<Question> {
    let name = &status.name;
    let ask = |field: &str, ask: String, recommended: String, why: String| Question {
        field: field.into(),
        ask,
        recommended,
        why,
    };
    let mut found = vec![];
    let drafted = draft(status, now);
    let charter = match charter {
        Some(charter) => charter,
        None => {
            let (tier, why) = drafted_tier(status, now);
            found.push(ask(
                "tier",
                format!("How important is {name} now: focus, active, maintain, parked or done?"),
                tier.into(),
                why,
            ));
            &drafted
        }
    };
    if charter.goal.is_empty() || found.len() == 1 {
        let (recommended, why) = match drafted_goal(status) {
            (goal, _) if goal.is_empty() => (String::new(), String::new()),
            (goal, source) => (goal, source.into()),
        };
        found.push(ask(
            "goal",
            format!("What is the end goal for {name}, in a sentence or two?"),
            recommended,
            why,
        ));
    }
    if matches!(charter.tier.as_str(), "focus" | "active") {
        if charter.done_when.is_empty() {
            found.push(ask(
                "doneWhen",
                format!("What would make {name} finished?"),
                String::new(),
                String::new(),
            ));
        }
        if charter.milestone.name.is_empty() {
            let next = status.remote.documents.iter().find_map(|d| {
                d.next
                    .as_ref()
                    .map(|n| (n.clone(), format!("the next action in {}", d.path)))
            });
            let (recommended, why) = next.unwrap_or_default();
            found.push(ask(
                "milestone",
                format!("What is the next usable milestone for {name}?"),
                recommended,
                why,
            ));
        } else if charter.milestone.done_when.is_empty() {
            found.push(ask(
                "milestoneDoneWhen",
                format!(
                    "How will we know the milestone \"{}\" is done?",
                    charter.milestone.name
                ),
                String::new(),
                String::new(),
            ));
        }
        if charter.attention.is_empty() {
            let recommended = if charter.tier == "focus" {
                "daily"
            } else {
                "weekly"
            };
            found.push(ask(
                "attention",
                format!("How often do you want to hear about {name}: daily, weekly, monthly or only when blocked?"),
                recommended.into(),
                format!("usual for a {} project", charter.tier),
            ));
        }
        if charter.tier == "focus" && charter.notes.is_empty() {
            found.push(ask(
                "notes",
                format!("Anything an agent working on {name} must know or never do?"),
                String::new(),
                String::new(),
            ));
        }
    }
    for question in &charter.questions {
        found.push(ask(
            "decision",
            question.clone(),
            String::new(),
            String::new(),
        ));
    }
    found
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub repo: String,
    pub charter: Charter,
    // No charter yet: this is Tezcatl's draft, waiting for the owner.
    pub draft: bool,
    pub questions: Vec<Question>,
    // Where a confirmed charter's project stands against its milestone.
    pub briefing: Option<crate::briefing::Briefing>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    // Confirmed charters by tier and rank, then drafts.
    pub entries: Vec<Entry>,
    pub proposals: Vec<Proposal>,
    pub sync: Option<SyncStatus>,
    pub focus_limit: usize,
    pub notices: Vec<String>,
    // Decisions only the owner can make, most consequential first.
    pub asks: Vec<crate::steering::Ask>,
}

pub fn tier_order(tier: &str) -> usize {
    TIERS.iter().position(|t| *t == tier).unwrap_or(TIERS.len())
}

pub fn overview(
    projects: &Projects,
    statuses: &[ProjectStatus],
    focus_limit: usize,
    notices: Vec<String>,
    now: i64,
) -> Result<Overview> {
    let db = projects.charter_db()?;
    let charters = Projects::read_charters(&db)?;
    // An archived project without a charter is finished as far as anyone knows; it waits on nobody.
    let mut entries = statuses
        .iter()
        .filter(|status| !status.archived || charters.contains_key(&status.name.to_lowercase()))
        .map(|status| {
            let charter = charters.get(&status.name.to_lowercase());
            Entry {
                repo: status.name.clone(),
                charter: charter.cloned().unwrap_or_else(|| draft(status, now)),
                draft: charter.is_none(),
                questions: questions(charter, status, now),
                briefing: charter.map(|c| crate::briefing::brief(c, status, now)),
            }
        })
        .collect::<Vec<_>>();
    entries.sort_by_key(|e| {
        (
            e.draft,
            tier_order(&e.charter.tier),
            e.charter.rank.unwrap_or(u32::MAX),
            e.repo.to_lowercase(),
        )
    });
    let mut notices = notices;
    for status in statuses {
        if let Err(e) = Projects::stored_charter(&db, &status.name) {
            notices.push(e.message);
        }
    }
    let proposals = projects.charter_proposals()?;
    let snoozed = projects.snoozed_asks(now)?;
    let mut asks = projects.dispatched_asks(&entries, &snoozed)?;
    asks.extend(crate::steering::asks(
        &entries,
        &proposals,
        statuses,
        focus_limit,
        &snoozed,
        now,
    ));
    Ok(Overview {
        entries,
        proposals,
        sync: projects.charter_sync_status()?,
        focus_limit,
        notices,
        asks,
    })
}

fn list_line(items: &[String]) -> String {
    items.join("; ")
}

// One charter as Markdown lines (without a heading), for status and the CLI.
pub fn summary(charter: &Charter) -> String {
    let mut text = format!(
        "- Tier: {}{}\n",
        charter.tier,
        charter.rank.map(|r| format!(" #{r}")).unwrap_or_default()
    );
    if !charter.goal.is_empty() {
        text += &format!("- Goal: {}\n", charter.goal);
    }
    if !charter.done_when.is_empty() {
        text += &format!("- Done when: {}\n", list_line(&charter.done_when));
    }
    if !charter.milestone.name.is_empty() {
        text += &format!(
            "- Milestone: {}{}{}\n",
            charter.milestone.name,
            if charter.milestone.target.is_empty() {
                String::new()
            } else {
                format!(" (target {})", charter.milestone.target)
            },
            if charter.milestone.done_when.is_empty() {
                String::new()
            } else {
                format!("; done when {}", list_line(&charter.milestone.done_when))
            }
        );
    }
    if !charter.attention.is_empty() {
        text += &format!("- Attention: {}\n", charter.attention);
    }
    text += &format!(
        "- Autonomy: {}{}\n",
        if charter.autonomy.is_empty() {
            "suggest"
        } else {
            &charter.autonomy
        },
        if charter.standing.is_empty() {
            String::new()
        } else {
            format!(" (standing: {})", list_line(&charter.standing))
        }
    );
    if !charter.harness.is_empty() && charter.harness != "any" {
        text += &format!("- Harness: {}\n", charter.harness);
    }
    if !charter.notes.is_empty() {
        text += &format!("- Notes: {}\n", charter.notes.replace('\n', " "));
    }
    for decision in charter.decisions.iter().rev().take(3) {
        text += &format!("- Decided {}: {}\n", decision.date, decision.text);
    }
    text
}

pub fn markdown(overview: &Overview) -> String {
    let mut text = String::from("# Project charters\n\n");
    for notice in &overview.notices {
        text += &format!("{notice}\n\n");
    }
    match &overview.sync {
        Some(sync) if sync.repo.is_empty() => {
            text += "Charters are kept on this computer only.\n\n"
        }
        Some(sync) => {
            text += &format!("Kept in GitHub repository {}", sync.repo);
            if sync.pending > 0 {
                text += &format!("; {} changes not yet pushed", sync.pending);
            }
            if let Some(e) = &sync.error {
                text += &format!("; last sync failed: {e}");
            }
            text += ".\n\n";
        }
        None => {}
    }
    let (confirmed, drafts): (Vec<_>, Vec<_>) = overview.entries.iter().partition(|e| !e.draft);
    for entry in &confirmed {
        text += &format!("## {}\n\n{}", entry.repo, summary(&entry.charter));
        if !entry.questions.is_empty() {
            text += &format!(
                "- Still to ask: {}\n",
                entry
                    .questions
                    .iter()
                    .map(|q| q.ask.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
        text += "\n";
    }
    if !drafts.is_empty() {
        text += &format!(
            "## Drafts awaiting the owner ({})\n\nTezcatl's guesses; nothing is saved until the owner confirms.\n\n",
            drafts.len()
        );
        for entry in drafts {
            text += &format!(
                "- {}: {}{}\n",
                entry.repo,
                entry.charter.tier,
                if entry.charter.goal.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", entry.charter.goal)
                }
            );
        }
        text += "\n";
    }
    if !overview.proposals.is_empty() {
        text += "## Proposed changes awaiting the owner\n\n";
        for p in &overview.proposals {
            text += &format!(
                "- #{} {}: {}{}\n",
                p.id,
                p.repo,
                describe(&p.change),
                if p.quote.is_empty() {
                    String::new()
                } else {
                    format!(" (from \"{}\")", p.quote)
                }
            );
        }
    }
    text
}

// A change in words.
pub fn describe(change: &Change) -> String {
    let mut parts = vec![];
    let mut add = |label: &str, value: Option<String>| {
        if let Some(value) = value {
            parts.push(format!("{label} → {value}"));
        }
    };
    add("tier", change.tier.clone());
    add("rank", change.rank.map(|r| r.to_string()));
    add("goal", change.goal.clone());
    add("done when", change.done_when.as_ref().map(|d| d.join("; ")));
    add("milestone", change.milestone.clone());
    add(
        "milestone done when",
        change.milestone_done_when.as_ref().map(|d| d.join("; ")),
    );
    add("milestone target", change.milestone_target.clone());
    add("attention", change.attention.clone());
    add("autonomy", change.autonomy.clone());
    add("standing", change.standing.as_ref().map(|d| d.join("; ")));
    add("harness", change.harness.clone());
    add("runs per day", change.runs_per_day.map(|r| r.to_string()));
    add("notes", change.notes.clone());
    add(
        "open questions",
        change.questions.as_ref().map(|d| d.join("; ")),
    );
    add("decision", change.decision.clone());
    parts.join(", ")
}

// The interview an agent runs with the owner: the next few projects that need the owner's word,
// with evidence and recommended answers, and how to record what the owner says.
pub fn interview(overview: &Overview, statuses: &[ProjectStatus], limit: usize) -> String {
    let mut waiting = overview
        .entries
        .iter()
        .filter(|e| !e.questions.is_empty())
        .collect::<Vec<_>>();
    // Drafts first, then focus and active charters with gaps; busier projects first within each.
    let activity = |repo: &str| {
        statuses
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(repo))
            .map_or(0, |s| s.sessions.recent)
    };
    waiting.sort_by_key(|e| {
        (
            !e.draft,
            tier_order(&e.charter.tier),
            std::cmp::Reverse(activity(&e.repo)),
        )
    });
    let total = waiting.len();
    let mut text = String::from("# Charter interview\n\n");
    if total == 0 {
        text += "Every tracked project has a charter with nothing left to ask. Use project_charters to review them, or set_charter when the owner changes their mind.\n";
        return text;
    }
    text += &format!(
        "{total} projects need the owner's word; here are the next {}. Ask the owner a few questions at a time, in plain words, offering the recommended answer when there is one. Record each answer with set_charter as soon as the owner gives it (use `decision` for anything they decided that is not a field). Do not guess answers the owner did not give. Tiers: focus (at most {}), active, maintain, parked, done.\n\n",
        limit.min(total),
        overview.focus_limit
    );
    for entry in waiting.into_iter().take(limit) {
        text += &format!(
            "## {}{}\n\n",
            entry.repo,
            if entry.draft { " (no charter yet)" } else { "" }
        );
        if let Some(status) = statuses
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(&entry.repo))
        {
            text += "Evidence:\n";
            if !status.description.trim().is_empty() {
                text += &format!("- GitHub description: {}\n", status.description.trim());
            }
            if let Some(readme) = &status.remote.readme {
                text += &format!("- README: {readme}\n");
            }
            if !status.pushed_at.is_empty() {
                text += &format!(
                    "- Last push: {}\n",
                    &status.pushed_at[..status.pushed_at.len().min(10)]
                );
            }
            text += &format!(
                "- {} open pull requests, {} open issues; {} harness sessions this week\n",
                status.remote.pulls.len(),
                status.remote.issues.len(),
                status.sessions.recent
            );
            for document in &status.remote.documents {
                if let Some(next) = &document.next {
                    text += &format!("- Next action in {}: {next}\n", document.path);
                }
            }
            for session in status.sessions.latest.iter().take(3) {
                text += &format!(
                    "- Recent session ({}): {}\n",
                    session.harness, session.title
                );
            }
            text += "\n";
        }
        if !entry.draft {
            text += &format!("Current charter:\n{}\n", summary(&entry.charter));
        }
        text += "Ask:\n";
        for question in &entry.questions {
            text += &format!("- [{}] {}", question.field, question.ask);
            if !question.recommended.is_empty() {
                text += &format!(" Recommended: {}", question.recommended);
                if !question.why.is_empty() {
                    text += &format!(" ({})", question.why);
                }
                text += ".";
            }
            text += "\n";
        }
        text += "\n";
    }
    text
}
