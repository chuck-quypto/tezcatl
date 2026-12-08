use super::*;

const MAX_CALLS: usize = 20_000;
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Location {
    pub line: u64,
    pub offset: u64,
    pub length: u64,
    pub digest: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub category: String,
    pub turn_id: String,
    pub started: Option<String>,
    pub completed: Option<String>,
    pub elapsed_ms: Option<f64>,
    pub call: Location,
    pub result: Option<Location>,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolContext {
    pub name: String,
    pub call_line: u64,
    pub result_line: Option<u64>,
    pub call: String,
    pub result: Option<String>,
    pub warning: String,
}
pub(super) struct Calls {
    pub rows: Vec<ToolCall>,
    positions: HashMap<String, usize>,
    results: HashMap<String, (Option<String>, Location)>,
}
fn category(name: &str) -> &'static str {
    match name {
        "exec" | "functions.exec" => "Orchestration",
        "exec_command" | "functions.exec_command" | "functions.write_stdin" | "write_stdin" => {
            "Terminal"
        }
        "apply_patch" | "functions.apply_patch" => "File changes",
        "request_user_input"
        | "request_user_input_async"
        | "functions.request_user_input"
        | "functions.request_user_input_async" => "User input",
        // Claude Code built-in tools.
        "Bash" | "BashOutput" | "KillShell" | "PowerShell" => "Terminal",
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => "File changes",
        "Read" | "Grep" | "Glob" | "LS" | "NotebookRead" => "Context",
        "WebFetch" | "WebSearch" => "Web",
        "Task" | "Agent" | "SendMessage" => "Agent coordination",
        "AskUserQuestion" => "User input",
        "TodoWrite" | "ExitPlanMode" => "Orchestration",
        // Antigravity built-in tools.
        "run_command" | "manage_task" => "Terminal",
        "write_file"
        | "edit_file"
        | "write_to_file"
        | "replace_file_content"
        | "multi_replace_file_content" => "File changes",
        "read_file" | "view_file" | "list_dir" | "find_by_name" | "grep_search" => "Context",
        "search_web" | "read_url_content" => "Web",
        "invoke_subagent" | "define_subagent" | "send_message" | "manage_subagents" | "swarm" => {
            "Agent coordination"
        }
        "ask_question" => "User input",
        "update_steps" | "schedule" => "Orchestration",
        _ if name.starts_with("collaboration.") => "Agent coordination",
        _ if name.starts_with("notes.") || name.starts_with("history.") => "Context",
        _ if name.starts_with("web.") || name.starts_with("web__") => "Web",
        _ => "Other",
    }
}
impl Calls {
    pub fn new() -> Self {
        Self {
            rows: Vec::new(),
            positions: HashMap::new(),
            results: HashMap::new(),
        }
    }
    pub fn record(
        &mut self,
        record: &Value,
        turn: &str,
        location: Location,
        notices: &mut Vec<String>,
    ) {
        let p = &record["payload"];
        let Some(id) = p["call_id"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 256)
        else {
            notice(
                notices,
                "Tool records without a usable call identity were omitted.",
            );
            return;
        };
        let time = at(&Value::Null, record["timestamp"].as_str().unwrap_or(""));
        if matches!(
            p["type"].as_str(),
            Some("function_call_output" | "custom_tool_call_output")
        ) {
            self.result(id, time, location, notices);
        } else {
            let name = short(p["name"].as_str().unwrap_or("unnamed"));
            let name = p["namespace"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map_or_else(|| name.clone(), |ns| format!("{}.{name}", short(ns)));
            self.call(id, name, turn, time, location, notices);
        }
    }
    pub fn call(
        &mut self,
        id: &str,
        name: String,
        turn: &str,
        time: Option<String>,
        location: Location,
        notices: &mut Vec<String>,
    ) {
        if self.positions.contains_key(id) {
            return;
        }
        if self.rows.len() == MAX_CALLS {
            notice(
                notices,
                "Only the first 20,000 calls are included; counts cover this bounded projection.",
            );
            return;
        }
        self.positions.insert(id.into(), self.rows.len());
        self.rows.push(ToolCall {
            id: id.into(),
            category: category(&name).into(),
            name,
            turn_id: turn.into(),
            started: time,
            completed: None,
            elapsed_ms: None,
            call: location,
            result: None,
        });
    }
    pub fn result(
        &mut self,
        id: &str,
        time: Option<String>,
        location: Location,
        notices: &mut Vec<String>,
    ) {
        if self.results.len() == MAX_CALLS {
            notice(notices, "Only the first 20,000 tool results are included.");
            return;
        }
        self.results.entry(id.into()).or_insert((time, location));
    }
    pub fn finish(&mut self) {
        for call in &mut self.rows {
            if let Some((time, location)) = self.results.remove(&call.id) {
                call.completed = time;
                call.elapsed_ms =
                    call.started
                        .as_ref()
                        .zip(call.completed.as_ref())
                        .and_then(|(start, end)| {
                            let start = chrono::DateTime::parse_from_rfc3339(start).ok()?;
                            let end = chrono::DateTime::parse_from_rfc3339(end).ok()?;
                            let ms = (end - start).num_milliseconds();
                            (ms >= 0).then_some(ms as f64)
                        });
                call.result = Some(location);
            }
        }
    }
}

impl Sessions {
    pub fn activity_call_context(
        &self,
        id: &str,
        fingerprint: &str,
        call_id: &str,
    ) -> Result<ToolContext> {
        let activity = self.activity(id)?;
        if activity.fingerprint != fingerprint {
            return Err(error(
                "Refresh activity before opening this newer source snapshot.",
            ));
        }
        let call = activity
            .calls
            .iter()
            .find(|call| call.id == call_id)
            .ok_or_else(|| error("This call is not present in the activity snapshot."))?;
        let db = self.index()?;
        let (source, path) = crate::sessions::catalog::locate(&db, id)?;
        let source = self
            .sources()?
            .into_iter()
            .find(|s| s.id == source)
            .ok_or_else(|| error("Source is no longer enabled."))?;
        let opened = self.open_source(&self.state()?, &source)?;
        let mut file = open_transcript(&opened.directory, &path)?;
        let mut read = |location: &Location| -> Result<String> {
            file.seek(SeekFrom::Start(location.offset))?;
            let mut bytes = Vec::new();
            (&mut file)
                .take(location.length.min(1_048_576))
                .read_to_end(&mut bytes)?;
            if bytes.len() as u64 != location.length || digest(&bytes) != location.digest {
                return Err(error("Source call changed. Refresh Sessions and activity."));
            }
            let record: Value = serde_json::from_slice(&bytes).map_err(error)?;
            Ok(serde_json::to_string_pretty(&record)
                .map_err(error)?
                .chars()
                .take(8192)
                .collect())
        };
        Ok(ToolContext { name:call.name.clone(), call_line:call.call.line, result_line:call.result.as_ref().map(|r|r.line), call:read(&call.call)?, result:call.result.as_ref().map(read).transpose()?, warning:"Verified source records, limited to the first 8,192 characters each. A recorded result does not by itself establish tool success.".into() })
    }
}
