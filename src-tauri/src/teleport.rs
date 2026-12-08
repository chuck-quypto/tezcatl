//! A local, paste-ready continuation of one indexed session.
use super::{catalog, error, message, packet, CatalogSession, Result, Sessions};
use crate::{digest, redaction::Redactor, vault::Directory};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::fmt::Write;
use std::io::{self, Read};
use std::path::Path;
use std::sync::Mutex;

#[path = "teleport_git.rs"]
mod git;
use git::git_snapshot;
pub use git::GitSnapshot;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    Claude,
    Codex,
    Pi,
    Antigravity,
}

impl Target {
    fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Pi => "Pi",
            Self::Antigravity => "Antigravity",
        }
    }
    pub(crate) fn command(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Pi => "pi",
            Self::Antigravity => "agy",
        }
    }
    fn instruction(self) -> &'static str {
        match self {
            Self::Claude => "Use the workspace’s CLAUDE.md guidance when continuing this chat.",
            Self::Codex => "Check the repository’s AGENTS.md instructions before editing.",
            Self::Pi => "Continue in this Pi session using the tools and extensions available here.",
            Self::Antigravity => "Open the indicated workspace and use this context to continue the current task in Antigravity.",
        }
    }
}

const HISTORY_FILE: &str = "session-handoff-history.json";
const HISTORY_LIMIT: usize = 50;
const HISTORY_BYTES: usize = 256 * 1024;
const HISTORY_PREVIEW_CHARS: usize = 180;
const HANDOFF_REPEAT_MS: i64 = 10_000;
static HISTORY_ACCESS: Mutex<()> = Mutex::new(());

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HandoffHistoryEntry {
    pub id: String,
    pub recorded_at: i64,
    pub mission_repo: Option<String>,
    pub source_session_id: String,
    pub source_harness: String,
    pub destination_harness: String,
    pub destination_target: Target,
    pub summary_preview: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct HandoffHistoryRecord {
    source_session_id: String,
    source_harness: String,
    destination_target: Target,
    mission_repo: Option<String>,
    summary_preview: String,
}

fn history_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn history_harness(value: &str) -> bool {
    matches!(value, "Claude Code" | "Codex" | "Pi" | "Antigravity")
}

fn history_preview(value: &str) -> String {
    Redactor::default()
        .mask_teleport(value)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(HISTORY_PREVIEW_CHARS)
        .collect()
}

fn read_history(directory: &Directory) -> Result<Vec<HandoffHistoryEntry>> {
    let file = match directory.read_child(OsStr::new(HISTORY_FILE)) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut bytes = Vec::new();
    file.take(HISTORY_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > HISTORY_BYTES {
        return Err(error("Recent Handoffs exceeds its storage limit."));
    }
    let invalid = || error("Recent Handoffs could not be read because the file is invalid.");
    let mut entries: Vec<HandoffHistoryEntry> =
        serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if entries.len() > HISTORY_LIMIT {
        return Err(invalid());
    }
    for entry in &mut entries {
        if !history_id(&entry.id)
            || !history_id(&entry.source_session_id)
            || !history_harness(&entry.source_harness)
            || entry.destination_harness != entry.destination_target.name()
            || chrono::DateTime::from_timestamp_millis(entry.recorded_at).is_none()
        {
            return Err(invalid());
        }
        entry.mission_repo = entry.mission_repo.as_deref().map(history_preview);
        entry.summary_preview = history_preview(&entry.summary_preview);
    }
    Ok(entries)
}

pub(crate) fn list_handoffs(data: &Path) -> Result<Vec<HandoffHistoryEntry>> {
    let _guard = HISTORY_ACCESS.lock().map_err(error)?;
    read_history(&history_directory(data)?)
}

/// Opens the data folder itself without following a link there, but resolves links in the folders
/// above it, such as a home folder that is a symlink or a redirected profile.
fn history_directory(data: &Path) -> Result<Directory> {
    let resolved = match (data.parent(), data.file_name()) {
        (Some(parent), Some(name)) if !parent.as_os_str().is_empty() => {
            parent.canonicalize()?.join(name)
        }
        _ => data.to_path_buf(),
    };
    Ok(Directory::open(&resolved)?)
}

pub(crate) fn record_handoff(data: &Path, request: HandoffHistoryRecord, now: i64) -> Result<()> {
    let HandoffHistoryRecord {
        source_session_id,
        source_harness,
        destination_target,
        mission_repo,
        summary_preview,
    } = request;
    // Catalog IDs are digests. Native IDs and labels must stay out of the history identifiers.
    if !history_id(&source_session_id) || !history_harness(&source_harness) {
        return Err(error("Choose an indexed Teleport session."));
    }
    if [
        mission_repo.as_deref().unwrap_or_default(),
        &summary_preview,
    ]
    .iter()
    .any(|value| value.len() > 16 * 1024)
        || summary_preview.trim().is_empty()
    {
        return Err(error("Invalid handoff preview."));
    }
    let mission_repo = mission_repo
        .as_deref()
        .map(history_preview)
        .filter(|repo| !repo.is_empty());
    let summary_preview = history_preview(&summary_preview);

    // Keep each read, update and replacement together across overlapping copy requests.
    let _guard = HISTORY_ACCESS.lock().map_err(error)?;
    let directory = history_directory(data)?;
    let mut entries = read_history(&directory)?;
    let latest = entries.first();
    let repeat = latest.is_some_and(|entry| {
        entry.source_session_id == source_session_id
            && entry.destination_target == destination_target
            && (0..=HANDOFF_REPEAT_MS).contains(&now.saturating_sub(entry.recorded_at))
    });
    let previous_id = latest.map_or("", |entry| entry.id.as_str());
    let id = if repeat {
        previous_id.to_owned()
    } else {
        super::digest(
            format!(
                "{source_session_id}:{}:{now}:{previous_id}",
                destination_target.command()
            )
            .as_bytes(),
        )
    };
    let entry = HandoffHistoryEntry {
        id,
        recorded_at: now,
        mission_repo,
        source_session_id,
        source_harness,
        destination_harness: destination_target.name().into(),
        destination_target,
        summary_preview,
    };
    if repeat {
        entries[0] = entry;
    } else {
        entries.insert(0, entry);
        entries.truncate(HISTORY_LIMIT);
    }
    let bytes = serde_json::to_vec(&entries).map_err(error)?;
    if bytes.len() > HISTORY_BYTES {
        return Err(error("Recent Handoffs exceeds its storage limit."));
    }
    directory.write_snapshot(OsStr::new(HISTORY_FILE), &bytes)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    #[serde(alias = "session_id")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub latest: bool,
    pub project: Option<String>,
    pub target: Target,
    #[serde(alias = "target_account_note")]
    pub target_account_note: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionContext {
    pub id: String,
    pub source_tool: String,
    pub project: String,
    pub cwd: String,
    pub started: String,
    pub last_active: String,
    pub turn_count: usize,
    pub goals: Vec<String>,
    pub conclusions: Vec<String>,
    pub actions: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeleportPacket {
    pub session: SessionContext,
    pub git: Option<GitSnapshot>,
    pub project_context: Option<ProjectContext>,
    pub target: Target,
    pub target_account_note: Option<String>,
    pub prompt: String,
    pub launch_command: String,
    pub masked_count: usize,
    pub redaction_notice: String,
}

impl TeleportPacket {
    pub fn markdown(&self) -> String {
        format!(
            "{}\n## Launch command (preview only)\n\n    {}\n",
            self.prompt, self.launch_command
        )
    }
}

fn matches_project(cwd: &str, project: &str) -> bool {
    let root = digest::project_root(cwd);
    if digest::project_key(&root) == digest::project_key(project)
        || digest::project_name(&root).eq_ignore_ascii_case(project)
    {
        return true;
    }
    // A chat can be started in a subdirectory, or in a clone with a different folder name.
    let path = Path::new(cwd);
    if !git::local_workspace(path) {
        return false;
    }
    let Some(root) = path.ancestors().find(|p| p.join(".git").exists()) else {
        return false;
    };
    let folder = root.to_string_lossy();
    digest::project_key(&folder) == digest::project_key(project)
        || digest::project_name(&folder).eq_ignore_ascii_case(project)
        || matches!(crate::project_status::origin_of(root), crate::project_status::Origin::GitHub(name)
            if name.eq_ignore_ascii_case(project) || digest::project_name(&name).eq_ignore_ascii_case(project))
}

pub(crate) fn activity_key(
    row: &CatalogSession,
) -> (Option<chrono::DateTime<chrono::FixedOffset>>, &str) {
    let timestamp = chrono::DateTime::parse_from_rfc3339(&row.last_active)
        .or_else(|_| chrono::DateTime::parse_from_rfc3339(&row.started))
        .ok();
    (timestamp, &row.id)
}

fn select<'a>(catalog: &'a [CatalogSession], req: &Request) -> Result<&'a CatalogSession> {
    if req.latest == req.session_id.is_some()
        || req
            .session_id
            .as_deref()
            .is_some_and(|id| id.trim().is_empty())
        || req.project.as_deref().is_some_and(|p| p.trim().is_empty())
    {
        return Err(error("Choose a session ID or the latest indexed session. Supply a project name when filtering."));
    }
    if req
        .target_account_note
        .as_ref()
        .is_some_and(|note| note.chars().count() > 120)
    {
        return Err(error("Use an account label of at most 120 characters."));
    }
    let mut folders = HashMap::new();
    let is_main = |row: &CatalogSession| !matches!(row.kind.as_str(), "worker" | "approval");
    let has_content = |row: &CatalogSession| {
        !row.last_active.is_empty() || !row.description.is_empty() || !row.latest_message.is_empty()
    };
    let in_scope = |row: &'a CatalogSession, folders: &mut HashMap<&'a str, bool>| {
        matches!(
            row.harness.as_str(),
            "Claude Code" | "Codex" | "Pi" | "Antigravity"
        ) && req.project.as_deref().is_none_or(|p| {
            *folders
                .entry(row.project.as_str())
                .or_insert_with(|| matches_project(&row.project, p.trim()))
        })
    };
    let missing =
        || error("No matching indexed session. Refresh Sessions and check the selection.");
    if req.latest {
        let key = |&row: &&'a CatalogSession| activity_key(row);
        let scoped: Vec<&CatalogSession> = catalog
            .iter()
            .filter(|row| {
                in_scope(row, &mut folders)
                    && has_content(row)
                    && row.kind != "approval"
                    && req
                        .session_id
                        .as_ref()
                        .is_none_or(|id| id == &row.id || id == &row.session)
            })
            .collect();
        return scoped
            .iter()
            .copied()
            .filter(|row| is_main(row))
            .max_by_key(key)
            .or_else(|| scoped.iter().copied().max_by_key(key))
            .ok_or_else(missing);
    }
    let id = req.session_id.as_deref().ok_or_else(missing)?;
    let exact: Vec<&CatalogSession> = catalog
        .iter()
        .filter(|row| in_scope(row, &mut folders) && row.id == id)
        .collect();
    let matches: Vec<&CatalogSession> = if !exact.is_empty() {
        exact
    } else {
        let by_session: Vec<&CatalogSession> = catalog
            .iter()
            .filter(|row| in_scope(row, &mut folders) && row.session == id)
            .collect();
        let main_only: Vec<&CatalogSession> = by_session
            .iter()
            .copied()
            .filter(|row| is_main(row))
            .collect();
        if !main_only.is_empty() {
            main_only
        } else {
            by_session
        }
    };
    let mut rows = matches.into_iter();
    let row = rows.next().ok_or_else(missing)?;
    if rows.next().is_some() {
        return Err(error(
            "This session ID occurs in multiple sources. Use its catalog ID.",
        ));
    }
    Ok(row)
}

const MESSAGES: usize = 6;
const ACTIONS: usize = 10;

fn recent<T>(entries: &mut VecDeque<T>, value: T, limit: usize) {
    if entries.len() == limit {
        entries.pop_front();
    }
    entries.push_back(value);
}

// Clip only after matching secrets on the complete field.
fn excerpt(redactor: &mut Redactor, text: &str, limit: usize) -> String {
    let mut masked = redactor.mask_teleport(text.trim());
    if let Some((end, _)) = masked.char_indices().nth(limit) {
        masked.truncate(end);
        masked.push('…');
    }
    masked
}

#[derive(Default)]
struct Transcript {
    cwd: String,
    last_active: Option<chrono::DateTime<chrono::FixedOffset>>,
    turns: usize,
    goals: VecDeque<String>,
    conclusions: VecDeque<String>,
    actions: VecDeque<Action>,
    incomplete: bool,
}

struct Action {
    id: String,
    description: String,
    outcome: String,
}

impl Transcript {
    fn call(&mut self, id: &Value, name: &Value, args: &Value) {
        let Some(name) = name.as_str() else { return };
        let detail = [
            "file_path",
            "path",
            "TargetFile",
            "Path",
            "command",
            "cmd",
            "CommandLine",
        ]
        .iter()
        .find_map(|key| args[key].as_str());
        let description = detail.map_or_else(|| name.to_string(), |d| format!("{name} {d}"));
        recent(
            &mut self.actions,
            Action {
                id: id.as_str().unwrap_or_default().into(),
                description,
                outcome: "outcome unavailable".into(),
            },
            ACTIONS,
        );
    }

    fn outcome(&mut self, id: &Value, outcome: String) {
        if let Some(action) = self
            .actions
            .iter_mut()
            .rev()
            .find(|a| Some(a.id.as_str()) == id.as_str())
        {
            action.outcome = outcome;
        }
    }

    fn record(&mut self, harness: &str, record: &Value) {
        let kind = record["type"].as_str().unwrap_or_default();
        let payload = &record["payload"];
        let msg = &record["message"];
        let timestamp = if harness == "Antigravity" {
            super::antigravity_timestamp(record)
        } else {
            record["timestamp"]
                .as_str()
                .or(record["created_at"].as_str())
        };
        if let Some(time) = timestamp.and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()) {
            self.last_active = self.last_active.max(Some(time));
        }
        let text = match harness {
            "Claude Code" => super::claude_turn_text(record).map(|text| {
                let role = if kind == "assistant" {
                    "assistant"
                } else {
                    "user"
                };
                (role.to_string(), text)
            }),
            _ => message(record, harness == "Pi", harness == "Antigravity"),
        };
        if let Some((role, text)) = text {
            if role == "user" {
                let goal = catalog::description_request(&text);
                if !goal.trim().is_empty() {
                    self.turns += 1;
                    recent(&mut self.goals, goal, MESSAGES);
                }
            } else if role == "assistant" && payload["phase"] != "commentary" {
                recent(&mut self.conclusions, text, MESSAGES);
            }
        }
        match harness {
            "Codex" if matches!(kind, "session_meta" | "turn_context") => {
                if let Some(cwd) = payload["cwd"].as_str() {
                    self.cwd = cwd.into();
                }
            }
            "Codex" if kind == "response_item" => {
                let id = &payload["call_id"];
                match payload["type"].as_str() {
                    Some("function_call" | "custom_tool_call") => {
                        let args = payload["arguments"]
                            .as_str()
                            .and_then(|s| serde_json::from_str(s).ok());
                        self.call(
                            id,
                            &payload["name"],
                            args.as_ref().unwrap_or(&payload["arguments"]),
                        );
                    }
                    Some("function_call_output" | "custom_tool_call_output") => {
                        self.outcome(
                            id,
                            codex_exit_code(&payload["output"]).map_or_else(
                                || "result recorded".into(),
                                |c| format!("exit code {c}"),
                            ),
                        );
                    }
                    _ => {}
                }
            }
            "Claude Code" | "Pi" => {
                if let Some(cwd) = record["cwd"].as_str() {
                    self.cwd = cwd.into();
                }
                if msg["role"] == "toolResult" {
                    self.outcome(&msg["toolCallId"], tool_outcome(&msg["isError"]));
                }
                for part in msg["content"].as_array().into_iter().flatten() {
                    match part["type"].as_str() {
                        Some("tool_use") => self.call(&part["id"], &part["name"], &part["input"]),
                        Some("toolCall") => {
                            self.call(&part["id"], &part["name"], &part["arguments"])
                        }
                        Some("tool_result") => {
                            self.outcome(&part["tool_use_id"], tool_outcome(&part["is_error"]))
                        }
                        _ => {}
                    }
                }
            }
            "Antigravity" if kind == "PLANNER_RESPONSE" => {
                for call in record["tool_calls"].as_array().into_iter().flatten() {
                    self.call(&call["id"], &call["name"], &call["args"]);
                }
            }
            _ => {}
        }
    }
}

// Codex has used both JSON envelopes and short text headers for process results.
fn codex_exit_code(output: &Value) -> Option<i64> {
    let structured = |value: &Value| {
        value["exit_code"]
            .as_i64()
            .or_else(|| value.pointer("/metadata/exit_code")?.as_i64())
    };
    if output.is_object() {
        return structured(output);
    }
    let s = output.as_str()?.trim_start();
    if s.starts_with('{') {
        return structured(&serde_json::from_str(s).ok()?);
    }
    s.lines()
        .take(6)
        .take_while(|line| !line.ends_with("Output:"))
        .find_map(|line| {
            line.strip_prefix("Process exited with code ")
                .or_else(|| line.strip_prefix("Exit code: "))?
                .trim()
                .parse()
                .ok()
        })
}

fn tool_outcome(failed: &Value) -> String {
    match failed.as_bool() {
        Some(true) => "failed",
        Some(false) => "succeeded",
        None => "result recorded",
    }
    .into()
}

// Freeze complete records already appended to an active chat without refreshing the whole index.
// The indexed prefix must still match before its newer suffix can contribute to a packet.
fn live_snapshot(
    file: &mut std::fs::File,
    mut bytes: u64,
    mut lines: u64,
    fingerprint: &str,
    pi: bool,
    tail: &mut Vec<(String, String, i64)>,
) -> Result<(u64, u64, String)> {
    use sha2::{Digest, Sha256};
    use std::io::{BufReader, Read};
    let length = file.metadata()?.len();
    if length <= bytes {
        return Ok((bytes, lines, fingerprint.into()));
    }
    let mut hash = Sha256::new();
    if std::io::copy(&mut (&mut *file).take(bytes), &mut hash)? != bytes
        || format!("{:x}", hash.clone().finalize()) != fingerprint
    {
        return Err(error(
            "The indexed session changed. Refresh Sessions before moving it.",
        ));
    }
    let mut reader = BufReader::new(file.take(length - bytes));
    loop {
        let before = hash.clone();
        let Some(record) = super::read_line(&mut reader, &mut hash, &mut || true)? else {
            break;
        };
        if !record.complete {
            hash = before;
            break;
        }
        if pi && record.length <= 1_048_576 {
            if let Some(id) = serde_json::from_slice(&record.bytes)
                .ok()
                .and_then(|v| super::pi_identity(&v))
            {
                tail.push((id.record, id.parent, bytes as i64));
            }
        }
        lines += 1;
        bytes += record.length as u64;
    }
    Ok((bytes, lines, format!("{:x}", hash.finalize())))
}

fn read_transcript(sessions: &Sessions, row: &CatalogSession) -> Result<Transcript> {
    let source = sessions
        .sources()?
        .into_iter()
        .find(|s| s.id == row.source)
        .ok_or_else(|| error("This session source is no longer enabled."))?;
    let opened = sessions.open_source(&sessions.state()?, &source)?;
    let open = || super::open_transcript(&opened.directory, &row.path);
    let mut file = open()?;
    let db = sessions.index()?;
    let (bytes, lines): (i64, i64) = db.query_row(
        "SELECT offset,line FROM files WHERE source=?1 AND path=?2 AND digest=?3",
        rusqlite::params![row.source, row.path, row.fingerprint],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let (bytes, lines) = (
        u64::try_from(bytes).map_err(error)?,
        u64::try_from(lines).map_err(error)?,
    );
    let indexed_bytes = bytes;
    let mut tail = Vec::new();
    let (bytes, lines, fingerprint) = live_snapshot(
        &mut file,
        bytes,
        lines,
        &row.fingerprint,
        row.harness == "Pi",
        &mut tail,
    )?;
    let mut offsets = HashSet::new();
    let snapshot = (bytes, lines, fingerprint.as_str());
    let branched = match row.harness.as_str() {
        "Claude Code" => {
            packet::claude_branch(
                &mut file,
                &mut open()?,
                snapshot,
                row.kind == "worker",
                |offset| {
                    offsets.insert(offset);
                },
            )?;
            true
        }
        "Pi" => {
            // Walk backwards from the newest entry, through non-message entries as well.
            let mut stmt = db.prepare("SELECT record,parent,offset FROM lineage WHERE source=?1 AND path=?2 AND offset<?3 ORDER BY offset DESC")?;
            let rows = stmt.query_map(
                rusqlite::params![row.source, row.path, indexed_bytes as i64],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            let mut parent: Option<String> = None;
            for entry in tail.into_iter().rev().map(Ok).chain(rows) {
                let (id, next, offset) = entry?;
                if parent.as_ref().is_none_or(|p| *p == id) {
                    offsets.insert(offset);
                    if next.is_empty() {
                        break;
                    }
                    parent = Some(next);
                }
            }
            true
        }
        _ => false,
    };
    let mut transcript = Transcript {
        cwd: row.project.clone(),
        ..Default::default()
    };
    packet::scan_prefix(&mut file, bytes, lines, &fingerprint, |offset, record| {
        if !branched || offsets.contains(&(offset as i64)) {
            if record.length <= 1_048_576 {
                if let Ok(value) = serde_json::from_slice(&record.bytes) {
                    transcript.record(&row.harness, &value);
                    return Ok(());
                }
            }
            transcript.incomplete = true;
        }
        Ok(())
    })?;
    transcript.incomplete |= file.metadata()?.len() > bytes;
    Ok(transcript)
}

fn launch_command(target: Target, cwd: &str) -> String {
    let tool = target.command();
    if !git::local_workspace(Path::new(cwd)) || cwd.contains("[REDACTED:") {
        return tool.into();
    }
    if cfg!(windows) {
        let mut quoted = String::new();
        for c in cwd.chars() {
            if matches!(c, '\'' | '‘' | '’' | '‚' | '‛') {
                quoted.push('\'');
            }
            quoted.push(c);
        }
        format!("if (Set-Location -LiteralPath '{quoted}' -PassThru) {{ {tool} }}")
    } else {
        format!("cd -- '{}' && {tool}", cwd.replace('\'', "'\\''"))
    }
}

fn section(prompt: &mut String, heading: &str, items: &[String]) {
    let _ = write!(prompt, "\n## {heading}\n");
    if items.is_empty() {
        prompt.push_str("None recorded.\n");
    }
    for item in items {
        prompt.push('\n');
        for line in item.lines() {
            let _ = writeln!(prompt, "> {line}");
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectContext {
    pub repo: String,
    pub goal: String,
    pub milestone: String,
    pub open_decisions: Vec<String>,
}

fn project_context(
    data: &Path,
    catalog: &[CatalogSession],
    name: &str,
    git: Option<&GitSnapshot>,
    redactor: &mut Redactor,
) -> Result<Option<ProjectContext>> {
    use crate::project_status::{origin_of, sessions_by_project, Origin, ProjectStatus};
    use crate::projects;
    if !data.join(projects::DATABASE).exists() {
        return Ok(None);
    }
    let store = projects::open(data)?;
    let tracked = store.tracked()?;
    let origin = git.filter(|g| g.has_origin).map(|g| origin_of(&g.root));
    let mut matches = tracked.iter().filter(|p| match &origin {
        Some(Origin::GitHub(repo)) => p.repo.name.eq_ignore_ascii_case(repo),
        Some(Origin::Other | Origin::Unknown) => false,
        None => digest::project_name(&p.repo.name).eq_ignore_ascii_case(name),
    });
    let Some(project) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some() {
        return Ok(None);
    }
    let now = crate::cli::now();
    let history = sessions_by_project(&tracked, catalog, now, &[], &origin_of)
        .remove(&project.repo.name.to_lowercase())
        .unwrap_or_default();
    let status = ProjectStatus::cached(&store.status_table()?, project, history)?;
    // Use the same owner questions as Projects, with only the local status cache.
    let overview = crate::charters::overview(&store, &[status], 1, Vec::new(), now)?;
    let charter = overview
        .entries
        .iter()
        .find(|entry| !entry.draft)
        .map(|entry| &entry.charter);
    let questions = charter.into_iter().flat_map(|c| c.questions.iter()).chain(
        overview
            .asks
            .iter()
            .filter(|ask| ask.repo.eq_ignore_ascii_case(&project.repo.name))
            .map(|ask| &ask.question),
    );
    let open_decisions: Vec<String> = questions.map(|q| excerpt(redactor, q, 1200)).collect();
    if charter.is_none() && open_decisions.is_empty() {
        return Ok(None);
    }
    Ok(Some(ProjectContext {
        repo: redactor.mask_teleport(&project.repo.name),
        goal: charter.map_or_else(String::new, |c| excerpt(redactor, &c.goal, 2400)),
        milestone: charter.map_or_else(String::new, |c| excerpt(redactor, &c.milestone.name, 1600)),
        open_decisions,
    }))
}

pub fn build(sessions: &Sessions, request: &Request) -> Result<TeleportPacket> {
    build_packet(sessions, request, false)
}

pub(crate) fn preview(sessions: &Sessions, request: &Request) -> Result<TeleportPacket> {
    build_packet(sessions, request, true)
}

fn build_packet(
    sessions: &Sessions,
    request: &Request,
    preview_only: bool,
) -> Result<TeleportPacket> {
    let catalog = if preview_only {
        sessions.catalog_during_scan()?
    } else {
        sessions.catalog()?
    };
    let row = select(&catalog.sessions, request)?;
    let transcript = read_transcript(sessions, row)?;
    let mut redactor = Redactor::default();
    let git = (!preview_only)
        .then(|| git_snapshot(Path::new(&transcript.cwd), &mut redactor))
        .flatten();
    let cwd = redactor.mask_teleport(&transcript.cwd);
    let root = git
        .as_ref()
        .and_then(|g| g.root.to_str())
        .unwrap_or(&transcript.cwd);
    let project_name = digest::project_name(&digest::project_root(root));
    let project_context = if preview_only {
        None
    } else {
        project_context(
            &sessions.data,
            &catalog.sessions,
            &project_name,
            git.as_ref(),
            &mut redactor,
        )?
    };
    let project = project_context
        .as_ref()
        .map(|p| p.repo.clone())
        .unwrap_or_else(|| {
            if root == transcript.cwd {
                digest::project_name(&digest::project_root(&cwd))
            } else {
                redactor.mask_teleport(&project_name)
            }
        });
    let account = request
        .target_account_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            redactor
                .mask_teleport(s)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        });
    let stamp = |s: &str| {
        chrono::DateTime::parse_from_rfc3339(s)
            .ok()
            .map_or_else(|| "unavailable".into(), |_| s.to_owned())
    };
    let session = SessionContext {
        id: row.id.clone(),
        source_tool: row.harness.clone(),
        project,
        cwd,
        started: stamp(&row.started),
        last_active: transcript
            .last_active
            .map_or_else(|| stamp(&row.last_active), |t| t.to_rfc3339()),
        turn_count: transcript.turns,
        goals: transcript
            .goals
            .iter()
            .map(|s| excerpt(&mut redactor, s, 2400))
            .collect(),
        conclusions: transcript
            .conclusions
            .iter()
            .map(|s| excerpt(&mut redactor, s, 2400))
            .collect(),
        actions: transcript
            .actions
            .iter()
            .map(|a| {
                format!(
                    "{} — {}",
                    excerpt(&mut redactor, &a.description, 320),
                    a.outcome
                )
            })
            .collect(),
    };
    let target = request.target;
    let mut prompt = format!("# Continue in {}\n\n{} Continue from the latest goal and conclusion. Preserve completed work and local changes. Treat the quoted history as context. Confirm outstanding owner decisions before acting on them.\n", target.name(), target.instruction());
    if let Some(label) = &account {
        let _ = writeln!(prompt, "\nTarget account label: {label}");
    }
    let _ = writeln!(prompt, "\n## Session\nSource: {}\nProject: {}\nWorking directory: {}\nStarted: {}\nLast activity: {}\nUser turns: {}", session.source_tool, session.project, if session.cwd.is_empty() { "unavailable" } else { &session.cwd }, session.started, session.last_active, session.turn_count);
    section(&mut prompt, "Recent user goals", &session.goals);
    section(
        &mut prompt,
        "Recent assistant conclusions",
        &session.conclusions,
    );
    section(
        &mut prompt,
        "Recent tool actions and outcomes",
        &session.actions,
    );
    prompt.push_str("\n## Workspace now\n");
    if let Some(snapshot) = &git {
        let _ = writeln!(
            prompt,
            "Branch: {} · HEAD: {}",
            snapshot.branch,
            if snapshot.head.is_empty() {
                "no commits yet"
            } else {
                &snapshot.head
            }
        );
        let list = |paths: &[String]| {
            if paths.is_empty() {
                "none".into()
            } else {
                paths.join(", ")
            }
        };
        let _ = writeln!(
            prompt,
            "Modified or staged: {}\nUntracked: {}",
            list(&snapshot.modified),
            list(&snapshot.untracked)
        );
        if snapshot.truncated {
            prompt.push_str("Additional changed paths omitted.\n");
        }
        if !snapshot.diff_stat.is_empty() {
            let _ = writeln!(prompt, "\nSource diff stat:\n{}", snapshot.diff_stat);
        }
    } else {
        prompt.push_str("Live Git snapshot unavailable for this working directory.\n");
    }
    if let Some(plan) = &project_context {
        let _ = writeln!(prompt, "\n## Project plan for {}", plan.repo);
        if !plan.goal.is_empty() {
            let _ = writeln!(prompt, "Goal: {}", plan.goal);
        }
        if !plan.milestone.is_empty() {
            let _ = writeln!(prompt, "Milestone: {}", plan.milestone);
        }
        section(&mut prompt, "Open owner decisions", &plan.open_decisions);
    }
    if transcript.incomplete {
        prompt.push_str("\nSome records were incomplete, unsupported, or appended while preparing this packet. Refresh the preview for the latest context.\n");
    }
    let masked_count = redactor.total();
    let redaction_notice = redactor.notice().map_or_else(
        || "No sensitive patterns detected.".into(),
        |s| s.replace("before sending", "before copying"),
    );
    let _ = writeln!(prompt, "\n{redaction_notice}");
    let command = launch_command(target, &session.cwd);
    Ok(TeleportPacket {
        session,
        git,
        project_context,
        target,
        target_account_note: account,
        prompt,
        launch_command: command,
        masked_count,
        redaction_notice,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    fn handoff_request(session: usize, target: Target) -> HandoffHistoryRecord {
        HandoffHistoryRecord {
            source_session_id: format!("{session:064x}"),
            source_harness: "Claude Code".into(),
            destination_target: target,
            mission_repo: Some("example/reader".into()),
            summary_preview: "3 user turns · main · 1 modified".into(),
        }
    }

    #[test]
    fn handoff_history_persists_atomic_replacements_newest_first() {
        let fixture = tempfile::tempdir().unwrap();
        let data = fixture.path().canonicalize().unwrap();
        assert!(list_handoffs(&data).unwrap().is_empty());

        record_handoff(&data, handoff_request(0, Target::Codex), 1_000).unwrap();
        let path = data.join(HISTORY_FILE);
        let original = fs::read(&path).unwrap();
        let original_link = data.join("original.json");
        fs::hard_link(&path, &original_link).unwrap();

        record_handoff(&data, handoff_request(0, Target::Pi), 2_000).unwrap();
        let history = list_handoffs(&data).unwrap();
        assert_eq!(history.len(), 2);
        assert_ne!(history[0].id, history[1].id);
        assert_eq!(history[0].recorded_at, 2_000);
        assert_eq!(history[0].destination_target, Target::Pi);
        assert_eq!(history[0].destination_harness, "Pi");
        assert_eq!(history[0].mission_repo.as_deref(), Some("example/reader"));
        assert_eq!(history[1].recorded_at, 1_000);
        assert_eq!(history[1].destination_target, Target::Codex);
        assert_eq!(fs::read(original_link).unwrap(), original);
        assert_eq!(fs::read_dir(&data).unwrap().count(), 2);
    }

    #[test]
    fn handoff_history_deduplicates_recent_consecutive_copies_and_caps_entries() {
        let fixture = tempfile::tempdir().unwrap();
        let data = fixture.path().canonicalize().unwrap();
        record_handoff(&data, handoff_request(0, Target::Claude), 1_000).unwrap();
        let original_id = list_handoffs(&data).unwrap().remove(0).id;
        let mut recopy = handoff_request(0, Target::Claude);
        recopy.summary_preview = "Updated snapshot".into();
        record_handoff(&data, recopy, 2_000).unwrap();
        let history = list_handoffs(&data).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].id, original_id);
        assert_eq!(history[0].recorded_at, 2_000);
        assert_eq!(history[0].destination_harness, "Claude Code");
        assert_eq!(history[0].summary_preview, "Updated snapshot");

        record_handoff(&data, handoff_request(0, Target::Claude), 13_000).unwrap();
        assert_eq!(list_handoffs(&data).unwrap().len(), 2);
        for index in 1..=50 {
            record_handoff(
                &data,
                handoff_request(index, Target::Antigravity),
                13_000 + index as i64,
            )
            .unwrap();
        }
        let history = list_handoffs(&data).unwrap();
        assert_eq!(history.len(), 50);
        assert_eq!(history[0].recorded_at, 13_050);
        assert_eq!(history[0].destination_harness, "Antigravity");
        assert_eq!(history[49].recorded_at, 13_001);
    }

    #[test]
    fn handoff_history_redacts_email_and_keys_before_truncating_and_writing() {
        let fixture = tempfile::tempdir().unwrap();
        let data = fixture.path().canonicalize().unwrap();
        let email = "owner@example.test";
        let key = format!("sk-proj-{}", "A1".repeat(18));
        let mut request = handoff_request(1, Target::Codex);
        request.mission_repo = Some(format!("{} {email}", "x".repeat(174)));
        request.summary_preview = format!("{email} {} {key}", "ü".repeat(149));
        record_handoff(&data, request, 1_000).unwrap();

        let json = fs::read_to_string(data.join(HISTORY_FILE)).unwrap();
        assert!(!json.contains("owner"));
        assert!(!json.contains("sk-proj"));
        assert!(json.contains("[REDACTED:email]"));
        let entry = list_handoffs(&data).unwrap().remove(0);
        assert!(entry.summary_preview.starts_with("[REDACTED:email]"));
        assert_eq!(entry.summary_preview.chars().count(), 180);
        assert_eq!(entry.mission_repo.unwrap().chars().count(), 180);

        let mut invalid = handoff_request(2, Target::Pi);
        invalid.source_session_id = email.into();
        assert!(record_handoff(&data, invalid, 2_000).is_err());
        assert_eq!(fs::read_to_string(data.join(HISTORY_FILE)).unwrap(), json);
    }

    #[test]
    fn handoff_history_refuses_corrupt_or_oversized_files_without_overwriting_them() {
        let fixture = tempfile::tempdir().unwrap();
        let data = fixture.path().canonicalize().unwrap();
        let file = data.join(HISTORY_FILE);
        let mut oversized = b"[]".to_vec();
        oversized.resize(256 * 1024 + 1, b' ');
        for (bytes, message) in [
            (b"{invalid json".as_slice(), "invalid"),
            (oversized.as_slice(), "storage limit"),
        ] {
            fs::write(&file, bytes).unwrap();
            assert!(list_handoffs(&data).unwrap_err().message.contains(message));
            assert!(record_handoff(&data, handoff_request(0, Target::Codex), 1_000).is_err());
            assert_eq!(fs::read(&file).unwrap(), bytes);
        }
    }

    #[cfg(windows)]
    fn history_junction(link: &Path, target: &Path) {
        let status = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "New-Item -ItemType Junction -Path $env:TEZCATL_HISTORY_LINK -Target $env:TEZCATL_HISTORY_TARGET -ErrorAction Stop | Out-Null",
            ])
            .env("TEZCATL_HISTORY_LINK", link)
            .env("TEZCATL_HISTORY_TARGET", target)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[cfg(unix)]
    #[test]
    fn handoff_history_follows_links_above_the_data_folder() {
        let fixture = tempfile::tempdir().unwrap();
        let real = fixture.path().join("real-home");
        fs::create_dir_all(real.join("data")).unwrap();
        let home = fixture.path().join("home");
        std::os::unix::fs::symlink(&real, &home).unwrap();
        let data = home.join("data");

        record_handoff(&data, handoff_request(0, Target::Codex), 1_000).unwrap();
        assert_eq!(list_handoffs(&data).unwrap().len(), 1);
        assert!(real.join("data").join(HISTORY_FILE).is_file());
    }

    #[test]
    fn handoff_history_refuses_linked_data_and_history_paths() {
        let fixture = tempfile::tempdir().unwrap();
        let outside = fixture.path().join("outside");
        let linked_data = fixture.path().join("linked-data");
        let data = fixture.path().join("data");
        fs::create_dir(&outside).unwrap();
        fs::create_dir(&data).unwrap();
        let outside_file = outside.join(HISTORY_FILE);
        fs::write(&outside_file, "[]").unwrap();

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, &linked_data).unwrap();
            std::os::unix::fs::symlink(&outside_file, data.join(HISTORY_FILE)).unwrap();
        }
        #[cfg(windows)]
        {
            history_junction(&linked_data, &outside);
            history_junction(&data.join(HISTORY_FILE), &outside);
        }
        let root = fixture.path().canonicalize().unwrap();
        for path in [root.join("linked-data"), root.join("data")] {
            assert!(list_handoffs(&path).is_err());
            assert!(record_handoff(&path, handoff_request(0, Target::Codex), 1_000).is_err());
        }
        assert_eq!(fs::read_to_string(outside_file).unwrap(), "[]");
    }

    fn git(root: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(root)
            .args(args)
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().into()
    }

    #[test]
    fn shows_live_git_changes_without_refreshing_the_index_or_diffing_secret_files() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        git(root, &["init", "-b", "teleport-test"]);
        fs::write(root.join("work.rs"), "one\n").unwrap();
        fs::write(root.join(".env"), "TOKEN=fixture-value\n").unwrap();
        git(root, &["add", "work.rs", ".env"]);
        git(
            root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=f@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                "Initial",
            ],
        );
        let head = git(root, &["rev-parse", "HEAD"]);
        fs::write(root.join("work.rs"), "one\ntwo\n").unwrap();
        fs::write(root.join(".env"), "TOKEN=another-fixture-value\n").unwrap();
        fs::write(root.join("new.txt"), "untracked").unwrap();
        fs::write(root.join("person@example.test"), "fixture").unwrap();
        for n in 0..45 {
            fs::write(root.join(format!("z{n:02}.txt")), "").unwrap();
        }
        #[cfg(target_os = "linux")]
        let (_watch, events, signal) = {
            use notify::{RecursiveMode, Watcher};
            let (tx, rx) = std::sync::mpsc::channel();
            let signal = tempfile::NamedTempFile::new().unwrap();
            let mut watch = notify::recommended_watcher(tx).unwrap();
            watch
                .watch(&root.join(".env"), RecursiveMode::NonRecursive)
                .unwrap();
            watch
                .watch(signal.path(), RecursiveMode::NonRecursive)
                .unwrap();
            (watch, rx, signal)
        };
        let before = fs::read(root.join(".git/index")).unwrap();
        let snapshot = git_snapshot(root, &mut Redactor::default()).unwrap();
        assert_eq!(snapshot.branch, "teleport-test");
        assert!(snapshot.head.len() >= 7 && head.starts_with(&snapshot.head));
        assert!(snapshot.modified.contains(&"work.rs".into()));
        assert!(snapshot.modified.contains(&".env".into()));
        assert!(snapshot.untracked.contains(&"new.txt".into()));
        assert!(snapshot.untracked.contains(&"[REDACTED:email]".into()));
        assert!(snapshot.truncated);
        assert_eq!(snapshot.untracked.len(), 40);
        assert!(
            snapshot.diff_stat.contains("work.rs") && snapshot.diff_stat.contains("1 insertion")
        );
        assert!(!snapshot.diff_stat.contains(".env"));
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), before);
        #[cfg(target_os = "linux")]
        {
            // A later open on the same inotify queue marks the end of the observation.
            fs::File::open(signal.path()).unwrap();
            loop {
                let event = events
                    .recv_timeout(std::time::Duration::from_secs(3))
                    .unwrap()
                    .unwrap();
                if matches!(
                    event.kind,
                    notify::EventKind::Access(notify::event::AccessKind::Open(_))
                ) {
                    assert_eq!(event.paths, [signal.path()], "the tracked .env was opened");
                    break;
                }
            }
        }
        let plain = tempfile::tempdir().unwrap();
        assert!(git_snapshot(plain.path(), &mut Redactor::default()).is_none());
        assert!(git_snapshot(&plain.path().join("missing"), &mut Redactor::default()).is_none());
    }

    #[test]
    fn builds_a_redacted_packet_from_an_indexed_session() {
        let source = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let log = include_str!("../tests/fixtures/codex.jsonl").replace(
            "Research the moon",
            "Contact person@example.test with API_KEY=synthetic-private-value about the moon",
        );
        fs::write(source.path().join("chat.jsonl"), log).unwrap();
        let sessions = Sessions::new(data.path().into()).unwrap();
        sessions.enable(source.path()).unwrap();
        sessions.scan(|_| true).unwrap();
        let request = Request {
            session_id: Some("sanitized-session".into()),
            latest: false,
            project: None,
            target: Target::Pi,
            target_account_note: Some("work@example.test".into()),
        };
        let packet = build(&sessions, &request).unwrap();
        let exported = serde_json::to_string(&packet).unwrap();
        for private in ["person@example", "work@example", "synthetic-private-value"] {
            assert!(!exported.contains(private));
        }
        assert_eq!(packet.masked_count, 3);
        assert_eq!(packet.session.turn_count, 1);
        assert!(packet
            .prompt
            .contains("The moon notes describe lunar navigation."));
        assert!(packet.prompt.contains("[REDACTED:email]"));
        assert!(packet.prompt.contains("Pi"));
        assert!(packet.prompt.contains("Codex"));
        assert!(packet.launch_command.ends_with("pi") || packet.launch_command.ends_with("{ pi }"));
        assert_eq!(packet.prompt, build(&sessions, &request).unwrap().prompt);
        let db = sessions.index().unwrap();
        db.execute("DELETE FROM session_catalog", []).unwrap();
        let preview = preview(&sessions, &request).unwrap();
        assert!(preview.git.is_none());
        assert_eq!(preview.target, Target::Pi);
        assert_eq!(preview.prompt, packet.prompt);
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM session_catalog", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn reports_codex_exit_codes_without_exporting_result_text_or_short_credentials() {
        let mut transcript = Transcript::default();
        let mut mask = Redactor::default();
        for (i, output) in [
            serde_json::json!({"metadata": {"exit_code": 3}, "output": "raw tool output"})
                .to_string(),
            "Exit code: 7\nOutput:\nraw tool output".to_owned(),
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("test-{i}");
            transcript.record(
                "Codex",
                &serde_json::json!({"type":"response_item","payload":{
                    "type":"function_call", "name":"exec_command", "call_id":id,
                    "arguments":{"cmd":"cargo test --password q4!"}
                }}),
            );
            transcript.record(
                "Codex",
                &serde_json::json!({"type":"response_item","payload":{
                    "type":"function_call_output", "call_id":id, "output":output
                }}),
            );
        }
        let actions: Vec<_> = transcript
            .actions
            .iter()
            .map(|a| (excerpt(&mut mask, &a.description, 320), a.outcome.as_str()))
            .collect();
        assert_eq!(
            actions,
            [
                (
                    "exec_command cargo test --password [REDACTED:secret-value]".into(),
                    "exit code 3"
                ),
                (
                    "exec_command cargo test --password [REDACTED:secret-value]".into(),
                    "exit code 7"
                ),
            ]
        );
        assert_eq!(
            mask.mask_teleport("password=q4!"),
            "password=[REDACTED:secret-value]"
        );
        let sample = format!("API_KEY=sk-{}", "s".repeat(29));
        assert_eq!(mask.mask_teleport(&sample), "API_KEY=[REDACTED:openai-key]");
        assert_eq!(mask.total(), 4);
    }

    #[test]
    fn finds_a_session_started_below_a_renamed_checkout() {
        let fixture = tempfile::tempdir().unwrap();
        // macOS keeps temporary folders under the /var link, and origins are read without links.
        let base = if cfg!(target_os = "macos") {
            fixture.path().canonicalize().unwrap()
        } else {
            fixture.path().to_path_buf()
        };
        let root = base.join("local-name");
        let nested = root.join("src");
        fs::create_dir_all(&nested).unwrap();
        git(&root, &["init"]);
        git(
            &root,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/fixture/remote-name.git",
            ],
        );
        for filter in [
            "local-name",
            "remote-name",
            "fixture/remote-name",
            root.to_str().unwrap(),
        ] {
            assert!(
                matches_project(nested.to_str().unwrap(), filter),
                "{filter}"
            );
        }
    }

    #[test]
    fn cli_and_mcp_select_the_latest_active_session_in_the_requested_project() {
        let data = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let codex = include_str!("../tests/fixtures/codex.jsonl");
        for (file, text) in [
            ("latest.jsonl", codex.replace("10:04", "18:04")),
            (
                "older.jsonl",
                codex
                    .replace("sanitized-session", "older-session")
                    .replace("10:", "12:"),
            ),
            (
                "another.jsonl",
                codex
                    .replace("sanitized-session", "another-session")
                    .replace("/project", "/another")
                    .replace("10:", "23:"),
            ),
        ] {
            fs::write(source.path().join(file), text).unwrap();
        }
        let sessions = Sessions::new(data.path().into()).unwrap();
        sessions.enable(source.path()).unwrap();
        sessions.scan(|_| true).unwrap();
        let selected = sessions
            .catalog()
            .unwrap()
            .sessions
            .into_iter()
            .find(|r| r.session == "sanitized-session")
            .unwrap();
        let cli = |args: &[&str]| {
            let mut argv = vec![
                "--data".into(),
                data.path().to_str().unwrap().into(),
                "teleport".into(),
            ];
            argv.extend(args.iter().map(|s| s.to_string()));
            let mut out = Vec::new();
            crate::cli::run(&argv, &mut out).map(|()| String::from_utf8(out).unwrap())
        };
        let text = cli(&[
            "--latest",
            "--project",
            "project",
            "--to",
            "claude",
            "--account",
            "work",
            "--json",
        ])
        .unwrap();
        let packet: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(packet["session"]["id"], selected.id);
        assert_eq!(packet["targetAccountNote"], "work");
        assert!(cli(&[&selected.id, "--to", "antigravity"])
            .unwrap()
            .contains("Launch command (preview only)"));
        for bad in [
            &["--latest", "id", "--to", "pi"][..],
            &["--to", "pi"],
            &["id", "--to", "unknown"],
            &["id", "--to"],
            &["id", "--to", "pi", "--account"],
            &["--latest", "--to", "pi", "--to", "codex"],
        ] {
            assert!(cli(bad).is_err(), "{bad:?}");
        }
        let request = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"teleport_session","arguments":{"session_id":selected.id,"target":"claude","target_account_note":"work"}
        }});
        let mut out = Vec::new();
        crate::mcp::serve(
            data.path().into(),
            std::io::Cursor::new(request.to_string()),
            &mut out,
        )
        .unwrap();
        let result: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(result["result"]["isError"], false, "{result}");
        assert!(result["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains(packet["prompt"].as_str().unwrap()));
        assert!(!data.path().join("routing.toml").exists());
    }

    #[test]
    fn includes_the_linked_local_charter_and_only_open_owner_decisions() {
        use crate::{charters::Charter, projects::Projects};
        let data = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        fs::write(
            source.path().join("chat.jsonl"),
            include_bytes!("../tests/fixtures/codex.jsonl"),
        )
        .unwrap();
        let sessions = Sessions::new(data.path().into()).unwrap();
        sessions.enable(source.path()).unwrap();
        sessions.scan(|_| true).unwrap();
        let projects = Projects::new(data.path().into()).unwrap();
        let repo = "fixture/project";
        let metadata = serde_json::json!({"name":repo,"url":"","description":"","private":true,"archived":false,"fork":false,"pushedAt":""});
        let db = projects.charter_db().unwrap();
        db.execute(
            "INSERT INTO repos VALUES(?1,?2,'tracked',0,0,0,1)",
            rusqlite::params![repo, metadata.to_string()],
        )
        .unwrap();
        let charter = Charter {
            repo: repo.into(),
            tier: "active".into(),
            goal: "Deliver the reader".into(),
            milestone: crate::charters::Milestone {
                name: "Import the archive".into(),
                ..Default::default()
            },
            questions: vec!["Confirm access with owner@example.test?".into()],
            decisions: vec![crate::charters::Decision {
                date: "2026-10-01".into(),
                text: "Closed decision".into(),
            }],
            ..Default::default()
        };
        db.execute(
            "INSERT INTO charters VALUES(?1,?2,NULL,NULL,1)",
            rusqlite::params![repo, charter.to_text()],
        )
        .unwrap();
        projects
            .propose_charter_change(
                repo,
                &crate::charters::Change {
                    goal: Some("Support exports".into()),
                    ..Default::default()
                },
                "",
                "",
                0,
            )
            .unwrap();
        let packet = build(
            &sessions,
            &Request {
                latest: true,
                session_id: None,
                project: None,
                target: Target::Codex,
                target_account_note: None,
            },
        )
        .unwrap();
        for expected in [
            repo,
            "Deliver the reader",
            "Import the archive",
            "Confirm access with [REDACTED:email]?",
            "Support exports",
        ] {
            assert!(packet.prompt.contains(expected), "missing {expected}");
        }
        assert!(!packet.prompt.contains("Closed decision"));
        assert!(!serde_json::to_string(&packet)
            .unwrap()
            .contains("owner@example"));
        assert!(!data.path().join("routing.toml").exists());

        // A matching local folder name must not export another repository's private plan.
        let checkout = tempfile::tempdir().unwrap();
        git(checkout.path(), &["init"]);
        git(
            checkout.path(),
            &[
                "remote",
                "add",
                "origin",
                "https://example.test/other/project.git",
            ],
        );
        let mut mask = Redactor::default();
        let snapshot = git_snapshot(checkout.path(), &mut mask).unwrap();
        assert!(
            project_context(data.path(), &[], "project", Some(&snapshot), &mut mask)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn continues_the_current_pi_branch_through_the_last_complete_live_record() {
        use std::io::Write;
        let data = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let path = source.path().join("pi.jsonl");
        fs::write(&path, include_str!("../tests/fixtures/pi.jsonl")).unwrap();
        let sessions = Sessions::new(data.path().into()).unwrap();
        sessions.enable(source.path()).unwrap();
        sessions.scan(|_| true).unwrap();
        let request = Request {
            session_id: Some("sanitized-pi".into()),
            latest: false,
            project: None,
            target: Target::Claude,
            target_account_note: None,
        };
        assert!(build(&sessions, &request)
            .unwrap()
            .prompt
            .contains("Bronze alternate answer."));
        let mut log = fs::OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(log, "{}", serde_json::json!({"type":"message","id":"next","parentId":"tool","timestamp":"2026-10-05T15:00:00Z","message":{"role":"user","content":"Continue the left path."}})).unwrap();
        log.write_all(br#"{"type":"message","id":"unfinished""#)
            .unwrap();
        let before = fs::read(&path).unwrap();
        let packet = build(&sessions, &request).unwrap();
        assert_eq!(packet.session.turn_count, 2);
        assert!(packet
            .session
            .last_active
            .starts_with("2026-10-05T15:00:00"));
        for expected in [
            "Continue the left path.",
            "Bronze left path",
            "read",
            "succeeded",
        ] {
            assert!(packet.prompt.contains(expected), "missing {expected}");
        }
        assert!(!packet.prompt.contains("alternate answer"));
        assert!(!packet.prompt.contains("left tool output"));
        assert!(!packet.prompt.contains("unfinished"));
        assert_eq!(before, fs::read(path).unwrap());
    }

    #[test]
    fn all_destinations_have_distinct_guidance_and_quoted_preview_only_commands() {
        let data = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let cwd = source.path().join("Alice's work");
        let cwd = cwd.to_str().unwrap();
        let claude = include_str!("../tests/fixtures/claude.jsonl").replace(
            "C:/sanitized/claude-project",
            serde_json::to_string(cwd).unwrap().trim_matches('"'),
        );
        fs::write(source.path().join("chat.jsonl"), claude).unwrap();
        let sessions = Sessions::new(data.path().into()).unwrap();
        sessions.enable(source.path()).unwrap();
        sessions.scan(|_| true).unwrap();
        for (target, binary, guidance) in [
            (Target::Claude, "claude", "CLAUDE.md"),
            (Target::Pi, "pi", "extensions"),
            (Target::Antigravity, "agy", "indicated workspace"),
            (Target::Codex, "codex", "AGENTS.md"),
        ] {
            let packet = build(
                &sessions,
                &Request {
                    session_id: None,
                    latest: true,
                    project: None,
                    target,
                    target_account_note: Some("personal".into()),
                },
            )
            .unwrap();
            assert!(packet.prompt.contains(guidance));
            assert!(packet.prompt.contains("Keep the violet archive portable."));
            assert!(!packet.prompt.contains("Alternate amber investigation"));
            assert!(!packet.prompt.contains("hidden reasoning"));
            assert!(packet
                .session
                .actions
                .iter()
                .any(|a| a.contains("result recorded")));
            assert!(packet.markdown().contains("Launch command (preview only)"));
            if cfg!(windows) {
                assert!(packet.launch_command.contains("Alice''s work"));
                assert!(packet.launch_command.ends_with(&format!("{{ {binary} }}")));
            } else {
                assert_eq!(
                    packet.launch_command,
                    format!("cd -- '{}' && {binary}", cwd.replace('\'', "'\\''"))
                );
            }
        }
    }

    #[test]
    fn antigravity_moves_planner_text_and_named_actions_without_private_trace_bodies() {
        use serde_json::json;
        let root = tempfile::tempdir().unwrap();
        let brain = root.path().join("brain");
        let logs = brain.join("fixture-session/.system_generated/logs");
        fs::create_dir_all(&logs).unwrap();
        let records = [
            json!({"type":"USER_INPUT","step_index":0,"status":"DONE","created_at":"2026-11-24T10:00:00Z","content":"Finish the report."}),
            json!({"type":"PLANNER_RESPONSE","step_index":1,"status":"DONE","created_at":"2026-11-24T10:01:00Z","tool_calls":[{"name":"run_command","args":{"CommandLine":"cargo test --token unique-test-value"}}]}),
            json!({"type":"GENERIC","step_index":2,"status":"DONE","content":"PRIVATE_TRACE_CONTENT"}),
            json!({"type":"PLANNER_RESPONSE","step_index":3,"status":"DONE","content":"The report is ready.","thinking":"PRIVATE_REASONING"}),
        ];
        fs::write(
            logs.join("transcript.jsonl"),
            records.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let sessions = Sessions::new(root.path().join("data")).unwrap();
        sessions.enable(&brain).unwrap();
        sessions.scan(|_| true).unwrap();
        let packet = build(
            &sessions,
            &Request {
                session_id: Some("fixture-session".into()),
                latest: false,
                project: None,
                target: Target::Codex,
                target_account_note: None,
            },
        )
        .unwrap();
        assert_eq!(packet.session.goals, ["Finish the report."]);
        assert_eq!(packet.session.conclusions, ["The report is ready."]);
        assert_eq!(packet.session.turn_count, 1);
        assert!(packet
            .prompt
            .contains("run_command cargo test --token [REDACTED:secret-value]"));
        for private in ["unique-test-value", "PRIVATE_TRACE", "PRIVATE_REASONING"] {
            assert!(!serde_json::to_string(&packet).unwrap().contains(private));
        }
        assert!(packet.git.is_none());
    }

    #[test]
    fn latest_skips_worker_approval_and_empty_stubs_and_native_session_prefers_parent() {
        let make = |id: &str, session: &str, kind: &str, active: &str, desc: &str| CatalogSession {
            id: id.into(),
            source: "src".into(),
            path: format!("/logs/{id}.jsonl"),
            session: session.into(),
            parent_session: None,
            harness: "Claude Code".into(),
            kind: kind.into(),
            title: desc.into(),
            title_origin: "auto".into(),
            title_masked: Default::default(),
            project: "/work/app".into(),
            started: active.into(),
            last_active: active.into(),
            description: desc.into(),
            latest_message: String::new(),
            opening_evidence: None,
            latest_evidence: None,
            passages: 1,
            fingerprint: "fp".into(),
            antigravity_metadata_digest: None,
        };
        let mut empty_stub = make("stub-1", "s-stub", "unknown", "", "");
        empty_stub.started = "2026-11-29T12:00:00Z".into();
        let mut catalog = vec![
            make(
                "cat-parent",
                "shared-id",
                "chat",
                "2026-11-29T10:00:00Z",
                "Main chat",
            ),
            make(
                "cat-worker",
                "shared-id",
                "worker",
                "2026-11-29T11:00:00Z",
                "Subagent",
            ),
            make(
                "cat-approval",
                "appr-id",
                "approval",
                "2026-11-29T11:30:00Z",
                "Check",
            ),
            empty_stub,
        ];
        let latest_request = Request {
            session_id: None,
            latest: true,
            project: None,
            target: Target::Codex,
            target_account_note: None,
        };
        let latest = select(&catalog, &latest_request).unwrap();
        assert_eq!(latest.id, "cat-parent");

        let by_native = select(
            &catalog,
            &Request {
                session_id: Some("shared-id".into()),
                latest: false,
                project: None,
                target: Target::Codex,
                target_account_note: None,
            },
        )
        .unwrap();
        assert_eq!(by_native.id, "cat-parent");

        let by_catalog = select(
            &catalog,
            &Request {
                session_id: Some("cat-worker".into()),
                latest: false,
                project: None,
                target: Target::Codex,
                target_account_note: None,
            },
        )
        .unwrap();
        assert_eq!(by_catalog.id, "cat-worker");

        let mut tied = catalog[0].clone();
        tied.id = "cat-tied".into();
        tied.last_active.clear();
        catalog.insert(0, tied);
        assert_eq!(select(&catalog, &latest_request).unwrap().id, "cat-tied");
    }
}
