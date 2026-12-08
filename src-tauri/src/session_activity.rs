use super::*;
use std::collections::{BTreeSet, HashMap};
#[path = "session_activity_antigravity.rs"]
mod antigravity;
#[path = "session_activity_claude.rs"]
mod claude;
#[path = "session_activity_tools.rs"]
mod tools;
pub use tools::{ToolCall, ToolContext};

const CACHE_VERSION: &str = "usage-tools-5";
const INDEXED_ACTIVITY: &str = "SELECT a.value FROM session_catalog c
    JOIN files f ON f.source=c.source AND f.path=c.path
    JOIN session_activity a ON a.source=c.source AND a.path=c.path AND a.fingerprint=?2||':'||f.digest
    WHERE json_extract(c.value,'$.id')=?1 AND json_extract(c.value,'$.harness')<>'Antigravity'";
const MAX_TURNS: usize = 5_000;
const MAX_RESPONSES: usize = 100_000;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub input: Option<u64>,
    pub cached: Option<u64>,
    pub output: Option<u64>,
    pub reasoning: Option<u64>,
    pub total: Option<u64>,
}
impl Usage {
    fn read(value: &Value) -> Option<Self> {
        let input = value["input_tokens"].as_u64();
        let output = value["output_tokens"].as_u64();
        let result = Self {
            input,
            output,
            cached: value["cached_input_tokens"].as_u64(),
            reasoning: value["reasoning_output_tokens"].as_u64(),
            total: input.zip(output).and_then(|(a, b)| a.checked_add(b)),
        };
        (input.is_some() || output.is_some()).then_some(result)
    }
    fn add(&mut self, other: &Self) {
        fn sum(a: Option<u64>, b: Option<u64>) -> Option<u64> {
            a.zip(b).and_then(|(a, b)| a.checked_add(b))
        }
        self.input = sum(self.input, other.input);
        self.cached = sum(self.cached, other.cached);
        self.output = sum(self.output, other.output);
        self.reasoning = sum(self.reasoning, other.reasoning);
        self.total = sum(self.total, other.total);
    }
    fn delta(&self, previous: &Self) -> Option<Self> {
        fn difference(a: Option<u64>, b: Option<u64>) -> Option<u64> {
            a.zip(b).and_then(|(a, b)| a.checked_sub(b))
        }
        let input = difference(self.input, previous.input);
        let output = difference(self.output, previous.output);
        input.zip(output)?;
        Some(Self {
            input,
            output,
            cached: difference(self.cached, previous.cached),
            reasoning: difference(self.reasoning, previous.reasoning),
            total: input.zip(output).and_then(|(a, b)| a.checked_add(b)),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityTurn {
    pub id: String,
    pub state: String,
    pub started: Option<String>,
    pub completed: Option<String>,
    pub elapsed_ms: Option<f64>,
    pub ttft_ms: Option<f64>,
    pub models: Vec<String>,
    pub usage: Option<Usage>,
    pub usage_source: String,
    pub first_line: u64,
    pub last_line: u64,
    pub tool_calls: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    pub id: String,
    pub fingerprint: String,
    pub through_bytes: u64,
    pub through_line: u64,
    pub last_timestamp: String,
    pub span_ms: Option<f64>,
    pub usage: Option<Usage>,
    pub usage_turns: usize,
    pub models: Vec<String>,
    pub turns: Vec<ActivityTurn>,
    pub notices: Vec<String>,
    pub calls: Vec<ToolCall>,
}
fn summarize_activity_turns(
    activity: Activity,
    from: Option<i64>,
    to: Option<i64>,
) -> ActivityTotal {
    let within = |turn: &ActivityTurn| {
        let time = turn
            .started
            .as_deref()
            .or(turn.completed.as_deref())
            .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
            .map(|time| time.timestamp_millis());
        match (time, from, to) {
            (_, None, None) => true,
            (Some(time), from, to) => {
                from.is_none_or(|from| time >= from) && to.is_none_or(|to| time < to)
            }
            (None, _, _) => false,
        }
    };
    let turns = activity
        .turns
        .iter()
        .filter(|turn| within(turn))
        .collect::<Vec<_>>();
    ActivityTotal {
        tokens: turns
            .iter()
            .filter_map(|turn| turn.usage.as_ref()?.total)
            .reduce(|a, b| a.saturating_add(b)),
        tool_calls: turns.iter().map(|turn| turn.tool_calls).sum(),
        id: activity.id,
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityTotal {
    pub id: String,
    pub tokens: Option<u64>,
    pub tool_calls: usize,
}
fn notice(notices: &mut Vec<String>, text: &str) {
    if notices.len() < 20 && !notices.iter().any(|n| n == text) {
        notices.push(text.into());
    }
}
fn millis(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite() && *v >= 0.0)
}
fn at(value: &Value, fallback: &str) -> Option<String> {
    value
        .as_f64()
        .and_then(|v| chrono::DateTime::from_timestamp_millis((v * 1000.0) as i64))
        .map(|t| t.to_rfc3339())
        .or_else(|| {
            chrono::DateTime::parse_from_rfc3339(fallback)
                .ok()
                .map(|t| t.to_rfc3339())
        })
}
fn short(value: &str) -> String {
    value.chars().take(256).collect()
}

// The first and last record times of a chat.
#[derive(Default)]
struct Span {
    first: Option<i64>,
    last: Option<i64>,
}
impl Span {
    fn see(&mut self, timestamp: &str) {
        if let Ok(time) = chrono::DateTime::parse_from_rfc3339(timestamp) {
            let time = time.timestamp_millis();
            self.first = Some(self.first.map_or(time, |old| old.min(time)));
            self.last = Some(self.last.map_or(time, |old| old.max(time)));
        }
    }
}
const TURN_LIMIT: &str =
    "Only the first 5,000 turns are included; totals cover this bounded projection.";
fn new_turn(id: &str, line: u64, state: &str, started: Option<String>) -> ActivityTurn {
    ActivityTurn {
        id: id.into(),
        state: state.into(),
        started,
        completed: None,
        elapsed_ms: None,
        ttft_ms: None,
        models: Vec::new(),
        usage: None,
        usage_source: "unavailable".into(),
        first_line: line,
        last_line: line,
        tool_calls: 0,
    }
}
// Each call counts toward the turn it was made in.
fn count_calls(turns: &mut [ActivityTurn], calls: &[ToolCall]) {
    let positions = turns
        .iter()
        .enumerate()
        .map(|(index, turn)| (turn.id.clone(), index))
        .collect::<HashMap<_, _>>();
    for call in calls {
        if let Some(&index) = positions.get(&call.turn_id) {
            turns[index].tool_calls += 1;
        }
    }
}

// Each harness reads its own record shapes into the same turns, usage and calls.
trait HarnessProjection {
    fn notices(&mut self) -> &mut Vec<String>;
    fn record(&mut self, record: &Value, location: tools::Location, session: &str);
    fn finish(self: Box<Self>) -> Projected;
}
struct Projected {
    turns: Vec<ActivityTurn>,
    notices: Vec<String>,
    calls: Vec<ToolCall>,
    span: Span,
}

struct Projection {
    turns: Vec<ActivityTurn>,
    positions: HashMap<String, usize>,
    responses: HashMap<String, Usage>,
    current: Option<String>,
    notices: Vec<String>,
    span: Span,
    counter: Option<Usage>,
    counter_turn: Option<usize>,
    counter_gap: BTreeSet<usize>,
    responses_since_counter: BTreeSet<usize>,
    legacy: HashMap<usize, Usage>,
    partial: BTreeSet<usize>,
    reset: BTreeSet<usize>,
    calls: tools::Calls,
}
impl Projection {
    fn new() -> Self {
        Self {
            turns: Vec::new(),
            positions: HashMap::new(),
            responses: HashMap::new(),
            current: None,
            notices: Vec::new(),
            span: Span::default(),
            counter: None,
            counter_turn: None,
            counter_gap: BTreeSet::new(),
            responses_since_counter: BTreeSet::new(),
            legacy: HashMap::new(),
            partial: BTreeSet::new(),
            reset: BTreeSet::new(),
            calls: tools::Calls::new(),
        }
    }
    fn turn(&mut self, id: &str, line: u64) -> Option<usize> {
        if let Some(&index) = self.positions.get(id) {
            self.turns[index].last_line = line;
            return Some(index);
        }
        if self.turns.len() == MAX_TURNS {
            notice(&mut self.notices, TURN_LIMIT);
            return None;
        }
        let index = self.turns.len();
        self.positions.insert(id.into(), index);
        self.turns
            .push(new_turn(id, line, "status unavailable", None));
        Some(index)
    }
}
impl HarnessProjection for Projection {
    fn notices(&mut self) -> &mut Vec<String> {
        &mut self.notices
    }
    fn finish(mut self: Box<Self>) -> Projected {
        self.finish_usage();
        Projected {
            turns: self.turns,
            notices: self.notices,
            calls: self.calls.rows,
            span: self.span,
        }
    }
    fn record(&mut self, record: &Value, location: tools::Location, session: &str) {
        let line = location.line;
        let timestamp = record["timestamp"].as_str().unwrap_or("");
        self.span.see(timestamp);
        let kind = record["type"].as_str().unwrap_or("");
        let p = &record["payload"];
        if p["thread_id"].as_str().is_some_and(|id| id != session) {
            notice(
                &mut self.notices,
                "Records explicitly attributed to other threads are excluded.",
            );
            return;
        }
        let event = p["type"].as_str().unwrap_or("");
        if let Some(index) = self.current.as_ref().and_then(|id| self.positions.get(id)) {
            self.turns[*index].last_line = line;
        }
        let tool = kind == "response_item"
            && matches!(
                event,
                "function_call"
                    | "custom_tool_call"
                    | "function_call_output"
                    | "custom_tool_call_output"
            );
        if !(matches!(kind, "turn_context" | "token_usage_record")
            || tool
            || (kind == "event_msg"
                && matches!(
                    event,
                    "task_started" | "task_complete" | "turn_aborted" | "token_count"
                )))
        {
            return;
        }
        let id = p["turn_id"]
            .as_str()
            .map(short)
            .or_else(|| self.current.clone())
            .unwrap_or_else(|| "unassigned".into());
        if kind == "turn_context" || (kind == "event_msg" && event == "task_started") {
            self.current = Some(id.clone());
        }
        let Some(index) = self.turn(&id, line) else {
            return;
        };
        if tool {
            self.calls.record(record, &id, location, &mut self.notices);
            return;
        }
        if kind == "event_msg" && event == "token_count" {
            if let Some(current) = Usage::read(&p["info"]["total_token_usage"]) {
                if self
                    .counter_turn
                    .is_some_and(|previous| index > previous + 1 || index < previous)
                    || self
                        .responses_since_counter
                        .iter()
                        .any(|&turn| turn != index)
                {
                    // The interval includes another turn without a counter. Its
                    // tokens cannot be assigned to this turn, even if some of
                    // those responses have their own canonical usage records.
                    self.counter_gap.insert(index);
                } else if let Some(previous) = &self.counter {
                    if let Some(delta) = current.delta(previous) {
                        if let Some(total) = self.legacy.get_mut(&index) {
                            total.add(&delta);
                        } else {
                            self.legacy.insert(index, delta);
                        }
                    } else {
                        self.reset.insert(index);
                    }
                } else if current.total != Some(0) {
                    self.partial.insert(index);
                }
                self.counter = Some(current);
                self.counter_turn = Some(index);
                self.responses_since_counter.clear();
            }
            return;
        }
        let turn = &mut self.turns[index];
        if kind == "turn_context" {
            if let Some(model) = p["model"].as_str() {
                let model = short(model);
                if !turn.models.contains(&model) {
                    turn.models.push(model);
                }
            }
        } else if kind == "event_msg" {
            match event {
                "task_started" => {
                    turn.state = "in progress".into();
                    turn.started = at(&p["started_at"], timestamp);
                }
                "task_complete" => {
                    turn.state = "completed".into();
                    turn.completed = at(&p["completed_at"], timestamp);
                    if p["started_at"].is_number() {
                        turn.started = at(&p["started_at"], "");
                    }
                    turn.elapsed_ms = millis(&p["duration_ms"]);
                    turn.ttft_ms = millis(&p["time_to_first_token_ms"]);
                }
                "turn_aborted" => {
                    turn.state = "interrupted".into();
                    turn.completed = at(&Value::Null, timestamp);
                }
                _ => {}
            }
        } else if let Some(usage) = Usage::read(&p["usage"]) {
            let Some(response) = p["response_id"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 256)
            else {
                notice(
                    &mut self.notices,
                    "Usage without response identity is excluded to avoid double counting.",
                );
                return;
            };
            if let Some(previous) = self.responses.get(response) {
                if previous != &usage {
                    notice(&mut self.notices, "Conflicting duplicate response usage was found; the first record is retained.");
                }
                return;
            }
            if self.responses.len() == MAX_RESPONSES {
                notice(
                    &mut self.notices,
                    "Only the first 100,000 usage records are included.",
                );
                return;
            }
            self.responses.insert(short(response), usage.clone());
            self.responses_since_counter.insert(index);
            if let Some(total) = &mut turn.usage {
                total.add(&usage);
            } else {
                turn.usage = Some(usage);
            }
            turn.usage_source = "response records".into();
        }
    }
}
impl Projection {
    fn finish_usage(&mut self) {
        self.calls.finish();
        count_calls(&mut self.turns, &self.calls.rows);
        for (index, turn) in self.turns.iter_mut().enumerate() {
            if turn.usage.is_none() && self.counter_gap.contains(&index) {
                notice(&mut self.notices, "A cumulative interval crosses turns with missing counter updates; that turn's derived usage is unavailable.");
                continue;
            }
            if turn.usage.is_none() && self.reset.contains(&index) {
                notice(&mut self.notices, "A cumulative counter reset or lost fields; usage for that legacy turn is unavailable.");
            }
            if turn.usage.is_none() && !self.reset.contains(&index) {
                if self.partial.contains(&index) {
                    notice(&mut self.notices, "The first cumulative counter establishes a baseline; earlier usage is unknown. Later deltas are partial coverage.");
                }
                if let Some(usage) = self.legacy.remove(&index) {
                    turn.usage = Some(usage);
                    turn.usage_source = if self.partial.contains(&index) {
                        "cumulative deltas (partial)"
                    } else {
                        "cumulative deltas"
                    }
                    .into();
                }
            }
        }
    }
}

impl Sessions {
    pub fn activity_context(&self, id: &str, fingerprint: &str, turn_id: &str) -> Result<Context> {
        let activity = self.activity(id)?;
        if activity.fingerprint != fingerprint {
            return Err(error(
                "Refresh activity before opening this newer source snapshot.",
            ));
        }
        let turn = activity
            .turns
            .iter()
            .find(|t| t.id == turn_id)
            .ok_or_else(|| error("This turn is not present in the activity snapshot."))?;
        let db = self.index()?;
        let (source, path) = super::catalog::locate(&db, id)?;
        let mut stmt = db.prepare("SELECT c.id,c.source,c.path,c.offset,c.length,c.line,c.digest,c.session,c.project,c.timestamp,c.role,substr(c.text,1,4096),(SELECT value FROM details WHERE id=c.id) FROM locations l JOIN chunks c ON c.rowid=l.row WHERE l.source=?1 AND l.path=?2 AND c.line BETWEEN ?3 AND ?4 AND c.role IN ('user','assistant') ORDER BY l.row LIMIT 51")?;
        let mut messages = stmt
            .query_map(
                params![source, path, turn.first_line as i64, turn.last_line as i64],
                hit_row,
            )?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let more = messages.len() > 50;
        messages.truncate(50);
        let mut warning = "Indexed user and assistant passages from this turn, up to 50 passages and 4,096 characters each.".to_owned();
        if more {
            warning.push_str(" Additional passages were omitted.");
        }
        let stale = messages
            .iter()
            .map(|hit| self.open(hit))
            .collect::<Result<Vec<_>>>()?
            .iter()
            .any(|context| context.stale);
        if stale {
            warning.push_str(" Source changed; showing retained indexed text.");
        }
        Ok(Context {
            stale,
            warning,
            messages,
        })
    }
    // Today's per-chat counts for turns that started in the period (epoch milliseconds), with the
    // tool calls made in those turns. A turn without a recorded start counts at its completion.
    // Chats without activity (other harnesses, workers, unscanned) are left out.
    pub fn activity_totals(
        &self,
        ids: &[String],
        from: Option<i64>,
        to: Option<i64>,
    ) -> Vec<ActivityTotal> {
        if ids.is_empty() {
            return Vec::new();
        }
        let Ok(db) = self.index() else {
            return Vec::new();
        };
        // On a cache hit the scanner already fingerprinted the prefix, so Today can skip the log.
        let mut cached = db.prepare(INDEXED_ACTIVITY).ok();
        ids.iter()
            .take(200)
            .filter_map(|id| {
                let value: Option<String> = cached.as_mut().and_then(|stmt| {
                    stmt.query_row(params![id, CACHE_VERSION], |row| row.get(0))
                        .ok()
                });
                value
                    .and_then(|v| serde_json::from_str(&v).ok())
                    .or_else(|| self.activity_with_db(&db, id).ok())
            })
            .map(|activity| summarize_activity_turns(activity, from, to))
            .collect()
    }

    /// Read-only cached activity totals from an already-opened index database.
    pub(crate) fn cached_activity_totals_from_db(
        db: &Connection,
        ids: &[String],
        from: Option<i64>,
        to: Option<i64>,
    ) -> Vec<ActivityTotal> {
        if ids.is_empty() {
            return Vec::new();
        }
        let Ok(mut cached) = db.prepare(INDEXED_ACTIVITY) else {
            return Vec::new();
        };
        ids.iter()
            .filter_map(|id| {
                let value: String = cached
                    .query_row(params![id, CACHE_VERSION], |row| row.get(0))
                    .ok()?;
                serde_json::from_str::<Activity>(&value).ok()
            })
            .map(|activity| summarize_activity_turns(activity, from, to))
            .collect()
    }
    pub fn activity(&self, id: &str) -> Result<Activity> {
        self.activity_with_db(&self.index()?, id)
    }
    fn activity_with_db(&self, db: &Connection, id: &str) -> Result<Activity> {
        let stored: Option<(String,String,String,i64,i64,String)> = db.prepare_cached(
            "SELECT c.source,c.path,c.value,f.offset,f.line,f.digest FROM session_catalog c JOIN files f ON f.source=c.source AND f.path=c.path WHERE json_extract(c.value,'$.id')=?1",
        )?.query_row([id],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)),
        ).optional()?;
        let (source, path, value, bytes, lines, fingerprint) =
            stored.ok_or_else(|| error("Refresh Sessions before opening activity."))?;
        let row: CatalogSession = serde_json::from_str(&value).map_err(error)?;
        let source_config = self
            .sources()?
            .into_iter()
            .find(|s| s.id == source)
            .ok_or_else(|| error("This source is no longer enabled."))?;
        let opened = self.open_source(&self.state()?, &source_config)?;
        let kind = if row.harness == "Antigravity" {
            let metadata = opened.antigravity_metadata();
            match metadata
                .as_ref()
                .and_then(|data| antigravity_meta_for(data, &row.session))
            {
                Some(meta) if !catalog::antigravity_worker(meta) => row.kind.as_str(),
                _ => "unknown",
            }
        } else {
            row.kind.as_str()
        };
        let mut projection: Box<dyn HarnessProjection> =
            match (row.harness.as_str(), kind) {
                ("Codex", "main") => Box::new(Projection::new()),
                ("Claude Code", "main") => Box::new(claude::Projection::new()),
                ("Antigravity", "main") => Box::new(antigravity::Projection::new()),
                _ => return Err(error(
                    "Activity currently supports Codex, Claude Code and Antigravity main chats.",
                )),
            };
        let file = open_transcript(&opened.directory, &path)?;
        let key = format!("{CACHE_VERSION}:{fingerprint}");
        let cached: Option<String> = db
            .query_row(
                "SELECT value FROM session_activity WHERE source=?1 AND path=?2 AND fingerprint=?3",
                params![source, path, key],
                |r| r.get(0),
            )
            .optional()?;
        let cached = cached.and_then(|v| serde_json::from_str::<Activity>(&v).ok());
        let mut reader = BufReader::new(file.take(bytes as u64));
        let mut hash = Sha256::new();
        let mut read = 0;
        let mut line = 0;
        while let Some(record) = read_line(&mut reader, &mut hash, &mut || true)? {
            read += record.length;
            line += 1;
            if cached.is_some() {
                continue;
            }
            if !record.complete || record.bytes.len() > 1_048_576 {
                notice(
                    projection.notices(),
                    "Oversized or incomplete records were omitted from activity.",
                );
                continue;
            }
            match serde_json::from_slice::<Value>(&record.bytes) {
                Ok(value) => projection.record(
                    &value,
                    tools::Location {
                        line,
                        offset: (read - record.length) as u64,
                        length: record.length as u64,
                        digest: digest(&record.bytes),
                    },
                    &row.session,
                ),
                Err(_) => notice(
                    projection.notices(),
                    "Malformed records were omitted from activity.",
                ),
            }
        }
        if read != bytes || format!("{:x}", hash.finalize()) != fingerprint {
            return Err(error(
                "Source prefix changed. Refresh Sessions before opening activity.",
            ));
        }
        if let Some(cached) = cached {
            return Ok(cached);
        }
        let projection = projection.finish();
        let mut usage: Option<Usage> = None;
        let mut models = BTreeSet::new();
        let mut usage_turns = 0;
        for turn in &projection.turns {
            models.extend(turn.models.iter().cloned());
            if let Some(tokens) = &turn.usage {
                usage_turns += 1;
                if let Some(total) = &mut usage {
                    total.add(tokens);
                } else {
                    usage = Some(tokens.clone());
                }
            }
        }
        let result = Activity {
            id: id.into(),
            fingerprint,
            through_bytes: bytes as u64,
            through_line: lines as u64,
            last_timestamp: projection
                .span
                .last
                .and_then(chrono::DateTime::from_timestamp_millis)
                .map(|t| t.to_rfc3339())
                .unwrap_or_default(),
            span_ms: projection
                .span
                .first
                .zip(projection.span.last)
                .map(|(a, b)| (b - a) as f64),
            usage,
            usage_turns,
            models: models.into_iter().collect(),
            turns: projection.turns,
            notices: projection.notices,
            calls: projection.calls,
        };
        db.execute(
            "INSERT OR REPLACE INTO session_activity VALUES(?1,?2,?3,?4)",
            params![
                source,
                path,
                key,
                serde_json::to_string(&result).map_err(error)?
            ],
        )?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cumulative_deltas_reconstruct_increasing_counters_and_reject_resets() {
        let counters = [
            (0, 0),
            (1, 3),
            (3, 1),
            (u64::MAX, 0),
            (u64::MAX, 1),
            (0, u64::MAX),
        ];
        let read = |input: u64, output: u64| {
            Usage::read(&json!({"input_tokens":input,"output_tokens":output})).unwrap()
        };
        for (old_input, old_output) in counters {
            for (input, output) in counters {
                let mut previous = read(old_input, old_output);
                let current = read(input, output);
                assert_eq!(current.total, input.checked_add(output));
                let delta = current.delta(&previous);
                if input < old_input || output < old_output {
                    assert!(delta.is_none(), "{previous:?} -> {current:?}");
                } else {
                    let delta = delta.unwrap();
                    assert_eq!(delta.input, Some(input - old_input));
                    assert_eq!(delta.output, Some(output - old_output));
                    assert_eq!(
                        delta.total,
                        (input - old_input).checked_add(output - old_output)
                    );
                    previous.add(&delta);
                    assert_eq!(previous, current);
                }
            }
        }
    }

    #[test]
    fn partial_response_counts_keep_only_fields_known_for_both_responses() {
        let mut usage =
            Usage::read(&json!({"input_tokens":8,"output_tokens":3,"cached_input_tokens":2}))
                .unwrap();
        let partial = Usage::read(&json!({"output_tokens":5,"reasoning_output_tokens":1})).unwrap();
        usage.add(&partial);
        assert_eq!(
            usage,
            Usage {
                output: Some(8),
                ..Usage::default()
            }
        );
        assert!(Usage::read(&json!({"cached_input_tokens":2})).is_none());
    }

    #[test]
    fn today_totals_use_the_id_index_on_an_existing_catalog_and_handle_mixed_cache_hits() {
        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let archive = Sessions::new(data.path().into()).unwrap();
        for path in ["warm.jsonl", "cold.jsonl"] {
            fs::write(
                root.path().join(path),
                include_bytes!("../tests/fixtures/codex.jsonl"),
            )
            .unwrap();
        }
        archive.enable(root.path()).unwrap();
        archive.scan(|_| true).unwrap();
        let rows = archive.catalog().unwrap().sessions;
        let id = |path| rows.iter().find(|row| row.path == path).unwrap().id.clone();
        let warm = id("warm.jsonl");
        let cold = id("cold.jsonl");
        archive.activity(&warm).unwrap();
        fs::remove_file(root.path().join("warm.jsonl")).unwrap();
        archive
            .index()
            .unwrap()
            .execute_batch("DROP INDEX IF EXISTS session_catalog_id")
            .unwrap();

        let archive = Sessions::new(data.path().into()).unwrap();
        let plan = super::super::tests::query_plan(
            &archive.index().unwrap(),
            INDEXED_ACTIVITY,
            params![&warm, CACHE_VERSION],
        );
        assert!(
            plan.lines()
                .any(|line| line.contains("SEARCH c ") && line.contains("session_catalog_id")),
            "{plan}"
        );
        let totals = archive.activity_totals(
            &[warm.clone(), "missing".into(), cold.clone(), warm.clone()],
            None,
            None,
        );
        assert_eq!(
            totals.into_iter().map(|row| row.id).collect::<Vec<_>>(),
            [warm.clone(), cold, warm]
        );
    }
}
