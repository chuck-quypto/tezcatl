pub mod adoption;
pub mod antigravity;
pub mod briefing;
pub mod charters;
pub mod claude;
pub mod cli;
pub mod codex;
pub mod cross_search;
pub mod digest;
pub mod dispatch;
pub mod extraction;
mod extraction_commands;
pub mod handoff;
pub mod handoff_generation;
pub mod legacy;
pub mod links;
pub mod local_time;
pub mod mcp;
mod missions;
pub mod patterns;
pub mod plain;
mod project_commands;
pub mod project_status;
pub mod projects;
pub mod redaction;
pub mod report;
pub mod runner_check;
pub mod runner_process;
pub mod runners;
pub mod search;
mod session_commands;
pub mod session_work;
pub mod sessions;
pub use sessions::teleport;
pub mod sqlite;
pub mod steering;
pub mod suggestions;
pub mod vault;
pub mod weekly_review;
pub mod work_orders;

use extraction_commands::*;
use notify::{Config, RecommendedWatcher, RecursiveMode, Watcher};
use session_commands::*;
use std::{
    path::Path,
    sync::{Arc, Mutex},
};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;
use vault::{Error, Note, RemovedNote, Vault, Workspace};

struct Desktop {
    workspace: Workspace,
    watcher: Option<RecommendedWatcher>,
    pending_move: Option<(u64, vault::MovePlan)>,
    move_review: u64,
    pending_adoption: Option<(u64, adoption::AdoptionPlan)>,
    adoption_review: u64,
}

type Shared = Arc<Mutex<Desktop>>;
type Result<T> = std::result::Result<T, Error>;

use search::{Hit, NoteSearch};
use serde::{Deserialize, Serialize};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    RwLock,
};

#[derive(Default)]
struct SearchState {
    index: RwLock<NoteSearch>,
    generation: AtomicU64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ScanReport {
    root: String,
    count: usize,
    bytes: u64,
    folders: Vec<String>,
    tags: Vec<String>,
    diagnostics: Vec<String>,
    elapsed_ms: f64,
}

#[derive(Deserialize)]
struct Buffer {
    path: String,
    text: String,
}

fn search_error(message: impl ToString) -> Error {
    Error {
        kind: "search",
        message: message.to_string(),
    }
}

#[tauri::command]
async fn index_notes(
    app: AppHandle,
    state: State<'_, Shared>,
    search: State<'_, Arc<SearchState>>,
    changed: Vec<String>,
) -> Result<ScanReport> {
    let started = std::time::Instant::now();
    let workspace = access(state.inner().clone(), |desktop| {
        Ok(desktop.workspace.clone())
    })
    .await?;
    let search = search.inner().clone();
    let generation = search.generation.fetch_add(1, Ordering::SeqCst) + 1;
    let scan_root = workspace.selected_root()?;
    tauri::async_runtime::spawn_blocking(move || {
        let previous = search.index.read().map_err(search_error)?.clone();
        let mut last = std::time::Instant::now();
        let mut reported = false;
        let index = previous.refresh(&workspace, &changed, |count, total| {
            if !reported || (count == total && total > 0) || last.elapsed().as_millis() >= 150 {
                let _ = app.emit(
                    "note-scan-progress",
                    serde_json::json!({ "root": scan_root, "generation": generation, "count": count, "total": total }),
                );
                last = std::time::Instant::now();
                reported = true;
            }
            search.generation.load(Ordering::SeqCst) == generation
        })?;
        let report = ScanReport {
            root: index.root.clone(),
            count: index.count(),
            bytes: index.bytes(),
            folders: index.folders(),
            tags: index.tags(),
            diagnostics: index.diagnostics.clone(),
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        };
        let mut current = search.index.write().map_err(search_error)?;
        if search.generation.load(Ordering::SeqCst) != generation {
            return Err(search_error("A newer scan replaced this one."));
        }
        *current = index;
        drop(current);
        let _ = app.emit("notes-indexed", serde_json::json!({ "root": report.root }));
        Ok(report)
    })
    .await
    .map_err(search_error)?
}

#[tauri::command]
fn cancel_note_scan(search: State<'_, Arc<SearchState>>) {
    search.generation.fetch_add(1, Ordering::SeqCst);
}

#[tauri::command]
async fn search_notes(
    state: State<'_, Shared>,
    search: State<'_, Arc<SearchState>>,
    root: String,
    query: String,
    folder: String,
    tag: String,
    buffer: Option<Buffer>,
) -> Result<Vec<Hit>> {
    let selected = access(state.inner().clone(), |desktop| {
        desktop.workspace.selected_root()
    })
    .await?;
    if selected != root {
        return Err(search_error("The selected vault changed."));
    }
    let search = search.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let index = search.index.read().map_err(search_error)?;
        if index.root != root {
            return Ok(Vec::new());
        }
        Ok(index.query_buffer(
            &query,
            &folder,
            &tag,
            buffer.as_ref().map(|b| (b.path.as_str(), b.text.as_str())),
        ))
    })
    .await
    .map_err(search_error)?
}

