use crate::extraction::{error, Invocation, Runner};
pub use crate::runner_check::Status;
use crate::runner_check::{declared, Check};
use crate::runner_process as process;
use crate::vault::Error;
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
};

const MINIMUM: (u64, u64, u64) = (0, 153, 4);
const ACCEPTED_VERSION_FILE: &str = "codex-accepted-version.txt";
const DISPATCH_PROFILE: &str = "tezcatl-dispatch";
const DISPATCH_ISOLATION: &str = "Codex could not verify clone-only filesystem access. Unattended dispatch requires a Codex CLI and OS sandbox that support restricted-read permission profiles.";
// Retiring more disabled features at once suggests an unrecognized `features list` format.
const MAX_RETIRED_FEATURES: usize = 2;
// Every `codex exec` option Tezcatl passes; a missing one (or the read-only sandbox value) always blocks.
const REQUIRED_OPTIONS: &[&str] = &[
    "--ignore-user-config",
    "--ignore-rules",
    "--strict-config",
    "--ephemeral",
    "--skip-git-repo-check",
    "--json",
    "--thread-source",
    "--sandbox",
    "--model",
    "-C",
    "-c",
    "--disable",
    "--output-schema",
    "--output-last-message",
];
// Codex rejects unknown feature names, so only features it still lists are passed.
const FEATURES: &[&str] = &[
    "shell_tool",
    "unified_exec",
    "hooks",
    "plugins",
    "apps",
    "multi_agent",
    "computer_use",
    "browser_use",
    "in_app_browser",
    "skill_search",
    "skill_mcp_dependency_install",
    "shell_snapshot",
    "code_mode_host",
    "code_mode",
    "remote_plugin",
    "memories",
    "image_generation",
];
type Result<T> = std::result::Result<T, Error>;
struct Compatibility {
    check: Check,
    features: Vec<&'static str>,
}
struct Checked {
    status: Status,
    features: Vec<&'static str>,
}
pub struct Codex {
    executable: PathBuf,
    prefix: Vec<String>,
    data: PathBuf,
    home: PathBuf,
}
impl Codex {
    // Only desktop discovery supplies this path; it is never accepted from a renderer command.
    // Prefix arguments let deterministic tests substitute the process boundary.
    pub fn new(executable: PathBuf, prefix: Vec<String>, data: PathBuf, home: PathBuf) -> Self {
        Self {
            executable,
            prefix,
            data,
            home,
        }
    }
    pub fn installed(data: PathBuf) -> Result<Self> {
        let profile = process::home()?;
        let home = std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| profile.join(".codex"));
        Ok(Self::new(Self::executable()?, Vec::new(), data, home))
    }

    pub(crate) fn installed_for_dispatch(data: &Path) -> Result<Self> {
        let executable = Self::executable()?;
        let data = fs::canonicalize(data)?;
        let home = data.join("dispatch-codex");
        fs::create_dir_all(&home)?;
        if fs::canonicalize(&home)? != home {
            return Err(error(
                "The dispatch Codex home must be a dedicated directory in Tezcatl's data folder.",
            ));
        }
        Ok(Self::new(executable, Vec::new(), data, home))
    }

    fn executable() -> Result<PathBuf> {
        #[cfg(windows)]
        let executable = {
            let roaming = std::env::var_os("APPDATA")
                .ok_or_else(|| error("Windows app-data path is unavailable."))?;
            let npm=PathBuf::from(roaming).join("npm/node_modules/@openai/codex/node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/bin/codex.exe");
            // The npm CLI can coexist with an older desktop-bundled executable on PATH.
            npm.is_file()
                .then_some(npm)
                .or_else(|| process::on_path("codex.exe"))
        };
        #[cfg(not(windows))]
        let executable = process::on_path("codex").or_else(|| {
            let bundled = PathBuf::from("/Applications/Codex.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex");
            bundled.is_file().then_some(bundled)
        });
        executable.ok_or_else(|| error("Codex CLI not found. Install Codex, then sign in with ChatGPT using codex login. API keys are not supported."))
    }
    fn command(&self) -> Command {
        let mut cmd = process::command(&self.executable, &self.prefix);
        cmd.env("CODEX_HOME", &self.home);
        cmd
    }
    pub(crate) fn dispatch_command(&self, dir: &Path, scratch: &Path) -> Result<Command> {
        let dir = std::path::absolute(dir)?;
        let scratch = std::path::absolute(scratch)?;
        let private_home = scratch.join("home");
        fs::create_dir(&private_home)?;
        let clone_path = dir
            .to_str()
            .ok_or_else(|| error("The clone path is not UTF-8."))?;
        let clone_key = toml::Value::String(clone_path.into());
        let filesystem = format!(
            r#"permissions.{DISPATCH_PROFILE}.filesystem={{":root"="deny", ":minimal"="read", {clone_key}={{"."="write", ".git"="read", ".agents"="read", ".codex"="read", ".aws"="read"}}}}"#
        );
        let network = format!("permissions.{DISPATCH_PROFILE}.network.enabled=false");
        let profile = format!(r#"default_permissions="{DISPATCH_PROFILE}""#);
        let configured = || {
            let mut cmd = process::dispatch_command(&self.executable, &self.prefix, &private_home);
            cmd.env("CODEX_HOME", &self.home);
            for setting in [
                profile.as_str(),
                filesystem.as_str(),
                network.as_str(),
                "cli_auth_credentials_store=\"file\"",
                "approval_policy=\"never\"",
                "mcp_servers={}",
                "allow_login_shell=false",
                "web_search=\"disabled\"",
                "features.hooks=false",
                "features.plugins=false",
                "features.apps=false",
                "features.memories=false",
                "features.multi_agent=false",
                "features.computer_use=false",
                "features.in_app_browser=false",
                "features.code_mode=false",
            ] {
                cmd.args(["-c", setting]);
            }
            #[cfg(windows)]
            cmd.args(["-c", "windows.sandbox=\"mxc\""]);
            cmd
        };

        let mut inside = tempfile::Builder::new()
            .prefix(".tezcatl-read-")
            .tempfile_in(&dir)?;
        let marker = inside
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        writeln!(inside, "{marker}")?;
        let mut outside = tempfile::NamedTempFile::new_in(&scratch)?;
        writeln!(outside, "Fixture outside the workspace")?;
        let inside = inside.into_temp_path();
        let outside = outside.into_temp_path();
        let mut probe = configured();
        probe
            .args([
                "sandbox",
                "--include-managed-config",
                "--permission-profile",
                DISPATCH_PROFILE,
                "-C",
            ])
            .arg(&dir)
            .arg("--");
        read_probe(&mut probe, &inside, &outside)?;
        let cancel = AtomicBool::new(false);
        let startup = process::Startup::new(&scratch, &cancel)?;
        let proof = startup
            .output(probe, "Codex isolation probe", &[])
            .map_err(|e| error(format!("{DISPATCH_ISOLATION} {}", e.message)))?;
        if !proof.status.success() || String::from_utf8_lossy(&proof.stdout).trim() != marker {
            return Err(error(DISPATCH_ISOLATION));
        }

        let login = startup.output(configured(), "Codex dispatch", &["login", "status"])?;
        if !chatgpt_login(&login) {
            return Err(error(format!(
                "Sign in with ChatGPT under the dispatch Codex home at {} before using unattended dispatch.",
                self.home.display()
            )));
        }
        let mut cmd = configured();
        cmd.current_dir(&dir)
            .args([
                "exec",
                "--ignore-user-config",
                "--ignore-rules",
                "--strict-config",
                "--ephemeral",
                "-C",
            ])
            .arg(&dir);
        Ok(cmd)
    }
    fn cli_output(&self, startup: &process::Startup<'_>, args: &[&str]) -> Result<String> {
        let output = startup.output(self.command(), "Codex", args)?;
        if !output.status.success() {
            return Err(error(format!(
                "Codex CLI could not run `codex {}`. Generation stays disabled until it does.",
                args.join(" ")
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
    // Checks the installed CLI still offers every restriction Tezcatl relies on, so
    // routine Codex updates keep working without a release of Tezcatl.
    fn compatibility(&self, startup: &process::Startup<'_>) -> Result<Compatibility> {
        let version = self.cli_output(startup, &["--version"])?.trim().to_owned();
        let help = self.cli_output(startup, &["exec", "--help"])?;
        let (options, sandbox) = declared(&help, Some("--sandbox"));
        let mut missing = REQUIRED_OPTIONS
            .iter()
            .copied()
            .filter(|option| !options.contains(option))
            .collect::<Vec<_>>();
        if !sandbox.contains(&"read-only") {
            missing.push("--sandbox read-only");
        }
        let listed = self.cli_output(startup, &["features", "list"])?;
        let names = listed
            .lines()
            .filter_map(|line| line.split_whitespace().next())
            .collect::<HashSet<_>>();
        let (features, gone): (Vec<&str>, Vec<&str>) =
            FEATURES.iter().partition(|name| names.contains(*name));
        let mut check = Check::new(
            "Codex CLI",
            version,
            MINIMUM,
            &missing,
            self.data.join(ACCEPTED_VERSION_FILE),
        );
        if gone.len() > MAX_RETIRED_FEATURES {
            check.block(format!("Installed {} no longer lists {} of the features Tezcatl disables ({}). Generation stays disabled until Tezcatl supports this version.", check.version, gone.len(), gone.join(", ")));
        }
        if !gone.is_empty() {
            check.concern(format!(
                "it no longer lists the disabled features {}",
                gone.join(", ")
            ));
        }
        Ok(Compatibility { check, features })
    }
    pub fn status(&self) -> Result<Status> {
        Ok(self.checked(&AtomicBool::new(false))?.status)
    }
    // Records the owner's acceptance of the installed version when only its version floor
    // or a few retired features are in question, and only if the check still reads as `seen`.
    pub fn accept_version(&self, seen: &str) -> Result<Status> {
        let cancel = AtomicBool::new(false);
        let startup = process::Startup::new(&self.data, &cancel)?;
        let compatibility = self.compatibility(&startup)?;
        compatibility.check.accept(seen)?;
        Ok(self.signed_in_status(&startup, compatibility)?.status)
    }
    fn checked(&self, cancel: &AtomicBool) -> Result<Checked> {
        let startup = process::Startup::new(&self.data, cancel)?;
        let compatibility = self.compatibility(&startup)?;
        self.signed_in_status(&startup, compatibility)
    }
    // Applies the compatibility verdict, then the ChatGPT login check and configured model.
    fn signed_in_status(
        &self,
        startup: &process::Startup<'_>,
        compatibility: Compatibility,
    ) -> Result<Checked> {
        let notices = compatibility.check.verdict()?;
        let Compatibility { check, features } = compatibility;
        let version = check.version;
        let login = startup.output(self.command(), "Codex", &["login", "status"])?;
        if !chatgpt_login(&login) {
            return Err(error("Sign in with ChatGPT using codex login, then try again. API-key authentication and provider fallbacks are not supported."));
        }
        let config = fs::read_to_string(self.home.join("config.toml")).unwrap_or_default();
        if config.len() > 1_048_576 {
            return Err(error(
                "Codex configuration is unexpectedly large; choose a model explicitly.",
            ));
        }
        let model = if config.is_empty() {
            String::new()
        } else {
            let table: toml::Table = toml::from_str(&config).map_err(|_| {
                error(
                    "Codex configuration could not be read. Repair config.toml before extracting.",
                )
            })?;
            table
                .get("model")
                .and_then(toml::Value::as_str)
                .unwrap_or("")
                .to_owned()
        };
        Ok(Checked {
            status: Status {
                version,
                model,
                notices,
            },
            features,
        })
    }
}

fn chatgpt_login(login: &std::process::Output) -> bool {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&login.stdout),
        String::from_utf8_lossy(&login.stderr)
    );
    login.status.success() && text.contains("Logged in using ChatGPT")
}

#[cfg(unix)]
fn read_probe(cmd: &mut Command, inside: &Path, outside: &Path) -> Result<()> {
    cmd.args([
        "/bin/sh",
        "-c",
        r#"
        IFS= read -r proof < "$1" || exit 1
        if ( : < "$2" ) 2>/dev/null; then exit 1; fi
        printf '%s\n' "$proof"
    "#,
        "tezcatl-read-probe",
    ])
    .arg(inside)
    .arg(outside);
    Ok(())
}

#[cfg(windows)]
fn read_probe(cmd: &mut Command, inside: &Path, outside: &Path) -> Result<()> {
    use base64::Engine;
    let system = std::env::var_os("SystemRoot").ok_or_else(|| error(DISPATCH_ISOLATION))?;
    let powershell = PathBuf::from(system).join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let literal = |path: &Path| format!("'{}'", path.to_string_lossy().replace('\'', "''"));
    let script = format!(
        "$ErrorActionPreference = 'Stop'; $proof = [IO.File]::ReadAllText({}); \
         try {{ [void][IO.File]::ReadAllText({}); exit 1 }} catch {{}}; [Console]::Write($proof)",
        literal(inside),
        literal(outside)
    );
    let encoded = base64::engine::general_purpose::STANDARD.encode(
        script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    cmd.arg(powershell).args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-EncodedCommand",
        &encoded,
    ]);
    Ok(())
}
impl Runner for Codex {
    fn run(&self, invocation: &Invocation, cancel: &AtomicBool) -> Result<String> {
        let features = self.checked(cancel)?.features;
        if !process::valid_model(&invocation.model) {
            return Err(error(
                "Choose a compatible Codex model identifier before extracting.",
            ));
        }
        if cancel.load(Ordering::SeqCst) {
            return Err(error("Extraction cancelled; no text sent."));
        }
        let scratch = process::scratch(&self.data)?;
        let result = (|| -> Result<String> {
            let schema = scratch.path().join("schema.json");
            let answer = scratch.path().join("answer.json");
            fs::write(&schema, process::schema(&invocation.contract))?;
            let mut command = self.command();
            command
                .current_dir(scratch.path())
                .args([
                    "exec",
                    "--ignore-user-config",
                    "--ignore-rules",
                    "--strict-config",
                    "--ephemeral",
                    "--skip-git-repo-check",
                    "--json",
                    "--thread-source",
                    "tezcatl-extraction",
                    "--sandbox",
                    "read-only",
                    "--model",
                    &invocation.model,
                    "-C",
                ])
                .arg(scratch.path());
            for setting in [
                "approval_policy=never",
                "forced_login_method=chatgpt",
                "model_provider=openai",
                "project_doc_max_bytes=0",
                "skills.max_context_tokens=1",
                "web_search=disabled",
            ] {
                command.args(["-c", setting]);
            }
            #[cfg(windows)]
            command.args(["-c", "windows.sandbox=unelevated"]);
            for feature in &features {
                command.args(["--disable", feature]);
            }
            command
                .arg("--output-schema")
                .arg(schema)
                .arg("--output-last-message")
                .arg(&answer)
                .arg("-");
            let process::Run {
                status,
                events,
                diagnostic,
            } = process::bounded(command, "Codex", scratch.path(), &invocation.prompt, cancel)?;
            let event_log = fs::read_to_string(events)?;
            if !status.success() {
                // `--json` reports service failures on stdout, sometimes with empty stderr.
                let diagnostic = format!(
                    "{}\n{}",
                    fs::read_to_string(&diagnostic).unwrap_or_default(),
                    event_log
                )
                .to_lowercase();
                return Err(error(
                    if diagnostic.contains("model is not supported")
                        || diagnostic.contains("model_not_found")
                        || diagnostic.contains("model not found")
                    {
                        "The selected model is not supported for this signed-in ChatGPT CLI account. Choose an available extraction model explicitly and retry; no model fallback or proposals were saved."
                    } else if diagnostic.contains("quota")
                        || diagnostic.contains("rate limit")
                        || diagnostic.contains("usage limit")
                    {
                        "Codex subscription allowance or rate limit reached. Wait for the account limit to reset and retry; no API fallback is used."
                    } else if diagnostic.contains("auth")
                        || diagnostic.contains("login")
                        || diagnostic.contains("unauthorized")
                    {
                        "Codex authentication failed. Sign in again with codex login, then retry."
                    } else {
                        "Restricted Codex extraction failed. Check CLI compatibility and connection, then retry; no proposals saved."
                    },
                ));
            }
            for line in event_log.lines() {
                let event: serde_json::Value = serde_json::from_str(line).map_err(|_| {
                    error("Codex emitted invalid process events; no proposals saved.")
                })?;
                if ["error", "turn.failed"].contains(&event["type"].as_str().unwrap_or("")) {
                    return Err(error("Codex reported a failed turn; no proposals saved. Check the retained process diagnostics before retrying."));
                }
                let kind = event["item"]["type"].as_str().unwrap_or("");
                // Non-fatal CLI notices (e.g. removed skill descriptions) use the error item type.
                if !kind.is_empty() && !["agent_message", "reasoning", "error"].contains(&kind) {
                    return Err(error("Codex attempted a tool action during extraction. Boundary validation failed; no proposals saved."));
                }
            }
            if fs::metadata(&answer)
                .map_err(|_| {
                    error("Codex produced no structured answer. Retry with fewer excerpts.")
                })?
                .len()
                > process::MAX_ANSWER as u64
            {
                return Err(error("Codex answer exceeds 256 KiB; no proposals saved."));
            }
            fs::read_to_string(answer).map_err(error)
        })();
        process::keep_on_failure(scratch, result)
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;

    const CODEX_FIXTURE: &str = r#"
import os, pathlib, subprocess, sys
mode, *args = sys.argv[1:]
if 'sandbox' in args:
    sandbox_idx = args.index('sandbox')
    assert args[sandbox_idx + 1] == '--include-managed-config', args
    clone = pathlib.Path(args[args.index('-C') + 1])
    assert args[args.index('--permission-profile') + 1] == 'tezcatl-dispatch'
    inside = next(clone.glob('.tezcatl-read-*'))
    outside = next(p for p in pathlib.Path.cwd().parent.iterdir() if p.is_file())
    assert inside.read_text().strip() == inside.name
    assert outside.read_text().strip() == 'Fixture outside the workspace'
    assert pathlib.Path(os.environ['HOME']).name == 'home'
    assert pathlib.Path(os.environ['CODEX_HOME']).name == 'worker'
    if mode == 'unsupported':
        sys.exit(2)
    command = args[args.index('--') + 1:]
    if mode == 'read-denied':
        hidden = outside.with_suffix('.hidden')
        outside.rename(hidden)
        try:
            sys.exit(subprocess.run(command).returncode)
        finally:
            hidden.rename(outside)
    sys.exit(subprocess.run(command).returncode)
assert args[-2:] == ['login', 'status'], args
print('Logged in using ChatGPT')
"#;

    #[test]
    fn unattended_codex_requires_a_readable_clone_and_an_unreadable_outside_file() {
        for mode in ["read-denied", "read-leaks", "unsupported"] {
            let fixture = tempfile::tempdir().unwrap();
            let clone = fixture.path().join("clone with spaces");
            let scratch = fixture.path().join("run logs");
            let worker = fixture.path().join("worker");
            for dir in [&clone, &scratch, &worker] {
                fs::create_dir(dir).unwrap();
            }
            let codex = Codex::new(
                (if cfg!(windows) {
                    "python.exe"
                } else {
                    "python3"
                })
                .into(),
                ["-I", "-S", "-c", CODEX_FIXTURE, mode]
                    .map(str::to_owned)
                    .to_vec(),
                fixture.path().into(),
                worker.clone(),
            );
            let started = std::time::Instant::now();
            let command = codex.dispatch_command(&clone, &scratch);
            if mode != "read-denied" {
                assert!(
                    command.unwrap_err().message.contains(DISPATCH_ISOLATION),
                    "{mode}"
                );
                continue;
            }

            let command =
                command.unwrap_or_else(|e| panic!("{} after {:?}", e.message, started.elapsed()));
            let args: Vec<_> = command
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect();
            assert!(args.contains(&"--ignore-user-config"));
            assert!(!args.contains(&"--sandbox"));
            // Merge the dotted overrides as Codex does, including the selected profile.
            let configs: Vec<_> = args
                .windows(2)
                .filter_map(|pair| (pair[0] == "-c" && pair[1] != CODEX_FIXTURE).then_some(pair[1]))
                .collect();
            let config: toml::Value = toml::from_str(&configs.join("\n")).unwrap();
            assert_eq!(
                config["default_permissions"].as_str(),
                Some(DISPATCH_PROFILE)
            );
            let profile = &config["permissions"][DISPATCH_PROFILE];
            let filesystem = profile["filesystem"].as_table().unwrap();
            assert_eq!(filesystem.len(), 3);
            assert_eq!(filesystem[":root"].as_str(), Some("deny"));
            assert_eq!(filesystem[":minimal"].as_str(), Some("read"));
            let absolute = std::path::absolute(&clone).unwrap();
            assert_eq!(
                filesystem[absolute.to_str().unwrap()]["."].as_str(),
                Some("write")
            );
            assert_eq!(
                filesystem[absolute.to_str().unwrap()][".git"].as_str(),
                Some("read")
            );
            assert_eq!(profile["network"]["enabled"].as_bool(), Some(false));
            let env: std::collections::HashMap<_, _> = command.get_envs().collect();
            assert_eq!(
                env[std::ffi::OsStr::new("CODEX_HOME")],
                Some(worker.as_os_str())
            );
            assert_eq!(
                env[std::ffi::OsStr::new("HOME")],
                Some(scratch.join("home").as_os_str())
            );
            assert_eq!(fs::read_dir(&clone).unwrap().count(), 0);
        }
    }
}
