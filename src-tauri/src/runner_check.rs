// Version and option checks shared by the generation CLIs, so routine updates keep working
// without a Tezcatl release while anything the restrictions rely on stays required.
use crate::{extraction::error, vault::Error};
use serde::Serialize;
use std::{collections::HashSet, fs, path::PathBuf};

pub type Version = (u64, u64, u64);

#[derive(Debug, Serialize)]
pub struct Status {
    pub version: String,
    pub model: String,
    pub notices: Vec<String>,
}

// Options declared by a CLI's help, ignoring description text, and the listed possible values
// of the option `values_of`.
pub fn declared<'a>(help: &'a str, values_of: Option<&str>) -> (HashSet<&'a str>, Vec<&'a str>) {
    let mut options = HashSet::new();
    let mut values = Vec::new();
    let mut in_option = false;
    for raw in help.lines() {
        // Options sit near the margin (Codex indents long-only options by 6); wrapped descriptions are
        // indented much further (Claude Code: 40) and can start with another option's name.
        let line = raw.trim();
        let indent = raw.len() - raw.trim_start().len();
        if line.starts_with('-') && indent <= 8 {
            let flags = line
                .split([' ', ','])
                .filter(|word| !word.is_empty())
                .take_while(|word| word.starts_with('-'))
                .collect::<Vec<_>>();
            in_option = values_of.is_some_and(|option| flags.contains(&option));
            options.extend(flags);
        } else if let Some(listed) = line.strip_prefix("[possible values:").filter(|_| in_option) {
            values.extend(listed.trim_end_matches(']').split(',').map(str::trim));
        }
    }
    (options, values)
}

// The first `X.Y.Z` word in a version line such as `codex-cli 0.153.4` or `2.1.289 (Claude Code)`.
pub fn version_number(version: &str) -> Option<Version> {
    version.split_whitespace().find_map(|word| {
        let core = word.split(['-', '+']).next()?;
        let mut parts = core.split('.').map(|part| part.parse::<u64>().ok());
        let number = (parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(number)
    })
}

pub struct Check {
    name: &'static str,
    accepted: PathBuf,
    pub version: String,
    // Never accepted: no version, a missing option, or a runner-specific blocker.
    pub blocked: Option<String>,
    // A version below the floor or unreadable, or a runner-specific concern; the owner may accept them.
    problems: Vec<String>,
}
impl Check {
    pub fn new(
        name: &'static str,
        version: String,
        minimum: Version,
        missing: &[&str],
        accepted: PathBuf,
    ) -> Self {
        let blocked = if version.is_empty() {
            Some(format!(
                "{name} reported no version. Generation stays disabled until it does."
            ))
        } else if !missing.is_empty() {
            Some(format!("Installed {version} lacks command-line options Tezcatl needs to restrict generation: {}. Generation stays disabled until Tezcatl supports this version.", missing.join(", ")))
        } else {
            None
        };
        let floor = format!("{}.{}.{}", minimum.0, minimum.1, minimum.2);
        let problems = match version_number(&version) {
            Some(number) if number >= minimum => Vec::new(),
            Some(_) => vec![format!("it is older than the tested minimum {floor}")],
            None => vec![format!(
                "its version could not be read (tested minimum {floor})"
            )],
        };
        Self {
            name,
            accepted,
            version,
            blocked,
            problems,
        }
    }
    // A concern the owner may accept, such as a retired feature.
    pub fn concern(&mut self, problem: String) {
        self.problems.push(problem);
    }
    pub fn block(&mut self, message: String) {
        self.blocked.get_or_insert(message);
    }
    // The exact text the owner reviews; acceptance must quote it back unchanged.
    pub fn untested(&self) -> Option<String> {
        (!self.problems.is_empty()).then(|| format!("Installed {} has not passed Tezcatl's compatibility check: {}. You can use this exact version anyway; Tezcatl still rejects any tool action after each run.", self.version, self.problems.join("; ")))
    }
    // Records the owner's acceptance of this exact version, only if the check still reads as `seen`.
    pub fn accept(&self, seen: &str) -> Result<(), Error> {
        if let (None, Some(untested)) = (&self.blocked, self.untested()) {
            if untested != seen {
                return Err(error(format!(
                    "The {} compatibility check changed since you reviewed it. Review it again before accepting.",
                    self.name
                )));
            }
            if let Some(folder) = self.accepted.parent() {
                fs::create_dir_all(folder)?;
            }
            fs::write(&self.accepted, &self.version)?;
        }
        Ok(())
    }
    // Notices for an accepted untested version; an error when blocked or not accepted.
    pub fn verdict(&self) -> Result<Vec<String>, Error> {
        if let Some(blocked) = &self.blocked {
            return Err(error(blocked));
        }
        let Some(message) = self.untested() else {
            return Ok(Vec::new());
        };
        if fs::read_to_string(&self.accepted).unwrap_or_default() != self.version {
            return Err(Error {
                kind: "untested-runner",
                message,
            });
        }
        Ok(vec![format!(
            "You accepted {} without Tezcatl's compatibility check: {}.",
            self.version,
            self.problems.join("; ")
        )])
    }
}