#[tauri::command]
async fn note_links(
    state: State<'_, Shared>,
    search: State<'_, Arc<SearchState>>,
    root: String,
    path: String,
    text: String,
) -> Result<links::LinkContext> {
    let selected = access(state.inner().clone(), |desktop| {
        desktop.workspace.selected_root()
    })
    .await?;
    if selected != root {
        return Err(search_error("The selected vault changed."));
    }
    let search = search.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let index = search.index.read().map_err(search_error)?;
        if index.root != root { return Err(search_error("Wiki-links are waiting for the note index. Open note search to inspect scan progress.")) }
        Ok(index.link_context(&path, &text))
    }).await.map_err(search_error)?
}

async fn access<T: Send + 'static>(
    state: Shared,
    action: impl FnOnce(&mut Desktop) -> Result<T> + Send + 'static,
) -> Result<T> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut desktop = state.lock().map_err(|_| Error {
            kind: "io",
            message: "Workspace lock failed. Restart Tezcatl; local drafts are retained.".into(),
        })?;
        action(&mut desktop)
    })
    .await
    .map_err(|e| Error {
        kind: "io",
        message: e.to_string(),
    })?
}

fn watch(desktop: &mut Desktop, app: AppHandle, root: &str) {
    desktop.watcher = None;
    desktop.pending_move = None;
    desktop.pending_adoption = None;
    let events = app.clone();
    let watch_root = std::path::PathBuf::from(root);
    let result = (|| {
        let mut watcher = RecommendedWatcher::new(
            move |event: notify::Result<notify::Event>| match event {
                Ok(event) if !matches!(event.kind, notify::EventKind::Access(_)) => {
                    let paths: Vec<_> = event
                        .paths
                        .iter()
                        .filter_map(|path| path.strip_prefix(&watch_root).ok())
                        .map(|path| path.to_string_lossy().replace('\\', "/"))
                        .collect();
                    let _ = events.emit("vault-changed", paths);
                }
                Err(error) => {
                    let _ = events.emit("watcher-error", error.to_string());
                }
                _ => (),
            },
            Config::default().with_follow_symlinks(false),
        )?;
        watcher.watch(Path::new(root), RecursiveMode::Recursive)?;
        Ok::<_, notify::Error>(watcher)
    })();
    match result {
        Ok(watcher) => desktop.watcher = Some(watcher),
        Err(error) => {
            let _ = app.emit("watcher-error", error.to_string());
        }
    }
}

