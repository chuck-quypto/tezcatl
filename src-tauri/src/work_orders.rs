// Work orders: a suggestion turned into a specific,
// reviewable unit of work before anything is dispatched. Tezcatl drafts one for each top
// suggestion; the owner approves, edits or rejects it. Running an approved order is still manual:
// its prompt is copied into the chosen harness and the order is marked started, then finished.
// A rejected order keeps its reason, and the same task is never proposed again.

use crate::{
    briefing::speaks_to,
    charters::Charter,
    projects::{Projects, RepositoryIdentity},
    suggestions::{Suggestion, Suggestions},
    vault::Error,
};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

type Result<T> = std::result::Result<T, Error>;
// Fewer open pull requests or issues than this in an answer means GitHub listed them all.
const LISTED: usize = 30;
// Orders drafted from the top suggestions at a time.
pub const DRAFTED: usize = 5;

pub(crate) fn error(e: impl ToString) -> Error {
    Error {
        kind: "work orders",
        message: e.to_string(),
    }
}

pub const STATES: [&str; 6] = [
    "proposed", "approved", "started", "finished", "rejected", "closed",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkOrder {
    pub id: i64,
    pub repo: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<RepositoryIdentity>,
    pub task: String,
    // What is in and out of bounds.
    pub scope: String,
    // Checks that say the order is done, from the milestone's done-when where the task speaks to
    // it, plus what the kind of work needs.
    pub acceptance: Vec<String>,
    pub harness: String,
    // Empty: the harness's default model.
    pub model: String,
    pub branch: String,
    // Unattended runs per day the charter allows; 0 when the owner has not set any.
    pub runs_per_day: u32,
    // The suggestion's own prompt, and the charter's notes, which the prompt is built around.
    pub context: String,
    pub notes: String,
    // Set when the owner rewrote the prompt by hand; otherwise it is built from the fields.
    pub prompt_override: String,
    // The pull request the work is on, for work on an open one.
    pub pull: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub follow_up: Option<FixAttempt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_grant: Option<FixGrant>,
    // proposed, approved, started, finished, rejected, or closed (overtaken by events before it
    // ran: its pull request merged or closed, its issue closed, or its next step done)
    pub state: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval: Option<OrderApproval>,
    // The owner changed something before approving.
    pub edited: bool,
    pub created: i64,
    pub updated: i64,
}

impl WorkOrder {
    pub fn revision(&self) -> String {
        // Dispatch bookkeeping can change without changing the work the owner reviewed.
        let mut body = self.clone();
        body.state.clear();
        body.reason.clear();
        body.approval = None;
        body.fix_grant = None;
        body.updated = 0;
        let bytes = serde_json::to_vec(&body).expect("work order serializes");
        let mut hash = Sha256::new();
        hash.update(bytes);
        hash.update(crate::redaction::VERSION.as_bytes());
        hash.update(self.review_prompt().as_bytes());
        format!("{:x}", hash.finalize())
    }

    fn review_prompt(&self) -> String {
        match crate::dispatch::branch_of(self) {
            Some(branch) => crate::dispatch::prompt(self, &branch),
            None => crate::redaction::Redactor::default().mask(&self.prompt()),
        }
    }

    pub(crate) fn approved_for_unattended(&self) -> bool {
        self.repository
            .as_ref()
            .is_some_and(RepositoryIdentity::dispatchable)
            && self
                .approval
                .as_ref()
                .is_some_and(|approval| approval.unattended && approval.revision == self.revision())
    }

    pub(crate) fn revision_before_repository_binding(&self) -> String {
        let mut legacy = self.clone();
        legacy.repository = None;
        legacy.revision()
    }

    pub fn prompt(&self) -> String {
        if !self.prompt_override.trim().is_empty() {
            return self.prompt_override.clone();
        }
        let mut text = self.context.clone();
        text += &format!("\n\nScope: {}", self.scope);
        if !self.acceptance.is_empty() {
            text += "\n\nDone when:\n";
            for check in &self.acceptance {
                text += &format!("- {check}\n");
            }
        }
        // Work on an open pull request lands on that pull request, not a second one.
        let finish = if self.branch.contains("pull request") {
            "push your commits there and finish with"
        } else {
            "finish with a draft pull request and"
        };
        text += &format!(
            "\nWork on {}. Never push to the default branch or merge; {finish} a short report of what changed and what is left.",
            self.branch
        );
        if !self.notes.trim().is_empty() {
            text += &format!(
                "\n\nThe owner's notes for this project:\n{}",
                self.notes.trim()
            );
        }
        text
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FixAttempt {
    pub parent_run_id: i64,
    pub attempt: u8,
    pub head_sha: String,
}

// Only the bounded checks repair may use this grant. An explicit approval supersedes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FixGrant {
    Standing,
    Milestone(crate::charters::Milestone),
}

impl FixGrant {
    pub(crate) fn allows(&self, charter: &Charter) -> bool {
        match self {
            Self::Standing => {
                charter.autonomy == "standing"
                    && charter.standing.iter().any(|kind| kind == "fix-checks")
            }
            Self::Milestone(milestone) => {
                charter.autonomy == "milestone" && &charter.milestone == milestone
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OrderApproval {
    pub revision: String,
    pub unattended: bool,
}

// An order as the app and agents see it: its fields and the prompt they make.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderView {
    #[serde(flatten)]
    pub order: WorkOrder,
    pub prompt: String,
    pub revision: String,
}

pub fn view(order: WorkOrder) -> OrderView {
    OrderView {
        prompt: order.review_prompt(),
        revision: order.revision(),
        order,
    }
}

// What the owner may change before approving.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OrderEdit {
    pub task: Option<String>,
    pub scope: Option<String>,
    pub acceptance: Option<Vec<String>>,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub branch: Option<String>,
    pub prompt: Option<String>,
}

fn key(repo: &str, task: &str) -> String {
    format!(
        "{}\n{}",
        repo.to_lowercase(),
        task.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    )
}

pub(crate) fn slug(text: &str) -> String {
    let mut slug = String::new();
    let text = crate::redaction::Redactor::default().mask(text);
    for c in text.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
        if slug.len() >= 40 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "work".into()
    } else {
        slug.to_string()
    }
}

// The issue an order is for: issue tasks read "#12 Title".
fn issue_number(task: &str) -> Option<u64> {
    let rest = task.strip_prefix('#')?;
    let (number, title) = rest.split_once(' ')?;
    (!title.is_empty()).then(|| number.parse().ok()).flatten()
}

// The number in a pull request's URL (`…/pull/169`).
pub fn pull_number(text: &str) -> Option<u64> {
    let (_, rest) = text.split_once("/pull/")?;
    let digits = rest
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>();
    digits.parse().ok()
}

// An order for one suggestion, shaped by the project's charter when there is one.
pub fn draft(suggestion: &Suggestion, charter: Option<&Charter>, now: i64) -> WorkOrder {
    let work = &suggestion.work;
    let mut acceptance = charter
        .map(|c| {
            c.milestone
                .done_when
                .iter()
                .filter(|item| speaks_to(item, None, &work.task))
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    acceptance.push(
        match work.kind.as_str() {
            "fix-checks" => "Every check on the pull request passes",
            "resolve-conflict" => "The pull request merges cleanly into its base and its checks still pass",
            "address-review" => "Every requested change is made or answered on the pull request",
            "merge" => "The pull request is reviewed, its checks pass, and it is ready for the owner to merge",
            _ => "The repository's own checks (tests, lint, typecheck) pass",
        }
        .to_string(),
    );
    let on_pull = matches!(
        work.kind.as_str(),
        "fix-checks" | "resolve-conflict" | "address-review" | "merge" | "continue-draft"
    );
    WorkOrder {
        repo: suggestion.project.clone(),
        task: work.task.clone(),
        scope: "Only this task: anything else you notice goes in the final report as a follow-up."
            .into(),
        acceptance,
        harness: suggestion.harness.clone(),
        model: String::new(),
        branch: if on_pull {
            "the pull request's own branch".into()
        } else {
            format!("a new branch, bg/{}", slug(&work.task))
        },
        runs_per_day: charter.map_or(0, |c| c.budget.runs_per_day),
        context: suggestion.prompt.clone(),
        notes: charter.map(|c| c.notes.clone()).unwrap_or_default(),
        pull: if on_pull {
            work.url.as_deref().and_then(pull_number)
        } else {
            None
        },
        state: "proposed".into(),
        created: now,
        updated: now,
        ..Default::default()
    }
}

impl Projects {
    pub(crate) fn orders_db(&self) -> Result<rusqlite::Connection> {
        let db = self.db()?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS work_orders(id INTEGER PRIMARY KEY AUTOINCREMENT,key TEXT NOT NULL,state TEXT NOT NULL,body TEXT NOT NULL,created INTEGER NOT NULL);")?;
        Ok(db)
    }

    // The key stays the one the order was drafted under, so an edited task still stands for the
    // suggestion it came from and that suggestion is not drafted again.
    pub(crate) fn replace_order(
        db: &rusqlite::Connection,
        reviewed: &WorkOrder,
        order: &WorkOrder,
    ) -> Result<bool> {
        let stored: Option<String> = db
            .query_row(
                "SELECT body FROM work_orders WHERE id=?1 AND state=?2",
                params![reviewed.id, reviewed.state],
                |r| r.get(0),
            )
            .optional()?;
        let Some(stored) = stored else {
            return Ok(false);
        };
        // Older JSON can omit default fields, and a freshly drafted body has id zero.
        let current = Self::decode_order(db, reviewed.id, &stored)?;
        if &current != reviewed {
            return Ok(false);
        }
        Ok(db.execute(
            "UPDATE work_orders SET state=?2,body=?3 WHERE id=?1 AND state=?4 AND body=?5",
            params![
                reviewed.id,
                order.state,
                serde_json::to_string(order).map_err(error)?,
                reviewed.state,
                stored
            ],
        )? == 1)
    }

    fn save_owner_order(&self, reviewed: &WorkOrder, order: WorkOrder) -> Result<WorkOrder> {
        if Self::replace_order(&self.orders_db()?, reviewed, &order)? {
            Ok(order)
        } else {
            Err(error(format!(
                "Work order {} changed. Review it again.",
                reviewed.id
            )))
        }
    }

    // Every order, newest first; `states` narrows it when not empty.
    pub fn work_orders(&self, states: &[&str]) -> Result<Vec<WorkOrder>> {
        let db = self.orders_db()?;
        let mut stmt = db.prepare("SELECT id,state,body FROM work_orders ORDER BY id DESC")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut found = vec![];
        for row in rows {
            let (id, state, body) = row?;
            if !states.is_empty() && !states.contains(&state.as_str()) {
                continue;
            }
            found.push(Self::decode_order(&db, id, &body)?);
        }
        Ok(found)
    }

    pub fn work_order(&self, id: i64) -> Result<WorkOrder> {
        Self::read_order(&self.orders_db()?, id)
    }

    pub(crate) fn read_order(db: &rusqlite::Connection, id: i64) -> Result<WorkOrder> {
        let body = db
            .query_row("SELECT body FROM work_orders WHERE id=?1", [id], |r| {
                r.get::<_, String>(0)
            })
            .optional()?
            .ok_or_else(|| error(format!("There is no work order {id}.")))?;
        Self::decode_order(db, id, &body)
    }

    fn decode_order(db: &rusqlite::Connection, id: i64, body: &str) -> Result<WorkOrder> {
        let mut order: WorkOrder = serde_json::from_str(body).map_err(error)?;
        order.id = id;
        if matches!(order.state.as_str(), "proposed" | "approved") {
            order.repository = Self::tracked_identity(db, &order.repo)?;
        }
        Ok(order)
    }

    // The suggestions for these statuses, after drafting orders for the top ones that have none.
    pub fn suggest_and_draft(
        &self,
        data: &std::path::Path,
        statuses: &[crate::project_status::ProjectStatus],
        now: i64,
    ) -> Result<Suggestions> {
        let charters = self.charters()?;
        let suggestions = crate::suggestions::for_data(data, statuses, &charters)?;
        self.close_stale_orders(statuses, now)?;
        self.draft_orders(&suggestions, &charters, now)?;
        Ok(suggestions)
    }

    // Closes proposed and approved orders that events have overtaken, judged only against a
    // fresh GitHub answer: the order's pull request is no longer open, its issue is closed, or a
    // handoff or plan step is no longer the project's next action. Returns the closed orders.
    pub fn close_stale_orders(
        &self,
        statuses: &[crate::project_status::ProjectStatus],
        now: i64,
    ) -> Result<Vec<WorkOrder>> {
        let mut closed = vec![];
        for mut order in self.work_orders(&["proposed", "approved"])? {
            if order.follow_up.is_some() {
                continue;
            }
            let Some(status) = statuses
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(&order.repo))
            else {
                continue;
            };
            if status.fetched.is_none() || status.error.is_some() {
                continue;
            }
            let remote = &status.remote;
            let why = if let Some(number) = order.pull {
                let merged = remote
                    .done
                    .iter()
                    .any(|d| d.kind == "pull" && d.number == number);
                // A full page of open pull requests may not list them all.
                let gone =
                    remote.pulls.len() < LISTED && !remote.pulls.iter().any(|p| p.number == number);
                if merged {
                    Some(format!("Pull request #{number} was merged."))
                } else {
                    gone.then(|| format!("Pull request #{number} is no longer open."))
                }
            } else if let Some(number) = issue_number(&order.task) {
                (remote.issues.len() < LISTED && !remote.issues.iter().any(|i| i.number == number))
                    .then(|| format!("Issue #{number} is closed."))
            } else {
                let next = crate::suggestions::candidates(status);
                (!next.iter().any(|w| w.task == order.task))
                    .then(|| "The project has moved past this step.".to_string())
            };
            if let Some(why) = why {
                let before = order.clone();
                order.state = "closed".into();
                order.reason = why;
                order.updated = now;
                if Self::replace_order(&self.orders_db()?, &before, &order)? {
                    closed.push(order);
                }
            }
        }
        Ok(closed)
    }

    // Drafts orders for the top suggestions that have none yet: a rejected or finished task is not
    // proposed again (except breakage, which can recur once its order finished), and one already
    // proposed or under way is not doubled. Returns the new orders.
    pub fn draft_orders(
        &self,
        suggestions: &Suggestions,
        charters: &HashMap<String, Charter>,
        now: i64,
    ) -> Result<Vec<WorkOrder>> {
        let mut db = self.runs_db()?;
        // One writer at a time: the app, the CLI and agents may draft at once, and the check
        // below must not race another insert of the same key.
        let db = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut drafted = vec![];
        for suggestion in suggestions.suggestions.iter().take(DRAFTED) {
            if let Some(number) = suggestion.work.url.as_deref().and_then(pull_number) {
                if db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM dispatch_prs p JOIN repos t ON p.repo=t.name WHERE p.repo=?1 AND p.number=?2
                        AND (p.repository_id='' OR p.repository_id=json_extract(t.value,'$.identity.id')))",
                    params![suggestion.project, i64::try_from(number).map_err(error)?],
                    |r| r.get::<_, bool>(0),
                )? {
                    continue;
                }
            }
            let key = key(&suggestion.project, &suggestion.work.task);
            // Breakage can come back after its order finished (checks red again on the same pull
            // request); everything else is drafted once.
            let recurs = matches!(
                suggestion.work.kind.as_str(),
                "fix-checks" | "resolve-conflict" | "address-review"
            );
            let known: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM work_orders WHERE key=?1 AND NOT (?2 AND state='finished'))",
                params![&key, recurs],
                |r| r.get(0),
            )?;
            if known {
                continue;
            }
            let mut order = draft(
                suggestion,
                charters.get(&suggestion.project.to_lowercase()),
                now,
            );
            order.repository = Self::tracked_identity(&db, &order.repo)?;
            // The id lives in its column; the body's is filled in on reading.
            Self::insert_order(&db, &key, &mut order)?;
            drafted.push(order);
        }
        db.commit()?;
        Ok(drafted)
    }

    pub(crate) fn insert_order(
        db: &rusqlite::Connection,
        key: &str,
        order: &mut WorkOrder,
    ) -> Result<()> {
        let body = serde_json::to_string(order).map_err(error)?;
        db.execute(
            "INSERT INTO work_orders(key,state,body,created) VALUES(?1,?2,?3,?4)",
            params![key, order.state, body, order.created],
        )?;
        order.id = db.last_insert_rowid();
        Ok(())
    }

    // Changes a proposed or approved order. Anything changed marks it edited, which the stage's
    // measure of good drafts counts.
    pub fn edit_order(&self, id: i64, edit: &OrderEdit, now: i64) -> Result<WorkOrder> {
        let mut order = self.work_order(id)?;
        if !matches!(order.state.as_str(), "proposed" | "approved") {
            return Err(error(format!(
                "Work order {id} is {}; only proposed or approved orders can change.",
                order.state
            )));
        }
        let before = order.clone();
        let text = |value: &Option<String>, field: &mut String| {
            if let Some(value) = value {
                *field = value.trim().to_string();
            }
        };
        text(&edit.task, &mut order.task);
        text(&edit.scope, &mut order.scope);
        text(&edit.harness, &mut order.harness);
        text(&edit.model, &mut order.model);
        if let Some(branch) = &edit.branch {
            if order.follow_up.is_some() && branch.trim() != order.branch {
                return Err(error(
                    "A follow-up fix stays on the dispatched pull request's branch.",
                ));
            }
            crate::dispatch::check_branch_secret(branch)?;
        }
        text(&edit.branch, &mut order.branch);
        text(&edit.prompt, &mut order.prompt_override);
        if let Some(acceptance) = &edit.acceptance {
            order.acceptance = acceptance
                .iter()
                .map(|a| a.trim().to_string())
                .filter(|a| !a.is_empty())
                .collect();
        }
        if order.task.is_empty() {
            return Err(error("A work order needs a task."));
        }
        // The built prompt opens with the suggestion's own prompt, which names the task: keep it
        // naming the task the owner wrote.
        if order.task != before.task {
            let (old, new) = (
                before.task.trim_end_matches('.'),
                order.task.trim_end_matches('.'),
            );
            order.context = if !old.is_empty() && order.context.contains(old) {
                order.context.replacen(old, new, 1)
            } else {
                format!("{new}.\n\n{}", order.context)
            };
        }
        if order != before {
            order.edited = true;
            order.approval = None;
            order.fix_grant = None;
            order.updated = now;
            return self.save_owner_order(&before, order);
        }
        Ok(order)
    }

    pub fn approve_order(&self, id: i64, approval: &OrderApproval, now: i64) -> Result<WorkOrder> {
        let mut db = self.orders_db()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let before = Self::read_order(&tx, id)?;
        if !matches!(
            (before.state.as_str(), approval.unattended),
            ("proposed", _) | ("approved", true)
        ) {
            return Err(error(format!(
                "Work order {id} is {}; it cannot approve.",
                before.state
            )));
        }
        let changed = || error(format!("Work order {id} changed. Review it again."));
        if before.revision() != approval.revision {
            return Err(changed());
        }
        if approval.unattended
            && !before
                .repository
                .as_ref()
                .is_some_and(RepositoryIdentity::dispatchable)
        {
            return Err(error("Unattended approval requires a tracked repository with a confirmed github.com identity."));
        }
        let mut order = before.clone();
        order.state = "approved".into();
        order.approval = Some(approval.clone());
        order.fix_grant = None;
        order.updated = now;
        if !Self::replace_order(&tx, &before, &order)? {
            return Err(changed());
        }
        tx.commit()?;
        Ok(order)
    }

    // Manual approval, rejection (with a reason), start or finish.
    pub fn decide_order(&self, id: i64, action: &str, reason: &str, now: i64) -> Result<WorkOrder> {
        let mut order = self.work_order(id)?;
        if action == "approve" {
            return self.approve_order(
                id,
                &OrderApproval {
                    revision: order.revision(),
                    unattended: false,
                },
                now,
            );
        }
        let next = match (action, order.state.as_str()) {
            ("reject", "proposed" | "approved") => {
                if reason.trim().is_empty() {
                    return Err(error(
                        "Say why it is rejected, so the same order is not proposed again blindly.",
                    ));
                }
                "rejected"
            }
            ("start", "approved") => "started",
            ("finish", "started") => "finished",
            (action, state) => {
                return Err(error(format!(
                    "Work order {id} is {state}; it cannot {action}."
                )))
            }
        };
        let before = order.clone();
        order.state = next.into();
        // Only a rejection carries a reason; any other action keeps the order's own.
        if next == "rejected" {
            order.reason = reason.trim().to_string();
        }
        order.updated = now;
        self.save_owner_order(&before, order)
    }
}

