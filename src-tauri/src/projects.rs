// The owner's project portfolio: which GitHub repositories Tezcatl tracks. A scan lists the
// owner's repositories through the GitHub CLI they are already signed in to; each repository it
// has not seen before waits for the owner to track it or set it aside. Nothing is tracked
// without the owner's choice, and a choice is never undone by a later scan.
use crate::vault::Error;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Error>;
pub(crate) const DATABASE: &str = "projects.sqlite";
// A scan older than this is refreshed when an agent or the app asks for the portfolio.
pub const STALE_AFTER_MS: i64 = 6 * 60 * 60 * 1000;
const GH_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_GH_OUTPUT: u64 = 16 * 1024 * 1024;
pub(crate) const GITHUB_HOST: &str = "github.com";

fn error(e: impl ToString) -> Error {
    Error {
        kind: "projects",
        message: e.to_string(),
    }
}

// A repository as GitHub describes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteRepo {
    pub name: String,
    pub url: String,
    pub description: String,
    pub private: bool,
    pub archived: bool,
    pub fork: bool,
    pub pushed_at: String,
}

impl RemoteRepo {
    fn host(&self) -> Option<String> {
        let url = tauri::Url::parse(&self.url).ok()?;
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
        {
            return None;
        }
        url.host_str().map(str::to_owned)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryIdentity {
    pub host: String,
    pub id: String,
}

impl RepositoryIdentity {
    pub(crate) fn dispatchable(&self) -> bool {
        self.host == GITHUB_HOST && !self.id.is_empty()
    }
}

#[derive(Serialize, Deserialize)]
pub struct DiscoveredRepo {
    #[serde(flatten)]
    pub repo: RemoteRepo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<RepositoryIdentity>,
}

impl From<RemoteRepo> for DiscoveredRepo {
    fn from(repo: RemoteRepo) -> Self {
        Self {
            repo,
            identity: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    // Found by a scan; the owner has not chosen yet.
    New,
    Tracked,
    // Set aside: not tracked, and not asked about again.
    Ignored,
}
impl Decision {
    fn as_str(self) -> &'static str {
        match self {
            Decision::New => "new",
            Decision::Tracked => "tracked",
            Decision::Ignored => "ignored",
        }
    }
    fn parse(value: &str) -> Decision {
        match value {
            "tracked" => Decision::Tracked,
            "ignored" => Decision::Ignored,
            _ => Decision::New,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    #[serde(flatten)]
    pub repo: RemoteRepo,
    pub decision: Decision,
    // When the owner last chose, in milliseconds; none while new.
    pub decided: Option<i64>,
    // The latest scan did not list a repository an earlier scan found: deleted, renamed or
    // transferred.
    pub missing: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanStatus {
    pub at: i64,
    pub error: Option<String>,
    pub found: usize,
    pub added: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Portfolio {
    pub tracked: Vec<Project>,
    pub new: Vec<Project>,
    pub ignored: Vec<Project>,
    pub last_scan: Option<ScanStatus>,
    // The latest successful scan, which `missing` is measured against.
    pub last_success: Option<i64>,
}

// Where repository lists come from; the GitHub CLI in use, a fake in tests.
pub trait GitHub {
    fn owned(&self) -> Result<Vec<RemoteRepo>>;
    fn repo(&self, name: &str) -> Result<RemoteRepo>;

    fn owned_with_identity(&self) -> Result<Vec<DiscoveredRepo>> {
        Ok(self.owned()?.into_iter().map(Into::into).collect())
    }

    fn repo_with_identity(&self, name: &str, _host: Option<&str>) -> Result<DiscoveredRepo> {
        Ok(self.repo(name)?.into())
    }
}

pub struct Projects {
    data: PathBuf,
}

impl Projects {
    pub fn data(&self) -> &Path {
        &self.data
    }

    pub fn new(data: PathBuf) -> Result<Self> {
        let projects = Self { data };
        projects.connect()?.execute_batch(
            "CREATE TABLE IF NOT EXISTS repos(name TEXT PRIMARY KEY COLLATE NOCASE,value TEXT NOT NULL,decision TEXT NOT NULL,decided INTEGER,first_seen INTEGER NOT NULL,last_seen INTEGER NOT NULL,manual INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS scans(id INTEGER PRIMARY KEY CHECK(id IN (1,2)),value TEXT NOT NULL);",
        )?;
        Ok(projects)
    }

    pub(crate) fn db(&self) -> Result<Connection> {
        self.connect()
    }

    fn connect(&self) -> Result<Connection> {
        Ok(crate::sqlite::open(
            &self.data.join(DATABASE),
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;",
        )?)
    }

    // Records every listed repository: new names wait for a decision, known ones get fresh
    // details and keep their decision for the same identity. A failed scan leaves tracking alone.
    pub fn scan(&self, github: &dyn GitHub, now: i64) -> Result<ScanStatus> {
        let listed = match github.owned_with_identity() {
            Ok(listed) => listed,
            Err(e) => {
                let status = ScanStatus {
                    at: now,
                    error: Some(e.message.clone()),
                    found: 0,
                    added: 0,
                };
                self.save_scan(1, &status)?;
                return Err(e);
            }
        };
        let mut db = self.connect()?;
        let tx = db.transaction()?;
        let mut added = 0;
        for repo in &listed {
            let value = serde_json::to_string(repo).map_err(error)?;
            let name = &repo.repo.name;
            let previous = Self::stored_repo(&tx, name)?;
            if previous.as_ref().is_some_and(|r| r.identity.is_some()) && repo.identity.is_none() {
                continue;
            }
            let changed = previous.is_some_and(|r| {
                r.repo.host() != repo.repo.host()
                    || r.identity
                        .is_some_and(|id| Some(&id) != repo.identity.as_ref())
            });
            added += tx.execute(
                "INSERT OR IGNORE INTO repos VALUES(?1,?2,'new',NULL,?3,?3,0)",
                params![name, value, now],
            )?;
            tx.execute(
                "UPDATE repos SET name=?1,value=?2,last_seen=?3,manual=0,
                 decision=CASE WHEN ?4 THEN 'new' ELSE decision END,
                 decided=CASE WHEN ?4 THEN NULL ELSE decided END WHERE name=?1",
                params![name, value, now, changed],
            )?;
        }
        tx.commit()?;
        let status = ScanStatus {
            at: now,
            error: None,
            found: listed.len(),
            added,
        };
        self.save_scan(1, &status)?;
        self.save_scan(2, &status)?;
        Ok(status)
    }

    fn save_scan(&self, id: i64, status: &ScanStatus) -> Result<()> {
        self.connect()?.execute(
            "INSERT OR REPLACE INTO scans VALUES(?1,?2)",
            params![id, serde_json::to_string(status).map_err(error)?],
        )?;
        Ok(())
    }

    fn load_scan(db: &Connection, id: i64) -> Result<Option<ScanStatus>> {
        db.query_row("SELECT value FROM scans WHERE id=?1", [id], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
        .map(|value| serde_json::from_str(&value).map_err(error))
        .transpose()
    }

    pub fn portfolio(&self) -> Result<Portfolio> {
        let db = self.connect()?;
        // Tezcatl keeps charters in this repository; it is never a project to choose.
        let charters = self.charter_repo();
        Self::read_portfolio(&db, charters.as_deref())
    }

    pub(crate) fn read_portfolio(db: &Connection, charters: Option<&str>) -> Result<Portfolio> {
        let last_scan = Self::load_scan(db, 1)?;
        let last_success = Self::load_scan(db, 2)?.map(|s| s.at);
        let mut stmt = db.prepare(
            "SELECT value,decision,decided,last_seen,manual FROM repos ORDER BY name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, bool>(4)?,
            ))
        })?;
        let mut portfolio = Portfolio {
            tracked: vec![],
            new: vec![],
            ignored: vec![],
            last_scan,
            last_success,
        };
        for row in rows {
            let (value, decision, decided, last_seen, manual) = row?;
            let project = Project {
                repo: serde_json::from_str(&value).map_err(error)?,
                decision: Decision::parse(&decision),
                decided,
                missing: !manual && last_success.is_some_and(|at| last_seen < at),
            };
            match project.decision {
                Decision::Tracked => portfolio.tracked.push(project),
                // Archived repositories are finished: never asked about, but still trackable.
                Decision::New if project.repo.archived => portfolio.ignored.push(project),
                Decision::New
                    if charters.is_some_and(|c| c.eq_ignore_ascii_case(&project.repo.name)) =>
                {
                    portfolio.ignored.push(project)
                }
                Decision::New => portfolio.new.push(project),
                Decision::Ignored => portfolio.ignored.push(project),
            }
        }
        Ok(portfolio)
    }

    pub fn tracked(&self) -> Result<Vec<Project>> {
        Ok(self.portfolio()?.tracked)
    }

    fn stored_repo(db: &Connection, name: &str) -> Result<Option<DiscoveredRepo>> {
        let value: Option<String> = db
            .query_row("SELECT value FROM repos WHERE name=?1", [name], |r| {
                r.get(0)
            })
            .optional()?;
        value
            .map(|value| serde_json::from_str(&value).map_err(error))
            .transpose()
    }

    pub(crate) fn tracked_identity(
        db: &Connection,
        name: &str,
    ) -> Result<Option<RepositoryIdentity>> {
        let value: Option<String> = db.query_row(
            "SELECT json_extract(value,'$.identity') FROM repos WHERE name=?1 AND decision='tracked'",
            [name],
            |r| r.get(0),
        ).optional()?.flatten();
        value
            .map(|value| serde_json::from_str(&value).map_err(error))
            .transpose()
    }

    // Tracks or sets aside repositories already listed. Unknown names change nothing and are an
    // error, so a typo is never silently dropped.
    pub fn decide(&self, names: &[String], decision: Decision, now: i64) -> Result<Vec<String>> {
        if decision == Decision::New {
            return Err(error("Choose to track a project or set it aside."));
        }
        let mut db = self.connect()?;
        let tx = db.transaction()?;
        let mut changed = vec![];
        for name in names {
            let found: Option<String> = tx
                .query_row("SELECT name FROM repos WHERE name=?1", [name], |r| r.get(0))
                .optional()?;
            let Some(found) = found else {
                return Err(error(format!(
                    "{name} is not in the project list. Scan GitHub or add it by name first."
                )));
            };
            tx.execute(
                "UPDATE repos SET decision=?2,decided=?3 WHERE name=?1",
                params![found, decision.as_str(), now],
            )?;
            changed.push(found);
        }
        tx.commit()?;
        Ok(changed)
    }

    // Tracks one repository by `owner/name`, looking it up on GitHub when no scan has listed it
    // (another owner's or an organization's repository).
    pub fn add(&self, github: &dyn GitHub, name: &str, now: i64) -> Result<Project> {
        let name = name.trim().trim_end_matches(".git");
        let host = name
            .starts_with("https://github.com/")
            .then_some(GITHUB_HOST);
        let name = name
            .strip_prefix("https://github.com/")
            .unwrap_or(name)
            .trim_matches('/');
        if !valid_name(name) {
            return Err(error("Give a GitHub repository as owner/name."));
        }
        let mut db = self.connect()?;
        let known = Self::stored_repo(&db, name)?;
        let known_host = known.as_ref().and_then(|known| known.repo.host());
        let host_changed = host.is_some_and(|host| known_host.as_deref() != Some(host));
        let resolved = if host.is_some() || known.as_ref().is_none_or(|r| r.identity.is_none()) {
            let asked_host = host.or(known_host.as_deref());
            match github.repo_with_identity(name, asked_host) {
                Ok(repo) => {
                    if !repo.repo.name.eq_ignore_ascii_case(name)
                        || asked_host.is_some_and(|host| repo.repo.host().as_deref() != Some(host))
                    {
                        return Err(error("GitHub returned a different repository."));
                    }
                    if !host_changed
                        && repo.identity.is_none()
                        && known.as_ref().is_some_and(|r| r.identity.is_some())
                    {
                        None
                    } else {
                        Some(repo)
                    }
                }
                Err(_) if known.is_some() && !host_changed => None,
                Err(e) => return Err(e),
            }
        } else {
            None
        };
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current = Self::stored_repo(&tx, name)?;
        if current
            .as_ref()
            .map(|repo| (&repo.identity, repo.repo.host()))
            != known
                .as_ref()
                .map(|repo| (&repo.identity, repo.repo.host()))
        {
            return Err(error(
                "The project changed during lookup. Review the repository and try again.",
            ));
        }
        let canonical_name = if let Some(repo) = resolved {
            let value = serde_json::to_string(&repo).map_err(error)?;
            // Added by hand: a scan of the owner's own account never lists it, so it is never
            // reported missing.
            tx.execute(
                "INSERT INTO repos VALUES(?1,?2,'tracked',?3,?3,?3,1)
                 ON CONFLICT(name) DO UPDATE SET name=?1,value=?2,decision='tracked',
                 decided=?3,last_seen=?3,manual=CASE WHEN ?4 THEN 1 ELSE manual END",
                params![repo.repo.name, value, now, host_changed],
            )?;
            repo.repo.name
        } else {
            tx.execute(
                "UPDATE repos SET decision='tracked',decided=?2 WHERE name=?1",
                params![name, now],
            )?;
            name.to_string()
        };
        tx.commit()?;
        self.portfolio()?
            .tracked
            .into_iter()
            .find(|p| canonical_name.eq_ignore_ascii_case(&p.repo.name))
            .ok_or_else(|| error("The project was not saved."))
    }

    // Scans when the last successful scan is older than STALE_AFTER_MS (or never ran). A failure
    // is returned as a notice, so callers still show what is already known.
    pub fn scan_if_stale(&self, github: &dyn GitHub, now: i64) -> Option<String> {
        let last = self.portfolio().ok()?.last_success;
        if last.is_some_and(|at| now - at < STALE_AFTER_MS) {
            return None;
        }
        self.scan(github, now).err().map(|e| {
            format!(
                "GitHub scan failed ({}); showing the last known list.",
                e.message
            )
        })
    }
}

pub fn valid_name(name: &str) -> bool {
    let mut parts = name.split('/');
    let part_ok = |part: Option<&str>| {
        part.is_some_and(|p| {
            !p.is_empty()
                && p.len() <= 100
                // Never read as an option by the GitHub CLI.
                && !p.starts_with('-')
                && p != "."
                && p != ".."
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        })
    };
    part_ok(parts.next()) && part_ok(parts.next()) && parts.next().is_none()
}

pub(crate) fn repository_id(repo: &str, metadata: &serde_json::Value) -> Result<u64> {
    if !metadata["full_name"]
        .as_str()
        .is_some_and(|name| name.eq_ignore_ascii_case(repo))
    {
        return Err(error(format!("GitHub did not confirm that {GITHUB_HOST}/{repo} still has the selected owner and name.")));
    }
    metadata["id"]
        .as_u64()
        .filter(|id| *id != 0)
        .ok_or_else(|| {
            error(format!(
                "GitHub did not confirm the repository ID for {GITHUB_HOST}/{repo}."
            ))
        })
}

const FIELDS: &str = "id,nameWithOwner,url,description,isPrivate,isArchived,isFork,pushedAt";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhRepo {
    id: Option<String>,
    name_with_owner: String,
    url: String,
    description: Option<String>,
    is_private: bool,
    is_archived: bool,
    is_fork: bool,
    pushed_at: Option<String>,
}

impl GhRepo {
    fn with_identity(mut self) -> Result<DiscoveredRepo> {
        let id = self.id.take().filter(|id| !id.is_empty());
        let repo: RemoteRepo = self.into();
        let (Some(id), Some(host)) = (id, repo.host()) else {
            return Err(error(format!(
                "GitHub did not confirm the identity of {}.",
                repo.name
            )));
        };
        Ok(DiscoveredRepo {
            repo,
            identity: Some(RepositoryIdentity { host, id }),
        })
    }
}
impl From<GhRepo> for RemoteRepo {
    fn from(repo: GhRepo) -> Self {
        RemoteRepo {
            name: repo.name_with_owner,
            url: repo.url,
            description: repo.description.unwrap_or_default(),
            private: repo.is_private,
            archived: repo.is_archived,
            fork: repo.is_fork,
            pushed_at: repo.pushed_at.unwrap_or_default(),
        }
    }
}

// `gh repo list --json …` output.
pub fn parse_repo_list(json: &str) -> Result<Vec<RemoteRepo>> {
    let repos: Vec<GhRepo> = serde_json::from_str(json).map_err(|e| {
        error(format!(
            "GitHub CLI returned an unexpected repository list: {e}"
        ))
    })?;
    Ok(repos.into_iter().map(Into::into).collect())
}

// `gh repo view NAME --json …` output.
pub fn parse_repo(json: &str) -> Result<RemoteRepo> {
    let repo: GhRepo = serde_json::from_str(json)
        .map_err(|e| error(format!("GitHub CLI returned an unexpected repository: {e}")))?;
    Ok(repo.into())
}

// The GitHub CLI the owner has signed in to. Tezcatl stores no token of its own.
pub struct GhCli {
    executable: PathBuf,
}

impl GhCli {
    pub fn installed() -> Result<Self> {
        let file = if cfg!(windows) { "gh.exe" } else { "gh" };
        crate::runner_process::on_path(file)
            .or_else(|| {
                cfg!(windows)
                    .then(|| PathBuf::from(r"C:\Program Files\GitHub CLI\gh.exe"))
                    .filter(|p| p.is_file())
            })
            .map(|executable| Self { executable })
            .ok_or_else(|| {
                error("The GitHub CLI (gh) is not installed. Install it and run `gh auth login`, then scan again.")
            })
    }

    pub(crate) fn run(&self, args: &[&str]) -> Result<String> {
        self.run_with_host(args, None, Instant::now() + GH_TIMEOUT, || Ok(()))
    }

    pub(crate) fn run_on_github(&self, args: &[&str]) -> Result<String> {
        self.run_on_github_before(args, Instant::now() + GH_TIMEOUT, || Ok(()))
    }

    pub(crate) fn run_on_github_before<Guard>(
        &self,
        args: &[&str],
        deadline: Instant,
        begin: impl FnOnce() -> Result<Guard>,
    ) -> Result<String> {
        self.run_with_host(args, Some(GITHUB_HOST), deadline, begin)
    }

    fn run_with_host<Guard>(
        &self,
        args: &[&str],
        host: Option<&str>,
        deadline: Instant,
        begin: impl FnOnce() -> Result<Guard>,
    ) -> Result<String> {
        let command = self.command(args, host);
        let output = crate::runner_process::output_before(
            command,
            "The GitHub CLI",
            deadline.min(Instant::now() + GH_TIMEOUT),
            MAX_GH_OUTPUT,
            begin,
        )?;
        if !output.status.success() {
            let message = String::from_utf8(output.stderr).map_err(error)?;
            let message = message.trim();
            return Err(error(
                if message.contains("auth login") || message.contains("not logged") {
                    "The GitHub CLI is not signed in. Run `gh auth login`, then scan again."
                        .to_string()
                } else {
                    format!(
                        "The GitHub CLI failed: {}",
                        message.chars().take(400).collect::<String>()
                    )
                },
            ));
        }
        String::from_utf8(output.stdout).map_err(error)
    }

    fn command(&self, args: &[&str], host: Option<&str>) -> std::process::Command {
        let mut command = crate::runner_process::command(&self.executable, &[]);
        // gh finds its sign-in through these when they are set; no token variable is passed.
        for name in ["XDG_CONFIG_HOME", "GH_CONFIG_DIR", "GH_HOST"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        if let Some(host) = host {
            command.env("GH_HOST", host);
        }
        if let (Some(host), Some((&"api", rest))) = (host, args.split_first()) {
            command.args(["api", "--hostname", host]).args(rest);
        } else {
            command.args(args);
        }
        command.env("GH_PROMPT_DISABLED", "1").env("NO_COLOR", "1");
        command
    }
}

impl GitHub for GhCli {
    fn owned(&self) -> Result<Vec<RemoteRepo>> {
        Ok(self
            .owned_with_identity()?
            .into_iter()
            .map(|entry| entry.repo)
            .collect())
    }

    fn repo(&self, name: &str) -> Result<RemoteRepo> {
        Ok(self.repo_with_identity(name, None)?.repo)
    }

    fn owned_with_identity(&self) -> Result<Vec<DiscoveredRepo>> {
        let json = self.run(&["repo", "list", "--limit", "1000", "--json", FIELDS])?;
        let repos: Vec<GhRepo> = serde_json::from_str(&json).map_err(error)?;
        repos.into_iter().map(GhRepo::with_identity).collect()
    }

    fn repo_with_identity(&self, name: &str, host: Option<&str>) -> Result<DiscoveredRepo> {
        if !valid_name(name) {
            return Err(error("Give a GitHub repository as owner/name."));
        }
        let selected = host.map_or_else(|| name.to_string(), |host| format!("{host}/{name}"));
        let json = self.run_with_host(
            &["repo", "view", &selected, "--json", FIELDS],
            host,
            Instant::now() + GH_TIMEOUT,
            || Ok(()),
        )?;
        serde_json::from_str::<GhRepo>(&json)
            .map_err(error)?
            .with_identity()
    }
}

// The portfolio as Markdown, for the command line and MCP.
pub fn markdown(portfolio: &Portfolio, notice: Option<&str>) -> String {
    let mut text = String::new();
    if let Some(notice) = notice {
        text += &format!("{notice}\n\n");
    }
    let line = |p: &Project| {
        let mut flags = vec![];
        if p.repo.private {
            flags.push("private");
        }
        if p.repo.archived {
            flags.push("archived");
        }
        if p.repo.fork {
            flags.push("fork");
        }
        if p.missing {
            flags.push("not found in the last GitHub scan");
        }
        let flags = if flags.is_empty() {
            String::new()
        } else {
            format!(" ({})", flags.join(", "))
        };
        let description = if p.repo.description.trim().is_empty() {
            String::new()
        } else {
            format!(": {}", p.repo.description.trim())
        };
        format!("- {}{flags}{description}\n", p.repo.name)
    };
    text += "## Tracked projects\n\n";
    if portfolio.tracked.is_empty() {
        text += "None yet.\n";
    }
    text += &portfolio.tracked.iter().map(line).collect::<String>();
    if !portfolio.new.is_empty() {
        text += "\n## New on GitHub, awaiting the owner's decision\n\nAsk the owner whether to track each of these.\n\n";
        text += &portfolio.new.iter().map(line).collect::<String>();
    }
    if !portfolio.ignored.is_empty() {
        text += &format!(
            "\n{} other repositories are set aside.\n",
            portfolio.ignored.len()
        );
    }
    match &portfolio.last_scan {
        None => text += "\nGitHub has not been scanned yet.\n",
        Some(scan) => {
            let when = chrono::DateTime::from_timestamp_millis(scan.at)
                .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
                .unwrap_or_default();
            match &scan.error {
                Some(e) => text += &format!("\nLast GitHub scan failed at {when}: {e}\n"),
                None => text += &format!("\nLast GitHub scan: {when}.\n"),
            }
        }
    }
    text
}

pub fn open(data: &Path) -> Result<Projects> {
    Projects::new(data.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn github_com_api_commands_have_an_explicit_host() {
        let gh = GhCli {
            executable: "fixture-gh".into(),
        };
        let command = gh.command(&["api", "repos/me/portfolio"], Some(GITHUB_HOST));
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["api", "--hostname", "github.com", "repos/me/portfolio"].map(OsStr::new)
        );
        assert_eq!(
            command
                .get_envs()
                .find(|(name, _)| *name == "GH_HOST")
                .unwrap()
                .1,
            Some(OsStr::new("github.com"))
        );
    }
}