#[tauri::command]
async fn choose_vault(app: AppHandle, state: State<'_, Shared>) -> Result<Option<Vault>> {
    let shared = state.inner().clone();
    let dialog_app = app.clone();
    let selected = tauri::async_runtime::spawn_blocking(move || {
        let dialog = dialog_app
            .dialog()
            .file()
            .set_title("Open a Markdown vault");
        let dialog = if let Some(window) = dialog_app.get_webview_window("main") {
            dialog.set_parent(&window)
        } else {
            dialog
        };
        dialog.blocking_pick_folder()
    })
    .await
    .map_err(|e| Error {
        kind: "io",
        message: e.to_string(),
    })?;
    let Some(selected) = selected else {
        return Ok(None);
    };
    let path = selected.into_path().map_err(|e| Error {
        kind: "path",
        message: e.to_string(),
    })?;
    access(shared, move |desktop| {
        let vault = desktop.workspace.select_vault(&path)?;
        watch(desktop, app, &vault.root);
        Ok(Some(vault))
    })
    .await
}

#[tauri::command]
async fn recent_vaults(state: State<'_, Shared>) -> Result<Vec<String>> {
    access(state.inner().clone(), |desktop| {
        desktop.workspace.recent_vaults()
    })
    .await
}

#[tauri::command]
async fn reopen_vault(app: AppHandle, state: State<'_, Shared>, index: usize) -> Result<Vault> {
    access(state.inner().clone(), move |desktop| {
        let vault = desktop.workspace.reopen_vault(index)?;
        watch(desktop, app, &vault.root);
        Ok(vault)
    })
    .await
}

#[tauri::command]
async fn refresh_vault(state: State<'_, Shared>) -> Result<Vault> {
    let workspace = access(state.inner().clone(), |desktop| {
        Ok(desktop.workspace.clone())
    })
    .await?;
    tauri::async_runtime::spawn_blocking(move || workspace.refresh())
        .await
        .map_err(search_error)?
}

#[tauri::command]
async fn open_note(state: State<'_, Shared>, path: String) -> Result<Note> {
    access(state.inner().clone(), move |desktop| {
        desktop.workspace.open_note(&path)
    })
    .await
}

#[tauri::command]
async fn create_note(state: State<'_, Shared>, path: String) -> Result<Note> {
    access(state.inner().clone(), move |desktop| {
        desktop.workspace.create_note(&path)
    })
    .await
}

#[tauri::command]
async fn create_folder(state: State<'_, Shared>, path: String) -> Result<()> {
    access(state.inner().clone(), move |desktop| {
        desktop.workspace.create_folder(&path)
    })
    .await
}

#[tauri::command]
async fn preview_move(
    state: State<'_, Shared>,
    path: String,
    destination: String,
    revision: String,
) -> Result<serde_json::Value> {
    access(state.inner().clone(), move |desktop| {
        desktop.pending_move = None;
        let plan = desktop
            .workspace
            .preview_move(&path, &destination, &revision)?;
        desktop.move_review += 1;
        let result = serde_json::json!({ "id": desktop.move_review, "plan": &plan });
        desktop.pending_move = Some((desktop.move_review, plan));
        Ok(result)
    })
    .await
}

#[tauri::command]
async fn apply_move(state: State<'_, Shared>, id: u64) -> Result<vault::MoveOutcome> {
    access(state.inner().clone(), move |desktop| {
        if desktop.pending_move.as_ref().map(|(review, _)| *review) != Some(id) {
            return Err(search_error(
                "This move review expired. Preview the move again.",
            ));
        }
        let (_, plan) = desktop.pending_move.take().unwrap();
        desktop.workspace.apply_move(&plan)
    })
    .await
}

#[tauri::command]
async fn review_insights(
    state: State<'_, Shared>,
    jobs: State<'_, Arc<ExtractionJobs>>,
) -> Result<Vec<extraction::Proposal>> {
    let jobs = jobs.inner().clone();
    access(state.inner().clone(), move |desktop| {
        if desktop.workspace.selected_root().is_ok() {
            jobs.extraction.reconcile_adoptions(&desktop.workspace)?;
        }
        Ok(jobs
            .extraction
            .reviews()?
            .into_iter()
            .filter(|proposal| proposal.category != "handoff")
            .collect())
    })
    .await
}

