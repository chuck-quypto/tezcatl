use super::*;

// Claude Code writes one response as several records sharing `message.id`, each repeating the
// usage; the latest can carry a larger output count, so each response counts once at its largest.
fn usage(value: &Value) -> Option<Usage> {
    let input = value["input_tokens"].as_u64()?;
    let created = value["cache_creation_input_tokens"].as_u64().unwrap_or(0);
    let read = value["cache_read_input_tokens"].as_u64().unwrap_or(0);
    let output = value["output_tokens"].as_u64()?;
    let input = input.checked_add(created)?.checked_add(read)?;
    Some(Usage {
        input: Some(input),
        cached: Some(read),
        output: Some(output),
        reasoning: None,
        total: input.checked_add(output),
    })
}
fn text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter(|part| part["type"] == "text")
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}
fn elapsed(start: &Option<String>, end: &Option<String>) -> Option<f64> {
    let start = chrono::DateTime::parse_from_rfc3339(start.as_deref()?).ok()?;
    let end = chrono::DateTime::parse_from_rfc3339(end.as_deref()?).ok()?;
    let ms = (end - start).num_milliseconds();
    (ms >= 0).then_some(ms as f64)
}

pub(super) struct Projection {
    turns: Vec<ActivityTurn>,
    current: Option<usize>,
    responses: HashMap<String, (usize, Usage)>,
    notices: Vec<String>,
    span: Span,
    calls: tools::Calls,
}
impl Projection {
    pub fn new() -> Self {
        Self {
            turns: Vec::new(),
            current: None,
            responses: HashMap::new(),
            notices: Vec::new(),
            span: Span::default(),
            calls: tools::Calls::new(),
        }
    }
    // An owner prompt opens a turn; tool results, meta records and wrapped local commands do not.
    fn prompt(&mut self, record: &Value, line: u64, time: Option<String>) {
        if self.turns.len() == MAX_TURNS {
            notice(&mut self.notices, TURN_LIMIT);
            self.current = None;
            return;
        }
        if let Some(previous) = self.current.map(|index| &mut self.turns[index]) {
            if previous.state == "in progress" {
                previous.state = "status unavailable".into();
            }
        }
        self.current = Some(self.turns.len());
        let id = short(record["uuid"].as_str().unwrap_or("unassigned"));
        self.turns.push(new_turn(&id, line, "in progress", time));
    }
}
impl HarnessProjection for Projection {
    fn notices(&mut self) -> &mut Vec<String> {
        &mut self.notices
    }
    fn record(&mut self, record: &Value, location: tools::Location, _session: &str) {
        let timestamp = record["timestamp"].as_str().unwrap_or("");
        self.span.see(timestamp);
        if record["isSidechain"] == true {
            notice(
                &mut self.notices,
                "Subagent (sidechain) records are excluded; their work is in their own transcripts.",
            );
            return;
        }
        let line = location.line;
        let time = at(&Value::Null, timestamp);
        let message = &record["message"];
        match record["type"].as_str().unwrap_or("") {
            "user" if record["isMeta"] != true && record["isCompactSummary"] != true => {
                for part in message["content"].as_array().into_iter().flatten() {
                    if let Some(id) = part["tool_use_id"]
                        .as_str()
                        .filter(|id| part["type"] == "tool_result" && id.len() <= 256)
                    {
                        self.calls
                            .result(id, time.clone(), location.clone(), &mut self.notices);
                    }
                }
                let prompt = text(&message["content"]);
                if prompt.trim_start().starts_with("[Request interrupted") {
                    if let Some(turn) = self.current.map(|index| &mut self.turns[index]) {
                        turn.state = "interrupted".into();
                        turn.completed = time;
                        turn.last_line = line;
                    }
                } else if super::catalog::is_prompt(&prompt) {
                    self.prompt(record, line, time);
                } else if let Some(turn) = self.current.map(|index| &mut self.turns[index]) {
                    turn.last_line = line;
                }
            }
            "assistant" => {
                let Some(index) = self.current else {
                    notice(
                        &mut self.notices,
                        "Responses before the first owner prompt are excluded.",
                    );
                    return;
                };
                let id = self.turns[index].id.clone();
                self.turns[index].last_line = line;
                let model = message["model"].as_str().unwrap_or("");
                if model == "<synthetic>" || record["isApiErrorMessage"] == true {
                    notice(
                        &mut self.notices,
                        "API error notices are excluded from models and usage.",
                    );
                    let turn = &mut self.turns[index];
                    if turn.state == "in progress" {
                        turn.state = "failed".into();
                        turn.completed = time;
                    }
                    return;
                }
                let turn = &mut self.turns[index];
                if !model.is_empty() && !turn.models.contains(&short(model)) {
                    turn.models.push(short(model));
                }
                // The scan found a stop reason on the last record of every response.
                if matches!(
                    message["stop_reason"].as_str(),
                    Some("end_turn" | "stop_sequence")
                ) {
                    turn.state = "completed".into();
                    turn.completed = time.clone();
                    turn.elapsed_ms = elapsed(&turn.started, &turn.completed);
                }
                let tokens = usage(&message["usage"]);
                let response = message["id"].as_str().filter(|id| id.len() <= 256);
                if tokens.is_some() && response.is_none() {
                    notice(
                        &mut self.notices,
                        "Usage without response identity is excluded to avoid double counting.",
                    );
                }
                if let (Some(response), Some(tokens)) = (response, tokens) {
                    if let Some((_, kept)) = self.responses.get_mut(response) {
                        if kept.output < tokens.output {
                            *kept = tokens;
                        }
                    } else if self.responses.len() == MAX_RESPONSES {
                        notice(
                            &mut self.notices,
                            "Only the first 100,000 responses are included.",
                        );
                    } else {
                        self.responses.insert(response.into(), (index, tokens));
                    }
                }
                for part in message["content"].as_array().into_iter().flatten() {
                    if let Some(call) = part["id"]
                        .as_str()
                        .filter(|call| part["type"] == "tool_use" && call.len() <= 256)
                    {
                        let name = short(part["name"].as_str().unwrap_or("unnamed"));
                        self.calls.call(
                            call,
                            name,
                            &id,
                            time.clone(),
                            location.clone(),
                            &mut self.notices,
                        );
                    }
                }
            }
            _ => {
                if let Some(turn) = self.current.map(|index| &mut self.turns[index]) {
                    turn.last_line = line;
                }
            }
        }
    }
    fn finish(mut self: Box<Self>) -> Projected {
        for (index, tokens) in std::mem::take(&mut self.responses).into_values() {
            let turn = &mut self.turns[index];
            match &mut turn.usage {
                Some(total) => total.add(&tokens),
                None => turn.usage = Some(tokens),
            }
            turn.usage_source = "message usage, one per response".into();
        }
        self.calls.finish();
        count_calls(&mut self.turns, &self.calls.rows);
        Projected {
            turns: self.turns,
            notices: self.notices,
            calls: self.calls.rows,
            span: self.span,
        }
    }
}
