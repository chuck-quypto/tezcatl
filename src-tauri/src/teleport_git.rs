use super::excerpt;
use crate::{redaction::Redactor, runner_process};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    process::Output,
    time::{Duration, Instant, UNIX_EPOCH},
};

const PATH_LIMIT: usize = 40;
const NULL: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitSnapshot {
    #[serde(skip)]
    pub(super) root: std::path::PathBuf,
    #[serde(skip)]
    pub(super) has_origin: bool,
    pub branch: String,
    pub head: String,
    pub modified: Vec<String>,
    pub untracked: Vec<String>,
    pub truncated: bool,
    pub diff_stat: String,
}

// Git may open files to refresh even a name-only status. Compare index stat data to lstat
// instead, so listing a tracked credential never opens it or runs a repository clean filter.
fn worktree_changes(root: &Path, listing: &str, deadline: Instant) -> Option<BTreeSet<String>> {
    let mut changes = BTreeSet::new();
    let mut rest = listing;
    while !rest.is_empty() {
        if Instant::now() >= deadline {
            return None;
        }
        let (entry, stats) = rest.split_once('\0')?;
        let (mode, path) = entry.split_once('\t')?;
        let (_, stats) = stats.split_once('\n')?; // ctime
        let (mtime, stats) = stats.split_once('\n')?;
        let (_, stats) = stats.split_once('\n')?; // device and inode
        let (_, stats) = stats.split_once('\n')?; // uid and gid
        let (size, next) = stats.split_once('\n')?;
        rest = next;
        if mode.starts_with("S ") || mode.starts_with("H 160000 ") {
            continue;
        }
        let (sec, ns) = mtime.trim().strip_prefix("mtime: ")?.split_once(':')?;
        let size: u64 = size
            .trim()
            .strip_prefix("size: ")?
            .split_whitespace()
            .next()?
            .parse()
            .ok()?;
        let sec: u64 = sec.parse().ok()?;
        let ns: u32 = ns.parse().ok()?;
        let changed = fs::symlink_metadata(root.join(path)).map_or(true, |metadata| {
            let time = metadata
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok());
            let changed = metadata.len() != size
                || time.is_none_or(|t| t.as_secs() != sec || (ns != 0 && t.subsec_nanos() != ns));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                changed
                    || mode.starts_with("H 120000 ") != metadata.is_symlink()
                    || (metadata.is_file()
                        && mode.starts_with("H 100755 ")
                            != (metadata.permissions().mode() & 0o100 != 0))
            }
            #[cfg(not(unix))]
            changed
        });
        if changed {
            changes.insert(path.to_owned());
        }
    }
    Some(changes)
}

// Only source/document paths can be opened for line statistics. All other paths, including
// hidden files, keys and credentials, participate in the metadata-only lists above.
fn stat_path(root: &Path, path: &str) -> bool {
    if let Ok(metadata) = fs::symlink_metadata(root.join(path)) {
        if !metadata.is_file() || metadata.len() > 2 * 1024 * 1024 {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if metadata.nlink() > 1 {
                return false;
            }
        }
    }
    let lower = path.to_lowercase();
    !lower.split('/').any(|part| part.starts_with('.'))
        && ![
            "secret",
            "credential",
            "password",
            "passwd",
            "passphrase",
            "token",
            "private",
            "key",
            "auth",
            "env.",
            "id_rsa",
            "id_dsa",
            "id_ecdsa",
            "id_ed",
            "seed",
            "wallet",
            "vault",
            ".pem",
        ]
        .iter()
        .any(|word| lower.contains(word))
        && matches!(
            lower.rsplit_once('.').map(|(_, ext)| ext),
            Some(
                "rs" | "js"
                    | "jsx"
                    | "ts"
                    | "tsx"
                    | "css"
                    | "html"
                    | "py"
                    | "go"
                    | "c"
                    | "h"
                    | "cpp"
                    | "hpp"
                    | "cs"
                    | "java"
                    | "kt"
                    | "swift"
                    | "rb"
                    | "sh"
                    | "md"
                    | "txt"
            )
        )
        && Redactor::default().mask_teleport(path) == path
}

pub(super) fn local_workspace(cwd: &Path) -> bool {
    cwd.is_absolute()
        && cwd.to_str().is_some_and(|s| {
            !s.starts_with("//") && !s.starts_with("\\\\") && !s.chars().any(char::is_control)
        })
}