#[tauri::command]
async fn review_handoffs(
    state: State<'_, Shared>,
    jobs: State<'_, Arc<ExtractionJobs>>,
) -> Result<Vec<handoff::Review>> {
    let jobs = jobs.inner().clone();
    access(state.inner().clone(), move |desktop| {
        if desktop.workspace.selected_root().is_ok() {
            jobs.extraction.reconcile_adoptions(&desktop.workspace)?;
        }
        jobs.extraction.handoffs()
    })
    .await
}

#[tauri::command]
async fn release_handoff(
    state: State<'_, Shared>,
    jobs: State<'_, Arc<ExtractionJobs>>,
    root: Option<String>,
    id: String,
    revision: u64,
) -> Result<handoff::Draft> {
    let jobs = jobs.inner().clone();
    access(state.inner().clone(), move |desktop| {
        if desktop.workspace.selected_root().ok() != root {
            return Err(search_error("The selected vault changed."));
        }
        desktop.pending_adoption = None;
        jobs.extraction
            .release_handoff(&desktop.workspace, &id, revision)
    })
    .await
}

#[tauri::command]
async fn preview_adoption(
    state: State<'_, Shared>,
    jobs: State<'_, Arc<ExtractionJobs>>,
    root: String,
    id: String,
    path: String,
    append: bool,
) -> Result<serde_json::Value> {
    let jobs = jobs.inner().clone();
    access(state.inner().clone(), move |desktop| {
        desktop.pending_adoption = None;
        if desktop.workspace.selected_root()? != root {
            return Err(search_error(
                "The selected vault changed. Preview adoption again.",
            ));
        }
        jobs.extraction.reconcile_adoptions(&desktop.workspace)?;
        let plan = jobs
            .extraction
            .preview_adoption(&desktop.workspace, &id, &path, append)?;
        desktop.adoption_review += 1;
        let result = serde_json::json!({ "id": desktop.adoption_review, "plan": &plan });
        desktop.pending_adoption = Some((desktop.adoption_review, plan));
        Ok(result)
    })
    .await
}

#[tauri::command]
async fn release_adoption(
    state: State<'_, Shared>,
    jobs: State<'_, Arc<ExtractionJobs>>,
    root: String,
    id: String,
) -> Result<extraction::Proposal> {
    let jobs = jobs.inner().clone();
    access(state.inner().clone(), move |desktop| {
        if desktop.workspace.selected_root()? != root {
            return Err(search_error("The selected vault changed."));
        }
        desktop.pending_adoption = None;
        jobs.extraction.release_adoption(&desktop.workspace, &id)
    })
    .await
}

#[tauri::command]
async fn apply_adoption(
    state: State<'_, Shared>,
    jobs: State<'_, Arc<ExtractionJobs>>,
    id: u64,
) -> Result<adoption::AdoptionOutcome> {
    let jobs = jobs.inner().clone();
    access(state.inner().clone(), move |desktop| {
        if desktop.pending_adoption.as_ref().map(|(review, _)| *review) != Some(id) {
            return Err(search_error(
                "This adoption review expired. Preview it again.",
            ));
        }
        let (_, plan) = desktop.pending_adoption.take().unwrap();
        jobs.extraction
            .apply_adoption(&mut desktop.workspace, &plan)
    })
    .await
}

#[tauri::command]
async fn remove_note(
    state: State<'_, Shared>,
    path: String,
    revision: String,
) -> Result<RemovedNote> {
    access(state.inner().clone(), move |desktop| {
        desktop.workspace.remove_note(&path, &revision)
    })
    .await
}

#[tauri::command]
async fn removed_notes(state: State<'_, Shared>) -> Result<Vec<RemovedNote>> {
    access(state.inner().clone(), move |desktop| {
        desktop.workspace.removed_notes()
    })
    .await
}

#[tauri::command]
async fn restore_removed(
    state: State<'_, Shared>,
    id: String,
    destination: String,
) -> Result<Note> {
    access(state.inner().clone(), move |desktop| {
        desktop.workspace.restore_removed(&id, &destination)
    })
    .await
}

