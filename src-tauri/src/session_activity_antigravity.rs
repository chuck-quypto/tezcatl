use super::*;

fn usage(record: &Value) -> Option<Usage> {
    let input = record["input_tokens"].as_u64();
    let output = record["output_tokens"].as_u64();
    let cached = record["cache_read_tokens"].as_u64();
    if input.is_none() && output.is_none() {
        return None;
    }
    Some(Usage {
        input,
        cached,
        output,
        reasoning: None,
        total: input.zip(output).and_then(|(a, b)| a.checked_add(b)),
    })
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
    seen_steps: HashMap<u64, (usize, Usage)>,
    notices: Vec<String>,
    span: Span,
    calls: tools::Calls,
}

impl Projection {
    pub fn new() -> Self {
        Self {
            turns: Vec::new(),
            current: None,
            seen_steps: HashMap::new(),
            notices: Vec::new(),
            span: Span::default(),
            calls: tools::Calls::new(),
        }
    }

    fn open_turn(&mut self, id: &str, line: u64, time: Option<String>) {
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
        self.turns.push(new_turn(id, line, "in progress", time));
    }
}

impl HarnessProjection for Projection {
    fn notices(&mut self) -> &mut Vec<String> {
        &mut self.notices
    }

    fn record(&mut self, record: &Value, location: tools::Location, _session: &str) {
        if !is_antigravity_record(record) {
            notice(
                &mut self.notices,
                "Unsupported records were omitted from activity.",
            );
            return;
        }
        let timestamp = antigravity_timestamp(record).unwrap_or("");
        self.span.see(timestamp);
        let line = location.line;
        let time = at(&Value::Null, timestamp);
        let done = record["status"].as_str().is_none_or(|s| s == "DONE");
        let step_index = record["step_index"].as_u64();

        match record["type"].as_str().unwrap_or("") {
            "USER_INPUT" if done => {
                let prompt = record["content"].as_str().unwrap_or("");
                if super::catalog::is_prompt(prompt) {
                    let id = step_index
                        .map(|n| format!("step-{n}"))
                        .unwrap_or_else(|| format!("line-{line}"));
                    self.open_turn(&id, line, time);
                } else if let Some(turn) = self.current.map(|index| &mut self.turns[index]) {
                    turn.last_line = line;
                }
            }
            "PLANNER_RESPONSE" if done => {
                let Some(index) = self.current else {
                    notice(
                        &mut self.notices,
                        "Responses before the first owner prompt are excluded.",
                    );
                    return;
                };
                let turn_id = self.turns[index].id.clone();
                let turn = &mut self.turns[index];
                turn.last_line = line;

                if let Some(model) = record["model"].as_str().filter(|m| !m.is_empty()) {
                    let model = short(model);
                    if !turn.models.contains(&model) {
                        turn.models.push(model);
                    }
                }

                let tool_calls = record["tool_calls"].as_array();
                let has_tools = tool_calls.is_some_and(|calls| !calls.is_empty());
                let has_reply = record["content"]
                    .as_str()
                    .is_some_and(|text| !text.trim().is_empty());
                if !has_tools && has_reply {
                    turn.state = "completed".into();
                    turn.completed = time.clone();
                    turn.elapsed_ms = elapsed(&turn.started, &turn.completed);
                }

                if let (Some(step), Some(tokens)) = (step_index, usage(record)) {
                    if let Some((_, kept)) = self.seen_steps.get_mut(&step) {
                        if kept.output < tokens.output {
                            *kept = tokens;
                        }
                    } else if self.seen_steps.len() == MAX_RESPONSES {
                        notice(
                            &mut self.notices,
                            "Only the first 100,000 responses are included.",
                        );
                    } else {
                        self.seen_steps.insert(step, (index, tokens));
                    }
                }

                for (call_idx, call) in tool_calls.into_iter().flatten().enumerate() {
                    let name = short(call["name"].as_str().unwrap_or("unnamed"));
                    let call_id = format!("step-{}-tool-{call_idx}", step_index.unwrap_or(line));
                    self.calls.call(
                        &call_id,
                        name,
                        &turn_id,
                        time.clone(),
                        location.clone(),
                        &mut self.notices,
                    );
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
        for (index, tokens) in std::mem::take(&mut self.seen_steps).into_values() {
            let turn = &mut self.turns[index];
            match &mut turn.usage {
                Some(total) => total.add(&tokens),
                None => turn.usage = Some(tokens),
            }
            turn.usage_source = "step usage, one per response".into();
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
