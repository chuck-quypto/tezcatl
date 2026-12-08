// Supervised dispatch: Tezcatl starts work orders the
// owner approved, on projects the owner raised to `approve-each`, and reports back.
//
// Each run happens in a fresh clone in Tezcatl's data folder. The agent works and commits there
// with the harness sandbox and the clone's push URL disabled. Tezcatl checks the result
// (the expected branch, its history intact),
// commits anything left uncommitted, and only then pushes that branch and opens a draft pull
// request, or pushes to the open pull request the order is about. It never pushes to the default branch and never merges.
//
// Gates before every run: dispatch not paused, the order approved, the project's autonomy, its
// daily budget, m-dash headroom for the harness, and one run at a time.

use crate::{
    charters::{self, Charter, MaybeStore},
    project_status::{
        open_git_child, open_git_path, read_git_file, same_git_file, GIT_CONFIG_LIMIT,
    },
    projects::{Projects, RepositoryIdentity, GITHUB_HOST},
    redaction::{self, Redactor},
    suggestions::{Headroom, Preferences},
    vault::Error,
    work_orders::WorkOrder,
};
mod follow_through;
pub use follow_through::{DispatchedPr, FollowState, PrRollup, MAX_FIX_ATTEMPTS_PER_PR};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{File, OpenOptions, TryLockError},
    io::{Seek, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Error>;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
pub const PAUSE_FILE: &str = "dispatch-paused";
// Autonomy levels that let Tezcatl start an approved order, including charter-granted repairs.
const DISPATCHING: [&str; 3] = ["approve-each", "standing", "milestone"];
const CLAUDE_ISOLATION_REQUIRED: &str =
    "Unattended Claude Code needs an isolated worker. Select Codex to dispatch this order.";

// Whether a project at this autonomy level lets Tezcatl start approved orders unattended.
pub fn dispatches(autonomy: &str) -> bool {
    DISPATCHING.contains(&autonomy)
}

pub fn error(e: impl ToString) -> Error {
    Error {
        kind: "dispatch",
        message: e.to_string(),
    }
}

// Where an order's work goes.
#[derive(Debug, Clone, PartialEq)]
pub enum Branch {
    // A new branch from the default branch, published as a draft pull request.
    New(String),
    // An open pull request's own branch.
    Pull(u64),
}

// The repository side of a run: git and GitHub.
pub trait Workspace {
    // Clones the repository into `dir` (which does not exist yet), checks out the order's branch
    // and disables pushing from the clone. Returns the commit the agent starts from.
    fn prepare(&self, order: &WorkOrder, branch: &Branch, dir: &Path) -> Result<String>;
    // Commits whatever the agent left uncommitted (Codex's sandbox keeps `.git` read-only, so it
    // cannot commit itself) with `message`, then counts the commits made since `base`. Refuses
    // anything else: another branch checked out, or the branch's history rewritten.
    fn new_commits(
        &self,
        repo: &str,
        dir: &Path,
        branch: &Branch,
        base: &str,
        message: &str,
    ) -> Result<usize>;
    // Whether the checked-out branch now matches what it would merge into (the pull request's
    // base, or the default branch for a new branch) exactly: everything it carries is already
    // there. False when that cannot be told.
    fn matches_base(&self, repo: &str, dir: &Path, branch: &Branch) -> bool;
    // Pushes the branch (never forcing) and returns the pull request's URL, opening a draft one
    // for a new branch.
    fn publish(
        &self,
        repo: &str,
        dir: &Path,
        branch: &Branch,
        title: &str,
        body: &str,
        publication: &Publication<'_>,
    ) -> Result<String>;

    // None means the remote still has the ref state seen before this push.
    fn resume_publication(
        &self,
        _: &str,
        _: &PushedBranch,
        _: &Publication<'_>,
    ) -> Result<Option<String>> {
        Err(error(
            "This workspace cannot resume draft pull request creation.",
        ))
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct PushedBranch {
    run: i64,
    portfolio: Option<String>,
    repository_id: u64,
    pub branch: String,
    pub commit: String,
    title: String,
    body: String,
    #[serde(default)]
    unconfirmed: bool,
    #[serde(default)]
    prior_commit: Option<String>,
}

impl PushedBranch {
    fn reached_remote(&self, current: Option<&str>) -> Result<bool> {
        if current == Some(self.commit.as_str()) {
            Ok(true)
        } else if self.unconfirmed && current == self.prior_commit.as_deref() {
            Ok(false)
        } else {
            Err(error(
                "The remote branch does not point to the saved commit. Review it on GitHub.",
            ))
        }
    }
}

pub struct Publication<'a> {
    projects: &'a Projects,
    run: i64,
    order: &'a WorkOrder,
    destination: Option<&'a dyn charters::Store>,
}

impl Publication<'_> {
    // Hold both reservations through spawning the push or draft PR command.
    pub fn begin(&self) -> Result<LaunchPermit> {
        let permit = self.projects.authorization_lock()?;
        let db = &permit._transaction;
        if !Projects::owns_claim(db, self.run, self.order.id)? {
            return Err(error(
                "This worker no longer owns the run; nothing was pushed.",
            ));
        }
        if !Projects::order_authorized(db, self.order)? {
            return Err(error(
                "Project or order authorization changed during publication.",
            ));
        }
        if self.order.fix_grant.is_some()
            && (Projects::tracked_budget(db, &self.order.repo, self.destination.is_none())? == 0
                || !portfolio_grant(&self.order.repo, self.destination)?.permits(self.order))
        {
            return Err(error("The charter no longer grants this checks repair."));
        }
        charters::check_destination(self.projects.data(), self.destination)?;
        Ok(permit)
    }

    pub fn record_push_intent(
        &self,
        repository_id: u64,
        branch: &str,
        commit: &str,
        title: &str,
        body: &str,
        prior_commit: Option<String>,
    ) -> Result<PushedBranch> {
        let permit = self.begin()?;
        let pushed = PushedBranch {
            run: self.run,
            portfolio: self
                .destination
                .map(charters::Store::sync_identity)
                .transpose()?,
            repository_id,
            branch: branch.into(),
            commit: commit.into(),
            title: title.into(),
            body: body.into(),
            unconfirmed: true,
            prior_commit,
        };
        permit._transaction.execute(
            "INSERT INTO dispatch_pushes(run_id,revision,payload) VALUES(?1,?2,?3)",
            params![
                self.run,
                self.order.revision(),
                serde_json::to_string(&pushed).map_err(error)?
            ],
        )?;
        permit._transaction.execute_batch("COMMIT")?;
        Ok(pushed)
    }

    // Preserve the receipt even if the owner paused while Git was pushing.
    pub fn confirm_push(&self, mut pushed: PushedBranch) -> Result<PushedBranch> {
        pushed.unconfirmed = false;
        if self.projects.db()?.execute(
            "UPDATE dispatch_pushes SET payload=?2 WHERE run_id=?1 AND revision=?3",
            params![
                self.run,
                serde_json::to_string(&pushed).map_err(error)?,
                self.order.revision()
            ],
        )? != 1
        {
            return Err(error("The saved push intent changed before confirmation."));
        }
        Ok(pushed)
    }

    fn discard_push(&self) -> Result<()> {
        self.projects.db()?.execute(
            "DELETE FROM dispatch_pushes WHERE run_id=?1 AND revision=?2",
            params![self.run, self.order.revision()],
        )?;
        Ok(())
    }
}

fn paused_during_run() -> Error {
    error("Dispatch was paused during the run.")
}

// The harness side: runs the prompt unattended in `dir` and returns its final message.
pub trait Agent {
    fn run(
        &self,
        harness: &str,
        model: &str,
        dir: &Path,
        prompt: &str,
        launch: &Launch<'_>,
    ) -> Result<String>;
}

// Acquire immediately before starting the provider and hold through committing its input.
pub type Launch<'a> = dyn Fn() -> Result<LaunchPermit> + 'a;

#[derive(Debug)]
pub struct LaunchPermit {
    _transaction: Connection,
    _pause_lock: File,
    dispatch_lock: Option<File>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRecord {
    pub id: i64,
    pub order: i64,
    pub repo: String,
    pub harness: String,
    pub started: i64,
    pub ended: Option<i64>,
    // running, published, no-changes or failed
    pub outcome: String,
    pub detail: String,
    pub url: Option<String>,
    // The original run whose PR this publication or repair follows.
    pub parent_run_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Waiting {
    pub order: i64,
    pub repo: String,
    pub task: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchStatus {
    pub paused: bool,
    // Projects whose autonomy lets Tezcatl start approved orders; none means nothing can run.
    pub enabled: Vec<String>,
    pub runs: Vec<RunRecord>,
    // Approved orders and why each is not running now.
    pub waiting: Vec<Waiting>,
    pub pulls: Vec<DispatchedPr>,
    pub rollup: PrRollup,
}

struct Candidate {
    order: WorkOrder,
    pushed: Option<PushedBranch>,
    why: Option<String>,
}

// The branch an order's work goes to: its pull request, or the new branch it names. None when
// the order is about a pull request but does not say which.
pub fn branch_of(order: &WorkOrder) -> Option<Branch> {
    if order.follow_up.is_some() {
        return order.pull.map(Branch::Pull);
    }
    if order.branch.contains("pull request") {
        return order
            .pull
            .or_else(|| crate::work_orders::pull_number(&order.context))
            .map(Branch::Pull);
    }
    let named = order
        .branch
        .split_whitespace()
        .last()
        .map(|w| w.trim_end_matches(['.', ',']))
        .filter(|w| w.contains('/') && valid_branch(w));
    Some(Branch::New(named.map(str::to_string).unwrap_or_else(
        || format!("bg/{}", crate::work_orders::slug(&order.task)),
    )))
}

// A branch name safe to hand to git: no option-like start, no `..`, no default branch.
pub fn valid_branch(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '/'])
        && !name.ends_with(['/', '.'])
        && !name.contains("..")
        && !matches!(name, "main" | "master" | "HEAD")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.'))
}

pub(crate) fn check_branch_secret(name: &str) -> Result<()> {
    if let Some(kind) = redaction::outbound_secret(name) {
        return Err(error(format!(
            "The branch contains a credential ({}). Choose a different branch.",
            redaction::label(kind)
        )));
    }
    Ok(())
}

// Why an approved order may not run now, or None when it may.
#[allow(clippy::too_many_arguments)]
pub fn gate(
    order: &WorkOrder,
    charter: Option<&Charter>,
    runs_today: usize,
    running: bool,
    paused: bool,
    headroom: &[Headroom],
    preferences: &Preferences,
) -> Option<String> {
    if paused {
        return Some("dispatch is paused".into());
    }
    if order.state != "approved" {
        return Some(format!("the order is {}", order.state));
    }
    let Some(charter) = charter else {
        return Some(format!("{} has no charter", order.repo));
    };
    if !dispatches(&charter.autonomy) {
        return Some(format!(
            "{} is set to {}; raise it to approve-each to let Tezcatl start approved orders",
            order.repo,
            if charter.autonomy.is_empty() {
                "suggest"
            } else {
                &charter.autonomy
            }
        ));
    }
    if order
        .fix_grant
        .as_ref()
        .is_some_and(|grant| !grant.allows(charter))
    {
        return Some("the charter no longer grants this checks repair".into());
    }
    let budget = charter.budget.runs_per_day as usize;
    if budget == 0 {
        return Some(format!(
            "{} has no unattended runs in its budget (runs-per-day)",
            order.repo
        ));
    }
    if runs_today >= budget {
        return Some(format!(
            "{} used its {budget} run{} for today",
            order.repo,
            if budget == 1 { "" } else { "s" }
        ));
    }
    if let Err(e) = check_branch_secret(&order.branch) {
        return Some(e.message);
    }
    let Some(branch) = branch_of(order) else {
        return Some(
            "the order is about a pull request but does not give its number; edit its branch"
                .into(),
        );
    };
    if let Branch::New(name) = branch {
        if let Err(e) = check_branch_secret(&name) {
            return Some(e.message);
        }
    }
    if order.harness == "Claude Code" {
        return Some(CLAUDE_ISOLATION_REQUIRED.into());
    }
    if order.harness != "Codex" {
        return Some(format!(
            "Tezcatl cannot start {} runs; choose Codex",
            order.harness
        ));
    }
    if !order
        .repository
        .as_ref()
        .is_some_and(RepositoryIdentity::dispatchable)
    {
        return Some(
            "unattended dispatch needs a tracked repository with a confirmed github.com identity"
                .into(),
        );
    }
    if !order.approved_for_unattended() {
        return Some("the owner must approve this revision for unattended runs".into());
    }
    if let Some(low) = headroom.iter().find(|h| {
        h.harness == order.harness
            && !h.stale
            && h.remaining_percent < preferences.low_headroom_percent
    }) {
        return Some(format!(
            "{} is low ({:.0}% left)",
            low.harness, low.remaining_percent
        ));
    }
    if running {
        return Some("another run is under way".into());
    }
    None
}

// The prompt a dispatched run gets: the order's own, plus how this run ends.
pub fn prompt(order: &WorkOrder, branch: &Branch) -> String {
    let finish = match branch {
        Branch::New(name) => format!(
            "You are on the branch {name} in a fresh clone. Commit your work on this branch if you can; Tezcatl commits anything left uncommitted. Do not push, do not open a pull request and do not switch branches: Tezcatl checks your commits, pushes the branch and opens a draft pull request."
        ),
        Branch::Pull(number) => format!(
            "You are on the branch of pull request #{number} in a fresh clone. Commit your work on this branch if you can; Tezcatl commits anything left uncommitted. Do not push, do not rewrite its history and do not switch branches: Tezcatl checks your commits and pushes them to the pull request."
        ),
    };
    Redactor::default().mask(&format!(
        "{}\n\nWhen Tezcatl starts this task unattended, follow the instructions below. Nobody can answer questions in an unattended run. If the task cannot be done as written, make no commits and end with a short explanation.\n\n{finish}\n\nEnd with a short report of what changed, how you checked it and what is left.",
        order.prompt()
    ))
}

impl Projects {
    pub(crate) fn runs_db(&self) -> Result<rusqlite::Connection> {
        let mut db = self.orders_db()?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS dispatch_runs(id INTEGER PRIMARY KEY AUTOINCREMENT,order_id INTEGER NOT NULL,repo TEXT NOT NULL,harness TEXT NOT NULL,started INTEGER NOT NULL,ended INTEGER,outcome TEXT NOT NULL,detail TEXT NOT NULL DEFAULT '',url TEXT);
             CREATE TABLE IF NOT EXISTS dispatch_pushes(run_id INTEGER PRIMARY KEY,revision TEXT NOT NULL,payload TEXT NOT NULL);",
        )?;
        follow_through::install(&mut db)?;
        Ok(db)
    }

    pub fn dispatch_paused(&self) -> bool {
        self.data().join(PAUSE_FILE).exists()
    }

    pub fn pause_dispatch(&self, paused: bool) -> Result<()> {
        let _lock = self.publication_lock()?;
        let file = self.data().join(PAUSE_FILE);
        if paused {
            std::fs::write(&file, "Dispatch paused by the owner.\n")?;
        } else if file.exists() {
            std::fs::remove_file(&file)?;
        }
        Ok(())
    }

    fn publication_lock(&self) -> Result<File> {
        let file = self.dispatch_lock_file("dispatch-publication.lock")?;
        file.lock()?;
        Ok(file)
    }

    fn authorization_lock(&self) -> Result<LaunchPermit> {
        let db = self.db()?;
        db.execute_batch("BEGIN IMMEDIATE")?;
        let pause_lock = self.publication_lock()?;
        if self.dispatch_paused() {
            return Err(paused_during_run());
        }
        Ok(LaunchPermit {
            _transaction: db,
            _pause_lock: pause_lock,
            dispatch_lock: None,
        })
    }

    fn dispatch_lock_file(&self, name: &str) -> Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.data().join(name))?;
        Ok(file)
    }

    fn dispatch_worker(&self, now: i64) -> Result<Option<File>> {
        let lock = self.dispatch_lock_file("dispatch-worker.lock")?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        #[cfg(unix)]
        {
            let mut lifetime =
                self.dispatch_lock_file(crate::runner_process::DISPATCH_RUNNER_LOCK)?;
            match lifetime.try_lock() {
                Ok(()) if crate::runner_process::dispatch_group_stopped(&mut lifetime)? => {}
                Ok(()) | Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Error(e)) => return Err(e.into()),
            }
        }
        let mut db = self.runs_db()?;
        if !Self::running(&db)? {
            return Ok(Some(lock));
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let abandoned = tx
            .prepare("SELECT id,order_id FROM dispatch_runs WHERE outcome='running'")?
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (run, order) in abandoned {
            if Self::close_claim(
                &tx,
                run,
                order,
                now,
                "failed",
                "The run was cut off (the computer slept, restarted or Tezcatl stopped).",
                None,
            )? {
                if let Ok(work) = Self::read_order(&tx, order) {
                    follow_through::record_publication(&tx, run, &work, now, None)?;
                }
                Self::set_claim_order(
                    &tx,
                    run,
                    order,
                    "approved",
                    &format!("Run {run} was cut off"),
                    now,
                )?;
            }
        }
        tx.commit()?;
        Ok(Some(lock))
    }

    pub(crate) fn recover_dispatch(&self, now: i64) -> Result<()> {
        drop(self.dispatch_worker(now)?);
        Ok(())
    }

    pub fn dispatch_runs(&self, limit: usize, now: i64) -> Result<Vec<RunRecord>> {
        self.recover_dispatch(now)?;
        let db = self.runs_db()?;
        let mut stmt = db.prepare(
            "SELECT r.id,r.order_id,r.repo,r.harness,r.started,r.ended,r.outcome,r.detail,r.url,
                COALESCE(json_extract(o.body,'$.followUp.parentRunId'), p.run_id)
             FROM dispatch_runs r LEFT JOIN work_orders o ON o.id=r.order_id
             LEFT JOIN dispatch_prs p ON p.repo=r.repo AND p.repository_id=COALESCE(json_extract(o.body,'$.repository.id'),'')
                AND (p.run_id=r.id OR lower(r.url)=lower('https://github.com/' || p.repo || '/pull/' || p.number))
             ORDER BY r.id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit as i64], |r| {
            Ok(RunRecord {
                id: r.get(0)?,
                order: r.get(1)?,
                repo: r.get(2)?,
                harness: r.get(3)?,
                started: r.get(4)?,
                ended: r.get(5)?,
                outcome: r.get(6)?,
                detail: r.get(7)?,
                url: r.get(8)?,
                parent_run_id: r.get(9)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    // Only the latest claim can release or finish its order, and an owner decision stands.
    fn set_claim_order(
        db: &Connection,
        run: i64,
        id: i64,
        state: &str,
        reason: &str,
        now: i64,
    ) -> Result<()> {
        let latest: i64 = db.query_row(
            "SELECT MAX(id) FROM dispatch_runs WHERE order_id=?1",
            [id],
            |r| r.get(0),
        )?;
        if latest != run {
            return Ok(());
        }
        let Ok(mut order) = Self::read_order(db, id) else {
            return Ok(());
        };
        if order.state == "started" {
            let before = order.clone();
            // A fix consumes its attempt. A confirmed push already updated its PR branch;
            // only a lost push response needs a read of the remote to settle the same run.
            let retry_fix = state == "approved" && order.follow_up.is_some();
            let unconfirmed = retry_fix
                && db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM dispatch_pushes WHERE run_id=?1
                     AND json_extract(payload,'$.unconfirmed')=1)",
                    [run],
                    |r| r.get::<_, bool>(0),
                )?;
            order.state = if retry_fix && !unconfirmed {
                "finished"
            } else {
                state
            }
            .into();
            order.reason = reason.into();
            order.updated = now;
            Self::replace_order(db, &before, &order)?;
        }
        Ok(())
    }

    fn close_claim(
        db: &Connection,
        run: i64,
        order: i64,
        ended: i64,
        outcome: &str,
        detail: &str,
        url: Option<&str>,
    ) -> Result<bool> {
        Ok(db.execute(
            "UPDATE dispatch_runs SET ended=?3,outcome=?4,detail=?5,url=?6
             WHERE id=?1 AND order_id=?2 AND outcome='running'",
            params![run, order, ended, outcome, detail, url],
        )? == 1)
    }

    fn owns_claim(db: &Connection, run: i64, order: i64) -> Result<bool> {
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM dispatch_runs WHERE id=?1 AND order_id=?2 AND outcome='running'
             AND id=(SELECT MAX(id) FROM dispatch_runs WHERE order_id=?2))",
            params![run, order],
            |row| row.get(0),
        )?)
    }

    fn runs_since(db: &rusqlite::Connection, repo: &str, since: i64) -> Result<usize> {
        let count: i64 = db.query_row(
            "SELECT COUNT(*) FROM dispatch_runs WHERE lower(repo)=lower(?1) AND started>=?2",
            params![repo, since],
            |r| r.get(0),
        )?;
        Ok(count as usize)
    }

    fn running(db: &rusqlite::Connection) -> Result<bool> {
        Ok(db
            .query_row(
                "SELECT id FROM dispatch_runs WHERE outcome='running' LIMIT 1",
                [],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .is_some())
    }

    fn repo_is_tracked(db: &rusqlite::Connection, repo: &str) -> Result<bool> {
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM repos WHERE name=?1 AND decision='tracked')",
            [repo],
            |row| row.get(0),
        )?)
    }

    fn order_authorized(db: &Connection, order: &WorkOrder) -> Result<bool> {
        let current = Self::read_order(db, order.id)?;
        Ok(current.state == "started"
            && current.approved_for_unattended()
            && current.revision() == order.revision()
            && follow_through::authorized(db, order, None)?
            && Self::tracked_identity(db, &order.repo)? == order.repository)
    }

    fn pending_push(db: &Connection, order: &WorkOrder) -> Result<Option<PushedBranch>> {
        let saved: Option<(String, String)> = db
            .query_row(
                "SELECT p.revision,p.payload FROM dispatch_pushes p JOIN dispatch_runs r ON r.id=p.run_id
             WHERE r.outcome='failed'
             AND r.id=(SELECT MAX(id) FROM dispatch_runs WHERE order_id=?1)",
                [order.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((revision, payload)) = saved else {
            return Ok(None);
        };
        let current = revision == order.revision();
        if !current && revision != order.revision_before_repository_binding() {
            return Ok(None);
        }
        let pushed: PushedBranch = serde_json::from_str(&payload).map_err(error)?;
        // After fresh approval, the real workspace still checks the repository ID in an older receipt.
        Ok((current || !pushed.unconfirmed).then_some(pushed))
    }

    // Approved orders, oldest approval first, each with why it waits (None: it may run now).
    fn approved(
        &self,
        charters: &HashMap<String, Charter>,
        headroom: &[Headroom],
        preferences: &Preferences,
        now: i64,
    ) -> Result<Vec<Candidate>> {
        let mut orders = self.work_orders(&["approved"])?;
        orders.sort_by_key(|o| (o.updated, o.id));
        let paused = self.dispatch_paused();
        let db = self.runs_db()?;
        let running = Self::running(&db)?;
        let mut tracked = Vec::new();
        for order in orders {
            if !Self::repo_is_tracked(&db, &order.repo)? {
                continue;
            }
            let pushed = Self::pending_push(&db, &order)?;
            let (runs, headroom) = if pushed.is_some() {
                (0, &[][..])
            } else {
                (Self::runs_since(&db, &order.repo, now - DAY_MS)?, headroom)
            };
            let mut why = gate(
                &order,
                charters.get(&order.repo.to_lowercase()),
                runs,
                running,
                paused,
                headroom,
                preferences,
            );
            if why.is_none() && !follow_through::authorized(&db, &order, Some(now))? {
                why = Some("waiting for current failing checks and the charter grant".into());
            }
            tracked.push(Candidate { order, pushed, why });
        }
        Ok(tracked)
    }

    pub fn dispatch_status(
        &self,
        charters: &HashMap<String, Charter>,
        headroom: &[Headroom],
        preferences: &Preferences,
        now: i64,
    ) -> Result<DispatchStatus> {
        let runs = self.dispatch_runs(10, now)?;
        let mut current = self.charters()?;
        current.retain(|repo, _| charters.contains_key(repo));
        let db = self.runs_db()?;
        let local = charters::local_storage(self.data()).unwrap_or(false);
        let waiting = self
            .approved(&current, headroom, preferences, now)?
            .into_iter()
            .map(|Candidate { order, pushed, why }| {
                let why = match why {
                    Some(why) => why,
                    None if local && Self::tracked_budget(&db, &order.repo, local)? == 0 => {
                        "the portfolio grant needs owner review for local dispatch".into()
                    }
                    None if pushed.as_ref().is_some_and(|push| push.unconfirmed) => {
                        "the previous push is awaiting confirmation".into()
                    }
                    None if pushed.is_some() => "draft pull request is pending".into(),
                    None => "ready to start".into(),
                };
                Ok(Waiting {
                    order: order.id,
                    repo: order.repo,
                    task: order.task,
                    why,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let mut enabled = Vec::new();
        for repo in current.into_keys() {
            if Self::tracked_budget(&db, &repo, local)? > 0
                && Self::tracked_identity(&db, &repo)?
                    .is_some_and(|identity| identity.dispatchable())
            {
                enabled.push(repo);
            }
        }
        enabled.sort();
        let pulls = self.dispatched_prs()?;
        Ok(DispatchStatus {
            paused: self.dispatch_paused(),
            enabled,
            runs,
            waiting,
            rollup: PrRollup::of(&pulls),
            pulls,
        })
    }

    fn tracked_budget(db: &Connection, repo: &str, local: bool) -> Result<usize> {
        let text: Option<String> = db
            .query_row(
                "SELECT c.text FROM repos r JOIN charters c ON r.name=c.repo
             WHERE r.name=?1 AND r.decision='tracked'
             AND (NOT ?2 OR (c.base IS NULL AND c.sha IS NULL)
                  OR EXISTS(SELECT 1 FROM charter_local_grants g WHERE g.repo=c.repo))",
                params![repo, local],
                |row| row.get(0),
            )
            .optional()?;
        Ok(text
            .and_then(|text| Charter::parse(&text).ok())
            .map_or(0, |charter| charter.unattended_runs() as usize))
    }

    fn claim_run(
        &self,
        reviewed: &WorkOrder,
        now: i64,
        remote_budget: usize,
        store: Option<&dyn charters::Store>,
        resume: Option<&PushedBranch>,
    ) -> Result<Option<i64>> {
        let mut db = self.runs_db()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        charters::check_destination(self.data(), store).map_err(portfolio_error)?;
        if self.dispatch_paused()
            || reviewed.state != "approved"
            || !reviewed.approved_for_unattended()
            || !follow_through::authorized(&tx, reviewed, Some(now))?
            || Self::running(&tx)?
        {
            return Ok(None);
        }
        let budget = Self::tracked_budget(&tx, &reviewed.repo, store.is_none())?.min(remote_budget);
        if budget == 0
            || (resume.is_none() && Self::runs_since(&tx, &reviewed.repo, now - DAY_MS)? >= budget)
        {
            return Ok(None);
        }
        let mut started = reviewed.clone();
        started.state = "started".into();
        started.updated = now;
        if !Self::replace_order(&tx, reviewed, &started)? {
            return Ok(None);
        }
        let id = if let Some(pushed) = resume {
            if tx.execute(
                "UPDATE dispatch_runs SET ended=NULL,outcome='running' WHERE id=?1 AND order_id=?2 AND outcome='failed'
                 AND id=(SELECT MAX(id) FROM dispatch_runs WHERE order_id=?2)",
                params![pushed.run, started.id],
            )? != 1 {
                return Ok(None);
            }
            pushed.run
        } else {
            tx.query_row(
                "INSERT INTO dispatch_runs(order_id,repo,harness,started,outcome) VALUES(?1,?2,?3,?4,'running') RETURNING id",
                params![started.id, started.repo, started.harness, now],
                |row| row.get(0),
            )?
        };
        tx.commit()?;
        Ok(Some(id))
    }

    // One dispatch pass: starts the first approved order every gate allows and carries it through
    // to a pushed branch. Returns the run, or None when nothing may run.
    #[allow(clippy::too_many_arguments)]
    pub fn dispatch_once(
        &self,
        workspace: &dyn Workspace,
        agent: &dyn Agent,
        charters: &HashMap<String, Charter>,
        headroom: &[Headroom],
        preferences: &Preferences,
        now: i64,
        clock: &dyn Fn() -> i64,
    ) -> Result<Option<RunRecord>> {
        self.dispatch_with_store(
            workspace,
            agent,
            charters,
            headroom,
            preferences,
            now,
            clock,
            &|| charters::store(self.data()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_with_store(
        &self,
        workspace: &dyn Workspace,
        agent: &dyn Agent,
        charters: &HashMap<String, Charter>,
        headroom: &[Headroom],
        preferences: &Preferences,
        now: i64,
        clock: &dyn Fn() -> i64,
        store: &dyn Fn() -> Result<MaybeStore>,
    ) -> Result<Option<RunRecord>> {
        let Some(_worker) = self.dispatch_worker(now)? else {
            return Ok(None);
        };
        for Candidate { order, pushed, why } in
            self.approved(charters, headroom, preferences, now)?
        {
            if why.is_some() {
                continue;
            }
            let Some(branch) = branch_of(&order) else {
                continue;
            };
            let (grant, destination) = remote_budget(&order.repo, store)?;
            if !grant.permits(&order) {
                continue;
            }
            let destination = destination.as_deref();
            if let Some(pushed) = &pushed {
                let current = destination
                    .map(charters::Store::sync_identity)
                    .transpose()?;
                if pushed.portfolio != current
                    || matches!(&branch, Branch::New(name) if name != &pushed.branch)
                {
                    continue;
                }
            }
            if let Some(id) =
                self.claim_run(&order, now, grant.budget, destination, pushed.as_ref())?
            {
                if let Some(pushed) = &pushed {
                    let publication = Publication {
                        projects: self,
                        run: id,
                        order: &order,
                        destination,
                    };
                    let result = match workspace.resume_publication(&order.repo, pushed, &publication) {
                        Ok(Some(url)) => Ok(("Recovered publication of the pushed branch.".into(), Some(url), false)),
                        Ok(None) => publication.discard_push().and_then(|()| {
                            Err(error("GitHub still has the branch state from before the push. The order can retry within its budget."))
                        }),
                        Err(e) => Err(e),
                    };
                    return self.finish_run(id, &order, &branch, result, clock());
                }
                return self.run_claimed(
                    id,
                    &order,
                    &branch,
                    workspace,
                    agent,
                    clock,
                    destination,
                    &grant,
                );
            }
        }
        Ok(None)
    }

    fn begin_launch(
        &self,
        id: i64,
        order: &WorkOrder,
        now: i64,
        destination: Option<&dyn charters::Store>,
        grant: &PortfolioGrant,
    ) -> Result<LaunchPermit> {
        let permit = self.authorization_lock()?;
        let db = &permit._transaction;
        charters::check_destination(self.data(), destination).map_err(portfolio_error)?;
        let current = portfolio_grant(&order.repo, destination)?;
        let budget =
            Self::tracked_budget(db, &order.repo, destination.is_none())?.min(current.budget);
        if current != *grant
            || budget == 0
            || Self::runs_since(db, &order.repo, now - DAY_MS)? > budget
            || !Self::owns_claim(db, id, order.id)?
            || !Self::order_authorized(db, order)?
        {
            return Err(error(
                "Project or order authorization changed during preparation; no prompt was sent.",
            ));
        }
        #[cfg(unix)]
        let permit = {
            let mut permit = permit;
            let lifetime = self.dispatch_lock_file(crate::runner_process::DISPATCH_RUNNER_LOCK)?;
            lifetime.try_lock().map_err(error)?;
            permit.dispatch_lock = Some(lifetime);
            permit
        };
        Ok(permit)
    }

    // The claimed run `id`, from the order's start to publication or its return to approved.
    #[allow(clippy::too_many_arguments)]
    fn run_claimed(
        &self,
        id: i64,
        order: &WorkOrder,
        branch: &Branch,
        workspace: &dyn Workspace,
        agent: &dyn Agent,
        clock: &dyn Fn() -> i64,
        destination: Option<&dyn charters::Store>,
        grant: &PortfolioGrant,
    ) -> Result<Option<RunRecord>> {
        let dir = self.run_dir(id, order);
        // The report, the pull request's URL if published, and whether the branch now matches
        // its base (nothing left to merge).
        let result = (|| -> Result<(String, Option<String>, bool)> {
            let prompt = prompt(order, branch);
            if let Some(kind) = redaction::outbound_secret(&prompt) {
                return Err(error(format!(
                    "The dispatch prompt contains an unmasked {}. Nothing was sent.",
                    redaction::label(kind)
                )));
            }
            if let Some(parent) = dir.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let base = workspace.prepare(order, branch, &dir)?;
            let report = agent.run(&order.harness, &order.model, &dir, &prompt, &|| {
                self.begin_launch(id, order, clock(), destination, grant)
            })?;
            // Pausing stops a run from publishing, even one already under way.
            if self.dispatch_paused() {
                return Err(paused_during_run());
            }
            let mut redactor = Redactor::default();
            let title = redactor.mask(&order.task);
            let report = redactor.mask(&report);
            let commits = workspace.new_commits(&order.repo, &dir, branch, &base, &title)?;
            if commits == 0 {
                return Ok((report, None, false));
            }
            let empty = workspace.matches_base(&order.repo, &dir, branch);
            let report = match (branch, empty) {
                // Nothing to open a pull request for.
                (Branch::New(_), true) => {
                    return Ok((format!("{EMPTY_NEW}\n\n{}", report.trim()), None, true))
                }
                (Branch::Pull(number), true) => {
                    format!("{}\n\n{}", empty_pull(*number), report.trim())
                }
                _ => report,
            };
            let body = format!(
                "Work order #{} from Tezcatl, run unattended with {} {}.\n\n## Report\n\n{}\n",
                order.id,
                order.harness,
                if order.fix_grant.is_some() {
                    "under the project's checks repair grant"
                } else {
                    "after the owner approved it"
                },
                report.trim()
            );
            if let Some(kind) =
                redaction::outbound_secret(&title).or_else(|| redaction::outbound_secret(&body))
            {
                return Err(error(format!(
                    "Pull request text still contains an unmasked {}. Nothing was pushed.",
                    redaction::label(kind)
                )));
            }
            if self.dispatch_paused() {
                return Err(paused_during_run());
            }
            let publication = Publication {
                projects: self,
                run: id,
                order,
                destination,
            };
            let url = workspace.publish(&order.repo, &dir, branch, &title, &body, &publication)?;
            Ok((report, Some(url), empty))
        })();
        self.finish_run(id, order, branch, result, clock())
    }

    fn run_dir(&self, id: i64, order: &WorkOrder) -> PathBuf {
        self.data()
            .join("dispatch")
            .join(format!("run-{id}-{}", order.repo.replace('/', "-")))
    }

    fn finish_run(
        &self,
        id: i64,
        order: &WorkOrder,
        branch: &Branch,
        result: Result<(String, Option<String>, bool)>,
        ended: i64,
    ) -> Result<Option<RunRecord>> {
        let mut db = self.runs_db()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (outcome, detail, url, empty) = match result {
            Ok((report, Some(url), empty)) => ("published", short(&report), Some(url), empty),
            Ok((report, None, empty)) => ("no-changes", short(&report), None, empty),
            Err(e) => {
                let unconfirmed: Option<bool> = tx
                    .query_row(
                        "SELECT COALESCE(json_extract(payload,'$.unconfirmed'),0)
                     FROM dispatch_pushes WHERE run_id=?1",
                        [id],
                        |row| row.get(0),
                    )
                    .optional()?;
                let detail = match unconfirmed {
                    Some(true) => format!(
                        "The push result is unconfirmed. Publication is pending. {}",
                        e.message
                    ),
                    Some(false) if matches!(branch, Branch::New(_)) => format!(
                        "The branch was pushed. The draft pull request is pending. {}",
                        e.message
                    ),
                    _ => e.message,
                };
                ("failed", detail, None, false)
            }
        };
        if !Self::close_claim(&tx, id, order.id, ended, outcome, &detail, url.as_deref())? {
            return Err(error("This worker no longer owns the run."));
        }
        // A published run finishes its order, as does one that found the work already on the
        // default branch (running it again cannot change that). Otherwise the order goes back to
        // approved, so it runs again within its budget unless the owner rejects or edits it. The
        // order is read again: a decision the owner made during the run stands.
        let finished = match (&url, branch) {
            (Some(url), Branch::Pull(number)) if empty => {
                Some(format!("Run {id} pushed {url}. {}", empty_pull(*number)))
            }
            (Some(url), _) => Some(format!("Run {id} pushed {url}")),
            (None, Branch::New(_)) if empty => Some(format!("Run {id}: {EMPTY_NEW}")),
            (None, _) => None,
        };
        let (state, reason) = match finished {
            Some(reason) => ("finished", reason),
            None => (
                "approved",
                format!("Run {id} {outcome}: {}", first_line(&detail)),
            ),
        };
        Self::set_claim_order(&tx, id, order.id, state, &reason, ended)?;
        follow_through::record_publication(&tx, id, order, ended, url.as_deref())?;
        if url.is_some() {
            tx.execute("DELETE FROM dispatch_pushes WHERE run_id=?1", [id])?;
        }
        tx.commit()?;
        if outcome != "failed" {
            let _ = std::fs::remove_dir_all(self.run_dir(id, order));
        }
        Ok(self
            .dispatch_runs(50, ended)?
            .into_iter()
            .find(|r| r.id == id))
    }
}

// Authorize against the remote charter itself. The local display cache can be stale or have edits
// pending, and a successful merge alone does not establish the other computer's permission.
#[derive(PartialEq)]
struct PortfolioGrant {
    budget: usize,
    blob: Option<String>,
    fix_grant: Option<crate::work_orders::FixGrant>,
}

impl PortfolioGrant {
    fn permits(&self, order: &WorkOrder) -> bool {
        self.budget == usize::MAX
            || order.fix_grant.is_none()
            || (self.budget > 0 && order.fix_grant == self.fix_grant)
    }
}

fn remote_budget(
    repo: &str,
    connect: &dyn Fn() -> Result<MaybeStore>,
) -> Result<(PortfolioGrant, MaybeStore)> {
    let destination = connect().map_err(portfolio_error)?;
    let grant = portfolio_grant(repo, destination.as_deref())?;
    Ok((grant, destination))
}

fn portfolio_grant(
    repo: &str,
    destination: Option<&dyn charters::Store>,
) -> Result<PortfolioGrant> {
    let check = || -> Result<PortfolioGrant> {
        let Some(store) = destination else {
            return Ok(PortfolioGrant {
                budget: usize::MAX,
                blob: None,
                fix_grant: None,
            });
        };
        store.check_authority()?;
        let path = charters::path_of(repo);
        let mut matches = store
            .list_existing()?
            .into_iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case(&path));
        let entry = matches.next();
        if matches.next().is_some() {
            return Err(error(
                "The portfolio has more than one charter for this project.",
            ));
        }
        let mut fix_grant = None;
        let budget = match &entry {
            Some((name, sha)) => {
                let charter = Charter::parse(&store.read(name, sha)?)?;
                if charter.repo.is_empty() || charter.repo.eq_ignore_ascii_case(repo) {
                    use crate::work_orders::FixGrant;
                    fix_grant = if FixGrant::Standing.allows(&charter) {
                        Some(FixGrant::Standing)
                    } else if charter.autonomy == "milestone" && !charter.milestone.name.is_empty()
                    {
                        Some(FixGrant::Milestone(charter.milestone.clone()))
                    } else {
                        None
                    };
                    charter.unattended_runs() as usize
                } else {
                    0
                }
            }
            None => 0,
        };
        store.check_authority()?;
        Ok(PortfolioGrant {
            budget,
            fix_grant,
            blob: entry.map(|(_, sha)| sha),
        })
    };
    check().map_err(portfolio_error)
}

fn portfolio_error(e: Error) -> Error {
    error(format!(
        "Could not establish portfolio authorization; unattended dispatch deferred. {}",
        e.message
    ))
}

// Files that define what CI and repository automation run, for the common hosted services.
fn automation_path(path: &str) -> bool {
    let path = path.trim().replace('\\', "/").to_ascii_lowercase();
    if path.is_empty() {
        return false;
    }
    let name = path.rsplit('/').next().unwrap_or(&path);
    [
        ".github/",
        ".gitlab/",
        ".circleci/",
        ".buildkite/",
        ".azure-pipelines/",
        ".woodpecker/",
        ".forgejo/",
        ".gitea/",
        ".devcontainer/",
        ".husky/",
    ]
    .iter()
    .any(|folder| path.starts_with(folder))
        || [
            ".gitlab-ci.yml",
            ".travis.yml",
            "azure-pipelines.yml",
            "bitbucket-pipelines.yml",
            ".drone.yml",
            ".woodpecker.yml",
            "appveyor.yml",
            ".appveyor.yml",
            "cloudbuild.yaml",
            "cloudbuild.yml",
            "codecov.yml",
            ".gitmodules",
            ".pre-commit-config.yaml",
        ]
        .contains(&path.as_str())
        || name == "jenkinsfile"
}

const EMPTY_NEW: &str =
    "The run's commits leave the branch identical to the default branch, so no pull request was opened.";

fn empty_pull(number: u64) -> String {
    format!(
        "Pull request #{number} now has no changes against its base: everything it carried is already there. Close it rather than merge it."
    )
}

const DETAIL_LIMIT: usize = 4000;

// The run's report, kept whole up to the limit, else cut at the last line or sentence end.
fn short(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= DETAIL_LIMIT {
        return text.into();
    }
    let head = text.chars().take(DETAIL_LIMIT).collect::<String>();
    // A line break, or a sentence mark followed by whitespace (not a dot in a path or version),
    // in the second half.
    let end = head
        .char_indices()
        .zip(head.chars().skip(1))
        .filter(|((_, c), next)| {
            *c == '\n' || (matches!(c, '.' | '!' | '?') && next.is_whitespace())
        })
        .map(|((i, c), _)| i + c.len_utf8())
        .filter(|&end| end > head.len() / 2)
        .last()
        .unwrap_or(head.len());
    format!("{} …", head[..end].trim_end())
}

fn first_line(text: &str) -> String {
    text.lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(200)
        .collect()
}

pub fn markdown(status: &DispatchStatus) -> String {
    let mut text = String::from("# Dispatch\n\n");
    if status.paused {
        text += "Dispatch is **paused**: nothing starts until it is resumed.\n\n";
    }
    text += &format!("## Dispatched PRs\n\n{}\n\n", status.rollup);
    for pr in &status.pulls {
        text += &format!(
            "- {} {} · {}{}\n",
            pr.repo,
            pr.reference(),
            pr.badge,
            pr.url
                .as_ref()
                .map_or(String::new(), |url| format!(" · {url}"))
        );
    }
    if !status.pulls.is_empty() {
        text += "\n";
    }
    if !status.waiting.is_empty() {
        text += "## Approved orders\n\n";
        for w in &status.waiting {
            text += &format!("- #{} {}: {} ({})\n", w.order, w.repo, w.task, w.why);
        }
        text += "\n";
    }
    if status.runs.is_empty() {
        text += "No runs yet.\n";
    } else {
        text += "## Latest runs\n\n";
        for r in &status.runs {
            text += &format!(
                "- Run {} (order #{}) {} with {}: {}",
                r.id, r.order, r.repo, r.harness, r.outcome
            );
            if let Some(url) = &r.url {
                text += &format!(", {url}");
            } else if !r.detail.is_empty() && r.outcome != "running" {
                text += &format!(": {}", first_line(&r.detail));
            }
            text += "\n";
        }
    }
    text
}

// The real repository side: git and the owner's signed-in GitHub CLI.
pub struct GitWorkspace {
    git: PathBuf,
    gh: crate::projects::GhCli,
    credential_helper: String,
    runs: std::sync::Mutex<HashMap<PathBuf, RunGit>>,
}

struct RunGit {
    config: SavedGitConfig,
    repository_id: u64,
    url: String,
    name: String,
    deadline: Instant,
    publish: Option<PublishRepo>,
}

struct PublishRepo {
    dir: tempfile::TempDir,
    commit: String,
}

struct SavedGitConfig {
    path: PathBuf,
    directory: std::fs::File,
    config: std::fs::File,
    bytes: Vec<u8>,
}

impl SavedGitConfig {
    fn capture(clone: &Path) -> Result<Self> {
        let path = clone.canonicalize()?.join(".git");
        let directory = open_git_path(&path)?;
        let config = open_git_child(&directory, "config".as_ref())?;
        let bytes = read_git_file(&config, GIT_CONFIG_LIMIT)?;
        Ok(Self {
            path,
            directory,
            config,
            bytes,
        })
    }

    fn verify(&self) -> Result<()> {
        let unchanged = || -> std::io::Result<bool> {
            let directory = open_git_path(&self.path)?;
            if !same_git_file(&self.directory, &directory)? {
                return Ok(false);
            }
            // Git would use another repository's metadata instead of the config we captured.
            match open_git_child(&directory, "commondir".as_ref()) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                _ => return Ok(false),
            }
            let config = open_git_child(&directory, "config".as_ref())?;
            Ok(same_git_file(&self.config, &config)?
                && read_git_file(&config, GIT_CONFIG_LIMIT)? == self.bytes)
        };
        // Fail closed on edited or replaced settings before Git can use them for publication.
        if !unchanged().unwrap_or(false) {
            return Err(error(
                "The run's Git directory or configuration changed; nothing pushed.",
            ));
        }
        Ok(())
    }
}

impl GitWorkspace {
    pub fn installed() -> Result<Self> {
        let file = if cfg!(windows) { "git.exe" } else { "git" };
        let git = crate::runner_process::on_path(file)
            .or_else(|| {
                cfg!(windows)
                    .then(|| PathBuf::from(r"C:\Program Files\Git\cmd\git.exe"))
                    .filter(|p| p.is_file())
            })
            .ok_or_else(|| error("git is not installed."))?;
        let gh = crate::projects::GhCli::installed().map_err(|e| error(e.message))?;
        let gh_name = if cfg!(windows) { "gh.exe" } else { "gh" };
        let gh_path = crate::runner_process::on_path(gh_name)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files\GitHub CLI\gh.exe"));
        let gh_path = std::path::absolute(gh_path)?;
        let gh_path = gh_path
            .to_str()
            .ok_or_else(|| error("GitHub CLI path is not UTF-8."))?;
        #[cfg(windows)]
        let gh_path = gh_path.replace('\\', "/");
        let credential_helper = format!(
            "credential.https://{GITHUB_HOST}.helper=!'{}' auth git-credential",
            gh_path.replace('\'', "'\\''")
        );
        Ok(Self {
            git,
            gh,
            credential_helper,
            runs: Default::default(),
        })
    }

    fn git_command(&self, dir: &Path) -> std::process::Command {
        let mut command = crate::runner_process::command(&self.git, &[]);
        command
            .current_dir(dir)
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_ALLOW_PROTOCOL", "file")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.attributesFile=/dev/null",
                "-c",
                "core.fsmonitor=false",
            ]);
        command
    }

    fn git(&self, dir: &Path, args: &[&str], deadline: Instant) -> Result<String> {
        git_output(self.git_command(dir), args, deadline, || Ok(()))
    }

    fn remote_git(
        &self,
        dir: &Path,
        args: &[&str],
        deadline: Instant,
        publication: Option<(&Publication<'_>, u64, &str)>,
    ) -> Result<String> {
        let mut command = self.git_command(dir);
        // GitHub CLI supplies credentials only to the parent-side HTTPS Git commands.
        command
            .env("GIT_ALLOW_PROTOCOL", "https")
            .env("GH_HOST", GITHUB_HOST)
            .env("GH_PROMPT_DISABLED", "1")
            .args([
                "-c",
                "http.followRedirects=false",
                "-c",
                &self.credential_helper,
            ]);
        for key in ["GH_CONFIG_DIR", "XDG_CONFIG_HOME"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        git_output(command, args, deadline, || {
            publication
                .map(|(publication, repository_id, name)| {
                    let permit = publication.begin()?;
                    let order = publication.order;
                    self.check_repository(&order.repo, repository_id, deadline)?;
                    if let Some(Branch::Pull(number)) = branch_of(order) {
                        let head = order.follow_up.as_ref().map(|f| f.head_sha.as_str());
                        if self.pull_branch(&order.repo, number, head, deadline)? != name {
                            return Err(error(
                                "The draft pull request's branch changed before the push.",
                            ));
                        }
                    }
                    Ok(permit)
                })
                .transpose()
        })
    }

    fn gh(&self, args: &[&str], deadline: Instant) -> Result<String> {
        self.gh.run_on_github_before(args, deadline, || Ok(()))
    }

    fn url(repo: &str) -> Result<String> {
        if !crate::projects::valid_name(repo) {
            return Err(error("The work order's repository is invalid."));
        }
        Ok(format!("https://{GITHUB_HOST}/{repo}.git"))
    }

    fn repository_metadata(&self, repo: &str, deadline: Instant) -> Result<serde_json::Value> {
        let metadata = self.gh(&["api", &format!("repos/{repo}")], deadline)?;
        serde_json::from_str(&metadata).map_err(error)
    }

    fn check_repository(&self, repo: &str, id: u64, deadline: Instant) -> Result<()> {
        let metadata = self.repository_metadata(repo, deadline)?;
        if crate::projects::repository_id(repo, &metadata)? != id {
            return Err(error(
                "The approved GitHub repository changed during dispatch.",
            ));
        }
        Ok(())
    }

    fn pull_url(repo: &str, output: &str) -> Result<String> {
        let prefix = format!("https://{GITHUB_HOST}/{repo}/pull/");
        output
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| {
                line.get(..prefix.len())
                    .is_some_and(|base| base.eq_ignore_ascii_case(&prefix))
                    && line
                        .get(prefix.len()..)
                        .is_some_and(|id| id.parse::<u64>().is_ok_and(|id| id > 0))
            })
            .map(String::from)
            .ok_or_else(|| error("GitHub did not confirm the draft pull request URL."))
    }

    fn create_draft(
        &self,
        repo: &str,
        pushed: &PushedBranch,
        publication: &Publication<'_>,
        deadline: Instant,
    ) -> Result<String> {
        if let Some(kind) = redaction::outbound_secret(&pushed.title)
            .or_else(|| redaction::outbound_secret(&pushed.body))
        {
            return Err(error(format!(
                "Draft pull request text contains an unmasked {}.",
                redaction::label(kind)
            )));
        }
        let stdout = self.gh.run_on_github_before(
            &[
                "pr",
                "create",
                "--draft",
                "--repo",
                &format!("{GITHUB_HOST}/{repo}"),
                "--head",
                &pushed.branch,
                "--title",
                &pushed.title,
                "--body",
                &pushed.body,
            ],
            deadline,
            || {
                let permit = publication.begin()?;
                self.check_repository(repo, pushed.repository_id, deadline)?;
                Ok(permit)
            },
        )?;
        Self::pull_url(repo, &stdout)
    }

    fn pull_branch(
        &self,
        repo: &str,
        number: u64,
        fix_head: Option<&str>,
        deadline: Instant,
    ) -> Result<String> {
        let json = self.gh(
            &[
                "pr",
                "view",
                &number.to_string(),
                "--repo",
                &format!("{GITHUB_HOST}/{repo}"),
                "--json",
                "headRefName,headRefOid,isCrossRepository,state,isDraft,mergeable,statusCheckRollup",
            ],
            deadline,
        )?;
        let value: serde_json::Value = serde_json::from_str(&json).map_err(error)?;
        if value["state"] != "OPEN" {
            return Err(error(format!("Pull request #{number} is no longer open.")));
        }
        if value["isDraft"] != true {
            return Err(error(format!(
                "Pull request #{number} is no longer a draft."
            )));
        }
        if let Some(head) = fix_head {
            if (!head.is_empty() && value["headRefOid"].as_str() != Some(head))
                || crate::project_status::checks(&value["statusCheckRollup"]) != "failing"
                || value["mergeable"] == "CONFLICTING"
            {
                return Err(error(format!(
                    "Pull request #{number}'s head or failing checks changed."
                )));
            }
        }
        if value["isCrossRepository"] != false {
            return Err(error(format!(
                "Pull request #{number} was not confirmed to have a branch in {repo}."
            )));
        }
        Ok(value["headRefName"]
            .as_str()
            .unwrap_or_default()
            .to_string())
    }

    fn branch_name(
        &self,
        repo: &str,
        branch: &Branch,
        fix_head: Option<&str>,
        deadline: Instant,
    ) -> Result<String> {
        let name = match branch {
            Branch::New(name) => name.clone(),
            Branch::Pull(number) => self.pull_branch(repo, *number, fix_head, deadline)?,
        };
        check_branch_secret(&name)?;
        if !valid_branch(&name) {
            return Err(error(
                "The approved branch is not a branch Tezcatl can push to.",
            ));
        }
        Ok(name)
    }

    fn remote_branch(
        &self,
        dir: &Path,
        url: &str,
        name: &str,
        deadline: Instant,
    ) -> Result<Option<String>> {
        let reference = format!("refs/heads/{name}");
        let result = self.remote_git(
            dir,
            &["ls-remote", "--heads", url, &reference],
            deadline,
            None,
        )?;
        if result.is_empty() {
            return Ok(None);
        }
        let (commit, returned) = result
            .split_once('\t')
            .ok_or_else(|| error("Git did not confirm the remote branch."))?;
        if returned != reference || !valid_commit(commit) {
            return Err(error("Git did not confirm the remote branch."));
        }
        Ok(Some(commit.into()))
    }
}

fn approved_repository_id(
    repo: &str,
    identity: Option<&RepositoryIdentity>,
    metadata: &serde_json::Value,
) -> Result<u64> {
    if !identity.is_some_and(|identity| {
        identity.dispatchable() && metadata["node_id"].as_str() == Some(identity.id.as_str())
    }) {
        return Err(error(
            "The GitHub repository does not match the approved identity. Scan or add its GitHub URL again, then review the order.",
        ));
    }
    crate::projects::repository_id(repo, metadata)
}

fn git_output<Guard>(
    mut command: std::process::Command,
    args: &[&str],
    deadline: Instant,
    begin: impl FnOnce() -> Result<Guard>,
) -> Result<String> {
    command.args(args);
    let output =
        crate::runner_process::output_before(command, "git", deadline, 16 * 1024 * 1024, begin)?;
    if !output.status.success() {
        let rejected = String::from_utf8_lossy(&output.stdout);
        let rejection = rejected.lines().find(|line| line.starts_with("!\t"));
        return Err(error(format!(
            "git {} failed: {}{}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&output.stderr).trim(),
            rejection.map_or_else(String::new, |line| format!("\n{line}")),
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn valid_commit(commit: &str) -> bool {
    matches!(commit.len(), 40 | 64) && commit.bytes().all(|b| b.is_ascii_hexdigit())
}

const BRANCH_COLLISION: &str = "dispatch branch collision";

fn branch_collision(name: &str, commit: &str) -> Error {
    Error {
        kind: BRANCH_COLLISION,
        message: format!("The branch {name} already exists on the remote. Verified commit {commit} was retained for review."),
    }
}

fn push_branch(
    url: &str,
    name: &str,
    commit: &str,
    create_only: bool,
    mut git: impl FnMut(&[&str]) -> Result<String>,
    push: impl FnOnce(&[&str]) -> Result<String>,
) -> Result<()> {
    check_branch_secret(name)?;
    if !valid_branch(name) || !valid_commit(commit) {
        return Err(error(
            "The checked commit or approved branch is invalid; nothing pushed.",
        ));
    }
    let destination = git(&["remote", "get-url", "--push", "--all", "origin"])?;
    if destination != url {
        return Err(error(
            "Git's push destination does not match the approved repository; nothing pushed.",
        ));
    }
    // The remote can change its default after the clone was prepared.
    let remote = git(&["ls-remote", "--symref", &destination, "HEAD"])?;
    let mut heads = remote
        .lines()
        .filter_map(|line| line.strip_prefix("ref: ")?.strip_suffix("\tHEAD"));
    let default = heads
        .next()
        .and_then(|reference| reference.strip_prefix("refs/heads/"))
        .filter(|branch| !branch.is_empty() && heads.next().is_none())
        .ok_or_else(|| error("Could not determine the remote default branch; nothing pushed."))?;
    if default == name {
        return Err(error(format!("Tezcatl does not push to {name}.")));
    }
    git(&["check-ref-format", &format!("refs/heads/{default}")])?;
    let reference = format!("refs/heads/{name}");
    let refspec = format!("{commit}:{reference}");
    if !create_only {
        push(&["push", "--quiet", &destination, &refspec])?;
        return Ok(());
    }

    let collision = || branch_collision(name, commit);
    // An empty lease requires the ref to be absent when Git updates it.
    let lease = format!("--force-with-lease={reference}:");
    match push(&["push", "--porcelain", &lease, &destination, &refspec]) {
        Ok(status) if status.lines().any(|line| line.starts_with("*\t")) => Ok(()),
        // Git skips its lease check for a ref that already points to the requested commit.
        Ok(status) if status.lines().any(|line| line.starts_with("=\t")) => Err(collision()),
        Ok(_) => Err(error(format!("Git did not confirm creation of {name}. Verified commit {commit} was retained for review."))),
        Err(e) => {
            if e.message.contains("(stale info)")
                || e.message.contains("reference already exists")
                || (e.message.contains("(failed to update ref)")
                    && git(&["ls-remote", "--heads", &destination, &reference])
                        .is_ok_and(|refs| !refs.is_empty()))
            {
                return Err(collision());
            }
            Err(e)
        }
    }
}

impl Workspace for GitWorkspace {
    fn prepare(&self, order: &WorkOrder, branch: &Branch, dir: &Path) -> Result<String> {
        let deadline = Instant::now() + RUN_LIMIT;
        let repo = &order.repo;
        let url = Self::url(repo)?;
        let metadata = self.repository_metadata(repo, deadline)?;
        let repository_id = approved_repository_id(repo, order.repository.as_ref(), &metadata)?;
        let name = self.branch_name(
            repo,
            branch,
            order.follow_up.as_ref().map(|f| f.head_sha.as_str()),
            deadline,
        )?;
        let parent = dir
            .parent()
            .ok_or_else(|| error("No folder for the run."))?;
        let target = std::path::absolute(dir)?;
        let target = target
            .to_str()
            .ok_or_else(|| error("The clone path is not UTF-8."))?;
        self.remote_git(
            parent,
            &["clone", "--quiet", "--template=", &url, target],
            deadline,
            None,
        )?;
        let reference = format!("refs/heads/{name}");
        match branch {
            Branch::New(_) => {
                if !self
                    .remote_git(
                        dir,
                        &["ls-remote", "--heads", &url, &reference],
                        deadline,
                        None,
                    )?
                    .is_empty()
                {
                    return Err(error(format!(
                        "The branch {name} already exists on GitHub; rename the order's branch."
                    )));
                }
                self.git(dir, &["checkout", "--quiet", "-b", &name], deadline)?;
            }
            Branch::Pull(_) => {
                self.git(
                    dir,
                    &[
                        "checkout",
                        "--quiet",
                        "-B",
                        &name,
                        &format!("refs/remotes/origin/{name}"),
                    ],
                    deadline,
                )?;
            }
        }
        // The agent cannot push from here; Tezcatl pushes to the real URL itself.
        self.git(
            dir,
            &["remote", "set-url", "--push", "origin", "tezcatl-no-push"],
            deadline,
        )?;
        let base = self.git(dir, &["rev-parse", "--verify", "HEAD^{commit}"], deadline)?;
        let config = SavedGitConfig::capture(dir)?;
        self.check_repository(repo, repository_id, deadline)?;
        self.runs
            .lock()
            .map_err(|_| error("The run's git settings are unavailable."))?
            .insert(
                dir.to_path_buf(),
                RunGit {
                    config,
                    repository_id,
                    url,
                    name,
                    deadline,
                    publish: None,
                },
            );
        Ok(base)
    }

    fn new_commits(
        &self,
        _repo: &str,
        dir: &Path,
        _branch: &Branch,
        base: &str,
        message: &str,
    ) -> Result<usize> {
        let mut runs = self
            .runs
            .lock()
            .map_err(|_| error("The run's git settings are unavailable."))?;
        let run = runs
            .get_mut(dir)
            .ok_or_else(|| error("The run's git settings are unavailable."))?;
        let deadline = run.deadline;
        run.publish = None;
        run.config.verify()?;
        let reference = format!("refs/heads/{}", run.name);
        if self.git(dir, &["symbolic-ref", "HEAD"], deadline)? != reference {
            return Err(error(
                "The agent left the clone on a different branch; nothing pushed.",
            ));
        }
        if !self
            .git(dir, &["status", "--porcelain"], deadline)?
            .is_empty()
        {
            self.git(dir, &["add", "--all"], deadline)?;
            self.git(
                dir,
                &[
                    "-c",
                    "user.name=Tezcatl",
                    "-c",
                    "user.email=tezcatl@localhost",
                    "commit",
                    "--quiet",
                    "--signoff",
                    "--message",
                    message,
                ],
                deadline,
            )?;
        }
        // Only a bundle of the approved branch crosses into the publisher's Git repository.
        let target = tempfile::Builder::new()
            .prefix("tezcatl-publish-")
            .tempdir_in(
                dir.parent()
                    .ok_or_else(|| error("No folder for the run."))?,
            )?;
        let bundle = std::path::absolute(target.path().join("worker.bundle"))?;
        let bundle = bundle
            .to_str()
            .ok_or_else(|| error("The bundle path is not UTF-8."))?;
        let publish_ref = "refs/heads/tezcatl-publish";
        self.git(dir, &["bundle", "create", bundle, &reference], deadline)?;
        self.git(
            target.path(),
            &["init", "--quiet", "--bare", "--template="],
            deadline,
        )?;
        self.git(
            target.path(),
            &["remote", "add", "origin", &run.url],
            deadline,
        )?;
        self.git(
            target.path(),
            &[
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-recurse-submodules",
                "--",
                bundle,
                &format!("{reference}:{publish_ref}"),
            ],
            deadline,
        )?;
        let commit = self.git(
            target.path(),
            &[
                "rev-parse",
                "--verify",
                &format!("{publish_ref}^{{commit}}"),
            ],
            deadline,
        )?;
        // Verify and count in the same repository that will push the checked commit.
        self.git(
            target.path(),
            &["merge-base", "--is-ancestor", base, &commit],
            deadline,
        )
        .map_err(|failure| {
            if failure.message.starts_with("git merge-base failed:") {
                error("The agent rewrote the branch's history; nothing pushed.")
            } else {
                failure
            }
        })?;
        let count = self.git(
            target.path(),
            &["rev-list", "--count", &format!("{base}..{commit}")],
            deadline,
        )?;
        let count = count
            .parse()
            .map_err(|_| error("git gave an unexpected commit count."))?;
        // Pushing starts the destination's automation, so the agent may not change what it runs.
        let changed = self.git(
            target.path(),
            &[
                "diff",
                "--name-only",
                "-z",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                base,
                &commit,
                "--",
            ],
            deadline,
        )?;
        if let Some(path) = changed.split('\0').find(|path| automation_path(path)) {
            return Err(error(format!(
                "The agent changed {path}, which controls CI or repository automation; nothing pushed. Make that change yourself."
            )));
        }
        if count > 0 {
            run.publish = Some(PublishRepo {
                dir: target,
                commit,
            });
        }
        Ok(count)
    }

    fn matches_base(&self, repo: &str, dir: &Path, branch: &Branch) -> bool {
        let compare = || -> Result<bool> {
            let runs = self
                .runs
                .lock()
                .map_err(|_| error("The run's git settings are unavailable."))?;
            let run = runs
                .get(dir)
                .ok_or_else(|| error("The run's git settings are unavailable."))?;
            let deadline = run.deadline;
            let verified = run
                .publish
                .as_ref()
                .ok_or_else(|| error("No commit is ready to publish."))?;
            let base = match branch {
                Branch::Pull(number) => {
                    let json = self.gh(
                        &[
                            "pr",
                            "view",
                            &number.to_string(),
                            "--repo",
                            &format!("{GITHUB_HOST}/{repo}"),
                            "--json",
                            "baseRefName",
                        ],
                        deadline,
                    )?;
                    let value: serde_json::Value = serde_json::from_str(&json).map_err(error)?;
                    let base = value["baseRefName"]
                        .as_str()
                        .filter(|b| !b.is_empty())
                        .ok_or_else(|| error("no base branch"))?
                        .to_string();
                    check_branch_secret(&base)?;
                    let reference = format!("refs/heads/{base}");
                    self.git(
                        verified.dir.path(),
                        &["check-ref-format", &reference],
                        deadline,
                    )?;
                    reference
                }
                Branch::New(_) => "HEAD".into(),
            };
            // The base as it is on GitHub now, not as it was when the run began.
            let git = verified.dir.path();
            self.remote_git(
                git,
                &["fetch", "--quiet", "--no-tags", "origin", &base],
                deadline,
                None,
            )?;
            Ok(self.git(
                git,
                &["rev-parse", &format!("{}^{{tree}}", verified.commit)],
                deadline,
            )? == self.git(git, &["rev-parse", "FETCH_HEAD^{tree}"], deadline)?)
        };
        compare().unwrap_or(false)
    }

    fn publish(
        &self,
        repo: &str,
        dir: &Path,
        branch: &Branch,
        title: &str,
        body: &str,
        publication: &Publication<'_>,
    ) -> Result<String> {
        let runs = self
            .runs
            .lock()
            .map_err(|_| error("The run's git settings are unavailable."))?;
        let run = runs
            .get(dir)
            .ok_or_else(|| error("The run's git settings are unavailable."))?;
        let verified = run
            .publish
            .as_ref()
            .ok_or_else(|| error("No commit is ready to publish."))?;
        let url = Self::url(repo)?;
        let deadline = run.deadline;
        if Instant::now() >= deadline {
            return Err(error("git exceeded its deadline."));
        }
        let name = self.branch_name(
            repo,
            branch,
            publication
                .order
                .follow_up
                .as_ref()
                .map(|f| f.head_sha.as_str()),
            deadline,
        )?;
        if name != run.name || url != run.url {
            return Err(error(
                "The approved repository or branch changed; nothing pushed.",
            ));
        }
        let git = verified.dir.path();
        let create = matches!(branch, Branch::New(_));
        let mut intent = None;
        let result = push_branch(
            &url,
            &name,
            &verified.commit,
            create,
            |args| self.remote_git(git, args, deadline, None),
            |args| {
                let previous = self.remote_branch(git, &url, &name, deadline)?;
                if create && previous.is_some() {
                    return Err(branch_collision(&name, &verified.commit));
                }
                if !create && previous.is_none() {
                    return Err(error(
                        "The pull request's branch disappeared; nothing was pushed.",
                    ));
                }
                intent = Some(publication.record_push_intent(
                    run.repository_id,
                    &name,
                    &verified.commit,
                    title,
                    body,
                    previous,
                )?);
                self.remote_git(
                    git,
                    args,
                    deadline,
                    Some((publication, run.repository_id, &name)),
                )
            },
        );
        if let Err(e) = result {
            if e.kind == BRANCH_COLLISION && intent.is_some() {
                publication.discard_push()?;
            }
            return Err(e);
        }
        let pushed = publication
            .confirm_push(intent.ok_or_else(|| error("The push has no saved intent."))?)?;
        match branch {
            Branch::Pull(number) => Ok(format!("https://{GITHUB_HOST}/{repo}/pull/{number}")),
            Branch::New(_) => self.create_draft(repo, &pushed, publication, deadline),
        }
    }

    fn resume_publication(
        &self,
        repo: &str,
        pushed: &PushedBranch,
        publication: &Publication<'_>,
    ) -> Result<Option<String>> {
        let deadline = Instant::now() + RUN_LIMIT;
        let url = Self::url(repo)?;
        if !valid_branch(&pushed.branch) || !valid_commit(&pushed.commit) {
            return Err(error("The saved branch name is invalid."));
        }
        check_branch_secret(&pushed.branch)?;
        let metadata = self.repository_metadata(repo, deadline)?;
        if approved_repository_id(repo, publication.order.repository.as_ref(), &metadata)?
            != pushed.repository_id
        {
            return Err(error("The saved push belongs to a different repository."));
        }
        let branch =
            branch_of(publication.order).ok_or_else(|| error("The approved branch is invalid."))?;
        if self.branch_name(repo, &branch, None, deadline)? != pushed.branch {
            return Err(error(
                "The approved branch no longer matches the saved push.",
            ));
        }
        let directory = tempfile::tempdir()?;
        let current = self.remote_branch(directory.path(), &url, &pushed.branch, deadline)?;
        let reached = pushed.reached_remote(current.as_deref())?;
        if !reached || matches!(branch, Branch::Pull(_)) {
            let _permit = publication.begin()?;
            self.check_repository(repo, pushed.repository_id, deadline)?;
            if !reached {
                return Ok(None);
            }
            if let Branch::Pull(number) = branch {
                return Ok(Some(format!("https://{GITHUB_HOST}/{repo}/pull/{number}")));
            }
        }
        let found = self.gh(
            &[
                "pr",
                "list",
                "--repo",
                &format!("{GITHUB_HOST}/{repo}"),
                "--head",
                &pushed.branch,
                "--state",
                "all",
                "--limit",
                "2",
                "--json",
                "headRefOid,isCrossRepository,state,url,isDraft",
            ],
            deadline,
        )?;
        let found: Vec<serde_json::Value> = serde_json::from_str(&found).map_err(error)?;
        match found.as_slice() {
            [] => self.create_draft(repo, pushed, publication, deadline),
            [pull]
                if pull["isCrossRepository"] == false
                    && pull["headRefOid"].as_str() == Some(pushed.commit.as_str())
                    && pull["isDraft"] == true
                    && pull["state"] == "OPEN" =>
            {
                let _permit = publication.begin()?;
                self.check_repository(repo, pushed.repository_id, deadline)?;
                Self::pull_url(repo, pull["url"].as_str().unwrap_or_default())
            }
            _ => Err(error(
                "A pull request already exists for this branch. Review it on GitHub.",
            )),
        }
        .map(Some)
    }
}

// The real harness side: Codex, unattended, in the clone.
pub struct CliAgent {
    data: PathBuf,
}

const RUN_LIMIT: Duration = Duration::from_secs(60 * 60);

impl CliAgent {
    pub fn new(data: PathBuf) -> Self {
        Self { data }
    }
}

impl Agent for CliAgent {
    fn run(
        &self,
        harness: &str,
        model: &str,
        dir: &Path,
        prompt: &str,
        launch: &Launch<'_>,
    ) -> Result<String> {
        if harness == "Claude Code" {
            return Err(error(CLAUDE_ISOLATION_REQUIRED));
        }
        if harness != "Codex" {
            return Err(error(format!("Tezcatl cannot start {harness} runs.")));
        }
        let model = model.trim();
        if !model.is_empty() && !crate::runner_process::valid_model(model) {
            return Err(error(format!("{model} is not a model name.")));
        }
        let logs = tempfile::Builder::new()
            .prefix("tezcatl-dispatch-")
            .tempdir_in(dir.parent().unwrap_or(&self.data))?;
        let last = logs.path().join("last-message.txt");
        let codex = crate::codex::Codex::installed_for_dispatch(&self.data)
            .map_err(|e| error(e.message))?;
        let mut command = codex
            .dispatch_command(dir, logs.path())
            .map_err(|e| error(e.message))?;
        command.arg("--output-last-message").arg(&last);
        if !model.is_empty() {
            command.args(["--model", model]);
        }
        command.arg("-");
        // These Git defaults complement the harness sandbox.
        // Tezcatl pushes from its own process once it has checked the commits.
        let no_sign_in = logs.path().join("gh");
        std::fs::create_dir_all(&no_sign_in)?;
        // Hand the complete input to the child at spawn while the launch permit is held.
        let mut input = tempfile::tempfile_in(logs.path())?;
        input.write_all(prompt.as_bytes())?;
        input.rewind()?;
        command
            .stdin(input)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "credential.helper")
            .env("GIT_CONFIG_VALUE_0", "")
            .env("GCM_INTERACTIVE", "never")
            // No SSH pushes either: git's ssh command is one that does not exist.
            .env("GIT_SSH_COMMAND", "tezcatl-no-ssh")
            .env("GH_CONFIG_DIR", &no_sign_in);
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let run = match crate::runner_process::bounded_with_start(
            command,
            harness,
            logs.path(),
            None,
            &cancel,
            crate::runner_process::Limits {
                total: RUN_LIMIT,
                silence: RUN_LIMIT,
            },
            || {
                let mut permit = launch()?;
                let dispatch_lock = permit.dispatch_lock.take();
                Ok((permit, dispatch_lock))
            },
        ) {
            Ok(run) => run,
            Err(e) => {
                let kept = logs.keep();
                let why = if e.message.starts_with("Generation timed out")
                    || e.message.starts_with(&format!("{harness} stalled"))
                {
                    format!(
                        "{harness} was stopped: it ran past {} minutes or its output grew too large",
                        RUN_LIMIT.as_secs() / 60
                    )
                } else {
                    e.message
                };
                return Err(error(format!("{why}. Logs kept at {}", kept.display())));
            }
        };
        let report = std::fs::read_to_string(&last).unwrap_or_default();
        if !run.status.success() {
            let diagnostic = std::fs::read_to_string(&run.diagnostic).unwrap_or_default();
            let kept = logs.keep();
            return Err(error(format!(
                "{harness} stopped with {}: {}. Logs kept at {}",
                run.status,
                first_line(if report.is_empty() {
                    &diagnostic
                } else {
                    &report
                }),
                kept.display()
            )));
        }
        Ok(report)
    }
}

// What a dispatch pass needs from the data folder.
pub fn inputs(
    data: &Path,
    list: &Projects,
) -> Result<(HashMap<String, Charter>, Vec<Headroom>, Preferences)> {
    let (preferences, _, _) = crate::suggestions::preferences(data);
    let charters = list.charters().map_err(|e| error(e.message))?;
    let headroom = preferences
        .mdash_database
        .clone()
        .or_else(crate::suggestions::mdash_default)
        .map(|db| crate::suggestions::read_mdash(&db, crate::suggestions::now_secs()))
        .unwrap_or_default();
    Ok((charters, headroom, preferences))
}

// The background schedule that runs `tezcatl-cli dispatch` every 15 minutes, so approved
// orders start without the app open: Task Scheduler on Windows, launchd on macOS and a systemd
// user timer on Linux. A pass that finds a run under way, or nothing allowed, does nothing.
pub const SCHEDULE_MINUTES: u32 = 15;
pub const SCHEDULE_NAME: &str = "Tezcatl dispatch";
const LAUNCHD_LABEL: &str = "net.chuckdudley.tezcatl.dispatch";
const SYSTEMD_UNIT: &str = "tezcatl-dispatch";

// `schtasks` arguments that create the Windows task. `conhost --headless` keeps a console window
// from flashing up every quarter hour.
pub fn windows_task(cli: &Path, data: &Path) -> Vec<String> {
    let action = format!(
        "conhost.exe --headless \"{}\" --data \"{}\" dispatch",
        cli.display(),
        data.display()
    );
    vec![
        "/Create".into(),
        "/TN".into(),
        SCHEDULE_NAME.into(),
        "/TR".into(),
        action,
        "/SC".into(),
        "MINUTE".into(),
        "/MO".into(),
        SCHEDULE_MINUTES.to_string(),
        "/F".into(),
    ]
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub fn launchd_plist(cli: &Path, data: &Path) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LAUNCHD_LABEL}</string>
  <key>ProgramArguments</key>
  <array><string>{}</string><string>--data</string><string>{}</string><string>dispatch</string></array>
  <key>StartInterval</key><integer>{}</integer>
  <key>RunAtLoad</key><false/>
</dict>
</plist>
"#,
        xml(&cli.display().to_string()),
        xml(&data.display().to_string()),
        SCHEDULE_MINUTES * 60
    )
}

pub fn systemd_units(cli: &Path, data: &Path) -> (String, String) {
    let quote = |p: &Path| format!("\"{}\"", p.display().to_string().replace('"', "\\\""));
    (
        format!(
            "[Unit]\nDescription={SCHEDULE_NAME}\n\n[Service]\nType=oneshot\nExecStart={} --data {} dispatch\n",
            quote(cli),
            quote(data)
        ),
        format!(
            "[Unit]\nDescription={SCHEDULE_NAME} every {SCHEDULE_MINUTES} minutes\n\n[Timer]\nOnBootSec=5min\nOnUnitActiveSec={SCHEDULE_MINUTES}min\n\n[Install]\nWantedBy=timers.target\n"
        ),
    )
}

fn run_tool(program: &str, args: &[String]) -> Result<String> {
    let output = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| error(format!("Could not start {program}: {e}")))?;
    if !output.status.success() {
        return Err(error(format!(
            "{program} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

// Removes the schedule a Blackglass build set up, which runs a CLI that is no longer there.
fn remove_legacy_schedule(home: &Path) {
    use crate::legacy::{LAUNCHD_LABEL, SCHEDULE_NAME, SYSTEMD_UNIT};
    if cfg!(windows) {
        let _ = run_tool(
            "schtasks",
            &[
                "/Delete".into(),
                "/TN".into(),
                SCHEDULE_NAME.into(),
                "/F".into(),
            ],
        );
    } else if cfg!(target_os = "macos") {
        let plist = home
            .join("Library/LaunchAgents")
            .join(format!("{LAUNCHD_LABEL}.plist"));
        if plist.exists() {
            if let Ok(uid) = run_tool("id", &["-u".into()]) {
                let _ = run_tool(
                    "launchctl",
                    &[
                        "bootout".into(),
                        format!("gui/{uid}"),
                        plist.display().to_string(),
                    ],
                );
            }
            let _ = std::fs::remove_file(plist);
        }
    } else {
        let units = home.join(".config/systemd/user");
        let timer = format!("{SYSTEMD_UNIT}.timer");
        if units.join(&timer).exists() {
            let _ = run_tool(
                "systemctl",
                &[
                    "--user".into(),
                    "disable".into(),
                    "--now".into(),
                    timer.clone(),
                ],
            );
            for name in [format!("{SYSTEMD_UNIT}.service"), timer] {
                let _ = std::fs::remove_file(units.join(name));
            }
        }
    }
}

// Turns the background schedule on or off for this user.
pub fn schedule(on: bool, cli: &Path, data: &Path) -> Result<String> {
    let home = crate::runner_process::home().map_err(|e| error(e.message))?;
    remove_legacy_schedule(&home);
    if cfg!(windows) {
        if on {
            run_tool("schtasks", &windows_task(cli, data))?;
        } else {
            let _ = run_tool(
                "schtasks",
                &[
                    "/Delete".into(),
                    "/TN".into(),
                    SCHEDULE_NAME.into(),
                    "/F".into(),
                ],
            );
        }
    } else if cfg!(target_os = "macos") {
        let plist = home
            .join("Library/LaunchAgents")
            .join(format!("{LAUNCHD_LABEL}.plist"));
        let uid = run_tool("id", &["-u".into()])?;
        let domain = format!("gui/{uid}");
        let _ = run_tool(
            "launchctl",
            &[
                "bootout".into(),
                domain.clone(),
                plist.display().to_string(),
            ],
        );
        if on {
            std::fs::create_dir_all(plist.parent().unwrap_or(&home))?;
            std::fs::write(&plist, launchd_plist(cli, data))?;
            run_tool(
                "launchctl",
                &["bootstrap".into(), domain, plist.display().to_string()],
            )?;
        } else if plist.exists() {
            std::fs::remove_file(&plist)?;
        }
    } else {
        let units = home.join(".config/systemd/user");
        let (service, timer) = systemd_units(cli, data);
        let timer_name = format!("{SYSTEMD_UNIT}.timer");
        if on {
            std::fs::create_dir_all(&units)?;
            std::fs::write(units.join(format!("{SYSTEMD_UNIT}.service")), service)?;
            std::fs::write(units.join(&timer_name), timer)?;
            run_tool("systemctl", &["--user".into(), "daemon-reload".into()])?;
            run_tool(
                "systemctl",
                &["--user".into(), "enable".into(), "--now".into(), timer_name],
            )?;
        } else {
            let _ = run_tool(
                "systemctl",
                &[
                    "--user".into(),
                    "disable".into(),
                    "--now".into(),
                    timer_name.clone(),
                ],
            );
            for name in [format!("{SYSTEMD_UNIT}.service"), timer_name] {
                let _ = std::fs::remove_file(units.join(name));
            }
        }
    }
    Ok(if on {
        format!(
            "Dispatch runs in the background every {SCHEDULE_MINUTES} minutes. It starts only approved orders on projects set to approve-each, within their budgets."
        )
    } else {
        "The background dispatch schedule is off.".into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::work_orders::{OrderApproval, OrderEdit};

    #[test]
    fn an_agent_change_to_ci_or_automation_files_blocks_the_push() {
        for path in [
            ".github/workflows/ci.yml",
            ".GitHub/actions/setup/action.yml",
            ".gitlab-ci.yml",
            ".circleci/config.yml",
            "Jenkinsfile",
            "build/jenkinsfile",
            ".gitmodules",
            ".husky/pre-commit",
        ] {
            assert!(automation_path(path), "{path}");
        }
        for path in [
            "",
            "src/main.rs",
            "docs/github.md",
            "workflows/notes.md",
            "README.md",
        ] {
            assert!(!automation_path(path), "{path}");
        }
    }

    #[test]
    fn clone_requires_the_approved_repository_identity_even_without_a_new_scan() {
        let identity = RepositoryIdentity {
            host: GITHUB_HOST.into(),
            id: "approved-id".into(),
        };
        let mut metadata =
            serde_json::json!({"full_name": "me/app", "node_id": "approved-id", "id": 42});
        assert_eq!(
            approved_repository_id("me/app", Some(&identity), &metadata).unwrap(),
            42
        );
        assert!(approved_repository_id("me/app", None, &metadata).is_err());
        metadata["node_id"] = "replacement-id".into();
        metadata["id"] = 43.into();
        assert!(approved_repository_id("me/app", Some(&identity), &metadata).is_err());
    }

    #[test]
    fn a_pending_push_only_recovers_its_exact_commit() {
        let mut pushed = PushedBranch {
            run: 1,
            portfolio: None,
            repository_id: 42,
            branch: "bg/fixture".into(),
            commit: "b".repeat(40),
            title: String::new(),
            body: String::new(),
            unconfirmed: true,
            prior_commit: None,
        };
        assert!(pushed.reached_remote(Some(&"b".repeat(40))).unwrap());
        assert!(!pushed.reached_remote(None).unwrap());
        assert!(pushed.reached_remote(Some(&"c".repeat(40))).is_err());
        pushed.unconfirmed = false;
        assert!(pushed.reached_remote(None).is_err());
    }

    #[test]
    fn an_existing_push_receipt_survives_fresh_repository_bound_approval() {
        let data = tempfile::tempdir().unwrap();
        let projects = Projects::new(data.path().into()).unwrap();
        let (_, proposed) = proposed_fixture(&projects);
        let order = approve_fixture(&projects, &proposed);
        let db = projects.runs_db().unwrap();
        db.execute(
            "INSERT INTO dispatch_runs VALUES(1,?1,'me/app','Codex',1,2,'failed','',NULL)",
            [order.id],
        )
        .unwrap();
        let payload = serde_json::json!({
            "run": 1, "portfolio": null, "repository_id": 42,
            "branch": "bg/fixture", "commit": "b".repeat(40), "title": "Fixture", "body": "Report",
        })
        .to_string();
        db.execute(
            "INSERT INTO dispatch_pushes VALUES(1,?1,?2)",
            params![order.revision_before_repository_binding(), payload],
        )
        .unwrap();
        let receipt = Projects::pending_push(&db, &order).unwrap().unwrap();
        assert_eq!(receipt.repository_id, 42);
        assert!(!receipt.unconfirmed);
        let mut edited = order;
        edited.task = "A different reviewed task".into();
        assert!(Projects::pending_push(&db, &edited).unwrap().is_none());
    }

    #[test]
    fn a_replaced_config_is_refused_and_the_other_file_is_untouched() {
        let fixture = tempfile::tempdir().unwrap();
        let clone = fixture.path().join("clone");
        let git = clone.join(".git");
        std::fs::create_dir_all(&git).unwrap();
        let config = git.join("config");
        let trusted = b"[core]\n\tbare = false\n";
        std::fs::write(&config, trusted).unwrap();
        let saved = SavedGitConfig::capture(&clone).unwrap();
        saved.verify().unwrap();

        let common = git.join("commondir");
        std::fs::write(&common, "another-directory\n").unwrap();
        assert!(saved.verify().is_err());
        std::fs::remove_file(common).unwrap();
        saved.verify().unwrap();

        std::fs::write(&config, b"edited by the worker").unwrap();
        assert!(saved.verify().is_err());
        std::fs::write(&config, trusted).unwrap();
        saved.verify().unwrap();

        std::fs::rename(&config, git.join("previous-config")).unwrap();
        let other = fixture.path().join("canary");
        std::fs::write(&other, b"independent fixture").unwrap();
        std::fs::hard_link(&other, &config).unwrap();
        assert!(saved.verify().is_err());
        assert_eq!(std::fs::read(&other).unwrap(), b"independent fixture");
    }

    fn proposed_fixture(list: &Projects) -> (Charter, WorkOrder) {
        list.work_orders(&[]).unwrap();
        list.charters().unwrap();
        let db = list.db().unwrap();
        let charter = Charter {
            repo: "me/app".into(),
            tier: "active".into(),
            autonomy: "approve-each".into(),
            budget: crate::charters::Budget { runs_per_day: 1 },
            ..Default::default()
        };
        db.execute(
            "INSERT INTO repos VALUES('me/app','{\"identity\":{\"host\":\"github.com\",\"id\":\"fixture-app\"}}','tracked',1,1,1,1)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO charters VALUES('me/app',?1,NULL,NULL,1)",
            [charter.to_text()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO work_orders(key,state,body,created) VALUES('task','proposed',?1,1)",
            [r#"{"state":"proposed","repo":"me/app","harness":"Codex","task":"Reviewed task","edited":true,"updated":1}"#],
        ).unwrap();
        let proposed = list.work_order(db.last_insert_rowid()).unwrap();
        (charter, proposed)
    }

    fn approve_fixture(list: &Projects, order: &WorkOrder) -> WorkOrder {
        list.approve_order(
            order.id,
            &OrderApproval {
                revision: order.revision(),
                unattended: true,
            },
            1,
        )
        .unwrap()
    }

    #[test]
    fn an_edit_or_rejection_after_review_prevents_the_claim() {
        let dir = tempfile::tempdir().unwrap();
        let list = Projects::new(dir.path().into()).unwrap();
        let (mut charter, proposed) = proposed_fixture(&list);
        let approve = |order: &WorkOrder| approve_fixture(&list, order);
        let reviewed = approve(&proposed);
        let owner = Projects::new(dir.path().into()).unwrap();
        let edited = owner
            .edit_order(
                reviewed.id,
                &OrderEdit {
                    prompt: Some("Revised instructions".into()),
                    ..Default::default()
                },
                reviewed.updated,
            )
            .unwrap();
        assert_eq!(
            list.claim_run(&reviewed, 2, usize::MAX, None, None)
                .unwrap(),
            None
        );
        assert_eq!(list.work_order(reviewed.id).unwrap(), edited);
        let reapproved = approve(&edited);
        assert_eq!(
            gate(
                &reapproved,
                Some(&charter),
                0,
                false,
                false,
                &[],
                &Preferences::default()
            ),
            None
        );
        let owner_db = owner.db().unwrap();
        charter.autonomy = "suggest".into();
        owner_db
            .execute(
                "UPDATE charters SET text=?1 WHERE repo='me/app'",
                [charter.to_text()],
            )
            .unwrap();
        assert_eq!(
            list.claim_run(&reapproved, 2, usize::MAX, None, None)
                .unwrap(),
            None
        );
        assert_eq!(list.work_order(reviewed.id).unwrap(), reapproved);
        charter.autonomy = "approve-each".into();
        owner_db
            .execute(
                "UPDATE charters SET text=?1 WHERE repo='me/app'",
                [charter.to_text()],
            )
            .unwrap();
        let rejected = owner
            .decide_order(edited.id, "reject", "Owner withdrew approval", 2)
            .unwrap();
        assert_eq!(
            list.claim_run(&edited, 2, usize::MAX, None, None).unwrap(),
            None
        );
        assert_eq!(
            list.claim_run(&reapproved, 2, usize::MAX, None, None)
                .unwrap(),
            None
        );
        assert_eq!(list.work_order(reviewed.id).unwrap(), rejected);
        assert!(list.dispatch_runs(10, 2).unwrap().is_empty());
    }

    #[test]
    fn a_publication_permit_requires_the_current_claim_id() {
        let data = tempfile::tempdir().unwrap();
        let projects = Projects::new(data.path().into()).unwrap();
        let (_, proposed) = proposed_fixture(&projects);
        let order = approve_fixture(&projects, &proposed);
        let first = projects
            .claim_run(&order, 2, usize::MAX, None, None)
            .unwrap()
            .unwrap();
        let db = projects.runs_db().unwrap();
        let replacement = db.query_row(
            "INSERT INTO dispatch_runs(order_id,repo,harness,started,outcome) VALUES(?1,'me/app','Codex',3,'running') RETURNING id",
            [order.id],
            |row| row.get(0),
        ).unwrap();
        let publication = |run| Publication {
            projects: &projects,
            run,
            order: &order,
            destination: None,
        };
        assert!(publication(first)
            .begin()
            .unwrap_err()
            .message
            .contains("no longer owns"));
        assert!(publication(replacement).begin().is_ok());
    }

    struct FixtureStore {
        contents: Option<String>,
        offline: bool,
    }

    impl charters::Store for FixtureStore {
        fn name(&self) -> String {
            "me/portfolio".into()
        }

        fn list(&self) -> Result<Vec<(String, String)>> {
            if self.offline {
                return Err(error("fixture offline"));
            }
            Ok(self
                .contents
                .iter()
                .map(|_| (charters::path_of("me/app"), "new-sha".into()))
                .collect())
        }

        fn read(&self, path: &str, sha: &str) -> Result<String> {
            assert_eq!(path, charters::path_of("me/app"));
            assert_eq!(sha, "new-sha");
            Ok(self.contents.clone().unwrap())
        }

        fn write(&self, _: &str, _: &str, _: Option<&str>, _: &str) -> Result<String> {
            panic!("authorization must not upload a stale local charter");
        }
    }

    #[test]
    fn launch_reads_the_grant_after_reserving_the_pause_lock() {
        struct RevokedOnReservation<'a> {
            projects: &'a Projects,
            granted: String,
        }

        impl charters::Store for RevokedOnReservation<'_> {
            fn name(&self) -> String {
                "me/portfolio".into()
            }

            fn list(&self) -> Result<Vec<(String, String)>> {
                let lock = self
                    .projects
                    .dispatch_lock_file("dispatch-publication.lock")?;
                match lock.try_lock() {
                    Ok(()) => Ok(vec![(charters::path_of("me/app"), "granted".into())]),
                    Err(TryLockError::WouldBlock) => Ok(vec![]),
                    Err(TryLockError::Error(e)) => Err(e.into()),
                }
            }

            fn read(&self, _: &str, _: &str) -> Result<String> {
                Ok(self.granted.clone())
            }

            fn write(&self, _: &str, _: &str, _: Option<&str>, _: &str) -> Result<String> {
                unreachable!()
            }
        }

        let data = tempfile::tempdir().unwrap();
        let projects = Projects::new(data.path().into()).unwrap();
        let (charter, proposed) = proposed_fixture(&projects);
        let order = approve_fixture(&projects, &proposed);
        let store = RevokedOnReservation {
            projects: &projects,
            granted: charter.to_text(),
        };
        let grant = portfolio_grant(&order.repo, Some(&store)).unwrap();
        assert_eq!(grant.budget, 1);
        let run = projects
            .claim_run(&order, 2, grant.budget, Some(&store), None)
            .unwrap()
            .unwrap();
        assert!(projects
            .begin_launch(run, &order, 2, Some(&store), &grant)
            .unwrap_err()
            .message
            .contains("no prompt was sent"));
    }

    #[test]
    fn switching_to_local_dispatch_requires_review_of_a_cached_remote_grant() {
        let data = tempfile::tempdir().unwrap();
        let projects = Projects::new(data.path().into()).unwrap();
        let (charter, proposed) = proposed_fixture(&projects);
        let order = approve_fixture(&projects, &proposed);
        let store = FixtureStore {
            contents: Some(charter.to_text()),
            offline: false,
        };
        projects.sync_charters(Some(&store), 2).unwrap();
        assert!(projects
            .claim_run(&order, 3, usize::MAX, None, None)
            .unwrap()
            .is_none());
        assert_eq!(projects.work_order(order.id).unwrap().state, "approved");

        projects.sync_charters(None, 4).unwrap();
        let reviews = projects.charter_proposals().unwrap();
        assert_eq!(reviews.len(), 1);
        assert_eq!(reviews[0].change.runs_per_day, Some(1));
        projects
            .decide_charter_proposal(reviews[0].id, true, None, 3, 5)
            .unwrap();
        assert!(projects
            .claim_run(&order, 6, usize::MAX, None, None)
            .unwrap()
            .is_some());
    }

    struct NoGit;

    impl Workspace for NoGit {
        fn prepare(&self, _: &WorkOrder, _: &Branch, _: &Path) -> Result<String> {
            panic!("an unauthorized order reached clone preparation");
        }

        fn new_commits(&self, _: &str, _: &Path, _: &Branch, _: &str, _: &str) -> Result<usize> {
            unreachable!()
        }

        fn matches_base(&self, _: &str, _: &Path, _: &Branch) -> bool {
            unreachable!()
        }

        fn publish(
            &self,
            _: &str,
            _: &Path,
            _: &Branch,
            _: &str,
            _: &str,
            _: &Publication<'_>,
        ) -> Result<String> {
            unreachable!()
        }
    }

    #[test]
    fn a_remote_revocation_or_unavailable_portfolio_prevents_claiming_a_cached_approval() {
        let dir = tempfile::tempdir().unwrap();
        let projects = Projects::new(dir.path().into()).unwrap();
        let (local, proposed) = proposed_fixture(&projects);
        let order = approve_fixture(&projects, &proposed);
        let known = projects.charters().unwrap();
        let now = 1 + charters::SYNC_AFTER_MS;
        let agent = CliAgent::new(dir.path().into());
        projects
            .db()
            .unwrap()
            .execute(
                "UPDATE charters SET pending=0,base=text,sha='old-sha' WHERE repo='me/app'",
                [],
            )
            .unwrap();
        projects
            .db()
            .unwrap()
            .execute(
                "INSERT INTO charter_sync VALUES(1,?1)",
                [serde_json::to_string(&charters::SyncStatus {
                    at: 1,
                    repo: "me/portfolio".into(),
                    ..Default::default()
                })
                .unwrap()],
            )
            .unwrap();
        let check = |contents: Option<String>, offline| {
            projects.dispatch_with_store(
                &NoGit,
                &agent,
                &known,
                &[],
                &Preferences::default(),
                now,
                &|| now,
                &|| {
                    Ok(Some(Box::new(FixtureStore {
                        contents: contents.clone(),
                        offline,
                    })))
                },
            )
        };
        // Every check below must reach the portfolio, not stop earlier for another reason.
        let reasons: Vec<_> = projects
            .approved(&known, &[], &Preferences::default(), now)
            .unwrap()
            .into_iter()
            .map(|candidate| candidate.why)
            .collect();
        assert_eq!(reasons, [None]);
        assert!(projects.dispatch_worker(now).unwrap().is_some());
        let mut remote = local;
        remote.autonomy = "suggest".into();
        assert!(check(Some(remote.to_text()), false).unwrap().is_none());
        remote.autonomy = "approve-each".into();
        remote.budget.runs_per_day = 0;
        assert!(check(Some(remote.to_text()), false).unwrap().is_none());
        assert!(check(None, false).unwrap().is_none());
        assert!(check(None, true)
            .unwrap_err()
            .message
            .contains("authorization"));
        assert!(projects.dispatch_runs(10, now).unwrap().is_empty());
        assert_eq!(projects.work_order(order.id).unwrap(), order);
        assert_eq!(projects.charters().unwrap(), known);
    }

    #[test]
    fn only_the_canonical_private_portfolio_can_authorize_dispatch() {
        for metadata in [
            r#"{"full_name":"new-owner/portfolio","visibility":"private","id":42}"#,
            r#"{"full_name":"me/portfolio","visibility":"public","id":42}"#,
            r#"{"full_name":"me/portfolio","visibility":"private","id":null}"#,
        ] {
            let data = tempfile::tempdir().unwrap();
            std::fs::write(data.path().join("routing.toml"), "focus_limit = 2").unwrap();
            let result = remote_budget("me/app", &|| {
                charters::store_with(data.path(), || {
                    Ok(Box::new(move |args| match args {
                        ["api", "user", "--jq", ".login"] => Ok("me".into()),
                        ["api", "repos/me/portfolio"] => Ok(metadata.into()),
                        _ => panic!("unverified portfolio was queried for charters: {args:?}"),
                    }))
                })
            });
            assert!(result.err().unwrap().message.contains("authorization"));
        }
    }

    #[test]
    fn switching_accounts_while_launch_waits_for_the_pause_lock_defers_the_prompt() {
        use base64::Engine;
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            mpsc, Arc,
        };

        for named in [false, true] {
            let data = tempfile::tempdir().unwrap();
            let projects = Projects::new(data.path().into()).unwrap();
            let (charter, draft) = proposed_fixture(&projects);
            let order = approve_fixture(&projects, &draft);
            let run = projects
                .claim_run(&order, 2, usize::MAX, None, None)
                .unwrap()
                .unwrap();
            std::fs::write(
                projects.data().join("routing.toml"),
                if named {
                    "portfolio_repo = 'old/portfolio'"
                } else {
                    "focus_limit = 2"
                },
            )
            .unwrap();
            let switched = Arc::new(AtomicBool::new(false));
            let (checked, wait_for_preflight) = mpsc::channel();
            std::thread::scope(|scope| {
                let probe = projects.db().unwrap();
                probe.busy_timeout(Duration::ZERO).unwrap();
                let lock = projects.publication_lock().unwrap();
                let flag = Arc::clone(&switched);
                let projects = &projects;
                let launch = scope.spawn(move || {
                    let contents = base64::engine::general_purpose::STANDARD.encode(charter.to_text());
                    let destination = charters::store_with(projects.data(), || Ok(Box::new(move |args| match args {
                        ["api", "user", "--jq", ".login"] => {
                            let login = if flag.load(Ordering::SeqCst) { "new" } else { "old" };
                            Ok(login.into())
                        }
                        ["api", "repos/old/portfolio"] => Ok(r#"{"full_name":"old/portfolio","visibility":"private","id":42}"#.into()),
                        ["api", "repos/old/portfolio/git/trees/HEAD?recursive=1"] => Ok(r#"{"tree":[{"path":"charters/me/app.md","sha":"fixture-sha","type":"blob"}]}"#.into()),
                        ["api", "repos/old/portfolio/git/blobs/fixture-sha"] => Ok(serde_json::json!({"content": &contents}).to_string()),
                        _ => panic!("Unexpected GitHub read: {args:?}"),
                    }))).unwrap();
                    let grant = portfolio_grant(&order.repo, destination.as_deref()).unwrap();
                    checked.send(()).unwrap();
                    projects.begin_launch(run, &order, 2, destination.as_deref(), &grant).unwrap_err()
                });
                let preflight = wait_for_preflight.recv_timeout(Duration::from_secs(5));
                let deadline = Instant::now() + Duration::from_secs(5);
                let reserved = preflight.is_ok()
                    && loop {
                        match probe.execute_batch("BEGIN IMMEDIATE") {
                            Err(e) => {
                                break e.sqlite_error_code()
                                    == Some(rusqlite::ErrorCode::DatabaseBusy)
                            }
                            Ok(()) => probe.execute_batch("ROLLBACK").unwrap(),
                        }
                        if Instant::now() >= deadline {
                            break false;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    };
                switched.store(true, Ordering::SeqCst);
                drop(lock);
                preflight.unwrap();
                assert!(
                    reserved,
                    "launch never reserved the database while waiting for pause"
                );
                let err = launch.join().unwrap();
                assert!(err.message.contains("account changed"), "{}", err.message);
            });
        }
    }

    #[test]
    fn a_remote_budget_is_bound_to_the_selected_route_and_resolved_account() {
        use base64::Engine;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        for named in [true, false] {
            for during_blob in [true, false] {
                let data = tempfile::tempdir().unwrap();
                let routing = data.path().join(crate::suggestions::PREFERENCES);
                std::fs::write(
                    &routing,
                    if named {
                        "portfolio_repo = 'old/portfolio'"
                    } else {
                        "focus_limit = 3"
                    },
                )
                .unwrap();
                let switched = Arc::new(AtomicBool::new(false));
                let contents = base64::engine::general_purpose::STANDARD.encode(
                    Charter {
                        repo: "me/app".into(),
                        autonomy: "approve-each".into(),
                        budget: charters::Budget { runs_per_day: 2 },
                        ..Default::default()
                    }
                    .to_text(),
                );
                let result = remote_budget("me/app", &|| {
                    let contents = contents.clone();
                    let routing = routing.clone();
                    let switched = Arc::clone(&switched);
                    charters::store_with(data.path(), || {
                        Ok(Box::new(move |args| {
                            let change = || -> Result<()> {
                                if named {
                                    std::fs::write(&routing, "portfolio_repo = 'new/portfolio'")?;
                                }
                                switched.store(true, Ordering::SeqCst);
                                Ok(())
                            };
                            match args {
                                ["api", "user", "--jq", ".login"] => {
                                    Ok(if switched.load(Ordering::SeqCst) {
                                        "new"
                                    } else {
                                        "old"
                                    }
                                    .into())
                                }
                                ["api", "repos/old/portfolio"] => Ok(
                                    r#"{"full_name":"old/portfolio","id":1,"visibility":"private"}"#.into()
                                ),
                                ["api", "repos/old/portfolio/git/trees/HEAD?recursive=1"] => {
                                    if !during_blob {
                                        change()?;
                                    }
                                    Ok(r#"{"tree":[{"path":"charters/me/app.md","sha":"fixture-sha","type":"blob"}]}"#.into())
                                }
                                ["api", "repos/old/portfolio/git/blobs/fixture-sha"] => {
                                    if during_blob {
                                        change()?;
                                    }
                                    Ok(serde_json::json!({"content": contents}).to_string())
                                }
                                _ => panic!("Unexpected GitHub read: {args:?}"),
                            }
                        }))
                    })
                });
                assert!(switched.load(Ordering::SeqCst));
                assert!(result.err().unwrap().message.contains("authorization"));
            }
        }
    }

    const CHECKED_COMMIT: &str = "1234567890123456789012345678901234567890";

    #[test]
    fn publication_requires_the_current_remote_default_branch() {
        let url = "https://example.invalid/me/app.git";
        for (remote_head, allowed) in [
            (Ok("ref: refs/heads/release/stable\tHEAD\nabc\tHEAD"), false),
            (Err("offline"), false),
            (Ok("abc\tHEAD"), false),
            (Ok("ref: refs/heads/\tHEAD"), false),
            (Ok("ref: refs/heads/an invalid ref\tHEAD"), false),
            (
                Ok("ref: refs/heads/main\tHEAD\nref: refs/heads/release/stable\tHEAD"),
                false,
            ),
            (Ok("ref: refs/heads/main\tHEAD\nabc\tHEAD"), true),
        ] {
            let looked_up = std::cell::Cell::new(false);
            let mut pushed = false;
            let result = push_branch(
                url,
                "release/stable",
                CHECKED_COMMIT,
                false,
                |args| match args {
                    ["remote", "get-url", "--push", "--all", "origin"] => Ok(url.into()),
                    ["ls-remote", "--symref", destination, "HEAD"] if *destination == url => {
                        looked_up.set(true);
                        remote_head.map(str::to_owned).map_err(error)
                    }
                    ["check-ref-format", "refs/heads/main"] => Ok(String::new()),
                    ["check-ref-format", "refs/heads/an invalid ref"] => Err(error("invalid ref")),
                    _ => panic!("Unexpected git arguments: {args:?}"),
                },
                |args| {
                    assert_eq!(
                        args,
                        [
                            "push",
                            "--quiet",
                            url,
                            &format!("{CHECKED_COMMIT}:refs/heads/release/stable")
                        ]
                    );
                    assert!(looked_up.get());
                    pushed = true;
                    Ok(String::new())
                },
            );
            assert_eq!(pushed, allowed, "{remote_head:?}");
            assert_eq!(result.is_ok(), allowed, "{remote_head:?}");
            assert!(looked_up.get());
        }
    }

    #[test]
    fn publication_rejects_an_unexpected_push_destination_before_contacting_it() {
        let url = "https://example.invalid/me/app.git";
        for effective in [
            "https://example.invalid/me/another.git",
            "https://example.invalid/me/app.git\nhttps://example.invalid/me/another.git",
        ] {
            let result = push_branch(
                url,
                "feature/export",
                CHECKED_COMMIT,
                false,
                |args| {
                    assert_eq!(args, ["remote", "get-url", "--push", "--all", "origin"]);
                    Ok(effective.into())
                },
                |_| panic!("an unexpected destination must not be pushed"),
            );
            assert!(result.unwrap_err().message.contains("push destination"));
        }
    }

    #[test]
    fn publishing_a_new_branch_requires_creating_it_even_if_the_remote_can_fast_forward() {
        let url = "https://example.invalid/me/app.git";
        let name = "feature/export";
        let reference = "refs/heads/feature/export";
        let base = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        for collaborator in [Some(base), Some(CHECKED_COMMIT), None] {
            let mut head = collaborator;
            let result = push_branch(
                url,
                name,
                CHECKED_COMMIT,
                true,
                |args| match args {
                    ["remote", "get-url", "--push", "--all", "origin"] => Ok(url.into()),
                    ["ls-remote", "--symref", _, "HEAD"] => Ok("ref: refs/heads/main\tHEAD".into()),
                    ["check-ref-format", "refs/heads/main"] => Ok(String::new()),
                    _ => panic!("Unexpected git arguments: {args:?}"),
                },
                |args| {
                    let refspec = format!("{CHECKED_COMMIT}:{reference}");
                    assert_eq!(
                        args,
                        [
                            "push",
                            "--porcelain",
                            "--force-with-lease=refs/heads/feature/export:",
                            url,
                            &refspec
                        ]
                    );
                    // A collaborator can create the ref after the initial absence check.
                    match head {
                        Some(CHECKED_COMMIT) => Ok(format!("=\t{refspec}\t[up to date]")),
                        Some(_) => Err(error(format!("!\t{refspec}\t[rejected] (stale info)"))),
                        None => {
                            head = Some(CHECKED_COMMIT);
                            Ok(format!("*\t{refspec}\t[new branch]"))
                        }
                    }
                },
            );
            if let Some(collaborator) = collaborator {
                let conflict = result.unwrap_err();
                assert!(conflict.message.contains("already exists"));
                assert!(conflict.message.contains(CHECKED_COMMIT));
                assert_eq!(head, Some(collaborator));
            } else {
                result.unwrap();
                assert_eq!(head, Some(CHECKED_COMMIT));
            }
        }
    }

    #[test]
    fn publication_checks_pause_after_the_remote_default_branch_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let projects = Projects::new(dir.path().into()).unwrap();
        let (_, order) = proposed_fixture(&projects);
        let url = "https://example.invalid/me/app.git";
        let result = push_branch(
            url,
            "feature/export",
            CHECKED_COMMIT,
            false,
            |args| match args {
                ["remote", "get-url", "--push", "--all", "origin"] => Ok(url.into()),
                ["ls-remote", "--symref", _, "HEAD"] => {
                    projects.pause_dispatch(true).unwrap();
                    Ok("ref: refs/heads/main\tHEAD".into())
                }
                ["check-ref-format", "refs/heads/main"] => Ok(String::new()),
                _ => panic!("Unexpected git arguments: {args:?}"),
            },
            |args| {
                git_output(
                    std::process::Command::new(dir.path().join("never-spawn")),
                    args,
                    Instant::now() + Duration::from_secs(5),
                    || {
                        Publication {
                            projects: &projects,
                            run: 1,
                            order: &order,
                            destination: None,
                        }
                        .begin()
                    },
                )
            },
        );
        assert!(result
            .unwrap_err()
            .message
            .contains("paused during the run"));
    }
}