#[tauri::command]
async fn read_vault_image(
    state: State<'_, Shared>,
    root: String,
    note: String,
    reference: String,
) -> Result<String> {
    access(state.inner().clone(), move |desktop| {
        if desktop.workspace.selected_root()? != root {
            return Err(search_error("The selected vault changed."));
        }
        desktop.workspace.read_image(&note, &reference)
    })
    .await
}

pub fn checked_web_url(input: &str) -> Result<String> {
    let invalid = || Error {
        kind: "path",
        message:
            "Only HTTP and HTTPS web links without credentials can open in the system browser."
                .into(),
    };
    if input.len() > 4096 || input.chars().any(char::is_control) {
        return Err(invalid());
    }
    let url = tauri::Url::parse(input).map_err(|_| invalid())?;
    if !["http", "https"].contains(&url.scheme())
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid());
    }
    Ok(url.into())
}

#[tauri::command]
fn open_web_link(app: AppHandle, url: String) -> Result<()> {
    app.opener()
        .open_url(checked_web_url(&url)?, None::<&str>)
        .map_err(|error| Error {
            kind: "io",
            message: format!("Could not open the system browser: {error}"),
        })
}

#[tauri::command]
async fn put_draft(state: State<'_, Shared>, path: String, text: String, base: Note) -> Result<()> {
    access(state.inner().clone(), move |desktop| {
        desktop.workspace.put_draft(&path, &text, &base)
    })
    .await
}

#[tauri::command]
async fn save_note(
    state: State<'_, Shared>,
    path: String,
    text: String,
    revision: String,
) -> Result<Note> {
    access(state.inner().clone(), move |desktop| {
        desktop.workspace.save_note(&path, &text, &revision)
    })
    .await
}

#[tauri::command]
async fn discard_draft(
    state: State<'_, Shared>,
    root: String,
    path: String,
    revision: String,
    draft_fingerprint: Option<String>,
) -> Result<Note> {
    access(state.inner().clone(), move |desktop| {
        desktop
            .workspace
            .discard_draft(&root, &path, &revision, draft_fingerprint.as_deref())
    })
    .await
}

#[tauri::command]
async fn discard_note_revisions(
    state: State<'_, Shared>,
    root: String,
    path: String,
) -> Result<vault::RecoveryStorage> {
    access(state.inner().clone(), move |desktop| {
        desktop.workspace.discard_recovery(&root, &path)
    })
    .await
}

#[tauri::command]
async fn restore_deleted(state: State<'_, Shared>, path: String, text: String) -> Result<Note> {
    access(state.inner().clone(), move |desktop| {
        desktop.workspace.restore_deleted(&path, &text)
    })
    .await
}

// Tezcatl's own pages: the bundled frontend (tauri:// on macOS and Linux, http(s)://tauri.localhost
// on Windows) and, in development builds, the Vite server.
fn own_page(url: &tauri::Url) -> bool {
    match (url.scheme(), url.host_str()) {
        ("tauri", Some("localhost")) => true,
        ("http" | "https", Some("tauri.localhost")) => true,
        ("http", Some("127.0.0.1")) => cfg!(debug_assertions) && url.port() == Some(1420),
        ("about", _) => url.as_str() == "about:blank",
        _ => false,
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct MissionBoardSnapshot {
    #[serde(flatten)]
    board: missions::MissionBoard,
    recent_handoffs: Option<Vec<teleport::HandoffHistoryEntry>>,
    morning_brief_markdown: String,
}

#[tauri::command]
async fn mission_board(
    app: AppHandle,
    sessions: State<'_, Arc<SessionJobs>>,
) -> Result<MissionBoardSnapshot> {
    let data = app.path().app_local_data_dir().map_err(extraction::error)?;
    let jobs = sessions.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let rows = project_commands::session_rows(&jobs)?;
        let board = missions::for_catalog(&data, &rows, cli::now())?;
        let recent_handoffs = teleport::list_handoffs(&data).ok();
        let morning_brief_markdown =
            missions::morning_brief(&board, recent_handoffs.as_deref().unwrap_or_default());
        Ok(MissionBoardSnapshot {
            board,
            recent_handoffs,
            morning_brief_markdown,
        })
    })
    .await
    .map_err(extraction::error)?
}

