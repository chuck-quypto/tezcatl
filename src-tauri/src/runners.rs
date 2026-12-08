use crate::{
    antigravity::Antigravity,
    claude::Claude,
    codex::Codex,
    extraction::{error, Invocation, Runner},
    vault::Error,
};
use std::{path::PathBuf, sync::atomic::AtomicBool};

// The generation CLI the owner chose for a job.
pub enum SelectedRunner {
    Codex(Codex),
    Claude(Claude),
    Antigravity(Antigravity),
}
impl Runner for SelectedRunner {
    fn label(&self) -> &'static str {
        match self {
            SelectedRunner::Codex(runner) => runner.label(),
            SelectedRunner::Claude(runner) => runner.label(),
            SelectedRunner::Antigravity(runner) => runner.label(),
        }
    }
    fn run(&self, invocation: &Invocation, cancel: &AtomicBool) -> Result<String, Error> {
        match self {
            SelectedRunner::Codex(runner) => runner.run(invocation, cancel),
            SelectedRunner::Claude(runner) => runner.run(invocation, cancel),
            SelectedRunner::Antigravity(runner) => runner.run(invocation, cancel),
        }
    }
}

// Screens that predate the choice send no name and keep using Codex.
pub fn installed(name: Option<&str>, data: PathBuf) -> Result<SelectedRunner, Error> {
    match name.unwrap_or("codex") {
        "codex" => Ok(SelectedRunner::Codex(Codex::installed(data)?)),
        "claude" => Ok(SelectedRunner::Claude(Claude::installed(data)?)),
        "antigravity" => Ok(SelectedRunner::Antigravity(Antigravity::installed(data)?)),
        _ => Err(error(
            "Choose Codex, Claude Code or Antigravity to generate.",
        )),
    }
}
