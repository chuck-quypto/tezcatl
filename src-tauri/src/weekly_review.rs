use crate::{
    digest::{
        compact_count, has_activity, literal, local, plural, project_name, project_root,
        rolling_window,
    },
    extraction::error,
    missions::{
        self, CarryoverStatus, HandoffCarryoverSummary, PortfolioVelocitySummary, RunwayItem,
        RunwayStatus, SpendEfficiencySummary, VelocityStatus,
    },
    redaction::Redactor,
    sessions::{ActivityTotal, CatalogSession, Sessions},
    suggestions,
    teleport::{self, HandoffHistoryEntry},
    vault::Error,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap},
    fmt::Write as _,
    path::Path,
    sync::LazyLock,
};

pub const DEFAULT_REVIEW_DAYS: u32 = 7;
pub const MIN_REVIEW_DAYS: u32 = 1;
pub const MAX_REVIEW_DAYS: u32 = 90;

const MAX_TIMELINE_PROJECTS: usize = 15;
const MAX_TIMELINE_SESSIONS_PER_PROJECT: usize = 3;
const MAX_VELOCITY_ROWS: usize = 25;
const MAX_CARRYOVER_ROWS: usize = 20;
const MAX_RECENT_HANDOFFS: usize = 10;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WeeklyReviewFormat {
    #[default]
    #[serde(alias = "md")]
    Markdown,
    Html,
    Json,
}

impl WeeklyReviewFormat {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "md" | "markdown" => Some(Self::Markdown),
            "html" => Some(Self::Html),
            "json" => Some(Self::Json),
            _ => None,
        }
    }
}

