// The Projects view: the owner's GitHub portfolio and the choices about what to track.
use crate::{
    cli::now,
    projects::{Decision, GhCli, Portfolio, Project, Projects, ScanStatus},
    vault::Error,
};
use std::sync::Arc;
use tauri::{AppHandle, Manager, State};
type Result<T> = std::result::Result<T, Error>;

async fn work<T: Send + 'static>(
    app: AppHandle,
    action: impl FnOnce(&Projects) -> Result<T> + Send + 'static,
) -> Result<T> {
    let data = app
        .path()
        .app_local_data_dir()
        .map_err(crate::extraction::error)?;
    tauri::async_runtime::spawn_blocking(move || action(&Projects::new(data)?))
        .await
        .map_err(crate::extraction::error)?
}

#[tauri::command]
pub async fn project_portfolio(app: AppHandle) -> Result<Portfolio> {
    work(app, |projects| projects.portfolio()).await
}

#[tauri::command]
pub async fn scan_projects(app: AppHandle) -> Result<ScanStatus> {
    work(app, |projects| projects.scan(&GhCli::installed()?, now())).await
}

#[tauri::command]
pub async fn decide_projects(
    app: AppHandle,
    names: Vec<String>,
    track: bool,
) -> Result<Vec<String>> {
    let decision = if track {
        Decision::Tracked
    } else {
        Decision::Ignored
    };
    work(app, move |projects| {
        projects.decide(&names, decision, now())
    })
    .await
}

#[tauri::command]
pub async fn add_project(app: AppHandle, name: String) -> Result<Project> {
    work(app, move |projects| {
        projects.add(&GhCli::installed()?, &name, now())
    })
    .await
}

// Each tracked project's status; GitHub is asked again when its answer is stale or on `refresh`.
#[tauri::command]
pub async fn project_status(
    app: AppHandle,
    sessions: State<'_, Arc<crate::session_commands::SessionJobs>>,
    refresh: bool,
) -> Result<Vec<crate::project_status::ProjectStatus>> {
    let jobs = sessions.inner().clone();
    work(app, move |projects| statuses(projects, &jobs, refresh)).await
}

// Suggested next work across tracked projects, from the same status the view shows.
#[tauri::command]
pub async fn project_suggestions(
    app: AppHandle,
    sessions: State<'_, Arc<crate::session_commands::SessionJobs>>,
    refresh: bool,
) -> Result<crate::suggestions::Suggestions> {
    let jobs = sessions.inner().clone();
    let data = app
        .path()
        .app_local_data_dir()
        .map_err(crate::extraction::error)?;
    work(app, move |projects| {
        crate::suggestions::for_data(
            &data,
            &statuses(projects, &jobs, refresh)?,
            &projects.charters()?,
        )
    })
    .await
}

// This morning's portfolio report, made now if there is none yet or when `new` asks for one.
#[tauri::command]
pub async fn portfolio_report(
    app: AppHandle,
    sessions: State<'_, Arc<crate::session_commands::SessionJobs>>,
    new: bool,
) -> Result<crate::report::Report> {
    let jobs = sessions.inner().clone();
    let data = app
        .path()
        .app_local_data_dir()
        .map_err(crate::extraction::error)?;
    work(app, move |projects| {
        let rows = session_rows(&jobs)?;
        let github = GhCli::installed();
        crate::report::ensure(
            &data,
            projects,
            &rows,
            github
                .as_ref()
                .map(|g| g as &dyn crate::project_status::GitHubStatus)
                .map_err(|e| e.message.clone()),
            new,
            now(),
            &crate::project_status::origin_of,
            &crate::local_time::offset_minutes,
        )
        .map(|(report, _)| report)
    })
    .await
}

// The indexed sessions, read without writing when the index is busy. An index that cannot be read
// at all is an error: an empty list would show every project as having no sessions.
pub(crate) fn session_rows(
    jobs: &crate::session_commands::SessionJobs,
) -> Result<Vec<crate::sessions::CatalogSession>> {
    match jobs.catalog() {
        Ok(catalog) => Ok(catalog.sessions),
        Err(_) => Ok(jobs.archive.catalog_during_scan()?.sessions),
    }
}