pub(super) fn git_snapshot(cwd: &Path, redactor: &mut Redactor) -> Option<GitSnapshot> {
    if !local_workspace(cwd) || !cwd.is_dir() {
        return None;
    }
    let git = runner_process::on_path(if cfg!(windows) { "git.exe" } else { "git" })?
        .canonicalize()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    let run = |dir: &Path, args: &[&str]| -> Option<Output> {
        let mut command = runner_process::command(&git, &[]);
        command
            .current_dir(dir)
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_GLOBAL", NULL)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_NO_LAZY_FETCH", "1")
            .args([
                "--no-optional-locks",
                "--no-pager",
                "--no-replace-objects",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "diff.autoRefreshIndex=false",
                "-c",
                "core.untrackedCache=false",
                "-c",
                "core.quotePath=false",
            ])
            .args([
                "-c",
                &format!("core.hooksPath={NULL}"),
                "-c",
                &format!("core.attributesFile={NULL}"),
                "-c",
                &format!("core.excludesFile={NULL}"),
                "-c",
                &format!("diff.orderFile={NULL}"),
            ])
            .args(args);
        runner_process::output_before(
            command,
            "Git snapshot",
            deadline,
            4 * 1024 * 1024,
            || Ok(()),
        )
        .ok()
    };
    let output = |dir: &Path, args: &[&str]| -> Option<String> {
        let result = run(dir, args)?;
        result
            .status
            .success()
            .then(|| String::from_utf8(result.stdout).ok())
            .flatten()
    };
    let root = output(cwd, &["rev-parse", "--show-toplevel"])?;
    let root = Path::new(root.trim_end_matches(['\r', '\n']));
    let head = output(root, &["rev-parse", "--verify", "--short", "HEAD"]).unwrap_or_default();
    let branch = output(root, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .unwrap_or_else(|| "detached HEAD".into());
    let has_origin =
        output(root, &["remote"]).is_none_or(|names| names.lines().any(|name| name == "origin"));
    let tracked = output(
        root,
        &["ls-files", "--cached", "--stage", "-t", "--debug", "-z"],
    )?;
    let mut modified = worktree_changes(root, &tracked, deadline)?;
    let staged = output(
        root,
        &[
            "diff",
            "--cached",
            "--name-only",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--ignore-submodules=all",
            "--",
        ],
    )?;
    modified.extend(staged.split_terminator('\0').map(str::to_owned));
    let others = output(root, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    let others: Vec<_> = others.split_terminator('\0').collect();
    let truncated = modified.len() > PATH_LIMIT || others.len() > PATH_LIMIT;
    let paths: Vec<_> = modified
        .iter()
        .take(PATH_LIMIT)
        .filter(|p| stat_path(root, p))
        .map(|p| format!(":(top,literal){p}"))
        .collect();
    let mut diff_stat = String::new();
    if !paths.is_empty() {
        // A checkout can configure clean/process filters to launch arbitrary programs.
        let filters = run(
            root,
            &[
                "config",
                "--name-only",
                "--get-regexp",
                r"^filter\..*\.(clean|process)$",
            ],
        )?;
        if filters.status.code() == Some(1) {
            let mut args = vec![
                "diff",
                "--stat=100,72,12",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--ignore-submodules=all",
            ];
            if !head.is_empty() {
                args.push("HEAD");
            } else {
                args.push("--cached");
            }
            args.push("--");
            args.extend(paths.iter().map(String::as_str));
            diff_stat = output(root, &args).map_or_else(
                || "Line statistics unavailable.".into(),
                |stat| stat.trim_end().to_owned(),
            );
        } else {
            diff_stat = "Line statistics omitted for a checkout with Git filters.".into();
        }
    }
    Some(GitSnapshot {
        root: root.into(),
        has_origin,
        branch: excerpt(redactor, &branch, 256),
        head: head.trim().into(),
        modified: modified
            .iter()
            .take(PATH_LIMIT)
            .map(|s| excerpt(redactor, s, 512))
            .collect(),
        untracked: others
            .iter()
            .take(PATH_LIMIT)
            .map(|s| excerpt(redactor, s, 512))
            .collect(),
        truncated,
        diff_stat: excerpt(redactor, &diff_stat, 2048),
    })
}