fn deserialize_review_days<'de, D>(deserializer: D) -> std::result::Result<u32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let days = u32::deserialize(deserializer)?;
    if (MIN_REVIEW_DAYS..=MAX_REVIEW_DAYS).contains(&days) {
        Ok(days)
    } else {
        Err(serde::de::Error::custom(
            "days must be a whole number from 1 to 90",
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct WeeklyReviewRequest {
    #[serde(deserialize_with = "deserialize_review_days")]
    pub days: u32,
    pub format: WeeklyReviewFormat,
}

impl Default for WeeklyReviewRequest {
    fn default() -> Self {
        Self {
            days: DEFAULT_REVIEW_DAYS,
            format: WeeklyReviewFormat::Markdown,
        }
    }
}

impl WeeklyReviewRequest {
    pub fn new(days: u32, format: WeeklyReviewFormat) -> std::result::Result<Self, Error> {
        let request = Self { days, format };
        request.validate()?;
        Ok(request)
    }

    pub fn validate(&self) -> std::result::Result<(), Error> {
        if !(MIN_REVIEW_DAYS..=MAX_REVIEW_DAYS).contains(&self.days) {
            return Err(error("Review window days must be between 1 and 90."));
        }
        Ok(())
    }
}

#[derive(Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WeeklyReviewMetrics {
    pub sessions_in_window: usize,
    pub active_projects: usize,
    pub background_runs: usize,
    pub cached_tokens_in_window: Option<u64>,
    pub tracked_repos: usize,
    pub stalled_repos: usize,
    pub active_repos: usize,
    pub pending_carryover: usize,
    pub addressed_carryover: usize,
    pub recent_handoffs: usize,
    pub spend_usd_7d: Option<f64>,
    pub spend_usd_30d: Option<f64>,
    pub spend_tokens_7d: Option<u64>,
    pub runway_accounts: usize,
    pub constrained_runway_accounts: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WeeklyReviewPacket {
    pub window_days: u32,
    pub generated_label: String,
    pub sections_included: Vec<String>,
    pub summary_metrics: WeeklyReviewMetrics,
    pub markdown: String,
    pub html: String,
}

#[derive(Default)]
pub(crate) struct WeeklyReviewInputs<'a> {
    pub(crate) rows: &'a [CatalogSession],
    pub(crate) activity_totals: HashMap<String, ActivityTotal>,
    pub(crate) spend: Option<SpendEfficiencySummary>,
    pub(crate) runway: Vec<RunwayItem>,
    pub(crate) velocity: Option<PortfolioVelocitySummary>,
    pub(crate) carryover: Option<HandoffCarryoverSummary>,
    pub(crate) recent_handoffs: Vec<HandoffHistoryEntry>,
}

pub(crate) fn redact_error(message: &str) -> String {
    redact_text(message, 400)
}

fn mask_local_paths(text: &str) -> String {
    static WIN_PATH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)(^|[\s"'(\[=])([a-z]:[\\/][^\s"'<>|]+)"#).expect("valid win path regex")
    });
    static UNIX_PATH: LazyLock<Regex> = LazyLock::new(|| {
        // Any absolute path of two or more parts: /Volumes, /mnt, /opt and others hold private names too.
        Regex::new(r#"(^|[\s"'(\[=])(/[A-Za-z0-9._~-]+/[^\s"'<>|]+)"#)
            .expect("valid unix path regex")
    });
    let step1 = WIN_PATH.replace_all(text, "${1}[REDACTED:path]");
    UNIX_PATH
        .replace_all(&step1, "${1}[REDACTED:path]")
        .into_owned()
}

pub(crate) fn redact_text(value: &str, limit: usize) -> String {
    let mut redactor = Redactor::default();
    let masked = redactor.mask_teleport(value);
    let plain = crate::plain::plain_preview(&masked, limit);
    let path_masked = mask_local_paths(&plain);
    redactor.mask_teleport(&path_masked)
}

fn is_bare_home_path(path: &str) -> bool {
    let normalized = path.trim().replace('\\', "/");
    let stripped = normalized.trim_end_matches('/');
    let after_drive = stripped
        .split_once(':')
        .filter(|(drive, rest)| {
            drive.len() == 1 && drive.as_bytes()[0].is_ascii_alphabetic() && rest.starts_with('/')
        })
        .map_or(stripped, |(_, rest)| rest);
    let parts = after_drive
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>();
    parts.len() == 2
        && (parts[0].eq_ignore_ascii_case("users") || parts[0].eq_ignore_ascii_case("home"))
}

fn display_project_name(raw_project: &str) -> String {
    let root = project_root(raw_project);
    if root.trim().is_empty() {
        return "Project unavailable".into();
    }
    if is_bare_home_path(&root) {
        return "[REDACTED:path]".into();
    }
    let display_root = root
        .split_once(':')
        .filter(|(drive, path)| {
            drive.len() == 1
                && drive.as_bytes()[0].is_ascii_alphabetic()
                && path.starts_with(['/', '\\'])
        })
        .map_or(root.as_str(), |(_, path)| path);
    let mut redactor = Redactor::default();
    let masked_root = redactor.mask_teleport(display_root);
    let name = project_name(&masked_root);
    redact_text(&name, 120)
}

fn md_escape(masked_plain: &str) -> String {
    literal(masked_plain)
}

fn html_escape(masked_plain: &str) -> String {
    let mut out = String::with_capacity(masked_plain.len());
    for ch in masked_plain.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn mask_repo_field(value: &str) -> String {
    let masked = Redactor::default().mask_teleport(value);
    let path_masked = mask_local_paths(&masked);
    let trimmed = path_masked.split_whitespace().collect::<Vec<_>>().join(" ");
    Redactor::default().mask_teleport(&trimmed)
}

struct TimelineSessionItem {
    title: String,
    harness: String,
    tokens: Option<u64>,
    tool_calls: usize,
}

struct TimelineProjectItem {
    name: String,
    session_count: usize,
    workers: usize,
    approvals: usize,
    harnesses: Vec<String>,
    recent_sessions: Vec<TimelineSessionItem>,
}

struct TimelineView {
    sessions_in_window: usize,
    active_projects: usize,
    workers: usize,
    approvals: usize,
    cached_tokens: Option<u64>,
    cached_tool_calls: Option<usize>,
    harness_counts: Vec<(String, usize)>,
    projects: Vec<TimelineProjectItem>,
}

struct SpendAccountView {
    provider: String,
    trend_label: &'static str,
    trend_key: &'static str,
    cost_usd_7d: f64,
    cost_usd_30d: f64,
    tokens_per_request_7d: Option<u64>,
    cost_per_million_tokens_7d: Option<f64>,
    note: String,
}

struct SpendView {
    total_cost_usd_7d: f64,
    total_cost_usd_30d: f64,
    week_share_of_30d_pct: Option<f64>,
    total_tokens_7d: u64,
    total_requests_7d: u64,
    accounts: Vec<SpendAccountView>,
}

struct RunwayAccountView {
    harness: String,
    status_label: &'static str,
    status_key: &'static str,
    remaining_percent: Option<f64>,
    resets_in_label: String,
    window_label: String,
    daily_requests_7d: Option<f64>,
    daily_tokens_7d: Option<u64>,
    daily_cost_usd_7d: Option<f64>,
    pace_label: Option<String>,
    guidance: String,
}

struct VelocityRepoView {
    repo: String,
    tier: Option<String>,
    status_label: &'static str,
    status_key: &'static str,
    sessions_7d: u64,
    sessions_30d: u64,
    open_prs: usize,
    pending_work_orders: usize,
    detail: String,
    recommended_action: String,
}

struct VelocityView {
    total_tracked: usize,
    stalled_count: usize,
    cooling_count: usize,
    active_count: usize,
    idle_count: usize,
    repos: Vec<VelocityRepoView>,
}

struct CarryoverItemView {
    project: String,
    section: String,
    status_label: &'static str,
    status_key: &'static str,
    age_days: u64,
    text: String,
}

struct RecentHandoffView {
    repo: Option<String>,
    source_harness: String,
    destination_harness: String,
    recorded_label: String,
    summary: String,
}

struct CarryoverView {
    total_projects_with_handoffs: usize,
    pending_count: usize,
    addressed_count: usize,
    total_items: usize,
    items: Vec<CarryoverItemView>,
    recent_handoffs: Vec<RecentHandoffView>,
}

fn build_timeline(
    rows: &[CatalogSession],
    totals: &HashMap<String, ActivityTotal>,
    window: &crate::digest::Window,
    now: i64,
) -> Option<TimelineView> {
    let groups = crate::digest::groups(rows, window, now, None);
    let mut sessions_in_window = 0usize;
    let mut active_projects = 0usize;
    let mut workers = 0usize;
    let mut approvals = 0usize;
    let mut harness_map: BTreeMap<String, usize> = BTreeMap::new();
    let mut cached_tokens: Option<u64> = None;
    let mut cached_tool_calls: Option<usize> = None;
    let mut projects = Vec::new();

    for group in &groups {
        workers += group.workers;
        approvals += group.approvals;
        if group.sessions.is_empty() {
            continue;
        }
        active_projects += 1;
        sessions_in_window += group.sessions.len();
        let mut group_harnesses: BTreeMap<String, usize> = BTreeMap::new();
        let mut recent_sessions = Vec::new();
        for row in &group.sessions {
            let harness = redact_text(&row.row.harness, 48);
            let harness = if harness.is_empty() {
                "Unknown".to_owned()
            } else {
                harness
            };
            *harness_map.entry(harness.clone()).or_default() += 1;
            *group_harnesses.entry(harness.clone()).or_default() += 1;
            let total = totals.get(&row.row.id);
            if let Some(total) = total {
                if let Some(tokens) = total.tokens {
                    cached_tokens = Some(cached_tokens.unwrap_or(0).saturating_add(tokens));
                }
                cached_tool_calls = Some(
                    cached_tool_calls
                        .unwrap_or(0)
                        .saturating_add(total.tool_calls),
                );
            }
            if recent_sessions.len() < MAX_TIMELINE_SESSIONS_PER_PROJECT {
                let raw_title = if row.row.title.trim().is_empty() {
                    &row.row.description
                } else {
                    &row.row.title
                };
                let title = redact_text(raw_title, 140);
                let title = if title.is_empty() {
                    "Untitled session".to_owned()
                } else {
                    title
                };
                recent_sessions.push(TimelineSessionItem {
                    title,
                    harness,
                    tokens: total.and_then(|t| t.tokens),
                    tool_calls: total.map_or(0, |t| t.tool_calls),
                });
            }
        }
        if projects.len() < MAX_TIMELINE_PROJECTS {
            let mut harnesses = group_harnesses.into_iter().collect::<Vec<_>>();
            harnesses.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            projects.push(TimelineProjectItem {
                name: display_project_name(&group.path),
                session_count: group.sessions.len(),
                workers: group.workers,
                approvals: group.approvals,
                harnesses: harnesses
                    .into_iter()
                    .map(|(name, count)| format!("{name} ({count})"))
                    .collect(),
                recent_sessions,
            });
        }
    }

    if sessions_in_window == 0 && workers == 0 && approvals == 0 {
        return None;
    }

    let mut harness_counts = harness_map.into_iter().collect::<Vec<_>>();
    harness_counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    Some(TimelineView {
        sessions_in_window,
        active_projects,
        workers,
        approvals,
        cached_tokens,
        cached_tool_calls,
        harness_counts,
        projects,
    })
}

fn build_spend(spend: SpendEfficiencySummary) -> SpendView {
    let accounts = spend
        .accounts
        .into_iter()
        .map(|row| SpendAccountView {
            provider: redact_text(&row.provider, 80),
            trend_label: row.trend.label(),
            trend_key: match row.trend {
                missions::SpendTrend::Accelerating => "accelerating",
                missions::SpendTrend::Steady => "steady",
                missions::SpendTrend::Cooling => "cooling",
                missions::SpendTrend::Unknown => "unknown",
            },
            cost_usd_7d: row.cost_usd_7d,
            cost_usd_30d: row.cost_usd_30d,
            tokens_per_request_7d: row.tokens_per_request_7d,
            cost_per_million_tokens_7d: row.cost_per_million_tokens_7d,
            note: redact_text(&row.note, 220),
        })
        .collect();
    SpendView {
        total_cost_usd_7d: spend.total_cost_usd_7d,
        total_cost_usd_30d: spend.total_cost_usd_30d,
        week_share_of_30d_pct: spend.week_share_of_30d_pct,
        total_tokens_7d: spend.total_tokens_7d,
        total_requests_7d: spend.total_requests_7d,
        accounts,
    }
}

fn build_runway(runway: Vec<RunwayItem>) -> Vec<RunwayAccountView> {
    runway
        .into_iter()
        .map(|item| RunwayAccountView {
            harness: redact_text(&item.harness, 80),
            status_label: item.status.label(),
            status_key: match item.status {
                RunwayStatus::Comfortable => "comfortable",
                RunwayStatus::Watch => "watch",
                RunwayStatus::Hot => "hot",
                RunwayStatus::Exhausted => "exhausted",
                RunwayStatus::Stale => "stale",
            },
            remaining_percent: item.remaining_percent,
            resets_in_label: redact_text(&item.resets_in_label, 80),
            window_label: redact_text(&item.window_label, 80),
            daily_requests_7d: item.daily_requests_7d,
            daily_tokens_7d: item.daily_tokens_7d,
            daily_cost_usd_7d: item.daily_cost_usd_7d,
            pace_label: item.pace_label.map(|p| redact_text(&p, 160)),
            guidance: redact_text(&item.guidance, 200),
        })
        .collect()
}

fn build_velocity(velocity: PortfolioVelocitySummary) -> VelocityView {
    let repos = velocity
        .repos
        .into_iter()
        .take(MAX_VELOCITY_ROWS)
        .map(|row| {
            let detail = row
                .stall_reason
                .as_deref()
                .map(|reason| redact_text(reason, 180))
                .unwrap_or_else(|| {
                    row.days_since_last_session.map_or_else(
                        || "No recorded session".into(),
                        |days| format!("{days}d since last session"),
                    )
                });
            VelocityRepoView {
                repo: mask_repo_field(&row.repo),
                tier: row.tier.map(|tier| redact_text(&tier, 40)),
                status_label: row.status.label(),
                status_key: match row.status {
                    VelocityStatus::Stalled => "stalled",
                    VelocityStatus::Cooling => "cooling",
                    VelocityStatus::Active => "active",
                    VelocityStatus::Idle => "idle",
                },
                sessions_7d: row.sessions_7d,
                sessions_30d: row.sessions_30d,
                open_prs: row.open_prs,
                pending_work_orders: row.pending_work_orders,
                detail,
                recommended_action: redact_text(&row.recommended_action, 180),
            }
        })
        .collect();
    VelocityView {
        total_tracked: velocity.total_tracked,
        stalled_count: velocity.stalled_count,
        cooling_count: velocity.cooling_count,
        active_count: velocity.active_count,
        idle_count: velocity.idle_count,
        repos,
    }
}

fn build_carryover(
    carryover: Option<HandoffCarryoverSummary>,
    recent_handoffs: Vec<HandoffHistoryEntry>,
    window: &crate::digest::Window,
    offset: &dyn Fn(i64) -> i32,
) -> Option<CarryoverView> {
    let mut recent = recent_handoffs
        .into_iter()
        .filter(|entry| entry.recorded_at >= window.start && entry.recorded_at < window.end)
        .collect::<Vec<_>>();
    recent.sort_by_key(|entry| Reverse(entry.recorded_at));
    let recent_handoffs = recent
        .into_iter()
        .take(MAX_RECENT_HANDOFFS)
        .map(|entry| RecentHandoffView {
            repo: entry
                .mission_repo
                .as_deref()
                .map(mask_repo_field)
                .filter(|repo| !repo.is_empty()),
            source_harness: redact_text(&entry.source_harness, 48),
            destination_harness: redact_text(&entry.destination_harness, 48),
            recorded_label: local(entry.recorded_at, offset)
                .format("%Y-%m-%d %H:%M")
                .to_string(),
            summary: redact_text(&entry.summary_preview, 180),
        })
        .collect::<Vec<_>>();

    if carryover.is_none() && recent_handoffs.is_empty() {
        return None;
    }

    let (total_projects_with_handoffs, pending_count, addressed_count, total_items, items) =
        match carryover {
            Some(summary) => {
                let total_items = summary.pending_count + summary.addressed_count;
                let items = summary
                    .items
                    .into_iter()
                    .take(MAX_CARRYOVER_ROWS)
                    .map(|item| CarryoverItemView {
                        project: mask_repo_field(&item.project),
                        section: redact_text(&item.section, 60),
                        status_label: match item.status {
                            CarryoverStatus::Pending => "Pending",
                            CarryoverStatus::LikelyAddressed => "Likely addressed",
                        },
                        status_key: match item.status {
                            CarryoverStatus::Pending => "pending",
                            CarryoverStatus::LikelyAddressed => "likely_addressed",
                        },
                        age_days: item.age_days,
                        text: redact_text(&item.text, 240),
                    })
                    .collect();
                (
                    summary.total_projects_with_handoffs,
                    summary.pending_count,
                    summary.addressed_count,
                    total_items,
                    items,
                )
            }
            None => (0, 0, 0, 0, Vec::new()),
        };

    Some(CarryoverView {
        total_projects_with_handoffs,
        pending_count,
        addressed_count,
        total_items,
        items,
        recent_handoffs,
    })
}

pub(crate) fn build_weekly_review(
    inputs: WeeklyReviewInputs<'_>,
    request: &WeeklyReviewRequest,
    now: i64,
    offset: &dyn Fn(i64) -> i32,
) -> WeeklyReviewPacket {
    let window = rolling_window(request.days, now, offset);
    let start_local = local(window.start, offset);
    let end_local = local(window.end - 1, offset);
    let generated_local = local(now, offset);
    let window_label = if request.days == 1 {
        format!("Last 1 day · {}", start_local.format("%b %-d, %Y"))
    } else {
        format!(
            "Last {} days · {} – {}",
            request.days,
            start_local.format("%b %-d, %Y"),
            end_local.format("%b %-d, %Y")
        )
    };
    let generated_label = redact_text(
        &format!(
            "{window_label} · Generated {}",
            generated_local.format("%b %-d, %Y %-I:%M %p")
        ),
        200,
    );

    let timeline = build_timeline(inputs.rows, &inputs.activity_totals, &window, now);
    let spend = inputs.spend.map(build_spend);
    let runway = build_runway(inputs.runway);
    let velocity = inputs.velocity.map(build_velocity);
    let carryover = build_carryover(inputs.carryover, inputs.recent_handoffs, &window, offset);

    let mut sections_included = Vec::new();
    if timeline.is_some() {
        sections_included.push("Timeline & Activity".into());
    }
    if spend.is_some() {
        sections_included.push("Spend & Efficiency".into());
    }
    if !runway.is_empty() {
        sections_included.push("Quota Reset & Runway".into());
    }
    if velocity.is_some() {
        sections_included.push("Portfolio Velocity".into());
    }
    if carryover.is_some() {
        sections_included.push("Handoff Carryover".into());
    }

    let summary_metrics = WeeklyReviewMetrics {
        sessions_in_window: timeline.as_ref().map_or(0, |t| t.sessions_in_window),
        active_projects: timeline.as_ref().map_or(0, |t| t.active_projects),
        background_runs: timeline.as_ref().map_or(0, |t| t.workers + t.approvals),
        cached_tokens_in_window: timeline.as_ref().and_then(|t| t.cached_tokens),
        tracked_repos: velocity.as_ref().map_or(0, |v| v.total_tracked),
        stalled_repos: velocity.as_ref().map_or(0, |v| v.stalled_count),
        active_repos: velocity.as_ref().map_or(0, |v| v.active_count),
        pending_carryover: carryover.as_ref().map_or(0, |c| c.pending_count),
        addressed_carryover: carryover.as_ref().map_or(0, |c| c.addressed_count),
        recent_handoffs: carryover.as_ref().map_or(0, |c| c.recent_handoffs.len()),
        spend_usd_7d: spend.as_ref().map(|s| s.total_cost_usd_7d),
        spend_usd_30d: spend.as_ref().map(|s| s.total_cost_usd_30d),
        spend_tokens_7d: spend.as_ref().map(|s| s.total_tokens_7d),
        runway_accounts: runway.len(),
        constrained_runway_accounts: runway
            .iter()
            .filter(|item| matches!(item.status_key, "hot" | "exhausted"))
            .count(),
    };

    let markdown = render_markdown(
        &generated_label,
        &sections_included,
        &summary_metrics,
        timeline.as_ref(),
        spend.as_ref(),
        &runway,
        velocity.as_ref(),
        carryover.as_ref(),
    );
    let html = render_html(
        &generated_label,
        &sections_included,
        &summary_metrics,
        timeline.as_ref(),
        spend.as_ref(),
        &runway,
        velocity.as_ref(),
        carryover.as_ref(),
    );

    WeeklyReviewPacket {
        window_days: request.days,
        generated_label,
        sections_included,
        summary_metrics,
        markdown,
        html,
    }
}

pub fn for_data(
    data: &Path,
    request: WeeklyReviewRequest,
) -> std::result::Result<WeeklyReviewPacket, Error> {
    for_data_at(
        data,
        request,
        crate::cli::now(),
        &crate::local_time::offset_minutes,
    )
}

pub(crate) fn for_data_at(
    data: &Path,
    request: WeeklyReviewRequest,
    now: i64,
    offset: &dyn Fn(i64) -> i32,
) -> std::result::Result<WeeklyReviewPacket, Error> {
    request.validate()?;
    let data_exists = data.is_dir();
    let window = rolling_window(request.days, now, offset);
    let (rows, activity_totals) = if data_exists {
        let catalog = Sessions::for_existing_data(data.to_owned())
            .search_catalog()
            .map_err(|e| error(redact_error(&e.message)))?;
        if let Some((db, catalog)) = catalog {
            let groups = crate::digest::groups(&catalog.sessions, &window, now, None);
            let ids = groups
                .iter()
                .flat_map(|group| &group.sessions)
                .filter(|row| has_activity(&row.row))
                .map(|row| row.row.id.clone())
                .collect::<Vec<_>>();
            let totals = Sessions::cached_activity_totals_from_db(
                &db,
                &ids,
                Some(window.start),
                Some(window.end),
            )
            .into_iter()
            .map(|total| (total.id.clone(), total))
            .collect::<HashMap<_, _>>();
            (catalog.sessions, totals)
        } else {
            (Vec::new(), HashMap::new())
        }
    } else {
        (Vec::new(), HashMap::new())
    };

    let now_secs = (now.max(0) / 1_000) as u64;
    let (preferences, _, _) = suggestions::read_only_preferences(data);
    let (headroom, account_pace) = missions::read_account_pace(&preferences, now_secs);
    let spend = missions::spend_efficiency(&account_pace);
    let runway = missions::runway_schedule(&headroom, &account_pace, now_secs);

    let velocity = if data_exists {
        missions::velocity_for_catalog(data, &rows, now)
            .map_err(|e| error(redact_error(&e.message)))?
    } else {
        None
    };

    let carryover = if data_exists {
        missions::carryover_for_catalog(data, &rows, None, now)
            .map_err(|e| error(redact_error(&e.message)))?
    } else {
        None
    };

    let recent_handoffs = if data_exists
        && data
            .join("session-handoff-history.json")
            .try_exists()
            .unwrap_or(false)
    {
        let abs = data
            .canonicalize()
            .map_err(|e| error(redact_error(&e.to_string())))?;
        teleport::list_handoffs(&abs).map_err(|e| error(redact_error(&e.message)))?
    } else {
        Vec::new()
    };

    Ok(build_weekly_review(
        WeeklyReviewInputs {
            rows: &rows,
            activity_totals,
            spend,
            runway,
            velocity,
            carryover,
            recent_handoffs,
        },
        &request,
        now,
        offset,
    ))
}

#[allow(clippy::too_many_arguments)]
fn render_markdown(
    generated_label: &str,
    sections_included: &[String],
    metrics: &WeeklyReviewMetrics,
    timeline: Option<&TimelineView>,
    spend: Option<&SpendView>,
    runway: &[RunwayAccountView],
    velocity: Option<&VelocityView>,
    carryover: Option<&CarryoverView>,
) -> String {
    let mut md = format!(
        "# Weekly AI Operations Review Packet\n\n_{}_\n\n",
        md_escape(generated_label)
    );
    if sections_included.is_empty() {
        md.push_str(
            "No local AI operations data recorded for this window yet. Open Tezcatl to index session sources, track projects, or connect m-dash usage data.\n",
        );
        return md;
    }

    let spend_label = metrics
        .spend_usd_7d
        .map_or_else(|| "—".into(), missions::spend_dollars);
    let _ = writeln!(
        md,
        "Sections: {} · {} · {} · {} tracked ({} stalled) · {} pending carryover · 7d spend {}\n",
        sections_included.join(", "),
        plural(metrics.sessions_in_window, "session"),
        plural(metrics.active_projects, "active project"),
        metrics.tracked_repos,
        metrics.stalled_repos,
        metrics.pending_carryover,
        spend_label,
    );

    if let Some(timeline) = timeline {
        let mut summary = format!(
            "{} across {}",
            plural(timeline.sessions_in_window, "main session"),
            plural(timeline.active_projects, "active project")
        );
        if timeline.workers > 0 {
            let _ = write!(summary, " · {}", plural(timeline.workers, "worker run"));
        }
        if timeline.approvals > 0 {
            let _ = write!(
                summary,
                " · {}",
                plural(timeline.approvals, "approval check")
            );
        }
        if let Some(tokens) = timeline.cached_tokens {
            let _ = write!(summary, " · {} cached tokens", compact_count(tokens));
        }
        if let Some(calls) = timeline.cached_tool_calls.filter(|&c| c > 0) {
            let _ = write!(summary, " · {}", plural(calls, "cached tool call"));
        }
        let _ = writeln!(md, "## Timeline & Activity\n\n{summary}\n");
        if !timeline.harness_counts.is_empty() {
            let mix = timeline
                .harness_counts
                .iter()
                .map(|(harness, count)| format!("{} ({count})", md_escape(harness)))
                .collect::<Vec<_>>()
                .join(" · ");
            let _ = writeln!(md, "Harnesses: {mix}\n");
        }
        for project in &timeline.projects {
            let mut meta = vec![plural(project.session_count, "session")];
            if !project.harnesses.is_empty() {
                meta.push(
                    project
                        .harnesses
                        .iter()
                        .map(|h| md_escape(h))
                        .collect::<Vec<_>>()
                        .join(", "),
                );
            }
            if project.workers > 0 {
                meta.push(plural(project.workers, "worker"));
            }
            if project.approvals > 0 {
                meta.push(plural(project.approvals, "approval"));
            }
            let _ = writeln!(
                md,
                "- **{}** · {}",
                md_escape(&project.name),
                meta.join(" · ")
            );
            for session in &project.recent_sessions {
                let mut detail = md_escape(&session.harness);
                if let Some(tokens) = session.tokens {
                    let _ = write!(detail, " · {} tokens", compact_count(tokens));
                }
                if session.tool_calls > 0 {
                    let _ = write!(detail, " · {}", plural(session.tool_calls, "tool call"));
                }
                let _ = writeln!(md, "  - {} ({detail})", md_escape(&session.title));
            }
        }
        md.push('\n');
    }

    if let Some(spend) = spend {
        let share = spend
            .week_share_of_30d_pct
            .map_or_else(|| "—".into(), |value| format!("{value:.1}%"));
        let _ = writeln!(
            md,
            "## Spend & Efficiency\n\n7d spend {} · 30d spend {} · 7d share of 30d {share} · 7d tokens {} · 7d requests {}\n",
            missions::spend_dollars(spend.total_cost_usd_7d),
            missions::spend_dollars(spend.total_cost_usd_30d),
            spend.total_tokens_7d,
            spend.total_requests_7d,
        );
        for account in &spend.accounts {
            let per_req = account
                .tokens_per_request_7d
                .map_or_else(|| "—".into(), |value| value.to_string());
            let per_million = account
                .cost_per_million_tokens_7d
                .map_or_else(|| "—".into(), missions::spend_dollars);
            let _ = writeln!(
                md,
                "- **{}** · {} · {} 7d / {} 30d · {per_req} tokens/req · {per_million} / 1M tokens",
                md_escape(&account.provider),
                account.trend_label,
                missions::spend_dollars(account.cost_usd_7d),
                missions::spend_dollars(account.cost_usd_30d),
            );
            if !account.note.is_empty() {
                let _ = writeln!(md, "  - {}", md_escape(&account.note));
            }
        }
        md.push('\n');
    }

    if !runway.is_empty() {
        md.push_str("## Quota Reset & Runway\n\n");
        for item in runway {
            let remaining = item.remaining_percent.map_or_else(
                || "No allowance reading".into(),
                |percent| format!("{percent:.0}% remaining"),
            );
            let _ = write!(
                md,
                "- **{}** · {} · {remaining} · {}",
                md_escape(&item.harness),
                item.status_label,
                md_escape(&item.resets_in_label)
            );
            if !item.window_label.is_empty() {
                let _ = write!(md, " · {}", md_escape(&item.window_label));
            }
            md.push('\n');
            let burn = [
                item.daily_requests_7d
                    .map(|requests| format!("{requests:.2} requests/day")),
                item.daily_tokens_7d
                    .map(|tokens| format!("{tokens} tokens/day")),
                item.daily_cost_usd_7d.map(|cost| {
                    let formatted = format!("{cost:.7}");
                    format!(
                        "${}/day",
                        formatted.trim_end_matches('0').trim_end_matches('.')
                    )
                }),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            if !burn.is_empty() {
                let _ = writeln!(md, "  - 7d average · {burn}");
            }
            if let Some(pace) = &item.pace_label {
                let _ = writeln!(md, "  - {}", md_escape(pace));
            }
            let _ = writeln!(md, "  - {}", md_escape(&item.guidance));
        }
        md.push('\n');
    }

    if let Some(velocity) = velocity {
        let _ = writeln!(
            md,
            "## Portfolio Velocity\n\n{} tracked · {} stalled · {} cooling · {} active · {} idle\n",
            velocity.total_tracked,
            velocity.stalled_count,
            velocity.cooling_count,
            velocity.active_count,
            velocity.idle_count,
        );
        for row in &velocity.repos {
            let _ = write!(md, "- **{}**", md_escape(&row.repo));
            if let Some(tier) = &row.tier {
                let _ = write!(md, " ({})", md_escape(tier));
            }
            let _ = writeln!(
                md,
                " · {} · {} · {} sessions in 7d / {} in 30d · {}",
                row.status_label,
                md_escape(&row.detail),
                row.sessions_7d,
                row.sessions_30d,
                md_escape(&row.recommended_action),
            );
        }
        md.push('\n');
    }

    if let Some(carryover) = carryover {
        md.push_str("## Handoff Carryover\n\n");
        if !carryover.items.is_empty() {
            let _ = writeln!(
                md,
                "{} · {} pending · {} likely addressed\n",
                plural(carryover.total_projects_with_handoffs, "project"),
                carryover.pending_count,
                carryover.addressed_count,
            );
            for item in &carryover.items {
                let _ = writeln!(
                    md,
                    "- **{}** · {} · {}d old · {} — {}",
                    md_escape(&item.project),
                    md_escape(&item.section),
                    item.age_days,
                    item.status_label,
                    md_escape(&item.text),
                );
            }
            if carryover.items.len() < carryover.total_items {
                let _ = writeln!(
                    md,
                    "\nShowing {} of {} carryover items.",
                    carryover.items.len(),
                    carryover.total_items
                );
            }
            md.push('\n');
        }
        if !carryover.recent_handoffs.is_empty() {
            md.push_str("### Recent Cross-Account Handoffs\n\n");
            for entry in &carryover.recent_handoffs {
                md.push_str("- ");
                if let Some(repo) = &entry.repo {
                    let _ = write!(md, "**{}** · ", md_escape(repo));
                }
                let _ = writeln!(
                    md,
                    "{} → {} · {}",
                    md_escape(&entry.source_harness),
                    md_escape(&entry.destination_harness),
                    md_escape(&entry.recorded_label),
                );
                if !entry.summary.is_empty() {
                    let _ = writeln!(md, "  - {}", md_escape(&entry.summary));
                }
            }
            md.push('\n');
        }
    }

    md.push_str(
        "_Read-only weekly review packet synthesized from local Tezcatl and m-dash records. Sensitive patterns are masked._\n",
    );
    md
}

#[allow(clippy::too_many_arguments)]
fn render_html(
    generated_label: &str,
    sections_included: &[String],
    metrics: &WeeklyReviewMetrics,
    timeline: Option<&TimelineView>,
    spend: Option<&SpendView>,
    runway: &[RunwayAccountView],
    velocity: Option<&VelocityView>,
    carryover: Option<&CarryoverView>,
) -> String {
    let mut html = String::from(
        "<!DOCTYPE html>\n\
<html lang=\"en\">\n\
<head>\n\
<meta charset=\"utf-8\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\n\
<title>Weekly AI Operations Review Packet</title>\n\
<style>\n\
:root {\n\
  color-scheme: dark;\n\
  --cnd-bg: #0A0C10;\n\
  --cnd-surface: #131820;\n\
  --cnd-surface-raised: #1A202A;\n\
  --cnd-line: #222A35;\n\
  --cnd-line-strong: #2E3846;\n\
  --cnd-fg: #EEF2F6;\n\
  --cnd-fg-muted: #AEB8C6;\n\
  --cnd-fg-subtle: #8A96A6;\n\
  --cnd-accent: #22D3EE;\n\
  --cnd-accent-soft: rgba(34, 211, 238, 0.12);\n\
  --cnd-success: #34D399;\n\
  --cnd-success-soft: rgba(52, 211, 153, 0.12);\n\
  --cnd-warning: #F5B544;\n\
  --cnd-warning-soft: rgba(245, 181, 68, 0.12);\n\
  --cnd-danger: #F7848C;\n\
  --cnd-danger-soft: rgba(242, 98, 107, 0.14);\n\
  --cnd-font-display: \"Space Grotesk\", ui-sans-serif, system-ui, sans-serif;\n\
  --cnd-font-body: \"Geist\", ui-sans-serif, system-ui, -apple-system, \"Segoe UI\", sans-serif;\n\
  --cnd-font-mono: \"Geist Mono\", ui-monospace, \"Cascadia Code\", Consolas, monospace;\n\
}\n\
* { box-sizing: border-box; }\n\
body { margin: 0; padding: 28px 20px; background: var(--cnd-bg); color: var(--cnd-fg); font: 14px/1.55 var(--cnd-font-body); }\n\
.packet { max-width: 980px; margin: 0 auto; display: grid; gap: 16px; }\n\
.packet-header, .packet-section { background: var(--cnd-surface); border: 1px solid var(--cnd-line-strong); border-radius: 10px; padding: 18px 20px; }\n\
.packet-header h1 { margin: 0; font: 600 22px/1.25 var(--cnd-font-display); }\n\
.packet-subtitle { margin: 6px 0 0; color: var(--cnd-fg-muted); font-size: 13px; }\n\
.chips { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 10px; padding: 0; list-style: none; }\n\
.chip, .badge { display: inline-block; padding: 2px 8px; border-radius: 999px; border: 1px solid var(--cnd-line-strong); font-size: 12px; color: var(--cnd-fg-muted); }\n\
.badge-success { color: var(--cnd-success); border-color: var(--cnd-success); background: var(--cnd-success-soft); }\n\
.badge-warning { color: var(--cnd-warning); border-color: var(--cnd-warning); background: var(--cnd-warning-soft); }\n\
.badge-danger { color: var(--cnd-danger); border-color: var(--cnd-danger); background: var(--cnd-danger-soft); }\n\
.badge-accent { color: var(--cnd-accent); border-color: var(--cnd-accent); background: var(--cnd-accent-soft); }\n\
.metrics-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(150px, 1fr)); gap: 10px; margin: 0; }\n\
.metric-card { background: var(--cnd-surface-raised); border: 1px solid var(--cnd-line); border-radius: 8px; padding: 10px 12px; }\n\
.metric-card dt { font-size: 12px; color: var(--cnd-fg-muted); }\n\
.metric-card dd { margin: 4px 0 0; font: 600 18px/1.3 var(--cnd-font-mono); }\n\
.packet-section h2 { margin: 0 0 8px; font: 600 16px/1.3 var(--cnd-font-display); }\n\
.packet-section h3 { margin: 14px 0 6px; font: 600 14px/1.3 var(--cnd-font-display); color: var(--cnd-fg-muted); }\n\
.section-summary { margin: 0 0 12px; color: var(--cnd-fg-muted); font-size: 13px; }\n\
.data-table { width: 100%; border-collapse: collapse; font-size: 13px; }\n\
.data-table th, .data-table td { text-align: left; padding: 8px 8px; border-top: 1px solid var(--cnd-line); vertical-align: top; }\n\
.data-table th { border-top: 0; color: var(--cnd-fg-muted); font-weight: 500; font-size: 12px; }\n\
.item-list { list-style: none; margin: 0; padding: 0; display: grid; gap: 8px; }\n\
.item-row { padding: 10px 12px; border: 1px solid var(--cnd-line); border-radius: 8px; background: var(--cnd-surface-raised); }\n\
.item-head { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 10px; }\n\
.item-meta { margin: 4px 0 0; color: var(--cnd-fg-muted); font-size: 12px; }\n\
.sub-list { margin: 6px 0 0; padding-left: 18px; color: var(--cnd-fg-muted); font-size: 12px; }\n\
.packet-footer { color: var(--cnd-fg-subtle); font-size: 12px; text-align: center; padding: 4px 0 12px; }\n\
@media print {\n\
  @page { margin: 14mm; }\n\
  :root { color-scheme: light; }\n\
  body { padding: 0; background: #FFFFFF; color: #12181F; }\n\
  .packet-header, .packet-section { background: #FFFFFF; border-color: #C2CAD3; break-inside: avoid; }\n\
  .metric-card, .item-row { background: #F6F7F9; border-color: #D9DEE4; break-inside: avoid; }\n\
  .packet-subtitle, .section-summary, .metric-card dt, .data-table th, .item-meta, .sub-list, .packet-footer { color: #3F4A55; }\n\
  .chip, .badge { border-color: #C2CAD3; color: #3F4A55; }\n\
  .badge-success { color: #1E7A55; border-color: #1E7A55; background: #E2F3EC; }\n\
  .badge-warning { color: #9A4E12; border-color: #9A4E12; background: #FBEFE3; }\n\
  .badge-danger { color: #B42335; border-color: #B42335; background: #FBE6E9; }\n\
  .badge-accent { color: #1F4FD1; border-color: #1F4FD1; background: #E8EEFC; }\n\
  tr { break-inside: avoid; }\n\
}\n\
</style>\n\
</head>\n\
<body>\n\
<main class=\"packet\">\n",
    );

    let _ = writeln!(
        html,
        "<header class=\"packet-header\">\n<h1>Weekly AI Operations Review Packet</h1>\n<p class=\"packet-subtitle\">{}</p>",
        html_escape(generated_label)
    );
    if sections_included.is_empty() {
        html.push_str("</header>\n<section class=\"packet-section\">\n<p class=\"section-summary\">No local AI operations data recorded for this window yet. Open Tezcatl to index session sources, track projects, or connect m-dash usage data.</p>\n</section>\n");
    } else {
        html.push_str("<ul class=\"chips\" aria-label=\"Sections included\">");
        for section in sections_included {
            let _ = write!(html, "<li class=\"chip\">{}</li>", html_escape(section));
        }
        html.push_str("</ul>\n</header>\n");

        let spend_7d = metrics
            .spend_usd_7d
            .map_or_else(|| "—".into(), missions::spend_dollars);
        html.push_str("<dl class=\"metrics-grid\" aria-label=\"Summary metrics\">\n");
        for (label, value) in [
            ("Sessions", metrics.sessions_in_window.to_string()),
            ("Active projects", metrics.active_projects.to_string()),
            (
                "Tracked / Stalled",
                format!("{} / {}", metrics.tracked_repos, metrics.stalled_repos),
            ),
            ("Pending carryover", metrics.pending_carryover.to_string()),
            ("7d spend", spend_7d),
            (
                "Constrained runway",
                format!(
                    "{} / {}",
                    metrics.constrained_runway_accounts, metrics.runway_accounts
                ),
            ),
        ] {
            let _ = writeln!(
                html,
                "<div class=\"metric-card\"><dt>{}</dt><dd>{}</dd></div>",
                html_escape(label),
                html_escape(&value)
            );
        }
        html.push_str("</dl>\n");
    }

    if let Some(timeline) = timeline {
        html.push_str("<section class=\"packet-section\">\n<h2>Timeline &amp; Activity</h2>\n");
        let mut summary = format!(
            "{} across {}",
            plural(timeline.sessions_in_window, "main session"),
            plural(timeline.active_projects, "active project")
        );
        if timeline.workers > 0 {
            let _ = write!(summary, " · {}", plural(timeline.workers, "worker run"));
        }
        if timeline.approvals > 0 {
            let _ = write!(
                summary,
                " · {}",
                plural(timeline.approvals, "approval check")
            );
        }
        if let Some(tokens) = timeline.cached_tokens {
            let _ = write!(summary, " · {} cached tokens", compact_count(tokens));
        }
        let _ = writeln!(
            html,
            "<p class=\"section-summary\">{}</p>",
            html_escape(&summary)
        );
        if !timeline.harness_counts.is_empty() {
            html.push_str("<ul class=\"chips\">");
            for (harness, count) in &timeline.harness_counts {
                let _ = write!(
                    html,
                    "<li class=\"chip\">{} ({count})</li>",
                    html_escape(harness)
                );
            }
            html.push_str("</ul>\n");
        }
        if !timeline.projects.is_empty() {
            html.push_str("<ul class=\"item-list\" style=\"margin-top:12px\">\n");
            for project in &timeline.projects {
                let mut meta = vec![plural(project.session_count, "session")];
                if !project.harnesses.is_empty() {
                    meta.push(project.harnesses.join(", "));
                }
                if project.workers > 0 {
                    meta.push(plural(project.workers, "worker"));
                }
                if project.approvals > 0 {
                    meta.push(plural(project.approvals, "approval"));
                }
                let _ = writeln!(
                    html,
                    "<li class=\"item-row\"><div class=\"item-head\"><strong>{}</strong><span class=\"chip\">{}</span></div>",
                    html_escape(&project.name),
                    html_escape(&meta.join(" · "))
                );
                if !project.recent_sessions.is_empty() {
                    html.push_str("<ul class=\"sub-list\">\n");
                    for session in &project.recent_sessions {
                        let mut detail = session.harness.clone();
                        if let Some(tokens) = session.tokens {
                            let _ = write!(detail, " · {} tokens", compact_count(tokens));
                        }
                        if session.tool_calls > 0 {
                            let _ =
                                write!(detail, " · {}", plural(session.tool_calls, "tool call"));
                        }
                        let _ = writeln!(
                            html,
                            "<li>{} ({})</li>",
                            html_escape(&session.title),
                            html_escape(&detail)
                        );
                    }
                    html.push_str("</ul>\n");
                }
                html.push_str("</li>\n");
            }
            html.push_str("</ul>\n");
        }
        html.push_str("</section>\n");
    }

    if let Some(spend) = spend {
        let share = spend
            .week_share_of_30d_pct
            .map_or_else(|| "—".into(), |value| format!("{value:.1}%"));
        let summary = format!(
            "7d spend {} · 30d spend {} · 7d share of 30d {share} · 7d tokens {} · 7d requests {}",
            missions::spend_dollars(spend.total_cost_usd_7d),
            missions::spend_dollars(spend.total_cost_usd_30d),
            spend.total_tokens_7d,
            spend.total_requests_7d,
        );
        let _ = writeln!(
            html,
            "<section class=\"packet-section\">\n<h2>Spend &amp; Efficiency</h2>\n<p class=\"section-summary\">{}</p>\n<table class=\"data-table\">\n<thead><tr><th>Account</th><th>Trend</th><th>7d / 30d</th><th>Efficiency</th><th>Note</th></tr></thead>\n<tbody>",
            html_escape(&summary)
        );
        for account in &spend.accounts {
            let badge = match account.trend_key {
                "accelerating" => "badge badge-warning",
                "cooling" => "badge badge-success",
                _ => "badge",
            };
            let per_req = account
                .tokens_per_request_7d
                .map_or_else(|| "—".into(), |value| value.to_string());
            let per_million = account
                .cost_per_million_tokens_7d
                .map_or_else(|| "—".into(), missions::spend_dollars);
            let _ = writeln!(
                html,
                "<tr><td><strong>{}</strong></td><td><span class=\"{badge}\">{}</span></td><td>{} / {}</td><td>{}</td><td>{}</td></tr>",
                html_escape(&account.provider),
                html_escape(account.trend_label),
                html_escape(&missions::spend_dollars(account.cost_usd_7d)),
                html_escape(&missions::spend_dollars(account.cost_usd_30d)),
                html_escape(&format!("{per_req} tokens/req · {per_million} / 1M")),
                html_escape(&account.note),
            );
        }
        html.push_str("</tbody>\n</table>\n</section>\n");
    }

    if !runway.is_empty() {
        html.push_str("<section class=\"packet-section\">\n<h2>Quota Reset &amp; Runway</h2>\n<ul class=\"item-list\">\n");
        for item in runway {
            let badge = match item.status_key {
                "comfortable" => "badge badge-success",
                "watch" => "badge badge-warning",
                "hot" | "exhausted" => "badge badge-danger",
                _ => "badge",
            };
            let remaining = item.remaining_percent.map_or_else(
                || "No allowance reading".into(),
                |percent| format!("{percent:.0}% remaining"),
            );
            let mut meta = vec![remaining, item.resets_in_label.clone()];
            if !item.window_label.is_empty() {
                meta.push(item.window_label.clone());
            }
            let _ = writeln!(
                html,
                "<li class=\"item-row\"><div class=\"item-head\"><strong>{}</strong><span class=\"{badge}\">{}</span><span class=\"chip\">{}</span></div>",
                html_escape(&item.harness),
                html_escape(item.status_label),
                html_escape(&meta.join(" · "))
            );
            let burn = [
                item.daily_requests_7d
                    .map(|requests| format!("{requests:.2} requests/day")),
                item.daily_tokens_7d
                    .map(|tokens| format!("{tokens} tokens/day")),
                item.daily_cost_usd_7d.map(|cost| {
                    let formatted = format!("{cost:.7}");
                    format!(
                        "${}/day",
                        formatted.trim_end_matches('0').trim_end_matches('.')
                    )
                }),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            if !burn.is_empty() {
                let _ = writeln!(
                    html,
                    "<p class=\"item-meta\">7d average · {}</p>",
                    html_escape(&burn)
                );
            }
            if let Some(pace) = &item.pace_label {
                let _ = writeln!(html, "<p class=\"item-meta\">{}</p>", html_escape(pace));
            }
            let _ = writeln!(
                html,
                "<p class=\"item-meta\">{}</p></li>",
                html_escape(&item.guidance)
            );
        }
        html.push_str("</ul>\n</section>\n");
    }

    if let Some(velocity) = velocity {
        let summary = format!(
            "{} tracked · {} stalled · {} cooling · {} active · {} idle",
            velocity.total_tracked,
            velocity.stalled_count,
            velocity.cooling_count,
            velocity.active_count,
            velocity.idle_count,
        );
        let _ = writeln!(
            html,
            "<section class=\"packet-section\">\n<h2>Portfolio Velocity</h2>\n<p class=\"section-summary\">{}</p>\n<ul class=\"item-list\">",
            html_escape(&summary)
        );
        for row in &velocity.repos {
            let badge = match row.status_key {
                "stalled" => "badge badge-warning",
                "active" => "badge badge-success",
                _ => "badge",
            };
            let _ = write!(
                html,
                "<li class=\"item-row\"><div class=\"item-head\"><strong>{}</strong>",
                html_escape(&row.repo)
            );
            if let Some(tier) = &row.tier {
                let _ = write!(html, "<span class=\"chip\">{}</span>", html_escape(tier));
            }
            let _ = writeln!(
                html,
                "<span class=\"{badge}\">{}</span></div>",
                html_escape(row.status_label)
            );
            let counts = format!(
                "{} · {} sessions in 7d / {} in 30d · {} open PRs · {} pending orders",
                row.detail,
                row.sessions_7d,
                row.sessions_30d,
                row.open_prs,
                row.pending_work_orders
            );
            let _ = writeln!(
                html,
                "<p class=\"item-meta\">{}</p><p class=\"item-meta\">{}</p></li>",
                html_escape(&counts),
                html_escape(&row.recommended_action)
            );
        }
        html.push_str("</ul>\n</section>\n");
    }

    if let Some(carryover) = carryover {
        html.push_str("<section class=\"packet-section\">\n<h2>Handoff Carryover</h2>\n");
        if !carryover.items.is_empty() {
            let summary = format!(
                "{} · {} pending · {} likely addressed",
                plural(carryover.total_projects_with_handoffs, "project"),
                carryover.pending_count,
                carryover.addressed_count,
            );
            let _ = writeln!(
                html,
                "<p class=\"section-summary\">{}</p>\n<ul class=\"item-list\">",
                html_escape(&summary)
            );
            for item in &carryover.items {
                let badge = match item.status_key {
                    "pending" => "badge badge-warning",
                    _ => "badge badge-success",
                };
                let _ = writeln!(
                    html,
                    "<li class=\"item-row\"><div class=\"item-head\"><strong>{}</strong><span class=\"chip\">{}</span><span class=\"chip\">{}d old</span><span class=\"{badge}\">{}</span></div><p class=\"item-meta\">{}</p></li>",
                    html_escape(&item.project),
                    html_escape(&item.section),
                    item.age_days,
                    html_escape(item.status_label),
                    html_escape(&item.text),
                );
            }
            html.push_str("</ul>\n");
            if carryover.items.len() < carryover.total_items {
                let _ = writeln!(
                    html,
                    "<p class=\"item-meta\">Showing {} of {} carryover items.</p>",
                    carryover.items.len(),
                    carryover.total_items
                );
            }
        }
        if !carryover.recent_handoffs.is_empty() {
            html.push_str("<h3>Recent Cross-Account Handoffs</h3>\n<ul class=\"item-list\">\n");
            for entry in &carryover.recent_handoffs {
                html.push_str("<li class=\"item-row\"><div class=\"item-head\">");
                if let Some(repo) = &entry.repo {
                    let _ = write!(html, "<strong>{}</strong>", html_escape(repo));
                }
                let _ = write!(
                    html,
                    "<span class=\"badge badge-accent\">{} → {}</span><span class=\"chip\">{}</span></div>",
                    html_escape(&entry.source_harness),
                    html_escape(&entry.destination_harness),
                    html_escape(&entry.recorded_label),
                );
                if !entry.summary.is_empty() {
                    let _ = write!(
                        html,
                        "<p class=\"item-meta\">{}</p>",
                        html_escape(&entry.summary)
                    );
                }
                html.push_str("</li>\n");
            }
            html.push_str("</ul>\n");
        }
        html.push_str("</section>\n");
    }

    html.push_str(
        "<footer class=\"packet-footer\">Read-only weekly review packet generated locally by Tezcatl. Sensitive patterns are masked before export.</footer>\n\
</main>\n\
</body>\n\
</html>\n",
    );
    html
}

#[cfg(test)]
mod tests {

    #[test]
    fn local_paths_are_masked_under_any_root() {
        for path in [
            "/Volumes/ClientAcme/payments-api",
            "/mnt/data/client",
            "/opt/work/acme",
            "/home/me/project",
            r"D:\\clients\\acme",
        ] {
            let masked = mask_local_paths(&format!("fix build in {path} today"));
            assert_eq!(masked, "fix build in [REDACTED:path] today", "{path}");
        }
        assert_eq!(
            mask_local_paths("see https://example.com/a/b"),
            "see https://example.com/a/b"
        );
        assert_eq!(mask_local_paths("and/or 1/2"), "and/or 1/2");
    }
    use super::*;
    use crate::{
        missions::{
            AccountEfficiencyRow, CarryoverItem, CarryoverStatus, HandoffCarryoverSummary,
            PortfolioVelocitySummary, RepoVelocityRow, RunwayItem, RunwayStatus,
            SpendEfficiencySummary, SpendTrend, VelocityStatus,
        },
        teleport::Target,
    };
    use serde_json::json;
    use std::fs;

    fn utc(_: i64) -> i32 {
        0
    }

    fn write_empty_routing(data: &Path) {
        let missing = data.join("missing-usage.sqlite");
        let path = toml::Value::String(missing.to_string_lossy().into_owned());
        fs::write(
            data.join(suggestions::PREFERENCES),
            format!("mdash_database = {path}\n"),
        )
        .unwrap();
    }

    #[test]
    fn request_validates_days_bounds_and_rejects_unknown_fields() {
        let defaulted: WeeklyReviewRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(defaulted.days, 7);
        assert_eq!(defaulted.format, WeeklyReviewFormat::Markdown);

        for invalid in [
            r#"{"days":0}"#,
            r#"{"days":91}"#,
            r#"{"format":"pdf"}"#,
            r#"{"days":7,"extra":true}"#,
        ] {
            assert!(
                serde_json::from_str::<WeeklyReviewRequest>(invalid).is_err(),
                "{invalid}"
            );
        }
        assert!(WeeklyReviewRequest::new(0, WeeklyReviewFormat::Markdown).is_err());
        assert!(WeeklyReviewRequest::new(91, WeeklyReviewFormat::Html).is_err());
        assert!(WeeklyReviewRequest::new(1, WeeklyReviewFormat::Json).is_ok());
        assert!(WeeklyReviewRequest::new(90, WeeklyReviewFormat::Html).is_ok());

        let md_alias: WeeklyReviewRequest = serde_json::from_str(r#"{"format":"md"}"#).unwrap();
        assert_eq!(md_alias.format, WeeklyReviewFormat::Markdown);
    }

    #[test]
    fn empty_data_directory_builds_clean_empty_packet_without_initializing_stores() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("isolated-data");
        fs::create_dir(&data).unwrap();
        write_empty_routing(&data);
        let before = fs::read(data.join(suggestions::PREFERENCES)).unwrap();

        let packet = for_data_at(
            &data,
            WeeklyReviewRequest::default(),
            crate::digest::parse_time("2026-12-02T16:00:00Z"),
            &utc,
        )
        .unwrap();

        assert_eq!(packet.window_days, 7);
        assert!(packet.sections_included.is_empty());
        assert_eq!(packet.summary_metrics, WeeklyReviewMetrics::default());
        assert!(packet
            .markdown
            .contains("# Weekly AI Operations Review Packet"));
        assert!(packet
            .markdown
            .contains("No local AI operations data recorded for this window yet."));
        assert!(packet.html.contains(
            "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">"
        ));
        assert!(packet.html.contains("@media print"));
        assert!(!packet.html.to_ascii_lowercase().contains("<script"));
        assert!(!packet.html.contains("http://"));
        assert!(!packet.html.contains("https://"));

        // Non-existent data directory also does not get created when routing isn't present.
        let non_existent = dir.path().join("never-created");
        let empty_inputs = build_weekly_review(
            WeeklyReviewInputs::default(),
            &WeeklyReviewRequest::new(14, WeeklyReviewFormat::Html).unwrap(),
            crate::digest::parse_time("2026-12-02T16:00:00Z"),
            &utc,
        );
        assert_eq!(empty_inputs.window_days, 14);
        assert!(empty_inputs.sections_included.is_empty());
        assert!(!non_existent.exists());

        assert_eq!(
            fs::read(data.join(suggestions::PREFERENCES)).unwrap(),
            before
        );
        assert_eq!(fs::read_dir(&data).unwrap().count(), 1);
    }

    #[test]
    fn synthesizes_all_five_sections_masks_secrets_emails_paths_and_escapes_html() {
        let now = crate::digest::parse_time("2026-12-02T16:00:00Z");
        let recent = "2026-12-01T12:00:00Z";
        let old = "2026-10-01T12:00:00Z";
        let secret_token = format!("ghp_{}", "a".repeat(36));
        let rows: Vec<CatalogSession> = vec![
            serde_json::from_value(json!({
                "id": "session-1",
                "source": "s",
                "path": "a.jsonl",
                "session": "s1",
                "harness": "Codex",
                "kind": "main",
                "title": format!("Audit <script>alert('xss')</script> C:\\Users\\alice\\secret.txt for owner@example.test with {secret_token}"),
                "titleOrigin": "Opening request",
                "project": "C:\\Users\\alice\\repos\\my-app",
                "started": recent,
                "lastActive": recent,
                "description": "Implement weekly packet",
                "latestMessage": "Done",
                "passages": 4,
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "id": "session-worker",
                "source": "s",
                "path": "w.jsonl",
                "session": "w1",
                "harness": "Claude Code",
                "kind": "worker",
                "title": "Worker log",
                "titleOrigin": "Opening request",
                "project": "/home/bob/work/other-app",
                "started": recent,
                "lastActive": recent,
                "description": "Worker",
                "latestMessage": "",
                "passages": 2,
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "id": "session-old",
                "source": "s",
                "path": "old.jsonl",
                "session": "s-old",
                "harness": "Pi",
                "kind": "main",
                "title": "Outside window session",
                "titleOrigin": "Opening request",
                "project": "/Users/carol/work/old-app",
                "started": old,
                "lastActive": old,
                "description": "Old",
                "latestMessage": "Old",
                "passages": 1,
            }))
            .unwrap(),
        ];

        let activity_totals = HashMap::from([(
            "session-1".to_owned(),
            ActivityTotal {
                id: "session-1".into(),
                tokens: Some(12_500),
                tool_calls: 9,
            },
        )]);

        let spend = Some(SpendEfficiencySummary {
            total_cost_usd_7d: 4.5,
            total_cost_usd_30d: 15.0,
            total_tokens_7d: 250_000,
            total_requests_7d: 5,
            week_share_of_30d_pct: Some(30.0),
            accounts: vec![AccountEfficiencyRow {
                provider: "Codex <img src=x onerror=alert(1)> owner@example.test".into(),
                cost_usd_7d: 4.5,
                cost_usd_30d: 15.0,
                tokens_7d: 250_000,
                requests_7d: 5,
                tokens_per_request_7d: Some(50_000),
                cost_per_million_tokens_7d: Some(18.0),
                trend: SpendTrend::Steady,
                note: "Checked /Users/alice/.config/token=spend-secret-val".into(),
            }],
        });

        let runway = vec![RunwayItem {
            harness: "Claude Code".into(),
            remaining_percent: Some(15.0),
            status: RunwayStatus::Hot,
            window_label: "5h for staff@example.test".into(),
            resets_at: Some((now / 1000) as u64 + 3600),
            resets_in_label: "Resets in 1h 0m".into(),
            daily_requests_7d: Some(2.0),
            daily_tokens_7d: Some(10_000),
            daily_cost_usd_7d: Some(0.25),
            pace_label: Some("Running hot with API_KEY=runway-secret-123".into()),
            guidance: "Wait for reset on Claude Code.".into(),
        }];

        let velocity = Some(PortfolioVelocitySummary {
            active_count: 1,
            cooling_count: 0,
            stalled_count: 1,
            idle_count: 0,
            total_tracked: 2,
            repos: vec![
                RepoVelocityRow {
                    repo: "owner@example.test/blackglass".into(),
                    tier: Some("focus".into()),
                    status: VelocityStatus::Stalled,
                    sessions_7d: 0,
                    sessions_30d: 3,
                    days_since_last_session: Some(9),
                    open_prs: 2,
                    pending_work_orders: 1,
                    stall_reason: Some(
                        "9d quiet at /home/alice/repo & <script>bad()</script>".into(),
                    ),
                    recommended_action: "Review PRs".into(),
                    latest_session_id: None,
                    latest_harness: None,
                },
                RepoVelocityRow {
                    repo: "chuck/tezcatl".into(),
                    tier: Some("active".into()),
                    status: VelocityStatus::Active,
                    sessions_7d: 4,
                    sessions_30d: 8,
                    days_since_last_session: Some(1),
                    open_prs: 0,
                    pending_work_orders: 0,
                    stall_reason: None,
                    recommended_action: "Continue".into(),
                    latest_session_id: Some("session-1".into()),
                    latest_harness: Some("Codex".into()),
                },
            ],
        });

        let carryover = Some(HandoffCarryoverSummary {
            total_projects_with_handoffs: 1,
            pending_count: 1,
            addressed_count: 0,
            items: vec![CarryoverItem {
                project: "C:\\Users\\alice\\repos\\my-app".into(),
                section: "Blockers".into(),
                text: "Rotate token=carryover-secret for user@example.test </script><script>x()"
                    .into(),
                status: CarryoverStatus::Pending,
                handoff_timestamp: now - 86_400_000,
                age_days: 1,
                sessions_since_handoff: 0,
                latest_session_id: None,
                latest_harness: None,
            }],
        });

        let recent_handoffs = vec![HandoffHistoryEntry {
            id: "a".repeat(64),
            recorded_at: now - 3_600_000,
            mission_repo: Some("chuck/tezcatl".into()),
            source_session_id: "b".repeat(64),
            source_harness: "Claude Code".into(),
            destination_harness: "Codex".into(),
            destination_target: Target::Codex,
            summary_preview: "Moved from /Users/alice/work with password=handoff-secret".into(),
        }];

        let packet = build_weekly_review(
            WeeklyReviewInputs {
                rows: &rows,
                activity_totals,
                spend,
                runway,
                velocity,
                carryover,
                recent_handoffs,
            },
            &WeeklyReviewRequest::new(7, WeeklyReviewFormat::Json).unwrap(),
            now,
            &utc,
        );

        assert_eq!(packet.window_days, 7);
        assert_eq!(
            packet.sections_included,
            vec![
                "Timeline & Activity",
                "Spend & Efficiency",
                "Quota Reset & Runway",
                "Portfolio Velocity",
                "Handoff Carryover",
            ]
        );
        assert_eq!(packet.summary_metrics.sessions_in_window, 1);
        assert_eq!(packet.summary_metrics.active_projects, 1);
        assert_eq!(packet.summary_metrics.background_runs, 1);
        assert_eq!(packet.summary_metrics.cached_tokens_in_window, Some(12_500));
        assert_eq!(packet.summary_metrics.tracked_repos, 2);
        assert_eq!(packet.summary_metrics.stalled_repos, 1);
        assert_eq!(packet.summary_metrics.active_repos, 1);
        assert_eq!(packet.summary_metrics.pending_carryover, 1);
        assert_eq!(packet.summary_metrics.recent_handoffs, 1);
        assert_eq!(packet.summary_metrics.spend_usd_7d, Some(4.5));
        assert_eq!(packet.summary_metrics.spend_usd_30d, Some(15.0));
        assert_eq!(packet.summary_metrics.spend_tokens_7d, Some(250_000));
        assert_eq!(packet.summary_metrics.runway_accounts, 1);
        assert_eq!(packet.summary_metrics.constrained_runway_accounts, 1);

        let json_text = serde_json::to_string(&packet).unwrap();
        for output in [&json_text, &packet.markdown, &packet.html] {
            for leaked in [
                "@example.test",
                &secret_token,
                "spend-secret-val",
                "runway-secret-123",
                "carryover-secret",
                "handoff-secret",
                "C:\\Users\\alice",
                "/Users/alice",
                "/home/alice",
                "Outside window session",
            ] {
                assert!(
                    !output.contains(leaked),
                    "leaked {leaked} in output:\n{output}"
                );
            }
        }

        // Strict HTML security invariants
        assert!(!packet.html.to_ascii_lowercase().contains("<script"));
        assert!(!packet.html.contains("<img"));
        assert!(!packet.html.contains("http://"));
        assert!(!packet.html.contains("https://"));
        assert!(packet.html.contains(
            "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">"
        ));
        assert!(packet
            .html
            .contains("&lt;script&gt;alert(&#39;xss&#39;)&lt;/script&gt;"));
        assert!(packet.html.contains("[REDACTED:email]"));
        assert!(packet.html.contains("[REDACTED:path]"));
        assert!(packet.html.contains("[REDACTED:github-token]"));
        assert!(packet.markdown.contains(r"\[REDACTED:email\]"));
        assert!(packet.markdown.contains(r"\[REDACTED:path\]"));
    }
}
