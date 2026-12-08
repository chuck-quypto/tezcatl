// The publication receipt identifies the PR. GitHub observations and fix orders share the
// dispatch database so two polling processes cannot spend the same attempt.
use super::{
    dispatches, error, first_line, portfolio_grant, GitWorkspace, PortfolioGrant, PushedBranch,
    Result, DAY_MS,
};
use crate::{
    briefing::{brief, speaks_to},
    charters::Charter,
    project_status::{GitHubStatus, Origin, ProjectStatus, Pull, FRESH_FOR_MS},
    work_orders::{FixAttempt, FixGrant, OrderApproval},
};
use crate::{
    charters,
    projects::{Projects, GITHUB_HOST},
    work_orders::WorkOrder,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const MAX_FIX_ATTEMPTS_PER_PR: u8 = 2;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FollowState {
    #[default]
    AwaitingPr,
    ChecksPending,
    ChecksFailing,
    FixQueued,
    FixRunning,
    ReadyForReview,
    Merged,
    Closed,
    LimitReached,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Observation {
    state: FollowState,
    head: String,
    detail: String,
    conflict: bool,
    draft: bool,
    verified: bool,
    merged_at: Option<i64>,
    // GitHub reported the pull request mergeable under its branch rules and required checks.
    merge_ready: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchedPr {
    pub parent_run_id: i64,
    pub repo: String,
    pub pr_number: Option<u64>,
    pub url: Option<String>,
    pub task: String,
    pub changes: String,
    pub state: FollowState,
    pub detail: String,
    pub head_sha: String,
    pub needs_decision: bool,
    pub attempt: u8,
    pub max_attempts: u8,
    pub fix_order_id: Option<i64>,
    pub badge: String,
    #[serde(default)]
    pub merged_at: Option<i64>,
    // Only then is merging suggested; otherwise the owner is asked to review.
    #[serde(default)]
    pub merge_ready: bool,
}

impl DispatchedPr {
    pub(super) fn reference(&self) -> String {
        self.pr_number.map_or_else(
            || format!("run {}", self.parent_run_id),
            |n| format!("#{n}"),
        )
    }
}

impl FollowState {
    fn badge(self, attempt: u8, needs_decision: bool) -> String {
        use FollowState::*;
        match self {
            FixQueued | FixRunning => format!(
                "Fix {} (attempt {}/{})",
                if self == FixRunning {
                    "running"
                } else {
                    "queued"
                },
                attempt,
                MAX_FIX_ATTEMPTS_PER_PR
            ),
            AwaitingPr => "Awaiting PR".into(),
            ChecksPending => "Checks running".into(),
            ChecksFailing if needs_decision => "Needs decision".into(),
            ChecksFailing => "Checks failing".into(),
            ReadyForReview => "Ready for review".into(),
            Merged => "Merged".into(),
            Closed => "Closed".into(),
            LimitReached => "Needs decision (fix limit reached)".into(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrRollup {
    pub ready_for_review: usize,
    pub in_flight_fixes: usize,
    pub waiting_on_checks: usize,
    pub merged: usize,
    pub needs_decision: usize,
    pub awaiting_pr: usize,
}

impl PrRollup {
    pub fn of(prs: &[DispatchedPr]) -> Self {
        let mut counts = Self::default();
        for pr in prs {
            match pr.state {
                FollowState::ReadyForReview => counts.ready_for_review += 1,
                FollowState::FixQueued | FollowState::FixRunning => counts.in_flight_fixes += 1,
                FollowState::ChecksPending => counts.waiting_on_checks += 1,
                FollowState::Merged => counts.merged += 1,
                FollowState::AwaitingPr => counts.awaiting_pr += 1,
                _ if pr.needs_decision => counts.needs_decision += 1,
                _ => {}
            }
        }
        counts
    }

    pub(crate) fn since(prs: &[DispatchedPr], since: i64) -> Self {
        let mut counts = Self::of(prs);
        counts.merged = prs
            .iter()
            .filter(|pr| {
                pr.state == FollowState::Merged && pr.merged_at.is_some_and(|at| at > since)
            })
            .count();
        counts
    }
}

impl std::fmt::Display for PrRollup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} ready for review · {} in-flight fixes · {} waiting on checks · {} merged",
            self.ready_for_review, self.in_flight_fixes, self.waiting_on_checks, self.merged
        )?;
        if self.needs_decision > 0 {
            write!(f, " · {} stalled", self.needs_decision)?;
        }
        if self.awaiting_pr > 0 {
            write!(f, " · {} awaiting PR", self.awaiting_pr)?;
        }
        Ok(())
    }
}

pub(super) fn install(db: &mut Connection) -> Result<()> {
    if db.table_exists(None, "dispatch_prs")? {
        return Ok(());
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !tx.table_exists(None, "dispatch_prs")? {
        tx.execute_batch(
            "CREATE TABLE dispatch_prs(
            run_id INTEGER PRIMARY KEY, repo TEXT NOT NULL COLLATE NOCASE, number INTEGER,
            branch TEXT NOT NULL, commit_sha TEXT NOT NULL, since INTEGER NOT NULL,
            observation TEXT NOT NULL DEFAULT '{}', fetched INTEGER NOT NULL DEFAULT 0,
            stopped INTEGER NOT NULL DEFAULT 0, prior_head TEXT NOT NULL DEFAULT '',
            repository_id TEXT NOT NULL, UNIQUE(repo,repository_id,number));
            CREATE INDEX dispatch_fix_parent ON work_orders(json_extract(body,'$.followUp.parentRunId'));",
        )?;
        // Include older publications, even when they are outside the ten most recent runs.
        let mut stmt = tx.prepare("SELECT r.id,r.order_id,r.ended,r.url FROM dispatch_runs r
            JOIN work_orders o ON o.id=r.order_id LEFT JOIN dispatch_pushes p ON p.run_id=r.id
            WHERE r.ended IS NOT NULL AND (r.url IS NOT NULL OR p.run_id IS NOT NULL) ORDER BY r.id")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })?;
        for row in rows {
            let (run, order, ended, url) = row?;
            record_publication(
                &tx,
                run,
                &Projects::read_order(&tx, order)?,
                ended,
                url.as_deref(),
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub(super) fn record_publication(
    db: &Connection,
    run: i64,
    order: &WorkOrder,
    ended: i64,
    url: Option<&str>,
) -> Result<()> {
    let receipt: Option<String> = db
        .query_row(
            "SELECT payload FROM dispatch_pushes WHERE run_id=?1",
            [run],
            |row| row.get(0),
        )
        .optional()?;
    let receipt = receipt
        .map(|json| serde_json::from_str::<PushedBranch>(&json))
        .transpose()
        .map_err(error)?
        .filter(|push| !push.unconfirmed);
    if url.is_none() && receipt.is_none() {
        return Ok(());
    }
    let number = match url {
        Some(url) => GitWorkspace::pull_url(&order.repo, url)
            .ok()
            .and_then(|url| crate::work_orders::pull_number(&url)),
        None => order.pull,
    };
    let number = number.map(i64::try_from).transpose().map_err(error)?;
    let (branch, commit) =
        receipt.map_or_else(|| (String::new(), String::new()), |p| (p.branch, p.commit));
    if number.is_none() && branch.is_empty() {
        return Ok(());
    }
    let repository = order.repository.as_ref().map_or("", |r| r.id.as_str());
    let prior_head = order
        .follow_up
        .as_ref()
        .map_or("", |fix| fix.head_sha.as_str());
    // A resumed push keeps its run. Later orders on the same PR keep its original history.
    let existing: Option<i64> = db
        .query_row(
            "SELECT run_id FROM dispatch_prs WHERE repo=?1 AND number=?2 AND (repository_id=?3 OR repository_id='')",
            params![order.repo, number, repository],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(root) = existing {
        db.execute("UPDATE dispatch_prs SET since=?2,commit_sha=?3,observation='{}',fetched=0,prior_head=?4
            WHERE run_id=?1 AND stopped=0 AND COALESCE(json_extract(observation,'$.state'),'awaiting_pr') NOT IN ('closed','merged')",
            params![root,ended,commit,prior_head])?;
        if root != run {
            db.execute(
                "DELETE FROM dispatch_prs WHERE run_id=?1 AND number IS NULL",
                [run],
            )?;
        }
    } else {
        db.execute("INSERT INTO dispatch_prs(run_id,repo,number,branch,commit_sha,since,repository_id,prior_head) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
            ON CONFLICT(run_id) DO UPDATE SET number=COALESCE(excluded.number,number),since=excluded.since",
            params![run,order.repo,number,branch,commit,ended,repository,prior_head])?;
    }
    Ok(())
}

struct TrackedPr {
    run: i64,
    order: WorkOrder,
    changes: String,
    number: Option<u64>,
    branch: String,
    commit: String,
    prior_head: String,
    since: i64,
    fetched: i64,
    observed: Observation,
    stopped: bool,
}

fn tracked_prs(db: &Connection) -> Result<Vec<TrackedPr>> {
    let mut stmt = db.prepare("SELECT p.run_id,r.order_id,r.detail,p.number,p.branch,p.commit_sha,p.since,p.fetched,p.observation,p.stopped,p.prior_head
        FROM dispatch_prs p JOIN dispatch_runs r ON r.id=p.run_id JOIN repos t ON t.name=p.repo
        WHERE t.decision='tracked' AND (p.repository_id='' OR p.repository_id=json_extract(t.value,'$.identity.id')) ORDER BY p.run_id DESC")?;
    let mut rows = stmt.query([])?;
    let mut prs = vec![];
    while let Some(r) = rows.next()? {
        let order = Projects::read_order(db, r.get(1)?)?;
        if order.repository.is_some()
            && order.repository != Projects::tracked_identity(db, &order.repo)?
        {
            continue;
        }
        prs.push(TrackedPr {
            run: r.get(0)?,
            order,
            changes: first_line(&r.get::<_, String>(2)?),
            number: r
                .get::<_, Option<i64>>(3)?
                .map(u64::try_from)
                .transpose()
                .map_err(error)?,
            branch: r.get(4)?,
            commit: r.get(5)?,
            since: r.get(6)?,
            fetched: r.get(7)?,
            observed: serde_json::from_str(&r.get::<_, String>(8)?).map_err(error)?,
            stopped: r.get(9)?,
            prior_head: r.get(10)?,
        });
    }
    Ok(prs)
}

fn latest_fix(db: &Connection, run: i64) -> Result<Option<WorkOrder>> {
    let id = db.query_row("SELECT id FROM work_orders WHERE json_extract(body,'$.followUp.parentRunId')=?1 ORDER BY id DESC LIMIT 1",
        [run], |r| r.get(0)).optional()?;
    id.map(|id| Projects::read_order(db, id)).transpose()
}

pub(super) fn authorized(db: &Connection, order: &WorkOrder, now: Option<i64>) -> Result<bool> {
    let Some(fix) = &order.follow_up else {
        return Ok(true);
    };
    if let Some(grant) = &order.fix_grant {
        if !Projects::stored_charter(db, &order.repo)?.is_some_and(|c| grant.allows(&c)) {
            return Ok(false);
        }
    }
    let (json, fetched): (String,i64) = match db.query_row("SELECT observation,fetched FROM dispatch_prs WHERE run_id=?1 AND repo=?2 AND number=?3 AND stopped=0",
        params![fix.parent_run_id, order.repo, order.pull.map(i64::try_from).transpose().map_err(error)?],
        |r| Ok((r.get(0)?, r.get(1)?))).optional()? {
        Some(row) => row,
        None => return Ok(false),
    };
    let seen: Observation = serde_json::from_str(&json).map_err(error)?;
    Ok(seen.verified
        && seen.state == FollowState::ChecksFailing
        && seen.draft
        && !seen.conflict
        && seen.head == fix.head_sha
        && now.is_none_or(|at| at - fetched < FRESH_FOR_MS))
}

fn close_fix(db: &Connection, fix: &WorkOrder, why: &str, now: i64) -> Result<()> {
    if matches!(fix.state.as_str(), "proposed" | "approved" | "started") {
        let mut closed = fix.clone();
        closed.state = "closed".into();
        closed.reason = why.into();
        closed.updated = now;
        Projects::replace_order(db, fix, &closed)?;
    }
    Ok(())
}

impl TrackedPr {
    fn view(&self, db: &Connection) -> Result<DispatchedPr> {
        use FollowState::*;
        let mut state = if self.stopped {
            Closed
        } else if !self.observed.verified {
            AwaitingPr
        } else {
            self.observed.state
        };
        let fix = latest_fix(db, self.run)?;
        let attempt = fix
            .as_ref()
            .and_then(|o| o.follow_up.as_ref())
            .map_or(0, |f| f.attempt);
        if state == ChecksFailing && !self.observed.conflict {
            state = match fix.as_ref().map(|o| o.state.as_str()) {
                Some("proposed" | "approved") => FixQueued,
                Some("started") => FixRunning,
                _ if attempt >= MAX_FIX_ATTEMPTS_PER_PR => LimitReached,
                _ => state,
            };
        }
        let needs_decision = matches!(state, ReadyForReview | LimitReached)
            || (state == ChecksFailing && (self.observed.conflict || !self.observed.draft));
        let mut detail = self.observed.detail.clone();
        if self.stopped {
            detail = "Follow-through closed by the owner.".into();
        } else if !self.observed.verified {
            detail = "Waiting for a current PR status from GitHub.".into();
        } else if let Some(order) = fix
            .as_ref()
            .filter(|o| state == LimitReached && !o.reason.is_empty())
        {
            detail += &format!(" Last fix: {}", first_line(&order.reason));
        }
        Ok(DispatchedPr {
            parent_run_id: self.run,
            repo: self.order.repo.clone(),
            task: self.order.task.clone(),
            changes: self.changes.clone(),
            pr_number: self.number,
            url: self
                .number
                .map(|n| format!("https://{GITHUB_HOST}/{}/pull/{n}", self.order.repo)),
            state,
            head_sha: self.observed.head.clone(),
            detail,
            needs_decision,
            attempt,
            max_attempts: MAX_FIX_ATTEMPTS_PER_PR,
            fix_order_id: fix.map(|o| o.id),
            badge: state.badge(attempt, needs_decision),
            merged_at: self.observed.merged_at,
            merge_ready: state == ReadyForReview && self.observed.merge_ready,
        })
    }

    fn pull<'a>(&self, status: &'a ProjectStatus) -> Option<&'a Pull> {
        status.remote.pulls.iter().find(|p| match self.number {
            Some(number) => p.number == number,
            None => {
                p.same_repository
                    && !self.branch.is_empty()
                    && p.head_branch == self.branch
                    && p.head_sha == self.commit
            }
        })
    }

    fn observe(&mut self, status: &ProjectStatus) -> Observation {
        use FollowState::*;
        if let Some(pull) = self.pull(status) {
            self.number = Some(pull.number);
            return observe_pull(pull);
        }
        let merged = status
            .remote
            .done
            .iter()
            .find(|d| d.kind == "pull" && Some(d.number) == self.number);
        let state = if merged.is_some() {
            Merged
        } else if self
            .number
            .is_some_and(|n| status.remote.closed_pulls.contains(&n))
        {
            Closed
        } else {
            AwaitingPr
        };
        Observation {
            state,
            verified: true,
            merged_at: merged.and_then(|d| {
                let at = crate::digest::parse_time(&d.at);
                (at > 0).then_some(at).or(status.fetched)
            }),
            ..Default::default()
        }
    }

    fn grant(&self, charter: &Charter, status: &ProjectStatus, now: i64) -> Option<FixGrant> {
        if FixGrant::Standing.allows(charter) {
            return Some(FixGrant::Standing);
        }
        if charter.autonomy == "milestone"
            && !charter.milestone.name.is_empty()
            && brief(charter, status, now).items.iter().any(|item| {
                item.evidence.is_none() && speaks_to(&item.text, self.number, &self.order.task)
            })
        {
            return Some(FixGrant::Milestone(charter.milestone.clone()));
        }
        None
    }

    fn queue_fix(
        &self,
        db: &Connection,
        status: &ProjectStatus,
        now: i64,
        authority: Option<&(PortfolioGrant, bool)>,
        existing: Option<&WorkOrder>,
    ) -> Result<()> {
        let Some(number) = self.number else {
            return Ok(());
        };
        let Some(charter) = Projects::stored_charter(db, &self.order.repo)? else {
            return Ok(());
        };
        let grant = self.grant(&charter, status, now);
        if let Some(fix) = existing
            .filter(|o| o.state == "approved" && o.fix_grant.is_some() && grant != o.fix_grant)
        {
            let mut proposed = fix.clone();
            proposed.state = "proposed".into();
            proposed.approval = None;
            proposed.fix_grant = None;
            proposed.updated = now;
            Projects::replace_order(db, fix, &proposed)?;
            return Ok(());
        }
        if !dispatches(&charter.autonomy) {
            return Ok(());
        }
        let mut fix = match existing {
            Some(fix) if fix.state == "proposed" && !fix.edited && fix.fix_grant.is_some() => {
                fix.clone()
            }
            Some(fix) if matches!(fix.state.as_str(), "proposed" | "approved" | "started") => {
                return Ok(())
            }
            last => {
                let last = last.and_then(|o| o.follow_up.as_ref().map(|attempt| (o, attempt)));
                let attempt = last.map_or(1, |(_, f)| f.attempt + 1);
                if attempt > MAX_FIX_ATTEMPTS_PER_PR
                    || last.is_some_and(|(o, f)| {
                        o.state == "rejected" && f.head_sha == self.observed.head
                    })
                {
                    return Ok(());
                }
                // An owner may already have an order on this PR from before follow-through.
                let occupied: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM work_orders WHERE state IN ('proposed','approved','started')
                    AND lower(json_extract(body,'$.repo'))=lower(?1) AND json_extract(body,'$.pull')=?2)",
                    params![self.order.repo, i64::try_from(number).map_err(error)?], |r| r.get(0))?;
                if occupied {
                    return Ok(());
                }
                let mut order = WorkOrder {
                    repo: self.order.repo.clone(),
                    repository: self.order.repository.clone(),
                    task: format!("Fix failing checks on PR #{number}"),
                    harness: self.order.harness.clone(),
                    model: self.order.model.clone(),
                    context: format!(
                        "Fix the failing checks on https://{GITHUB_HOST}/{}/pull/{number}. {}",
                        self.order.repo, self.observed.detail
                    ),
                    scope: format!(
                        "Repair only the failing checks on PR #{number}, on its existing branch."
                    ),
                    acceptance: vec![
                        "Every failing check passes on the same draft pull request.".into()
                    ],
                    branch: "the pull request's own branch".into(),
                    notes: charter.notes.clone(),
                    pull: Some(number),
                    follow_up: Some(FixAttempt {
                        parent_run_id: self.run,
                        attempt,
                        head_sha: self.observed.head.clone(),
                    }),
                    fix_grant: grant.clone(),
                    runs_per_day: charter.budget.runs_per_day,
                    state: "proposed".into(),
                    created: now,
                    updated: now,
                    ..Default::default()
                };
                Projects::insert_order(
                    db,
                    &format!("dispatch-fix/{}/{attempt}", self.run),
                    &mut order,
                )?;
                order
            }
        };
        let Some((remote, local)) = authority else {
            return Ok(());
        };
        if grant.is_none()
            || !remote.permits(&fix)
            || self.order.repository.is_none()
            || fix.fix_grant != grant
            || !fix.repository.as_ref().is_some_and(|r| r.dispatchable())
            || fix.repository != Projects::tracked_identity(db, &fix.repo)?
        {
            return Ok(());
        }
        let budget = Projects::tracked_budget(db, &fix.repo, *local)?.min(remote.budget);
        let reserved: i64 = db.query_row("SELECT count(*) FROM work_orders WHERE state='approved' AND lower(json_extract(body,'$.repo'))=lower(?1)
            AND json_extract(body,'$.approval.unattended')=1", [&fix.repo], |r| r.get(0))?;
        if Projects::runs_since(db, &fix.repo, now - DAY_MS)? + reserved as usize >= budget {
            return Ok(());
        }
        let before = fix.clone();
        fix.state = "approved".into();
        fix.approval = Some(OrderApproval {
            revision: fix.revision(),
            unattended: true,
        });
        fix.updated = now;
        Projects::replace_order(db, &before, &fix)?;
        Ok(())
    }
}

fn observe_pull(pull: &Pull) -> Observation {
    use FollowState::*;
    let conflict = pull.mergeable == "CONFLICTING";
    let merge_ready = !pull.draft
        && pull.checks == "passing"
        && pull.mergeable == "MERGEABLE"
        && pull.review != "CHANGES_REQUESTED"
        && matches!(pull.merge_state.as_str(), "CLEAN" | "HAS_HOOKS");
    let (state, detail) = if conflict {
        (
            ChecksFailing,
            "Merge conflict requires owner judgment.".into(),
        )
    } else if pull.checks == "failing" {
        (
            ChecksFailing,
            if pull.failing_checks.is_empty() {
                "GitHub reports failing checks.".into()
            } else {
                format!("Failing checks: {}.", pull.failing_checks.join(", "))
            },
        )
    } else if pull.checks == "passing"
        && pull.mergeable == "MERGEABLE"
        && pull.review != "CHANGES_REQUESTED"
        && !matches!(
            pull.merge_state.as_str(),
            "BLOCKED" | "BEHIND" | "DIRTY" | "UNSTABLE"
        )
    {
        (
            ReadyForReview,
            if merge_ready {
                "Checks passed and GitHub reports the pull request ready to merge."
            } else if pull.draft {
                "Reported checks passed on the draft. Required checks and merge rules are confirmed only once it is marked ready."
            } else {
                "Reported checks passed. GitHub has not confirmed merge readiness, so required checks and merge rules are unknown."
            }
            .into(),
        )
    } else {
        (
            ChecksPending,
            match (pull.checks.as_str(), pull.merge_state.as_str()) {
                ("none", _) => "Waiting for a check to report a passing result.",
                ("passing", _) if pull.review == "CHANGES_REQUESTED" => {
                    "Checks passed; changes were requested."
                }
                ("passing", "BLOCKED") => {
                    "Reported checks passed; required checks or reviews are still missing."
                }
                ("passing", "BEHIND") => "Reported checks passed; the branch is behind its base.",
                ("passing", "UNSTABLE") => "Reported checks passed; other checks are not passing.",
                ("passing", _) => "Checks passed; waiting for mergeability.",
                _ => "Waiting for checks to finish.",
            }
            .into(),
        )
    };
    Observation {
        state,
        head: pull.head_sha.clone(),
        detail,
        conflict,
        draft: pull.draft,
        verified: true,
        merged_at: None,
        merge_ready,
    }
}

impl Projects {
    pub(crate) fn answer_dispatched(
        db: &Connection,
        reviewed: &DispatchedPr,
        close: bool,
        now: i64,
    ) -> Result<()> {
        let current = tracked_prs(db)?
            .into_iter()
            .find(|pr| pr.run == reviewed.parent_run_id)
            .ok_or_else(crate::steering::stale_answer)?
            .view(db)?;
        if !current.needs_decision || current != *reviewed {
            return Err(crate::steering::stale_answer());
        }
        if close {
            db.execute(
                "UPDATE dispatch_prs SET stopped=1 WHERE run_id=?1",
                [current.parent_run_id],
            )?;
            if let Some(fix) = latest_fix(db, current.parent_run_id)? {
                close_fix(db, &fix, "Follow-through closed by the owner.", now)?;
            }
        }
        Ok(())
    }

    pub fn dispatched_prs(&self) -> Result<Vec<DispatchedPr>> {
        let db = self.runs_db()?;
        tracked_prs(&db)?.iter().map(|pr| pr.view(&db)).collect()
    }

    pub(crate) fn watched_prs(&self) -> Result<HashMap<String, Vec<u64>>> {
        let db = self.runs_db()?;
        let mut stmt = db.prepare("SELECT lower(p.repo),p.number FROM dispatch_prs p JOIN repos t ON t.name=p.repo
            WHERE t.decision='tracked' AND (p.repository_id='' OR p.repository_id=json_extract(t.value,'$.identity.id'))
            AND stopped=0 AND COALESCE(json_extract(observation,'$.state'),'awaiting_pr') NOT IN ('closed','merged')")?;
        let mut rows = stmt.query([])?;
        let mut watched = HashMap::<String, Vec<u64>>::new();
        while let Some(row) = rows.next()? {
            let numbers = watched.entry(row.get(0)?).or_default();
            numbers.extend(
                row.get::<_, Option<i64>>(1)?
                    .map(u64::try_from)
                    .transpose()
                    .map_err(error)?,
            );
        }
        Ok(watched)
    }

    pub(crate) fn refresh_dispatched(&self, now: i64) -> Result<()> {
        let watched = self.watched_prs()?;
        if watched.is_empty() {
            return Ok(());
        }
        let gh = crate::projects::GhCli::installed();
        for repo in watched.keys() {
            self.status(
                gh.as_ref()
                    .map(|g| g as &dyn GitHubStatus)
                    .map_err(|e| e.message.clone()),
                &[],
                false,
                Some(repo),
                now,
                &|_| Origin::Unknown,
            )?;
        }
        Ok(())
    }

    fn fix_authorities(
        &self,
        db: &Connection,
        statuses: &[ProjectStatus],
        now: i64,
    ) -> Result<HashMap<String, (PortfolioGrant, bool)>> {
        // A cached or pending edit to a synced charter cannot grant automatic approval.
        // Read the remote outside the write transaction, and check it again at launch.
        let charters = self.charters()?;
        let mut authorities = HashMap::new();
        let mut store = None;
        for pr in tracked_prs(db)? {
            let repo = pr.order.repo.to_lowercase();
            if authorities.contains_key(&repo)
                || pr.stopped
                || matches!(pr.observed.state, FollowState::Merged | FollowState::Closed)
            {
                continue;
            }
            let Some(status) = statuses.iter().find(|s| s.name.eq_ignore_ascii_case(&repo)) else {
                continue;
            };
            let Some(pull) = pr.pull(status) else {
                continue;
            };
            if status.error.is_some()
                || status.archived
                || status.fetched.is_none_or(|at| now - at >= FRESH_FOR_MS)
                || !pull.draft
                || pull.checks != "failing"
                || pull.mergeable == "CONFLICTING"
                || charters
                    .get(&repo)
                    .is_none_or(|c| pr.grant(c, status, now).is_none())
            {
                continue;
            }
            if latest_fix(db, pr.run)?.is_some_and(|f| {
                f.follow_up.as_ref().is_some_and(|a| {
                    (a.head_sha == pull.head_sha
                        && (matches!(f.state.as_str(), "approved" | "started")
                            || (f.state == "proposed" && (f.edited || f.fix_grant.is_none()))))
                        || (f.state != "proposed" && a.attempt >= MAX_FIX_ATTEMPTS_PER_PR)
                })
            }) {
                continue;
            }
            if let Ok(destination) = store.get_or_insert_with(|| charters::store(self.data())) {
                let local = destination.is_none();
                if let Ok(grant) = portfolio_grant(&repo, destination.as_deref()) {
                    authorities.insert(repo, (grant, local));
                }
            }
        }
        Ok(authorities)
    }

    pub fn reconcile_dispatched(&self, statuses: &[ProjectStatus], now: i64) -> Result<()> {
        let mut db = self.runs_db()?;
        if !db.query_row("SELECT EXISTS(SELECT 1 FROM dispatch_prs)", [], |r| {
            r.get::<_, bool>(0)
        })? {
            return Ok(());
        }
        let authorities = self.fix_authorities(&db, statuses, now)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for mut pr in tracked_prs(&tx)? {
            let Some(status) = statuses
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(&pr.order.repo))
            else {
                continue;
            };
            if pr.stopped || matches!(pr.observed.state, FollowState::Merged | FollowState::Closed)
            {
                continue;
            }
            let fetched = status.fetched.unwrap_or_default();
            if fetched < pr.fetched || fetched < pr.since {
                continue;
            }
            if status.error.is_some() || status.archived || now - fetched >= FRESH_FOR_MS {
                pr.observed.verified = false;
            } else {
                let previous_number = pr.number;
                let mut obs = pr.observe(status);
                // A later run may already have registered the PR while this push awaited its URL.
                if previous_number.is_none()
                    && pr.number.is_some()
                    && tx.execute(
                        "DELETE FROM dispatch_prs WHERE run_id=?1 AND number IS NULL AND EXISTS
                        (SELECT 1 FROM dispatch_prs other WHERE other.repo=dispatch_prs.repo
                         AND (other.repository_id=dispatch_prs.repository_id OR other.repository_id='' OR dispatch_prs.repository_id='') AND other.number=?2)",
                        params![
                            pr.run,
                            pr.number.map(i64::try_from).transpose().map_err(error)?
                        ],
                    )? == 1
                {
                    continue;
                }
                let mut fix = latest_fix(&tx, pr.run)?;
                // GitHub can still serve checks on the pre-push commit immediately after publication.
                if !pr.prior_head.is_empty() && pr.prior_head == obs.head {
                    obs.state = FollowState::ChecksPending;
                    obs.detail = "Waiting for checks on the pushed commit.".into();
                } else if !obs.head.is_empty() {
                    pr.prior_head.clear();
                }
                pr.observed = obs;
                let eligible = pr.observed.state == FollowState::ChecksFailing
                    && !pr.observed.conflict
                    && pr.observed.draft;
                if let Some(order) = &fix {
                    let old_head = order
                        .follow_up
                        .as_ref()
                        .is_some_and(|a| a.head_sha != pr.observed.head);
                    if matches!(
                        pr.observed.state,
                        FollowState::ReadyForReview | FollowState::Merged | FollowState::Closed
                    ) || pr.observed.conflict
                        || (!pr.observed.head.is_empty() && (old_head || !pr.observed.draft))
                    {
                        close_fix(&tx, order, "The pull request or its checks changed.", now)?;
                        fix = latest_fix(&tx, pr.run)?;
                    }
                }
                if eligible {
                    pr.queue_fix(
                        &tx,
                        status,
                        now,
                        authorities.get(&pr.order.repo.to_lowercase()),
                        fix.as_ref(),
                    )?;
                }
            }
            tx.execute(
                "UPDATE dispatch_prs SET number=?2,observation=?3,fetched=?4,prior_head=?5 WHERE run_id=?1",
                params![
                    pr.run,
                    pr.number.map(i64::try_from).transpose().map_err(error)?,
                    serde_json::to_string(&pr.observed).map_err(error)?,
                    fetched, pr.prior_head
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod readiness_tests {
    use super::*;
    use serde_json::json;

    fn pull(rollup: serde_json::Value, draft: bool, merge_state: &str) -> Pull {
        Pull {
            draft,
            checks: crate::project_status::checks(&rollup),
            mergeable: "MERGEABLE".into(),
            merge_state: merge_state.into(),
            ..Default::default()
        }
    }

    #[test]
    fn merging_is_suggested_only_when_github_confirms_readiness() {
        let success = json!([{"name":"lint","status":"COMPLETED","conclusion":"SUCCESS"}]);
        // Empty and skipped-only rollups show nothing ran.
        for rollup in [
            json!([]),
            json!([{"status":"COMPLETED","conclusion":"SKIPPED"},{"status":"COMPLETED","conclusion":"NEUTRAL"}]),
        ] {
            let seen = observe_pull(&pull(rollup, false, "CLEAN"));
            assert_eq!(seen.state, FollowState::ChecksPending);
            assert!(!seen.merge_ready);
        }
        // A lone passing lint while a required build has not reported.
        let blocked = observe_pull(&pull(success.clone(), false, "BLOCKED"));
        assert_eq!(blocked.state, FollowState::ChecksPending);
        assert!(blocked.detail.contains("required checks"));
        // A draft with passing reported checks is reviewable, not mergeable.
        let draft = observe_pull(&pull(success.clone(), true, "DRAFT"));
        assert_eq!(draft.state, FollowState::ReadyForReview);
        assert!(!draft.merge_ready);
        // Unknown policy stays unknown.
        let unknown = observe_pull(&pull(success.clone(), false, ""));
        assert!(!unknown.merge_ready && unknown.detail.contains("unknown"));
        // A ready, policy-clean pull request.
        let clean = observe_pull(&pull(success, false, "CLEAN"));
        assert_eq!(clean.state, FollowState::ReadyForReview);
        assert!(clean.merge_ready);
    }
}