// Each tracked project's status from the session index as the app holds it and GitHub when stale.
fn statuses(
    projects: &Projects,
    jobs: &crate::session_commands::SessionJobs,
    refresh: bool,
) -> Result<Vec<crate::project_status::ProjectStatus>> {
    let rows = session_rows(jobs)?;
    let github = GhCli::installed();
    let github = github
        .as_ref()
        .map(|g| g as &dyn crate::project_status::GitHubStatus)
        .map_err(|e| e.message.clone());
    projects.status(
        github,
        &rows,
        refresh,
        None,
        now(),
        &crate::project_status::origin_of,
    )
}

// Charters for every tracked project (drafts where the owner has not said yet), proposals from
// agents and the sync state. Syncs with GitHub first when the last sync is stale, or on `sync`.
#[tauri::command]
pub async fn project_charters(
    app: AppHandle,
    sessions: State<'_, Arc<crate::session_commands::SessionJobs>>,
    sync: bool,
) -> Result<crate::charters::Overview> {
    let jobs = sessions.inner().clone();
    let data = app
        .path()
        .app_local_data_dir()
        .map_err(crate::extraction::error)?;
    work(app, move |projects| {
        let (preferences, _, notice) = crate::suggestions::preferences(&data);
        let mut notices = notice.into_iter().collect::<Vec<_>>();
        if sync {
            match projects.sync_selected_charters(now()) {
                Ok(_) => {}
                Err(e) => notices.push(format!(
                    "Charters could not be synced with GitHub ({}); showing the copy on this computer.",
                    e.message
                )),
            }
        } else {
            notices.extend(projects.sync_charters_if_stale(|| crate::charters::store(&data), now()));
        }
        let statuses = statuses(projects, &jobs, false)?;
        crate::charters::overview(projects, &statuses, preferences.focus_limit, notices, now())
    })
    .await
}

fn charter_store(
    data: &std::path::Path,
) -> (
    crate::suggestions::Preferences,
    Option<Box<dyn crate::charters::Store>>,
    Option<String>,
) {
    let (preferences, _, _) = crate::suggestions::preferences(data);
    match crate::charters::store(data) {
        Ok(store) => (preferences, store, None),
        Err(e) => (
            preferences,
            None,
            Some(format!(
                "Saved on this computer; it goes to GitHub on the next sync ({}).",
                e.message
            )),
        ),
    }
}

// Saves what the owner set, in order, then syncs once; returns a notice when it is not on GitHub
// yet.
#[tauri::command]
pub async fn set_charters(
    app: AppHandle,
    changes: Vec<(String, crate::charters::Change)>,
) -> Result<Option<String>> {
    let data = app
        .path()
        .app_local_data_dir()
        .map_err(crate::extraction::error)?;
    work(app, move |projects| {
        let (preferences, store, unavailable) = charter_store(&data);
        let (_, notice) =
            projects.set_charters(&changes, store.as_deref(), preferences.focus_limit, now())?;
        Ok(notice.or(unavailable))
    })
    .await
}

// Every work order, after drafting orders for the top suggestions that have none.
#[tauri::command]
pub async fn work_orders(
    app: AppHandle,
    sessions: State<'_, Arc<crate::session_commands::SessionJobs>>,
) -> Result<Vec<crate::work_orders::OrderView>> {
    let jobs = sessions.inner().clone();
    let data = app
        .path()
        .app_local_data_dir()
        .map_err(crate::extraction::error)?;
    work(app, move |projects| {
        projects.suggest_and_draft(&data, &statuses(projects, &jobs, false)?, now())?;
        Ok(projects
            .work_orders(&[])?
            .into_iter()
            .map(crate::work_orders::view)
            .collect())
    })
    .await
}

#[tauri::command]
pub async fn decide_work_order(
    app: AppHandle,
    id: i64,
    action: String,
    reason: String,
    approval: Option<crate::work_orders::OrderApproval>,
) -> Result<crate::work_orders::OrderView> {
    work(app, move |projects| {
        let order = if action == "approve" {
            let approval = approval.ok_or_else(|| {
                crate::work_orders::error("Review the current task before approving it.")
            })?;
            projects.approve_order(id, &approval, now())?
        } else {
            projects.decide_order(id, &action, &reason, now())?
        };
        Ok(crate::work_orders::view(order))
    })
    .await
}

