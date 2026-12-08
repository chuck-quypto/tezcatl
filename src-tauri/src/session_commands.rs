use crate::{
    cli,
    digest::{self, Period},
    local_time::offset_minutes,
    sessions::{Context, Hit, ScanReport, Sessions, Source},
    vault::Error,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;
type Result<T> = std::result::Result<T, Error>;
pub struct SessionJobs {
    pub archive: Sessions,
    write: Mutex<()>,
    cancel: AtomicBool,
}
impl SessionJobs {
    pub fn new(archive: Sessions) -> Self {
        Self {
            archive,
            write: Mutex::new(()),
            cancel: AtomicBool::new(false),
        }
    }
    pub(crate) fn catalog(&self) -> Result<crate::sessions::Catalog> {
        // Only check for a running scan: holding the lock would block refreshes and
        // make overlapping catalog requests look like a scan.
        let scanning = match self.write.try_lock() {
            Ok(_) => false,
            Err(std::sync::TryLockError::WouldBlock) => true,
            Err(_) => return Err(error("Session catalog is unavailable.")),
        };
        if scanning {
            self.archive.catalog_during_scan()
        } else {
            self.archive.catalog()
        }
    }
}
fn error(e: impl ToString) -> Error {
    Error {
        kind: "sessions",
        message: e.to_string(),
    }
}
async fn work<T: Send + 'static>(
    state: Arc<SessionJobs>,
    action: impl FnOnce(&SessionJobs) -> Result<T> + Send + 'static,
) -> Result<T> {
    tauri::async_runtime::spawn_blocking(move || action(&state))
        .await
        .map_err(error)?
}
#[tauri::command]
pub async fn build_session_teleport(
    state: State<'_, Arc<SessionJobs>>,
    request: crate::teleport::Request,
) -> Result<crate::teleport::TeleportPacket> {
    work(state.inner().clone(), move |s| {
        crate::teleport::build(&s.archive, &request)
    })
    .await
}
#[tauri::command]
pub async fn session_sources(state: State<'_, Arc<SessionJobs>>) -> Result<Vec<Source>> {
    work(state.inner().clone(), |s| s.archive.sources()).await
}
#[tauri::command]
pub async fn last_session_scan(state: State<'_, Arc<SessionJobs>>) -> Result<Option<ScanReport>> {
    work(state.inner().clone(), |s| s.archive.last_scan()).await
}
// Where each harness keeps its sessions, honouring its own override of its home folder.
fn harness_sessions(harness: &str) -> Option<std::path::PathBuf> {
    let (variable, folder, sessions) = match harness {
        "claude" => ("CLAUDE_CONFIG_DIR", ".claude", "projects"),
        "pi" => ("PI_CODING_AGENT_DIR", ".pi/agent", "sessions"),
        "codex" => ("CODEX_HOME", ".codex", "sessions"),
        "antigravity" => ("ANTIGRAVITY_CLI_DIR", ".gemini/antigravity-cli", "brain"),
        "antigravity-app" => ("ANTIGRAVITY_APP_DIR", ".gemini/antigravity", "brain"),
        "antigravity-ide" => ("ANTIGRAVITY_IDE_DIR", ".gemini/antigravity-ide", "brain"),
        _ => return None,
    };
    std::env::var_os(variable)
        .map(std::path::PathBuf::from)
        .or_else(|| crate::runner_process::home().ok().map(|p| p.join(folder)))
        .map(|p| p.join(sessions))
}
#[derive(serde::Serialize)]
pub struct FoundSource {
    harness: &'static str,
    root: String,
}
// The harnesses' own session folders on this computer that are not sources yet.
#[tauri::command]
pub async fn found_session_sources(state: State<'_, Arc<SessionJobs>>) -> Result<Vec<FoundSource>> {
    work(state.inner().clone(), |s| {
        let mut found = Vec::new();
        for harness in [
            "claude",
            "codex",
            "pi",
            "antigravity",
            "antigravity-app",
            "antigravity-ide",
        ] {
            if let Some(root) = harness_sessions(harness) {
                let non_empty_optional = !matches!(harness, "antigravity-app" | "antigravity-ide")
                    || std::fs::read_dir(&root)
                        .ok()
                        .and_then(|mut entries| entries.next())
                        .is_some();
                if non_empty_optional && s.archive.offerable(&root)? {
                    let root = root.to_string_lossy().into_owned();
                    found.push(FoundSource { harness, root });
                }
            }
        }
        Ok(found)
    })
    .await
}
// Enables a harness's own session folder; the path never comes from the page.
#[tauri::command]
pub async fn enable_found_source(
    state: State<'_, Arc<SessionJobs>>,
    harness: String,
) -> Result<Source> {
    let root =
        harness_sessions(&harness).ok_or_else(|| error("Unsupported session source kind."))?;
    work(state.inner().clone(), move |s| {
        let _guard = s.write.try_lock().map_err(|_| {
            error("A session scan is running. Cancel or wait before changing sources.")
        })?;
        s.archive.enable(&root)
    })
    .await
}
#[tauri::command]
pub async fn choose_session_source(
    app: AppHandle,
    state: State<'_, Arc<SessionJobs>>,
    harness: String,
) -> Result<Option<Source>> {
    if ![
        "codex",
        "claude",
        "pi",
        "antigravity",
        "antigravity-app",
        "antigravity-ide",
    ]
    .contains(&harness.as_str())
    {
        return Err(error("Unsupported session source kind."));
    }
    let selected = tauri::async_runtime::spawn_blocking(move || {
        let dialog = app
            .dialog()
            .file()
            .set_title(format!("Enable a read-only {harness} session folder"));
        let dialog = if let Some(window) = app.get_webview_window("main") {
            dialog.set_parent(&window)
        } else {
            dialog
        };
        let dialog = if let Some(root) = harness_sessions(&harness).filter(|p| p.is_dir()) {
            dialog.set_directory(root)
        } else {
            dialog
        };
        dialog.blocking_pick_folder()
    })
    .await
    .map_err(error)?;
    let Some(selected) = selected else {
        return Ok(None);
    };
    let path = selected.into_path().map_err(error)?;
    work(state.inner().clone(), move |s| {
        let _guard = s.write.try_lock().map_err(|_| {
            error("A session scan is running. Cancel or wait before changing sources.")
        })?;
        s.archive.enable(&path).map(Some)
    })
    .await
}
#[tauri::command]
pub async fn scan_sessions(
    app: AppHandle,
    state: State<'_, Arc<SessionJobs>>,
) -> Result<ScanReport> {
    scan(app, state.inner().clone(), false).await
}
#[tauri::command]
pub async fn refresh_sessions(
    app: AppHandle,
    state: State<'_, Arc<SessionJobs>>,
) -> Result<ScanReport> {
    scan(app, state.inner().clone(), true).await
}
async fn scan(app: AppHandle, state: Arc<SessionJobs>, changed_only: bool) -> Result<ScanReport> {
    work(state, move |s| {
        let _guard = s
            .write
            .try_lock()
            .map_err(|_| error("A session scan is already running."))?;
        s.cancel.store(false, Ordering::SeqCst);
        let mut last = std::time::Instant::now();
        let mut sent = false;
        let progress = |report: &ScanReport| {
            if !sent || last.elapsed().as_millis() >= 150 {
                let _ = app.emit("session-scan-progress", report);
                last = std::time::Instant::now();
                sent = true;
            }
            !s.cancel.load(Ordering::SeqCst)
        };
        if changed_only {
            s.archive.refresh(progress)
        } else {
            s.archive.scan(progress)
        }
    })
    .await
}
#[tauri::command]
pub fn cancel_session_scan(state: State<'_, Arc<SessionJobs>>) {
    state.cancel.store(true, Ordering::SeqCst);
}
#[tauri::command]
pub async fn remove_session_source(state: State<'_, Arc<SessionJobs>>, id: String) -> Result<()> {
    work(state.inner().clone(), move |s| {
        let _guard = s
            .write
            .try_lock()
            .map_err(|_| error("Cancel or finish the session scan before removing a source."))?;
        s.archive.remove(&id)
    })
    .await
}
#[tauri::command]
pub async fn rebuild_sessions(state: State<'_, Arc<SessionJobs>>) -> Result<()> {
    work(state.inner().clone(), |s| {
        let _guard = s
            .write
            .try_lock()
            .map_err(|_| error("Cancel or finish the session scan before rebuilding."))?;
        s.archive.rebuild()
    })
    .await
}
#[tauri::command]
pub async fn search_sessions(
    state: State<'_, Arc<SessionJobs>>,
    query: String,
) -> Result<Vec<Hit>> {
    work(state.inner().clone(), move |s| s.archive.search(&query)).await
}
#[tauri::command]
pub async fn session_catalog(
    state: State<'_, Arc<SessionJobs>>,
) -> Result<crate::sessions::Catalog> {
    work(state.inner().clone(), |s| s.catalog()).await
}
// The period's sessions, with filters matched against the project key and harness label.
#[tauri::command]
pub async fn today_view(
    state: State<'_, Arc<SessionJobs>>,
    period: String,
    last_look: Option<i64>,
    repo_filter: Option<String>,
    harness_filter: Option<String>,
) -> Result<digest::Timeline> {
    work(state.inner().clone(), move |s| {
        let period = Period::parse(&period)?;
        let catalog = s.catalog()?;
        Ok(digest::today(
            &catalog.sessions,
            &period,
            cli::now(),
            last_look,
            &offset_minutes,
        )
        .timeline(repo_filter.as_deref(), harness_filter.as_deref()))
    })
    .await
}
// A redacted Markdown work log for exactly the selected period and filters.
#[tauri::command]
pub async fn today_markdown(
    state: State<'_, Arc<SessionJobs>>,
    period: String,
    repo_filter: Option<String>,
    harness_filter: Option<String>,
) -> Result<String> {
    work(state.inner().clone(), move |s| {
        let period = Period::parse(&period)?;
        let catalog = s.catalog()?;
        let today = digest::today(
            &catalog.sessions,
            &period,
            cli::now(),
            None,
            &offset_minutes,
        )
        .filtered(repo_filter.as_deref(), harness_filter.as_deref());
        Ok(digest::indexed_work_log(
            &s.archive,
            &today,
            &offset_minutes,
        ))
    })
    .await
}
#[tauri::command]
pub async fn activity_call_context(
    state: State<'_, Arc<SessionJobs>>,
    id: String,
    fingerprint: String,
    call_id: String,
) -> Result<crate::sessions::ToolContext> {
    work(state.inner().clone(), move |s| {
        s.archive.activity_call_context(&id, &fingerprint, &call_id)
    })
    .await
}
#[tauri::command]
pub async fn activity_turn_context(
    state: State<'_, Arc<SessionJobs>>,
    id: String,
    fingerprint: String,
    turn_id: String,
) -> Result<Context> {
    work(state.inner().clone(), move |s| {
        s.archive.activity_context(&id, &fingerprint, &turn_id)
    })
    .await
}
#[tauri::command]
pub async fn activity_totals(
    state: State<'_, Arc<SessionJobs>>,
    ids: Vec<String>,
    from: Option<i64>,
    to: Option<i64>,
) -> Result<Vec<crate::sessions::ActivityTotal>> {
    work(state.inner().clone(), move |s| {
        Ok(s.archive.activity_totals(&ids, from, to))
    })
    .await
}
#[tauri::command]
pub async fn session_activity(
    state: State<'_, Arc<SessionJobs>>,
    id: String,
) -> Result<crate::sessions::Activity> {
    work(state.inner().clone(), move |s| s.archive.activity(&id)).await
}
#[tauri::command]
pub async fn session_conversation(
    state: State<'_, Arc<SessionJobs>>,
    id: String,
    after: i64,
) -> Result<crate::sessions::ConversationPage> {
    work(state.inner().clone(), move |s| {
        s.archive.conversation(&id, after)
    })
    .await
}
#[tauri::command]
pub async fn open_session_context(state: State<'_, Arc<SessionJobs>>, hit: Hit) -> Result<Context> {
    work(state.inner().clone(), move |s| s.archive.open(&hit)).await
}