#[tauri::command]
async fn preview_account_routing(
    app: AppHandle,
    request: missions::RoutePreviewRequest,
) -> Result<missions::RoutePreviewReport> {
    let data = app.path().app_local_data_dir().map_err(|error| {
        extraction::error(crate::redaction::Redactor::default().mask_teleport(&error.to_string()))
    })?;
    tauri::async_runtime::spawn_blocking(move || missions::route_preview_for_data(&data, request))
        .await
        .map_err(|error| {
            extraction::error(
                crate::redaction::Redactor::default().mask_teleport(&error.to_string()),
            )
        })
}

#[tauri::command]
async fn export_weekly_review_packet(
    app: AppHandle,
    request: Option<weekly_review::WeeklyReviewRequest>,
) -> Result<weekly_review::WeeklyReviewPacket> {
    let request = request.unwrap_or_default();
    let data = app
        .path()
        .app_local_data_dir()
        .map_err(|error| extraction::error(weekly_review::redact_error(&error.to_string())))?;
    tauri::async_runtime::spawn_blocking(move || weekly_review::for_data(&data, request))
        .await
        .map_err(|error| extraction::error(weekly_review::redact_error(&error.to_string())))?
        .map_err(|error| extraction::error(weekly_review::redact_error(&error.message)))
}

#[tauri::command]
async fn search_cross_repo_memory(
    sessions: State<'_, Arc<SessionJobs>>,
    query: cross_search::CrossSearchQuery,
) -> Result<cross_search::CrossSearchResponse> {
    let jobs = sessions.inner().clone();
    tauri::async_runtime::spawn_blocking(move || cross_search::search(&jobs.archive, query))
        .await
        .map_err(|_| search_error("Couldn't search cross-repo memory."))?
}

#[tauri::command]
async fn preview_session_teleport(
    sessions: State<'_, Arc<SessionJobs>>,
    request: teleport::Request,
) -> Result<teleport::TeleportPacket> {
    let jobs = sessions.inner().clone();
    tauri::async_runtime::spawn_blocking(move || teleport::preview(&jobs.archive, &request))
        .await
        .map_err(extraction::error)?
}

#[tauri::command]
async fn record_session_handoff(
    app: AppHandle,
    request: teleport::HandoffHistoryRecord,
) -> Result<()> {
    let data = app.path().app_local_data_dir().map_err(extraction::error)?;
    tauri::async_runtime::spawn_blocking(move || {
        teleport::record_handoff(&data, request, cli::now())
    })
    .await
    .map_err(extraction::error)?
}

#[tauri::command]
async fn list_session_handoffs(app: AppHandle) -> Result<Vec<teleport::HandoffHistoryEntry>> {
    let data = app.path().app_local_data_dir().map_err(extraction::error)?;
    tauri::async_runtime::spawn_blocking(move || teleport::list_handoffs(&data))
        .await
        .map_err(extraction::error)?
}

