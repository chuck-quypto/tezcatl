use crate::{
    antigravity::Antigravity,
    claude::Claude,
    codex::{Codex, Status},
    extraction::{error, Extraction, Preview, Proposal},
    session_commands::SessionJobs,
    vault::Error,
};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tauri::{Manager, State};
type Result<T> = std::result::Result<T, Error>;
pub struct ExtractionJobs {
    pub extraction: Extraction,
    pub data: PathBuf,
    running: AtomicBool,
    cancel: AtomicBool,
    start: Mutex<()>,
}
struct Finish<'a>(&'a AtomicBool);
impl Drop for Finish<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}
impl ExtractionJobs {
    fn begin(&self) -> Result<()> {
        let _guard = self.start.lock().map_err(error)?;
        if self.running.swap(true, Ordering::SeqCst) {
            return Err(error(
                "A generation is already running. Cancel or wait before starting another.",
            ));
        }
        self.cancel.store(false, Ordering::SeqCst);
        Ok(())
    }
    pub fn new(data: PathBuf, sessions: crate::sessions::Sessions) -> Result<Self> {
        Ok(Self {
            extraction: Extraction::new(data.clone(), sessions)?,
            data,
            running: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            start: Mutex::new(()),
        })
    }
}
async fn work<T: Send + 'static>(
    state: Arc<ExtractionJobs>,
    action: impl FnOnce(&ExtractionJobs) -> Result<T> + Send + 'static,
) -> Result<T> {
    tauri::async_runtime::spawn_blocking(move || action(&state))
        .await
        .map_err(error)?
}
#[tauri::command]
pub async fn codex_status(state: State<'_, Arc<ExtractionJobs>>) -> Result<Status> {
    work(state.inner().clone(), |s| {
        Codex::installed(s.data.clone())?.status()
    })
    .await
}
#[tauri::command]
pub async fn accept_codex_version(
    state: State<'_, Arc<ExtractionJobs>>,
    seen: String,
) -> Result<Status> {
    work(state.inner().clone(), move |s| {
        Codex::installed(s.data.clone())?.accept_version(&seen)
    })
    .await
}
#[tauri::command]
pub async fn claude_status(state: State<'_, Arc<ExtractionJobs>>) -> Result<crate::claude::Status> {
    work(state.inner().clone(), |s| {
        Claude::installed(s.data.clone())?.status()
    })
    .await
}
#[tauri::command]
pub async fn accept_claude_version(
    state: State<'_, Arc<ExtractionJobs>>,
    seen: String,
) -> Result<crate::claude::Status> {
    work(state.inner().clone(), move |s| {
        Claude::installed(s.data.clone())?.accept_version(&seen)
    })
    .await
}
#[tauri::command]
pub async fn antigravity_status(
    state: State<'_, Arc<ExtractionJobs>>,
) -> Result<crate::antigravity::Status> {
    work(state.inner().clone(), |s| {
        Antigravity::installed(s.data.clone())?.status()
    })
    .await
}
#[tauri::command]
pub async fn accept_antigravity_version(
    state: State<'_, Arc<ExtractionJobs>>,
    seen: String,
) -> Result<crate::antigravity::Status> {
    work(state.inner().clone(), move |s| {
        Antigravity::installed(s.data.clone())?.accept_version(&seen)
    })
    .await
}
#[tauri::command]
pub async fn preview_extraction(
    state: State<'_, Arc<ExtractionJobs>>,
    ids: Vec<String>,
) -> Result<Preview> {
    work(state.inner().clone(), move |s| s.extraction.preview(&ids)).await
}
#[tauri::command]
pub async fn pending_insights(state: State<'_, Arc<ExtractionJobs>>) -> Result<Vec<Proposal>> {
    work(state.inner().clone(), |s| s.extraction.pending()).await
}
#[tauri::command]
pub async fn edit_insight(
    state: State<'_, Arc<ExtractionJobs>>,
    id: String,
    title: String,
    body: String,
) -> Result<Proposal> {
    work(state.inner().clone(), move |s| {
        s.extraction.edit(&id, &title, &body)
    })
    .await
}
#[tauri::command]
pub async fn reject_insight(state: State<'_, Arc<ExtractionJobs>>, id: String) -> Result<Proposal> {
    work(state.inner().clone(), move |s| s.extraction.reject(&id)).await
}
#[tauri::command]
pub async fn open_proposal_evidence(
    state: State<'_, Arc<ExtractionJobs>>,
    id: String,
    index: usize,
) -> Result<crate::sessions::Context> {
    work(state.inner().clone(), move |s| {
        s.extraction.open_evidence(&id, index)
    })
    .await
}
#[tauri::command]
pub async fn create_handoff(
    state: State<'_, Arc<ExtractionJobs>>,
    ids: Vec<String>,
    preview_id: String,
) -> Result<crate::handoff::Draft> {
    work(state.inner().clone(), move |s| {
        s.extraction.create_handoff(&ids, &preview_id)
    })
    .await
}
#[tauri::command]
pub async fn save_handoff(
    state: State<'_, Arc<ExtractionJobs>>,
    id: String,
    revision: u64,
    input: crate::handoff::Input,
) -> Result<crate::handoff::Draft> {
    work(state.inner().clone(), move |s| {
        s.extraction.save_handoff(&id, revision, input)
    })
    .await
}
#[tauri::command]
pub async fn prepare_handoff(
    state: State<'_, Arc<ExtractionJobs>>,
    id: String,
    revision: u64,
) -> Result<crate::handoff::Review> {
    work(state.inner().clone(), move |s| {
        s.extraction.prepare_handoff(&id, revision)
    })
    .await
}
#[tauri::command]
pub async fn open_handoff_evidence(
    state: State<'_, Arc<ExtractionJobs>>,
    id: String,
    index: usize,
) -> Result<crate::sessions::Context> {
    work(state.inner().clone(), move |s| {
        s.extraction.open_handoff_evidence(&id, index)
    })
    .await
}
#[tauri::command]
pub async fn extract_insights(
    state: State<'_, Arc<ExtractionJobs>>,
    ids: Vec<String>,
    preview_id: String,
    model: String,
    runner: Option<String>,
) -> Result<Vec<Proposal>> {
    let state = state.inner().clone();
    state.begin()?;
    work(state, move |s| {
        let _finish = Finish(&s.running);
        let preview = s.extraction.preview(&ids)?;
        if preview.id != preview_id {
            return Err(error(
                "Source preview changed. Preview and review it again before extracting.",
            ));
        }
        let runner = crate::runners::installed(runner.as_deref(), s.data.clone())?;
        s.extraction.extract(&preview, &model, &runner, &s.cancel)
    })
    .await
}
#[tauri::command]
pub async fn preview_handoff_generation(
    state: State<'_, Arc<ExtractionJobs>>,
    ids: Vec<String>,
) -> Result<crate::handoff_generation::GenerationPreview> {
    work(state.inner().clone(), move |s| {
        s.extraction.preview_handoff_generation(&ids)
    })
    .await
}
#[tauri::command]
pub async fn generate_handoff(
    state: State<'_, Arc<ExtractionJobs>>,
    preview_id: String,
    model: String,
    runner: Option<String>,
) -> Result<crate::handoff::Draft> {
    let state = state.inner().clone();
    state.begin()?;
    work(state, move |s| {
        let _finish = Finish(&s.running);
        let runner = crate::runners::installed(runner.as_deref(), s.data.clone())?;
        s.extraction
            .generate_handoff(&preview_id, &model, &runner, &s.cancel)
    })
    .await
}
#[tauri::command]
pub fn cancel_extraction(state: State<'_, Arc<ExtractionJobs>>) -> Result<()> {
    let _guard = state.start.lock().map_err(error)?;
    state.cancel.store(true, Ordering::SeqCst);
    Ok(())
}
#[tauri::command]
pub async fn preview_development(
    state: State<'_, Arc<ExtractionJobs>>,
    ids: Vec<String>,
    plan: String,
    model_preferences: String,
) -> Result<crate::session_work::WorkPreview> {
    work(state.inner().clone(), move |s| {
        s.extraction
            .preview_development(&ids, &plan, &model_preferences)
    })
    .await
}
#[tauri::command]
pub async fn generate_work(
    state: State<'_, Arc<ExtractionJobs>>,
    input_id: String,
    model: String,
    runner: Option<String>,
) -> Result<crate::session_work::WorkResult> {
    let state = state.inner().clone();
    state.begin()?;
    work(state, move |s| {
        let _finish = Finish(&s.running);
        s.extraction.generate_work(
            &input_id,
            &model,
            &crate::runners::installed(runner.as_deref(), s.data.clone())?,
            &s.cancel,
        )
    })
    .await
}
#[tauri::command]
pub async fn preview_lessons(
    state: State<'_, Arc<ExtractionJobs>>,
    ids: Vec<String>,
    focus: String,
) -> Result<crate::session_work::WorkPreview> {
    work(state.inner().clone(), move |s| {
        s.extraction.preview_lessons(&ids, &focus)
    })
    .await
}
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}
#[tauri::command]
pub async fn lesson_patterns(
    state: State<'_, Arc<ExtractionJobs>>,
) -> Result<Vec<crate::patterns::Pattern>> {
    work(state.inner().clone(), |s| {
        s.extraction.lesson_patterns(now())
    })
    .await
}
#[tauri::command]
pub async fn set_lesson_pattern(
    state: State<'_, Arc<ExtractionJobs>>,
    topic: String,
    value: String,
    fix: String,
    note: String,
    until: Option<i64>,
) -> Result<crate::patterns::PatternState> {
    work(state.inner().clone(), move |s| {
        s.extraction
            .set_lesson_pattern(&topic, &value, &fix, &note, until, now())
    })
    .await
}
#[tauri::command]
pub async fn preview_summary(
    state: State<'_, Arc<ExtractionJobs>>,
    id: String,
) -> Result<crate::session_work::WorkPreview> {
    work(state.inner().clone(), move |s| {
        s.extraction.preview_summary(&id)
    })
    .await
}
#[tauri::command]
pub async fn session_summaries(
    state: State<'_, Arc<ExtractionJobs>>,
    ids: Vec<String>,
) -> Result<Vec<crate::session_work::SessionSummary>> {
    work(state.inner().clone(), move |s| {
        s.extraction.session_summaries(&ids)
    })
    .await
}
#[tauri::command]
pub async fn work_results(
    state: State<'_, Arc<ExtractionJobs>>,
    purpose: String,
) -> Result<Vec<crate::session_work::WorkResult>> {
    work(state.inner().clone(), move |s| {
        s.extraction.work_results(&purpose)
    })
    .await
}
#[tauri::command]
pub async fn work_result(
    state: State<'_, Arc<ExtractionJobs>>,
    id: String,
) -> Result<crate::session_work::WorkResult> {
    work(state.inner().clone(), move |s| {
        s.extraction.work_result(&id)
    })
    .await
}
#[tauri::command]
pub async fn work_input(
    state: State<'_, Arc<ExtractionJobs>>,
    id: String,
) -> Result<crate::session_work::WorkPreview> {
    work(state.inner().clone(), move |s| s.extraction.work_input(&id)).await
}
#[tauri::command]
pub async fn save_work_item(
    state: State<'_, Arc<ExtractionJobs>>,
    id: String,
    revision: u64,
    index: usize,
    content: crate::session_work::WorkContent,
) -> Result<crate::session_work::WorkResult> {
    work(state.inner().clone(), move |s| {
        s.extraction.save_work_item(&id, revision, index, content)
    })
    .await
}
#[tauri::command]
pub async fn save_work_answers(
    state: State<'_, Arc<ExtractionJobs>>,
    id: String,
    revision: u64,
    index: usize,
    answers: String,
) -> Result<crate::session_work::WorkResult> {
    work(state.inner().clone(), move |s| {
        s.extraction
            .save_work_answers(&id, revision, index, &answers)
    })
    .await
}
#[tauri::command]
pub async fn review_work_item(
    state: State<'_, Arc<ExtractionJobs>>,
    id: String,
    revision: u64,
    index: usize,
    state_value: String,
) -> Result<crate::session_work::WorkResult> {
    work(state.inner().clone(), move |s| {
        s.extraction
            .review_work_item(&id, revision, index, &state_value)
    })
    .await
}
#[tauri::command]
pub async fn work_markdown(
    state: State<'_, Arc<ExtractionJobs>>,
    id: String,
    revision: u64,
    index: usize,
) -> Result<String> {
    work(state.inner().clone(), move |s| {
        s.extraction.work_markdown(&id, revision, index)
    })
    .await
}
#[tauri::command]
pub async fn open_work_evidence(
    state: State<'_, Arc<ExtractionJobs>>,
    id: String,
    index: usize,
    evidence_index: usize,
) -> Result<crate::sessions::Context> {
    work(state.inner().clone(), move |s| {
        s.extraction.open_work_evidence(&id, index, evidence_index)
    })
    .await
}
pub fn setup(app: &tauri::App) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let sessions = app.state::<Arc<SessionJobs>>().archive.clone();
    app.manage(Arc::new(
        ExtractionJobs::new(app.path().app_local_data_dir()?, sessions)
            .map_err(|e| std::io::Error::other(e.message))?,
    ));
    Ok(())
}
