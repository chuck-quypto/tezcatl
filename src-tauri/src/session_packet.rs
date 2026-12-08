use super::*;
use serde::de::DeserializeOwned;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffMessage {
    pub evidence: Hit,
    pub phase: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffSource {
    pub catalog_id: String,
    pub title: String,
    pub source: String,
    pub path: String,
    pub session: String,
    pub project: String,
    pub through_bytes: u64,
    pub through_line: u64,
    pub prefix_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    antigravity_metadata_digest: Option<String>,
    pub last_timestamp: String,
    pub messages: Vec<HandoffMessage>,
    pub notices: Vec<String>,
    #[serde(default)]
    pub coverage_gaps: usize,
    #[serde(default)]
    pub masked: crate::redaction::Masked,
}

impl HandoffSource {
    pub(crate) fn generation_id(prompt: &str, sources: &[Self]) -> String {
        let mut hash = Sha256::new();
        hash.update(prompt.as_bytes());
        for revision in sources
            .iter()
            .filter_map(|source| source.antigravity_metadata_digest.as_deref())
        {
            hash.update(revision.as_bytes());
        }
        format!("{:x}", hash.finalize())
    }
}

/// Internal experiment boundary, never accepted as a renderer-supplied file path.
pub struct HandoffCutoff {
    pub bytes: u64,
    pub line: u64,
    pub hash: String,
}

#[derive(Deserialize, Default)]
struct Header {
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    payload: PayloadHeader,
}
#[derive(Deserialize, Default)]
struct PayloadHeader {
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    role: String,
    #[serde(default)]
    author: String,
}
fn selected_message(header: &Header) -> bool {
    header.kind == "response_item"
        && ((header.payload.kind == "message"
            && ["user", "assistant"].contains(&header.payload.role.as_str()))
            || (header.payload.kind == "agent_message"
                && ["", "user", "assistant"].contains(&header.payload.author.as_str())))
}
fn excluded_record(header: &Header) -> bool {
    matches!(
        header.kind.as_str(),
        "session_meta"
            | "turn_context"
            | "event_msg"
            | "compacted"
            | "world_state"
            | "inter_agent_communication_metadata"
            | "token_usage_record"
    ) || (header.kind == "response_item"
        && (matches!(
            header.payload.kind.as_str(),
            "reasoning"
                | "function_call"
                | "custom_tool_call"
                | "tool_search_call"
                | "tool_search_output"
                | "function_call_output"
                | "custom_tool_call_output"
                | "agent_message"
        ) || (header.payload.kind == "message"
            && ["system", "developer", "tool"].contains(&header.payload.role.as_str()))))
}

// Reads each complete record of the frozen prefix and confirms it still matches the indexed snapshot.
pub(super) fn scan_prefix(
    file: &mut fs::File,
    bytes: u64,
    line: u64,
    expected: &str,
    mut each: impl FnMut(u64, &Record) -> Result<()>,
) -> Result<()> {
    file.seek(SeekFrom::Start(0))?;
    let mut reader = BufReader::new(file.take(bytes));
    let mut hash = Sha256::new();
    let (mut offset, mut lines) = (0u64, 0u64);
    while let Some(record) = read_line(&mut reader, &mut hash, &mut || true)? {
        lines += 1;
        if !record.complete {
            return Err(error(
                "The recorded cutoff is not a complete record boundary.",
            ));
        }
        each(offset, &record)?;
        offset += record.length as u64;
    }
    if lines != line || offset != bytes || format!("{:x}", hash.finalize()) != expected {
        return Err(error(
            "Selected session changed or its recorded cutoff is invalid.",
        ));
    }
    Ok(())
}
// Large records are streamed into a header-only parser, never retained.
fn header<H: DeserializeOwned>(
    inspect: &mut fs::File,
    offset: u64,
    record: &Record,
) -> Result<std::result::Result<H, serde_json::Error>> {
    Ok(if record.length > 1_048_576 {
        inspect.seek(SeekFrom::Start(offset))?;
        serde_json::from_reader((&mut *inspect).take(record.length as u64))
    } else {
        serde_json::from_slice(&record.bytes)
    })
}

// Inspect every complete raw record, including records the index skipped.
fn codex_coverage(
    file: &mut fs::File,
    inspect: &mut fs::File,
    snapshot: (u64, u64, &str),
    seen: &HashSet<i64>,
    messages: usize,
) -> Result<(Vec<String>, usize)> {
    let mut notices = vec!["Selected indexed user/assistant text only; tool bodies, worker communications, reasoning, images and duplicate event summaries are excluded. This does not reconstruct model context.".into()];
    let (mut malformed, mut unsupported, mut oversized, mut nontext) =
        (0usize, 0usize, 0usize, 0usize);
    let mut empty_messages = 0;
    let (bytes, line, expected) = snapshot;
    scan_prefix(file, bytes, line, expected, |offset, record| {
        match header::<Header>(inspect, offset, record)? {
            Err(_) => malformed += 1,
            Ok(h) if selected_message(&h) => {
                if record.length > 1_048_576 {
                    oversized += 1;
                } else {
                    let value: Value = serde_json::from_slice(&record.bytes).map_err(error)?;
                    let content = &value["payload"]["content"];
                    if content.as_array().is_some_and(|parts| {
                        parts.iter().any(|p| {
                            !matches!(
                                p["type"].as_str(),
                                Some(
                                    "text" | "input_text" | "output_text" | "input_image" | "image"
                                )
                            )
                        })
                    }) {
                        unsupported += 1;
                    }
                    if message(&value, false, false).is_some() && !seen.contains(&(offset as i64)) {
                        unsupported += 1;
                    }
                    if message(&value, false, false).is_none() {
                        empty_messages += 1;
                    }
                }
            }
            Ok(h) if excluded_record(&h) => nontext += 1,
            Ok(_) => unsupported += 1,
        }
        Ok(())
    })?;
    let coverage_gaps = malformed + unsupported + oversized;
    notices.push(format!("Coverage: {messages} text messages; {nontext} excluded records; {malformed} malformed, {unsupported} unsupported or unindexed, {oversized} oversized message records."));
    if empty_messages > 0 {
        notices.push(format!("{empty_messages} user/assistant message records contain no supported text and contribute no message text."));
    }
    Ok((notices, coverage_gaps))
}

// Claude Code archives are trees: rewinds and edits leave abandoned branches, and subagents can
// write sidechains. Generation reads only the current branch, walked from the last main-chain
// record back to the root, across compaction boundaries.
#[derive(Deserialize, Default)]
struct ClaudeHeader {
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    uuid: Option<String>,
    #[serde(default, rename = "parentUuid")]
    parent: Option<String>,
    #[serde(default, rename = "logicalParentUuid")]
    logical_parent: Option<String>,
    #[serde(default, rename = "isSidechain")]
    sidechain: bool,
    #[serde(default)]
    message: ClaudeMessageHeader,
}
#[derive(Deserialize, Default)]
struct ClaudeMessageHeader {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    content: Option<ClaudeContent>,
}
// Only the shape of an oversized record's content: whether it carries any text.
#[derive(Deserialize)]
#[serde(untagged)]
enum ClaudeContent {
    // Tried first: anything else (a plain string) is text.
    Parts(Vec<ClaudePart>),
    Text(serde::de::IgnoredAny),
}
#[derive(Deserialize)]
struct ClaudePart {
    #[serde(default, rename = "type")]
    kind: String,
}
struct ClaudeRecord {
    offset: i64,
    uuid: Option<String>,
    // The response a split assistant record belongs to.
    response: Option<String>,
    sidechain: bool,
    text: bool,
    oversized: bool,
    unsupported: bool,
}
pub(super) struct ClaudeBranch {
    text_offsets: HashSet<i64>,
    other_branches: usize,
    sidechain: usize,
    excluded: usize,
    malformed: usize,
    oversized: usize,
    unsupported: usize,
}
impl ClaudeBranch {
    fn coverage(&self, messages: usize) -> (Vec<String>, usize) {
        let unindexed = self.text_offsets.len().saturating_sub(messages);
        let gaps = self.malformed + self.oversized + self.unsupported + unindexed;
        (vec![
            "Selected the chat's current branch: indexed user and assistant text only. Tool calls and results, thinking, images, API error notices, subagent (sidechain), meta and command records and abandoned branches are excluded. This does not reconstruct model context.".into(),
            format!("Coverage: {messages} text messages on the current branch; {} text records on other branches and {} sidechain records excluded; {} other records excluded; {} malformed, {} oversized, {} unsupported and {unindexed} unindexed message records.", self.other_branches, self.sidechain, self.excluded, self.malformed, self.oversized, self.unsupported),
        ], gaps)
    }
}
pub(super) fn claude_branch(
    file: &mut fs::File,
    inspect: &mut fs::File,
    snapshot: (u64, u64, &str),
    allow_worker: bool,
    mut current_record: impl FnMut(i64),
) -> Result<ClaudeBranch> {
    let mut parents = HashMap::new();
    let mut tip = None;
    let mut worker_tip = None;
    let mut records = Vec::new();
    let mut malformed = 0;
    let (bytes, line, expected) = snapshot;
    scan_prefix(file, bytes, line, expected, |offset, record| {
        let Ok(header) = header::<ClaudeHeader>(inspect, offset, record)? else {
            malformed += 1;
            return Ok(());
        };
        let message = matches!(header.kind.as_str(), "user" | "assistant");
        // Queued owner prompts are attachments; other attachments carry no generation text.
        let attachment = header.kind == "attachment" && record.length <= 1_048_576;
        let oversized = message && record.length > 1_048_576;
        let (text, unsupported) = if oversized {
            let text = match &header.message.content {
                Some(ClaudeContent::Text(_)) => true,
                Some(ClaudeContent::Parts(parts)) => parts.iter().any(|part| part.kind == "text"),
                None => false,
            };
            (text, false)
        } else if message || attachment {
            let value = serde_json::from_slice::<Value>(&record.bytes).unwrap_or(Value::Null);
            let text = claude_generation_text(&value).is_some();
            (text, text && unsupported_claude_content(&value))
        } else {
            (false, false)
        };
        if let Some(uuid) = header.uuid.clone() {
            parents.insert(uuid.clone(), header.parent.or(header.logical_parent));
            if message || text {
                if !header.sidechain {
                    tip = Some(uuid);
                } else if allow_worker {
                    worker_tip = Some(uuid);
                }
            }
        }
        records.push(ClaudeRecord {
            offset: offset as i64,
            uuid: header.uuid,
            response: header.message.id,
            sidechain: header.sidechain,
            text,
            oversized: oversized && text,
            unsupported,
        });
        Ok(())
    })?;
    let mut branch = HashSet::new();
    // A separately indexed worker archive can consist entirely of sidechain records.
    let worker = tip.is_none() && worker_tip.is_some();
    let mut next = tip.or(worker_tip);
    let unthreaded = next.is_none();
    while let Some(uuid) = next.filter(|uuid| branch.insert(uuid.clone())) {
        next = parents.get(&uuid).cloned().flatten();
    }
    // Records of one response belong together even if they do not form a single chain.
    let responses = records
        .iter()
        .filter(|record| {
            record
                .uuid
                .as_ref()
                .is_some_and(|uuid| branch.contains(uuid))
        })
        .filter_map(|record| record.response.clone())
        .collect::<HashSet<_>>();
    let mut result = ClaudeBranch {
        text_offsets: HashSet::new(),
        other_branches: 0,
        sidechain: 0,
        excluded: 0,
        malformed,
        oversized: 0,
        unsupported: 0,
    };
    for record in records {
        let current = record
            .uuid
            .as_ref()
            .is_some_and(|uuid| branch.contains(uuid))
            || record
                .response
                .as_ref()
                .is_some_and(|id| responses.contains(id));
        if (current || unthreaded) && record.sidechain == worker {
            current_record(record.offset);
        }
        if record.sidechain {
            result.sidechain += 1;
        } else if record.text && current {
            result.oversized += usize::from(record.oversized);
            result.unsupported += usize::from(record.unsupported);
            if !record.oversized {
                result.text_offsets.insert(record.offset);
            }
        } else if record.text {
            result.other_branches += 1;
        } else {
            result.excluded += 1;
        }
    }
    Ok(result)
}

fn antigravity_coverage(
    file: &mut fs::File,
    snapshot: (u64, u64, &str),
    seen: &HashSet<i64>,
    messages: usize,
) -> Result<(Vec<String>, usize)> {
    let mut notices = vec!["Selected indexed Antigravity user and assistant text only; tool calls, system messages, thinking and generic trace records are excluded. This does not reconstruct model context.".into()];
    let (mut malformed, mut unsupported, mut oversized, mut nontext) =
        (0usize, 0usize, 0usize, 0usize);
    let (bytes, line, expected) = snapshot;
    scan_prefix(file, bytes, line, expected, |offset, record| {
        // Large records can put unbounded strings in header fields too.
        if record.length > 1_048_576 {
            oversized += 1;
            return Ok(());
        }
        let Ok(value) = serde_json::from_slice::<Value>(&record.bytes) else {
            malformed += 1;
            return Ok(());
        };
        match message(&value, false, true) {
            Some(_) if seen.contains(&(offset as i64)) => {}
            None if is_antigravity_record(&value) => nontext += 1,
            _ => unsupported += 1,
        }
        Ok(())
    })?;
    let coverage_gaps = malformed + unsupported + oversized;
    notices.push(format!("Coverage: {messages} text messages; {nontext} excluded records; {malformed} malformed, {unsupported} unsupported or unindexed, {oversized} oversized records."));
    Ok((notices, coverage_gaps))
}

// What a chat contributes: every indexed Codex/Antigravity message, or a Claude Code chat's current branch.
enum Reading {
    Codex,
    Antigravity,
    Claude(ClaudeBranch),
}
impl Reading {
    fn includes(&self, offset: i64) -> bool {
        match self {
            Reading::Codex | Reading::Antigravity => true,
            Reading::Claude(branch) => branch.text_offsets.contains(&offset),
        }
    }
    fn message(&self, record: &Value) -> Option<(String, String)> {
        match self {
            Reading::Codex => message(record, false, false),
            Reading::Antigravity => message(record, false, true),
            Reading::Claude(_) => claude_generation_text(record).map(|text| {
                let role = if claude_queued_prompt(record).is_some() {
                    "user"
                } else {
                    record["message"]["role"].as_str().unwrap_or("")
                };
                (role.to_owned(), text)
            }),
        }
    }
}

fn prefix_hash(file: &mut fs::File, bytes: u64) -> Result<String> {
    file.seek(SeekFrom::Start(0))?;
    let mut hash = Sha256::new();
    let read = std::io::copy(&mut file.take(bytes), &mut hash)?;
    if read != bytes {
        return Err(error(
            "The selected session was shortened. Scan and preview it again.",
        ));
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn verify_antigravity_metadata(opened: &OpenSource, path: &str, expected: &str) -> Result<()> {
    let changed =
        || error("Antigravity session classification could not be verified. Preview it again.");
    let metadata = opened.antigravity_metadata().ok_or_else(changed)?;
    let meta = antigravity_session_id(opened.directory.path(), path)
        .and_then(|id| antigravity_meta_for(&metadata, &id))
        .ok_or_else(changed)?;
    if antigravity_metadata_digest(meta)? != expected || catalog::antigravity_worker(meta) {
        return Err(error(
            "Antigravity session metadata changed. Preview it again.",
        ));
    }
    Ok(())
}

impl Sessions {
    pub fn verify_handoff_source(&self, snapshot: &HandoffSource) -> Result<bool> {
        let source = self
            .sources()?
            .into_iter()
            .find(|s| s.id == snapshot.source)
            .ok_or_else(|| error("This session source is no longer enabled."))?;
        let opened = self.open_source(&self.state()?, &source)?;
        let mut file = open_transcript(&opened.directory, &snapshot.path)?;
        if prefix_hash(&mut file, snapshot.through_bytes)? != snapshot.prefix_hash {
            return Err(error(
                "Selected session content changed. Scan and preview it again.",
            ));
        }
        if let Some(expected) = &snapshot.antigravity_metadata_digest {
            verify_antigravity_metadata(&opened, &snapshot.path, expected)?;
        } else if snapshot.messages.iter().any(|message| {
            message
                .evidence
                .identity
                .as_ref()
                .is_some_and(|identity| identity.harness == "Antigravity")
        }) {
            return Err(error("Review this Antigravity session in a new preview."));
        }
        Ok(file.metadata()?.len() > snapshot.through_bytes)
    }

    pub fn handoff_quote(&self, message: &Hit, quote: &str) -> Result<Hit> {
        if !message.text.contains(quote) {
            return Err(error("Evidence quote is absent from the selected message."));
        }
        let db = self.searchable_index()?;
        // Prefer its containing chunk for nearby context. A boundary-spanning quote
        // uses the first chunk identity and is verified against the complete record.
        let mut hit = db
            .query_row(
                "SELECT c.id,c.source,c.path,c.offset,c.length,c.line,c.digest,c.session,c.project,
                        c.timestamp,c.role,substr(c.text,1,4096),(SELECT value FROM details WHERE id=c.id)
                 FROM locations l JOIN chunks c ON c.rowid=l.row
                 WHERE l.source=?1 AND l.path=?2 AND c.offset=?3 AND c.digest=?4
                   AND l.source IN (SELECT id FROM source_state.sources)
                 ORDER BY (instr(c.text,?5)>0) DESC,c.rowid LIMIT 1",
                params![message.source, message.path, message.offset, message.digest, quote],
                hit_row,
            )
            .map_err(|_| error("The selected message is no longer indexed."))?;
        hit.text = quote.into();
        Ok(hit)
    }

    pub fn handoff_source(&self, id: &str) -> Result<HandoffSource> {
        self.handoff_source_at(id, None)
    }
    pub fn handoff_source_at(
        &self,
        id: &str,
        cutoff: Option<&HandoffCutoff>,
    ) -> Result<HandoffSource> {
        let db = self.index()?;
        let row = self
            .catalog()?
            .sessions
            .into_iter()
            .find(|row| row.id == id)
            .ok_or_else(|| error("This session is no longer in the catalog. Refresh Sessions."))?;
        let source = self
            .sources()?
            .into_iter()
            .find(|s| s.id == row.source)
            .ok_or_else(|| error("This session source is no longer enabled."))?;
        let opened = self.open_source(&self.state()?, &source)?;
        if !matches!(
            row.harness.as_str(),
            "Codex" | "Claude Code" | "Antigravity"
        ) || row.kind != "main"
        {
            return Err(error("Generated handoffs currently support Codex, Claude Code and Antigravity main chats. Other logs can still supply a manual handoff."));
        }
        if row.harness == "Antigravity" {
            let expected = row.antigravity_metadata_digest.as_deref().ok_or_else(|| {
                error("Antigravity session classification could not be verified. Preview it again.")
            })?;
            verify_antigravity_metadata(&opened, &row.path, expected)?;
        }
        let mut file = open_transcript(&opened.directory, &row.path)?;
        let (bytes, line, expected): (i64, i64, String) = db.query_row(
            "SELECT offset,line,digest FROM files WHERE source=?1 AND path=?2",
            params![row.source, row.path],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let indexed_bytes: u64 = bytes.try_into().map_err(error)?;
        let indexed_line: u64 = line.try_into().map_err(error)?;
        let (bytes, line, expected) = match cutoff {
            Some(c) if c.bytes <= indexed_bytes && c.line <= indexed_line => {
                (c.bytes, c.line, c.hash.clone())
            }
            Some(_) => {
                return Err(error(
                    "The recorded cutoff is beyond the indexed snapshot. Scan first.",
                ))
            }
            None => (indexed_bytes, indexed_line, expected),
        };
        if prefix_hash(&mut file, bytes)? != expected {
            return Err(error(
                "Selected session content changed. Scan and preview it again.",
            ));
        }
        let mut inspect = open_transcript(&opened.directory, &row.path)?;
        let reading = if row.harness == "Claude Code" {
            Reading::Claude(claude_branch(
                &mut file,
                &mut inspect,
                (bytes, line, &expected),
                false,
                |_| {},
            )?)
        } else if row.harness == "Antigravity" {
            Reading::Antigravity
        } else {
            Reading::Codex
        };
        let mut statement = db.prepare("SELECT c.id,c.source,c.path,c.offset,c.length,c.line,c.digest,c.session,c.project,c.timestamp,c.role,substr(c.text,1,4096),(SELECT value FROM details WHERE id=c.id) FROM locations l JOIN chunks c ON c.rowid=l.row WHERE l.source=?1 AND l.path=?2 AND c.role IN ('user','assistant') ORDER BY c.offset,c.rowid")?;
        let rows = statement.query_map(params![row.source, row.path], hit_row)?;
        let mut seen = HashSet::new();
        let mut messages = Vec::new();
        let mut text_bytes = 0;
        let mut redactor = crate::redaction::Redactor::default();
        // The catalog may already have clipped a long ID. Never send a partial opaque value.
        let session = if row.session.chars().nth(255).is_some() {
            String::new()
        } else {
            redactor.mask(&row.session)
        };
        for hit in rows {
            let mut hit = hit?;
            if hit.offset >= 0 && hit.offset as u64 >= bytes {
                continue;
            }
            if !reading.includes(hit.offset) || !seen.insert(hit.offset) {
                continue;
            }
            if hit.offset < 0
                || hit.length <= 0
                || hit.length > 1_048_576
                || hit.offset as u64 + hit.length as u64 > bytes
            {
                return Err(error(
                    "Indexed message is outside the selected snapshot. Scan and preview again.",
                ));
            }
            file.seek(SeekFrom::Start(hit.offset as u64))?;
            let mut raw = vec![0; hit.length as usize];
            file.read_exact(&mut raw)?;
            if digest(&raw) != hit.digest {
                return Err(error(
                    "Selected message changed. Scan and preview it again.",
                ));
            }
            let record: Value = serde_json::from_slice(&raw).map_err(error)?;
            let (role, text) = reading
                .message(&record)
                .ok_or_else(|| error("Selected message format is unsupported."))?;
            if role != hit.role {
                return Err(error("Selected message role changed."));
            }
            text_bytes += text.len();
            if text_bytes > 393_216 {
                return Err(error("Handoff input exceeds 384 KiB. Select fewer sessions or a smaller explicit range."));
            }
            hit.text = redactor.mask(&text);
            hit.session.clone_from(&session);
            let timestamp = if matches!(reading, Reading::Antigravity) {
                antigravity_timestamp(&record)
            } else {
                record["timestamp"]
                    .as_str()
                    .or_else(|| record["created_at"].as_str())
            };
            hit.timestamp = timestamp
                .filter(|stamp| {
                    stamp.len() <= 128 && chrono::DateTime::parse_from_rfc3339(stamp).is_ok()
                })
                .unwrap_or_default()
                .into();
            let phase = match (&reading, record["payload"]["phase"].as_str()) {
                (Reading::Codex, Some(phase @ ("commentary" | "final_answer"))) => phase.into(),
                _ => String::new(),
            };
            messages.push(HandoffMessage {
                evidence: hit,
                phase,
            });
        }
        if messages.is_empty() {
            return Err(error(
                "This session has no indexed user or assistant messages. Scan it first.",
            ));
        }
        let (mut notices, coverage_gaps) = match &reading {
            Reading::Claude(branch) => branch.coverage(messages.len()),
            Reading::Antigravity => {
                antigravity_coverage(&mut file, (bytes, line, &expected), &seen, messages.len())?
            }
            Reading::Codex => codex_coverage(
                &mut file,
                &mut inspect,
                (bytes, line, &expected),
                &seen,
                messages.len(),
            )?,
        };
        if coverage_gaps > 0 {
            notices.push("Generation is blocked by coverage gaps. Fix the input or narrow its recorded range before generating.".into());
        }
        let project = redactor.mask(&row.project);
        let mut masked = redactor.into_counts();
        crate::redaction::merge(&mut masked, &row.title_masked);
        notices.extend(crate::redaction::notice(&masked));
        if file.metadata()?.len() > bytes {
            notices.push("New or incomplete data exists after this indexed snapshot. Scan and preview again to include it.".into());
        }
        Ok(HandoffSource {
            catalog_id: row.id,
            title: row.title,
            source: row.source,
            path: row.path,
            session,
            project,
            through_bytes: bytes,
            through_line: line,
            prefix_hash: expected,
            antigravity_metadata_digest: row.antigravity_metadata_digest,
            last_timestamp: messages.last().unwrap().evidence.timestamp.clone(),
            messages,
            notices,
            coverage_gaps,
            masked,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{digest, scan_prefix};
    use std::io::Write;

    #[test]
    fn a_frozen_prefix_requires_a_complete_record_exact_line_count_and_hash() {
        let log = "{\"text\":\"月\"}\r\n{}\n".as_bytes();
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(log).unwrap();
        let mut scan = |bytes: usize, lines: u64, hash: &str| {
            scan_prefix(&mut file, bytes as u64, lines, hash, |_, _| Ok(()))
        };
        for end in 0..=log.len() {
            let prefix = &log[..end];
            let lines = prefix.iter().filter(|&&byte| byte == b'\n').count() as u64;
            let result = scan(end, lines, &digest(prefix));
            if prefix.is_empty() || prefix.ends_with(b"\n") {
                result.unwrap();
            } else {
                let error = result.unwrap_err();
                assert!(
                    error.message.contains("complete record boundary"),
                    "byte {end}: {error:?}"
                );
            }
        }
        assert!(scan(log.len(), 1, &digest(log)).is_err());
        assert!(scan(log.len(), 2, &digest(b"{}\n{}\n")).is_err());
    }
}