pub fn run() {
    // Before any window opens, so the web view's saved preferences come across too.
    tauri::Builder::default()
        // Registered first: a second launch focuses this window and exits before it
        // opens application data, so two copies never share drafts or indices.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        // The window only ever shows Tezcatl itself: a link that would navigate it elsewhere is
        // refused (the page opens web links in the browser through `open_web_link`).
        .plugin(
            tauri::plugin::Builder::<tauri::Wry>::new("navigation-guard")
                .on_navigation(|_, url| own_page(url))
                .build(),
        )
        .plugin(
            tauri_plugin_opener::Builder::new()
                .open_js_links_on_click(false)
                .build(),
        )
        .setup(|app| {
            let data = app.path().app_local_data_dir()?;
            legacy::initialize(&data).map_err(|e| {
                std::io::Error::other(format!("Could not initialize Tezcatl data: {e}"))
            })?;
            app.manage(Arc::new(SessionJobs::new(
                sessions::Sessions::new(data.clone())
                    .map_err(|e| std::io::Error::other(e.message))?,
            )));
            app.manage(Arc::new(SearchState::default()));
            extraction_commands::setup(app)?;
            app.manage(Arc::new(Mutex::new(Desktop {
                workspace: Workspace::new(data),
                watcher: None,
                pending_move: None,
                move_review: 0,
                pending_adoption: None,
                adoption_review: 0,
            })));
            if let Some(config) = app.config().app.windows.first().cloned() {
                tauri::WebviewWindowBuilder::from_config(app.handle(), &config)?.build()?;
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            choose_vault,
            recent_vaults,
            reopen_vault,
            refresh_vault,
            open_note,
            create_note,
            create_folder,
            preview_move,
            apply_move,
            remove_note,
            removed_notes,
            restore_removed,
            read_vault_image,
            open_web_link,
            put_draft,
            save_note,
            discard_draft,
            discard_note_revisions,
            restore_deleted,
            index_notes,
            search_notes,
            note_links,
            cancel_note_scan,
            session_sources,
            last_session_scan,
            choose_session_source,
            found_session_sources,
            enable_found_source,
            scan_sessions,
            refresh_sessions,
            session_activity,
            activity_totals,
            activity_turn_context,
            activity_call_context,
            cancel_session_scan,
            remove_session_source,
            rebuild_sessions,
            search_sessions,
            session_catalog,
            build_session_teleport,
            preview_session_teleport,
            record_session_handoff,
            list_session_handoffs,
            today_view,
            today_markdown,
            session_conversation,
            open_session_context,
            codex_status,
            accept_codex_version,
            claude_status,
            accept_claude_version,
            antigravity_status,
            accept_antigravity_version,
            preview_extraction,
            preview_handoff_generation,
            generate_handoff,
            preview_development,
            preview_lessons,
            lesson_patterns,
            set_lesson_pattern,
            preview_summary,
            session_summaries,
            generate_work,
            work_results,
            work_result,
            work_input,
            save_work_item,
            save_work_answers,
            review_work_item,
            work_markdown,
            open_work_evidence,
            pending_insights,
            review_insights,
            review_handoffs,
            create_handoff,
            save_handoff,
            prepare_handoff,
            release_handoff,
            open_handoff_evidence,
            preview_adoption,
            apply_adoption,
            release_adoption,
            edit_insight,
            reject_insight,
            open_proposal_evidence,
            extract_insights,
            cancel_extraction,
            project_commands::project_portfolio,
            project_commands::scan_projects,
            project_commands::decide_projects,
            project_commands::add_project,
            project_commands::project_status,
            project_commands::project_suggestions,
            mission_board,
            preview_account_routing,
            export_weekly_review_packet,
            search_cross_repo_memory,
            project_commands::portfolio_report,
            project_commands::project_charters,
            project_commands::set_charters,
            project_commands::move_charter,
            project_commands::answer_ask,
            project_commands::work_orders,
            project_commands::dispatch_status,
            project_commands::set_dispatch_paused,
            project_commands::decide_work_order,
            project_commands::edit_work_order,
            project_commands::decide_charter_proposal,
            project_commands::open_routing_file
        ])
        .run(tauri::generate_context!())
        .expect("Could not launch Tezcatl");
}

#[cfg(test)]
mod navigation_tests {
    use super::own_page;

    #[test]
    fn the_window_stays_on_tezcatl() {
        let page = |url: &str| own_page(&tauri::Url::parse(url).unwrap());
        assert!(page("tauri://localhost/index.html"));
        assert!(page("http://tauri.localhost/"));
        assert!(page("https://tauri.localhost/"));
        assert!(!page("https://evil.example/login"));
        assert!(!page("http://tauri.localhost.evil.example/"));
        assert!(!page("file:///etc/passwd"));
        assert!(!page("http://127.0.0.1:8080/"));
    }

    #[test]
    fn main_window_waits_for_startup_initialization() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let main = &config["app"]["windows"][0];
        assert_eq!(main["label"], "main");
        assert_eq!(main["create"], false);
    }
}