// One order in full, with the prompt that goes into its harness.
pub fn detail(order: &WorkOrder) -> String {
    let mut text = format!(
        "# Work order #{} ({}{})\n\n{}: {}\n\n",
        order.id,
        order.state,
        if order.edited { ", edited" } else { "" },
        order.repo,
        order.task
    );
    text += &format!("- Harness: {}", order.harness);
    if !order.model.is_empty() {
        text += &format!(" ({})", order.model);
    }
    text += &format!("\n- Branch: {}\n", order.branch);
    if let (Some(fix), Some(number)) = (&order.follow_up, order.pull) {
        text += &format!(
            "- Dispatched PR #{number}, from run {}, fix attempt {}/{}\n",
            fix.parent_run_id,
            fix.attempt,
            crate::dispatch::MAX_FIX_ATTEMPTS_PER_PR
        );
    }
    if matches!(order.state.as_str(), "proposed" | "approved") {
        if let Some(repository) = &order.repository {
            text += &format!(
                "- Repository: {}/{} (ID {})\n",
                repository.host, order.repo, repository.id
            );
        }
        text += &format!("- Revision: {}\n", order.revision());
    }
    if !order.reason.is_empty() {
        text += &format!("- Why: {}\n", order.reason);
    }
    if matches!(order.state.as_str(), "proposed" | "approved") {
        if let Some(branch) = crate::dispatch::branch_of(order) {
            text += &format!(
                "\n## Unattended prompt\n\n{}\n",
                crate::dispatch::prompt(order, &branch)
            );
        }
    }
    text += &format!("\n## Prompt\n\n{}\n", order.prompt());
    text
}