#[tauri::command]
pub async fn edit_work_order(
    app: AppHandle,
    id: i64,
    edit: crate::work_orders::OrderEdit,
) -> Result<crate::work_orders::OrderView> {
    work(app, move |projects| {
        Ok(crate::work_orders::view(projects.edit_order(
            id,
            &edit,
            now(),
        )?))
    })
    .await
}

// Approved orders, why each waits, and the latest unattended runs.
#[tauri::command]
pub async fn dispatch_status(app: AppHandle) -> Result<crate::dispatch::DispatchStatus> {
    work(app, move |projects| {
        projects.refresh_dispatched(now())?;
        let (charters, headroom, preferences) = crate::dispatch::inputs(projects.data(), projects)?;
        projects.dispatch_status(&charters, &headroom, &preferences, now())
    })
    .await
}

#[tauri::command]
pub async fn set_dispatch_paused(
    app: AppHandle,
    paused: bool,
) -> Result<crate::dispatch::DispatchStatus> {
    work(app, move |projects| {
        projects.pause_dispatch(paused)?;
        let (charters, headroom, preferences) = crate::dispatch::inputs(projects.data(), projects)?;
        projects.dispatch_status(&charters, &headroom, &preferences, now())
    })
    .await
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
pub enum ReviewedAsk {
    Full(Box<crate::steering::Ask>),
    Revision { revision: String },
}

// The owner's answer to one decision in the overview's asks.
#[tauri::command]
pub async fn answer_ask(
    app: AppHandle,
    sessions: State<'_, Arc<crate::session_commands::SessionJobs>>,
    reviewed: ReviewedAsk,
    label: String,
) -> Result<Option<String>> {
    let jobs = sessions.inner().clone();
    let reviewed = match reviewed {
        ReviewedAsk::Full(reviewed) => reviewed,
        ReviewedAsk::Revision { revision } => {
            let result = work(app, move |projects| {
                let rows = session_rows(&jobs)?;
                crate::missions::answer_triage_ask(projects, &rows, &revision, &label, now())
            })
            .await;
            let mut redactor = crate::redaction::Redactor::default();
            return result
                .map(|notice| notice.map(|text| redactor.mask_teleport(&text)))
                .map_err(|mut error| {
                    error.message = redactor.mask_teleport(&error.message);
                    error
                });
        }
    };
    work(app, move |projects| {
        let (preferences, store, unavailable) = charter_store(projects.data());
        let statuses = statuses(projects, &jobs, false)?;
        let overview =
            crate::charters::overview(projects, &statuses, preferences.focus_limit, vec![], now())?;
        let notice = projects.answer_reviewed_ask(
            &overview.asks,
            &reviewed,
            &label,
            store.as_deref(),
            preferences.focus_limit,
            now(),
        )?;
        Ok(notice.or(unavailable))
    })
    .await
}

#[tauri::command]
pub async fn move_charter(app: AppHandle, repo: String, up: bool) -> Result<Option<String>> {
    let data = app
        .path()
        .app_local_data_dir()
        .map_err(crate::extraction::error)?;
    work(app, move |projects| {
        let (_, store, unavailable) = charter_store(&data);
        Ok(projects
            .move_charter(&repo, up, store.as_deref(), now())?
            .or(unavailable))
    })
    .await
}

#[tauri::command]
pub async fn decide_charter_proposal(
    app: AppHandle,
    id: i64,
    accept: bool,
) -> Result<Option<String>> {
    let data = app
        .path()
        .app_local_data_dir()
        .map_err(crate::extraction::error)?;
    work(app, move |projects| {
        let (preferences, store, unavailable) = charter_store(&data);
        Ok(projects
            .decide_charter_proposal(id, accept, store.as_deref(), preferences.focus_limit, now())?
            .or(unavailable.filter(|_| accept)))
    })
    .await
}

// Opens routing.toml (harness choices, the charters repository, report hour) in the system's
// editor for that file type, creating it with the defaults first when it is missing.
#[tauri::command]
pub async fn open_routing_file(app: AppHandle) -> Result<()> {
    use tauri_plugin_opener::OpenerExt;
    let data = app
        .path()
        .app_local_data_dir()
        .map_err(crate::extraction::error)?;
    let (_, path, _) = crate::suggestions::preferences(&data);
    app.opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .map_err(|e| crate::extraction::error(format!("Could not open the routing file: {e}")))
}