// The order book for the owner: waiting for approval, queued, under way, then a tally of how
// the drafts have held up.
pub fn markdown(orders: &[WorkOrder]) -> String {
    let mut text = String::from("# Work orders\n\n");
    let section = |text: &mut String, title: &str, state: &str, full: bool| {
        let mut list = orders
            .iter()
            .filter(|o| o.state == state)
            .collect::<Vec<_>>();
        if state != "proposed" {
            list.sort_by_key(|o| o.updated);
        }
        if list.is_empty() {
            return;
        }
        *text += &format!("## {title} ({})\n\n", list.len());
        for o in list {
            *text += &format!("### #{} {}: {}\n\n", o.id, o.repo, o.task);
            if full {
                *text += &format!("- Scope: {}\n", o.scope);
                *text += &format!("- Done when: {}\n", o.acceptance.join("; "));
                *text += &format!(
                    "- Harness: {}{}; branch: {}; budget: {}\n",
                    o.harness,
                    if o.model.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", o.model)
                    },
                    o.branch,
                    if o.runs_per_day == 0 {
                        "no unattended runs".to_string()
                    } else {
                        format!("{} runs a day", o.runs_per_day)
                    }
                );
            }
            if !o.reason.is_empty() {
                *text += &format!("- Why: {}\n", o.reason);
            }
            *text += "\n";
        }
    };
    section(&mut text, "Waiting for your approval", "proposed", true);
    section(&mut text, "Approved, not started", "approved", true);
    section(&mut text, "Under way", "started", false);
    let finished = orders.iter().filter(|o| o.state == "finished").count();
    let rejected = orders.iter().filter(|o| o.state == "rejected").count();
    let run = orders
        .iter()
        .filter(|o| matches!(o.state.as_str(), "started" | "finished"))
        .collect::<Vec<_>>();
    let untouched = run.iter().filter(|o| !o.edited).count();
    if orders.is_empty() {
        text += "No work orders yet: they are drafted from the top suggestions.\n";
    } else {
        text += &format!(
            "So far: {} run ({finished} finished), {untouched} of them without edits; {rejected} rejected.\n",
            run.len()
        );
    }
    text += "\nApprove, edit or reject in Projects, or `tezcatl-cli projects order ID approve|reject REASON|start|finish`. `projects order ID` shows the prompt and the revision for `projects order ID approve REVISION --unattended`.\n";
    text
}
