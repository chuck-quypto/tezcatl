use crate::{
    charters::{self, Overview},
    digest::{project_key, project_name, project_root, same_project},
    extraction::Extraction,
    handoff::Draft,
    project_status::{self, ProjectStatus},
    projects::Projects,
    redaction::Redactor,
    sessions::{CatalogSession, Sessions},
    steering::{self, Ask},
    suggestions::{self, AccountPace, Headroom, Suggestion},
    teleport::{activity_key, HandoffHistoryEntry, Target},
    vault::{Directory, Error},
};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap, HashSet},
    fmt::Write as _,
    io::Read as _,
    path::{Path, PathBuf},
    sync::LazyLock,
};

const HARNESSES: [&str; 4] = ["Claude Code", "Codex", "Pi", "Antigravity"];
const LOW_SWITCH_GAIN: f64 = 10.0;
const HEALTHY_SWITCH_GAIN: f64 = 25.0;
const HOT_PACE_PENALTY: f64 = 15.0;
const CALIBRATION_BONUS: f64 = 10.0;
const RUNWAY_WATCH_PERCENT: f64 = 50.0;
const HOUR_MS: i64 = 60 * 60 * 1_000;
const DAY_MS: i64 = 24 * HOUR_MS;
const CATCH_UP_PREVIEW_CHARS: usize = 180;
const CARRYOVER_ITEM_LIMIT: usize = 30;
const CARRYOVER_TEXT_LIMIT: usize = 240;
// model-effort rotates the active log at 10 MiB.
const FEEDBACK_LIMIT: u64 = 10 * 1024 * 1024;
type MatchedSessions<'a> = HashMap<String, Vec<&'a CatalogSession>>;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Calibration {
    harness: &'static str,
    rated_count: usize,
    agreement_percent: usize,
    skew: Vec<&'static str>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Verdict {
    Right,
    TooLow,
    TooHigh,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rating {
    verdict: Verdict,
    #[serde(default)]
    ts: String,
    session_id: Option<String>,
    decision_ts: Option<String>,
    prompt_sha256: Option<String>,
}

fn read_feedback_log(directory: &Directory, name: &str) -> Option<Vec<u8>> {
    let file = directory.read_file(Path::new(name)).ok()?;
    if file.metadata().ok()?.len() > FEEDBACK_LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(FEEDBACK_LIMIT + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= FEEDBACK_LIMIT).then_some(bytes)
}

// Summarizes model-effort feedback the way its own calibration report counts it: the rotated
// and active logs together, the latest rating of each rated turn once, and a skew only when one
// direction outweighs the other by 40% of the rated turns. Ratings that name no turn count alone.
fn read_calibration(harness_home: &Path, harness: &'static str) -> Option<Calibration> {
    let directory = Directory::open(harness_home)
        .ok()?
        .descend(Path::new("model-effort"))
        .ok()?;
    let active = read_feedback_log(&directory, "feedback.jsonl")?;
    let rotated = read_feedback_log(&directory, "feedback.jsonl.1").unwrap_or_default();
    let mut latest = HashMap::<(String, String, String), Rating>::new();
    let mut unkeyed = Vec::new();
    for rating in rotated
        .split(|byte| *byte == b'\n')
        .chain(active.split(|byte| *byte == b'\n'))
        .filter_map(|line| serde_json::from_slice::<Rating>(line).ok())
    {
        let Some(session) = rating.session_id.clone().filter(|id| !id.is_empty()) else {
            unkeyed.push(rating);
            continue;
        };
        let (decision, prompt) = (
            rating.decision_ts.clone().unwrap_or_default(),
            rating.prompt_sha256.clone().unwrap_or_default(),
        );
        if decision.is_empty() && prompt.is_empty() {
            unkeyed.push(rating);
            continue;
        }
        let key = (session, decision, prompt);
        if latest
            .get(&key)
            .is_none_or(|previous| previous.ts <= rating.ts)
        {
            latest.insert(key, rating);
        }
    }
    let (mut right, mut low, mut high) = (0, 0, 0);
    for rating in latest.values().chain(&unkeyed) {
        match rating.verdict {
            Verdict::Right => right += 1,
            Verdict::TooLow => low += 1,
            Verdict::TooHigh => high += 1,
        }
    }
    let rated_count: usize = right + low + high;
    if rated_count == 0 {
        return None;
    }
    let net = low as i64 - high as i64;
    let skew = if rated_count >= 5 && net.unsigned_abs() as usize * 100 >= rated_count * 40 {
        vec![if net > 0 { "too-low" } else { "too-high" }]
    } else {
        Vec::new()
    };
    Some(Calibration {
        harness,
        rated_count,
        agreement_percent: (right * 100 + rated_count / 2) / rated_count,
        skew,
    })
}

fn calibration() -> Vec<Calibration> {
    let home = crate::runner_process::home().ok();
    let codex_home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| home.as_ref().map(|path| path.join(".codex")));
    [
        ("Claude Code", home.map(|path| path.join(".claude"))),
        ("Codex", codex_home),
    ]
    .into_iter()
    .filter_map(|(harness, home)| read_calibration(&home?, harness))
    .collect()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MissionAction {
    task: String,
    reason: String,
    harness: String,
    harness_reasons: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SwitchRecommendation {
    recommended_harness: String,
    should_switch: bool,
    reason: String,
    headroom_summary: String,
    source_session_id: Option<String>,
    teleport_destination: Option<Target>,
    effort_hint: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HeadroomAlert {
    harness: String,
    switch_recommendation: Option<SwitchRecommendation>,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RunwayStatus {
    Comfortable,
    Watch,
    Hot,
    Exhausted,
    Stale,
}

impl RunwayStatus {
    fn urgency(self) -> u8 {
        match self {
            Self::Exhausted | Self::Hot => 0,
            Self::Watch => 1,
            Self::Comfortable => 2,
            Self::Stale => 3,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Comfortable => "Comfortable",
            Self::Watch => "Watch",
            Self::Hot => "Hot",
            Self::Exhausted => "Exhausted",
            Self::Stale => "Stale",
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunwayItem {
    pub(crate) harness: String,
    pub(crate) remaining_percent: Option<f64>,
    pub(crate) status: RunwayStatus,
    pub(crate) window_label: String,
    pub(crate) resets_at: Option<u64>,
    pub(crate) resets_in_label: String,
    pub(crate) daily_requests_7d: Option<f64>,
    pub(crate) daily_tokens_7d: Option<u64>,
    pub(crate) daily_cost_usd_7d: Option<f64>,
    pub(crate) pace_label: Option<String>,
    pub(crate) guidance: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PlacementRecommendation {
    profile: String,
    label: String,
    recommended_harness: String,
    recommended_target: Option<Target>,
    fallback_harness: Option<String>,
    remaining_percent: Option<f64>,
    pace_status: Option<String>,
    rationale: String,
    launch_command: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CatchUpDigest {
    stale_hours: u64,
    last_harness: String,
    session_id: String,
    last_summary: String,
    open_decisions_count: usize,
    next_step: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MissionCard {
    repo: String,
    repo_key: String,
    tier: String,
    goal: String,
    milestone: String,
    needs_owner: bool,
    open_decisions: Vec<String>,
    session_counts_by_harness: BTreeMap<&'static str, usize>,
    latest_session_id: Option<String>,
    latest_harness: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    latest_session_at: Option<i64>,
    open_prs: Option<usize>,
    failing_checks: Option<usize>,
    top_action: Option<MissionAction>,
    switch_recommendation: Option<SwitchRecommendation>,
    catch_up: Option<CatchUpDigest>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum TriageKind {
    Decision,
    FailingPr,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TriageItem {
    id: String,
    kind: TriageKind,
    repo: String,
    repo_key: Option<String>,
    ask_id: Option<String>,
    summary: String,
    detail: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    answer_options: Vec<String>,
    source_session_id: Option<String>,
    source_harness: Option<String>,
    teleport_destination: Option<Target>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SpendTrend {
    Accelerating,
    Steady,
    Cooling,
    Unknown,
}

impl SpendTrend {
    fn from_cost(week_micros: u64, month_micros: u64) -> Self {
        if month_micros == 0 {
            return Self::Unknown;
        }
        // Compare the daily rates against 6/5 and 4/5 without rounding at the cutoffs.
        let week = 30 * u128::from(week_micros);
        let month = 7 * u128::from(month_micros);
        if week * 5 >= month * 6 {
            Self::Accelerating
        } else if week * 5 <= month * 4 {
            Self::Cooling
        } else {
            Self::Steady
        }
    }

    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Accelerating => "Accelerating",
            Self::Steady => "Steady",
            Self::Cooling => "Cooling",
            Self::Unknown => "Unknown",
        }
    }

    fn note(&self) -> &'static str {
        match self {
            Self::Accelerating => {
                "Daily recorded spend is at least 20% higher than the 30-day average."
            }
            Self::Steady => "Daily recorded spend is within 20% of the 30-day average.",
            Self::Cooling => "Daily recorded spend is at least 20% lower than the 30-day average.",
            Self::Unknown => "No 30-day spend baseline.",
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AccountEfficiencyRow {
    pub(crate) provider: String,
    pub(crate) cost_usd_7d: f64,
    pub(crate) cost_usd_30d: f64,
    pub(crate) tokens_7d: u64,
    pub(crate) requests_7d: u64,
    pub(crate) tokens_per_request_7d: Option<u64>,
    pub(crate) cost_per_million_tokens_7d: Option<f64>,
    pub(crate) trend: SpendTrend,
    pub(crate) note: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpendEfficiencySummary {
    pub(crate) total_cost_usd_7d: f64,
    pub(crate) total_cost_usd_30d: f64,
    pub(crate) total_tokens_7d: u64,
    pub(crate) total_requests_7d: u64,
    pub(crate) week_share_of_30d_pct: Option<f64>,
    pub(crate) accounts: Vec<AccountEfficiencyRow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum VelocityStatus {
    Stalled,
    Cooling,
    Active,
    Idle,
}

impl VelocityStatus {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Stalled => "Stalled",
            Self::Cooling => "Cooling",
            Self::Active => "Active",
            Self::Idle => "Idle",
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RepoVelocityRow {
    pub(crate) repo: String,
    pub(crate) tier: Option<String>,
    pub(crate) status: VelocityStatus,
    pub(crate) sessions_7d: u64,
    pub(crate) sessions_30d: u64,
    pub(crate) days_since_last_session: Option<u64>,
    pub(crate) open_prs: usize,
    pub(crate) pending_work_orders: usize,
    pub(crate) stall_reason: Option<String>,
    pub(crate) recommended_action: String,
    pub(crate) latest_session_id: Option<String>,
    pub(crate) latest_harness: Option<String>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PortfolioVelocitySummary {
    pub(crate) active_count: usize,
    pub(crate) cooling_count: usize,
    pub(crate) stalled_count: usize,
    pub(crate) idle_count: usize,
    pub(crate) total_tracked: usize,
    pub(crate) repos: Vec<RepoVelocityRow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CarryoverStatus {
    Pending,
    LikelyAddressed,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CarryoverItem {
    pub(crate) project: String,
    pub(crate) section: String,
    pub(crate) text: String,
    pub(crate) status: CarryoverStatus,
    pub(crate) handoff_timestamp: i64,
    pub(crate) age_days: u64,
    pub(crate) sessions_since_handoff: u64,
    pub(crate) latest_session_id: Option<String>,
    pub(crate) latest_harness: Option<String>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HandoffCarryoverSummary {
    pub(crate) total_projects_with_handoffs: usize,
    pub(crate) pending_count: usize,
    pub(crate) addressed_count: usize,
    pub(crate) items: Vec<CarryoverItem>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MissionBoard {
    missions: Vec<MissionCard>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    triage_items: Vec<TriageItem>,
    portfolio_decisions: Vec<String>,
    headroom: Vec<Headroom>,
    account_pace: Vec<AccountPace>,
    #[serde(skip_serializing_if = "Option::is_none")]
    spend_efficiency: Option<SpendEfficiencySummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    portfolio_velocity: Option<PortfolioVelocitySummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    handoff_carryover: Option<HandoffCarryoverSummary>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    runway_schedule: Vec<RunwayItem>,
    headroom_alerts: Vec<HeadroomAlert>,
    calibration: Vec<Calibration>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    placement_advisor: Vec<PlacementRecommendation>,
    notices: Vec<String>,
}

const DEFAULT_ROUTE_TOKENS: u64 = 250_000;
const MIN_ROUTE_TOKENS: u64 = 1_000;
const MAX_ROUTE_TOKENS: u64 = 50_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RouteProfile {
    DeepPlan,
    HeavyBuild,
    QuickTriage,
    Research,
}

impl RouteProfile {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "deep_plan" => Some(Self::DeepPlan),
            "heavy_build" => Some(Self::HeavyBuild),
            "quick_triage" => Some(Self::QuickTriage),
            "research" => Some(Self::Research),
            _ => None,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::DeepPlan => "deep_plan",
            Self::HeavyBuild => "heavy_build",
            Self::QuickTriage => "quick_triage",
            Self::Research => "research",
        }
    }

    fn runway_weight(self) -> f64 {
        match self {
            Self::DeepPlan => 0.75,
            Self::HeavyBuild => 0.90,
            Self::QuickTriage => 0.40,
            Self::Research => 0.55,
        }
    }
}

fn deserialize_route_tokens<'de, D>(deserializer: D) -> std::result::Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let tokens = u64::deserialize(deserializer)?;
    if (MIN_ROUTE_TOKENS..=MAX_ROUTE_TOKENS).contains(&tokens) {
        Ok(tokens)
    } else {
        Err(serde::de::Error::custom(
            "estimatedTokens must be between 1,000 and 50,000,000",
        ))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct RoutePreviewRequest {
    pub(crate) profile: RouteProfile,
    #[serde(
        default = "default_route_tokens",
        deserialize_with = "deserialize_route_tokens"
    )]
    pub(crate) estimated_tokens: u64,
}

fn default_route_tokens() -> u64 {
    DEFAULT_ROUTE_TOKENS
}

impl RoutePreviewRequest {
    pub(crate) fn new(profile: RouteProfile, estimated_tokens: u64) -> Option<Self> {
        (MIN_ROUTE_TOKENS..=MAX_ROUTE_TOKENS)
            .contains(&estimated_tokens)
            .then_some(Self {
                profile,
                estimated_tokens,
            })
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RoutePreviewReport {
    profile: RouteProfile,
    estimated_tokens: u64,
    pub(crate) accounts_evaluated: usize,
    pub(crate) recommended_provider: Option<String>,
    pub(crate) candidates: Vec<RouteCandidate>,
    pub(crate) markdown: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RouteCandidate {
    pub(crate) provider: String,
    pub(crate) score: u32,
    pub(crate) fit_label: String,
    pub(crate) estimated_cost_usd: Option<f64>,
    pub(crate) runway_note: String,
    pub(crate) tradeoff_note: String,
}

// The switch and placement advisors choose only among the harnesses the owner configured for
// suggestions, as the task scorer does; headroom for the rest is still shown, never recommended.
fn configured_headroom(headroom: &[Headroom], harnesses: &[String]) -> Vec<Headroom> {
    headroom
        .iter()
        .filter(|room| {
            harnesses
                .iter()
                .any(|harness| harness.eq_ignore_ascii_case(&room.harness))
        })
        .cloned()
        .collect()
}

fn allowance_target(harness: &str) -> Option<Target> {
    match harness {
        "Claude Code" => Some(Target::Claude),
        "Codex" => Some(Target::Codex),
        "Antigravity" => Some(Target::Antigravity),
        "Pi" => Some(Target::Pi),
        _ => None,
    }
}

fn latest_session<'a>(
    rows: impl Iterator<Item = &'a CatalogSession>,
) -> Option<&'a CatalogSession> {
    // Project matching already excludes workers, approvals, and quick exchanges.
    rows.filter(|row| {
        HARNESSES.contains(&row.harness.as_str())
            && !row.id.trim().is_empty()
            && !(row.description.trim().is_empty() && row.latest_message.trim().is_empty())
    })
    .max_by_key(|&row| activity_key(row))
}

fn catch_up(
    session: &CatalogSession,
    action: Option<&MissionAction>,
    decisions: &[String],
    milestone: &str,
    now: i64,
) -> Option<CatchUpDigest> {
    let last_activity = activity_key(session).0?;
    let age = now.saturating_sub(last_activity.timestamp_millis());
    if age <= 24 * HOUR_MS {
        return None;
    }
    let snippet = |text: &str| {
        let masked = Redactor::default().mask_teleport(text);
        let preview = crate::plain::plain_preview(&masked, CATCH_UP_PREVIEW_CHARS);
        (!preview.is_empty()).then_some(preview)
    };
    let last_summary = [
        &session.latest_message,
        &session.description,
        &session.title,
    ]
    .into_iter()
    .find_map(|text| snippet(text))
    .unwrap_or_else(|| "Session summary unavailable.".into());
    let next_step = action
        .map(|action| action.task.as_str())
        .into_iter()
        .chain(decisions.iter().map(String::as_str))
        .chain([milestone])
        .find_map(snippet)
        .unwrap_or_else(|| "Review the last session in Teleport.".into());
    Some(CatchUpDigest {
        stale_hours: (age / HOUR_MS) as u64,
        last_harness: session.harness.clone(),
        session_id: session.id.clone(),
        last_summary,
        open_decisions_count: decisions.len(),
        next_step,
    })
}

struct SwitchAdvisor<'a> {
    headroom: &'a [Headroom],
    calibration: &'a [Calibration],
    low_percent: f64,
}

impl SwitchAdvisor<'_> {
    fn is_low(&self, room: &Headroom) -> bool {
        room.remaining_percent == 0.0 || room.remaining_percent <= self.low_percent
    }

    fn placement(&self, account_pace: &[AccountPace]) -> Vec<PlacementRecommendation> {
        #[derive(PartialEq, Eq, PartialOrd, Ord)]
        enum Health {
            Exhausted,
            Stale,
            Low,
            Healthy,
        }
        struct Candidate<'a> {
            room: &'a Headroom,
            target: Target,
            pace: Option<&'a AccountPace>,
            health: Health,
            score: f64,
            calibration_bonus: f64,
        }
        let mut candidates = self
            .headroom
            .iter()
            .filter_map(|room| {
                let target = allowance_target(&room.harness)?;
                let health = if room.remaining_percent <= 0.0 {
                    Health::Exhausted
                } else if room.stale {
                    Health::Stale
                } else if self.is_low(room) {
                    Health::Low
                } else {
                    Health::Healthy
                };
                let pace = account_pace
                    .iter()
                    .find(|p| p.provider == room.harness && !p.stale && !room.stale);
                let penalty = if pace.and_then(|p| p.lasts_to_reset) == Some(false) {
                    HOT_PACE_PENALTY
                } else {
                    0.0
                };
                let calibration_bonus = self
                    .calibration
                    .iter()
                    .find(|c| {
                        health == Health::Healthy
                            && c.harness == room.harness
                            && c.rated_count >= 5
                            && c.skew.is_empty()
                    })
                    .map_or(0.0, |c| {
                        c.agreement_percent as f64 / 100.0 * CALIBRATION_BONUS
                    });
                Some(Candidate {
                    room,
                    target,
                    pace,
                    health,
                    score: room.remaining_percent - penalty,
                    calibration_bonus,
                })
            })
            .collect::<Vec<_>>();
        let mask = |text: &str| Redactor::default().mask_teleport(text);
        [
            ("heavy_build", "Heavy Build / Refactor", true),
            ("quick_fix", "Quick Fix / Triage", false),
            ("deep_research", "Deep Research / Design", true),
            ("code_review", "Code Review / Audit", false),
        ]
        .into_iter()
        .filter_map(|(profile, label, prefer_calibration)| {
            let score = |candidate: &Candidate<'_>| {
                candidate.score + if prefer_calibration { candidate.calibration_bonus } else { 0.0 }
            };
            candidates.sort_by(|left, right| {
                right.health.cmp(&left.health)
                    .then_with(|| score(right).total_cmp(&score(left)))
                    .then_with(|| left.room.harness.cmp(&right.room.harness))
            });
            let best = candidates.first()?;
            let room = best.room;
            let harness = mask(&room.harness);
            let pace = best.pace.and_then(|p| p.lasts_to_reset);
            let pace_status = match pace {
                Some(true) => Some("On pace to reset"),
                Some(false) => Some("Running hot before reset"),
                None => best.pace.and_then(|p| p.pace_label.as_deref()),
            };
            let rationale = if best.health == Health::Healthy {
                let mut text = format!("{harness} has {:.0}% live headroom", room.remaining_percent);
                let window = mask(room.window.trim());
                if !window.is_empty() {
                    let _ = write!(text, " in the {window} window");
                }
                text.push('.');
                if pace == Some(false) {
                    text.push_str(" At the current average pace, allowance may run out before reset.");
                }
                if prefer_calibration && best.calibration_bonus > 0.0 {
                    text.push_str(" Model-effort ratings show no consistent skew.");
                }
                text
            } else {
                "All allowance readings are low, exhausted, or stale. Check headroom before starting.".into()
            };
            Some(PlacementRecommendation {
                profile: profile.into(),
                label: mask(label),
                recommended_harness: harness,
                recommended_target: Some(best.target),
                fallback_harness: candidates.get(1)
                    .filter(|fallback| fallback.health == Health::Healthy)
                    .map(|fallback| mask(&fallback.room.harness)),
                remaining_percent: (!room.stale).then_some(room.remaining_percent),
                pace_status: pace_status.map(mask),
                rationale,
                launch_command: best.target.command().into(),
            })
        })
        .collect()
    }

    fn recommend(
        &self,
        current: Option<&str>,
        source: Option<&CatalogSession>,
    ) -> Option<SwitchRecommendation> {
        let mut live = self
            .headroom
            .iter()
            .filter(|room| !room.stale)
            .filter_map(|room| Some((room, allowance_target(&room.harness)?)));
        let best = live
            .clone()
            .filter(|(room, _)| room.remaining_percent > 0.0)
            .max_by(|(left, _), (right, _)| {
                left.remaining_percent
                    .total_cmp(&right.remaining_percent)
                    .then_with(|| right.harness.cmp(&left.harness))
            })?;
        let current_room = live.find(|(room, _)| current == Some(room.harness.as_str()));
        let gain = current_room.map_or(0.0, |(room, _)| {
            best.0.remaining_percent - room.remaining_percent
        });
        let (room, destination) = current_room
            .filter(|(room, _)| {
                let minimum_gain = if self.is_low(room) {
                    LOW_SWITCH_GAIN
                } else {
                    HEALTHY_SWITCH_GAIN
                };
                room.remaining_percent > 0.0 && gain < minimum_gain
            })
            .unwrap_or(best);
        let harness = room.harness.as_str();
        let should_switch = current != Some(harness);
        let percent = room.remaining_percent;
        let reason = match (current, current_room) {
            (_, Some((current, _))) if current.harness != harness => format!(
                "{} has {:.0}% remaining. {harness} has {percent:.0}% available.",
                current.harness, current.remaining_percent,
            ),
            (Some(current_harness), None) if current_harness != harness => format!(
                "Switch from {current_harness} to {harness} ({percent:.0}% headroom available)."
            ),
            (None, _) => format!("Start in {harness} ({percent:.0}% headroom available)."),
            _ => format!("Continue in {harness} ({percent:.0}% headroom)."),
        };
        let effort_hint = self
            .calibration
            .iter()
            .find(|rating| rating.harness == harness)
            .and_then(|rating| match rating.skew.as_slice() {
                [] => None,
                ["too-low"] => Some("model-effort skew: too-low (consider higher effort)"),
                ["too-high"] => Some("model-effort skew: too-high (consider lower effort)"),
                _ => None,
            })
            .map(str::to_owned);
        Some(SwitchRecommendation {
            recommended_harness: harness.into(),
            should_switch,
            reason,
            headroom_summary: format!("{percent:.0}% remaining"),
            source_session_id: source.map(|row| row.id.clone()),
            teleport_destination: Some(destination),
            effort_hint,
        })
    }

    fn alerts(
        &self,
        missions: &[MissionCard],
        sessions: &MatchedSessions<'_>,
    ) -> Vec<HeadroomAlert> {
        self.headroom
            .iter()
            .filter(|room| !room.stale && self.is_low(room))
            .map(|room| {
                let source = latest_session(
                    missions
                        .iter()
                        .filter_map(|mission| sessions.get(&mission.repo.to_lowercase()))
                        .flatten()
                        .copied()
                        .filter(|row| row.harness == room.harness),
                );
                HeadroomAlert {
                    harness: room.harness.clone(),
                    switch_recommendation: self.recommend(Some(&room.harness), source),
                }
            })
            .collect()
    }
}

fn cards(
    statuses: &[ProjectStatus],
    overview: &Overview,
    suggestions: Vec<Suggestion>,
    sessions: &MatchedSessions<'_>,
    advisor: &SwitchAdvisor<'_>,
    now: i64,
) -> Vec<MissionCard> {
    let mut actions = suggestions
        .into_iter()
        .map(|suggestion| (suggestion.project.clone(), suggestion))
        .collect::<HashMap<_, _>>();
    let mut cards = Vec::new();
    for entry in &overview.entries {
        let Some(status) = statuses.iter().find(|status| status.name == entry.repo) else {
            continue;
        };
        let charter = &entry.charter;
        let mut open_decisions = if entry.draft {
            vec![]
        } else {
            charter.questions.clone()
        };
        for decision in overview
            .asks
            .iter()
            .filter(|ask| ask.repo.eq_ignore_ascii_case(&entry.repo))
        {
            if !open_decisions.contains(&decision.question) {
                open_decisions.push(decision.question.clone());
            }
        }
        let needs_owner = !open_decisions.is_empty();
        let failing_checks = status
            .remote
            .pulls
            .iter()
            .filter(|pr| pr.checks == "failing")
            .count();
        if !needs_owner
            && (status.archived
                || (!entry.draft
                    && failing_checks == 0
                    && matches!(charter.tier.as_str(), "parked" | "done")))
        {
            continue;
        }
        let suggestion = actions.remove(&entry.repo);
        let priority = suggestion.as_ref().map_or(0, |action| action.work.priority);
        let tier = if entry.draft {
            "unplanned"
        } else {
            &charter.tier
        };
        let latest = sessions
            .get(&entry.repo.to_lowercase())
            .and_then(|rows| latest_session(rows.iter().copied()));
        let switch_recommendation =
            advisor.recommend(latest.map(|row| row.harness.as_str()), latest);
        let top_action = suggestion.map(|action| {
            let (harness, harness_reasons) = match &switch_recommendation {
                Some(recommendation) => (recommendation.recommended_harness.clone(), vec![]),
                None => (action.harness, action.harness_reasons),
            };
            MissionAction {
                task: action.work.task,
                reason: action.work.reason,
                harness,
                harness_reasons,
            }
        });
        let catch_up = latest.and_then(|session| {
            catch_up(
                session,
                top_action.as_ref(),
                &open_decisions,
                &charter.milestone.name,
                now,
            )
        });
        let session_counts_by_harness = HARNESSES
            .into_iter()
            .map(|harness| {
                let count = status
                    .sessions
                    .harnesses
                    .iter()
                    .find(|(name, _)| name == harness)
                    .map_or(0, |(_, count)| *count);
                (harness, count)
            })
            .collect();
        cards.push((
            (
                !needs_owner,
                failing_checks == 0,
                charters::tier_order(tier),
                charter.rank.unwrap_or(u32::MAX),
                Reverse(priority),
                entry.repo.to_lowercase(),
            ),
            MissionCard {
                repo: entry.repo.clone(),
                repo_key: stable_key(entry.repo.to_lowercase()),
                tier: tier.into(),
                goal: if entry.draft {
                    String::new()
                } else {
                    charter.goal.clone()
                },
                milestone: charter.milestone.name.clone(),
                needs_owner,
                open_decisions,
                session_counts_by_harness,
                latest_session_id: latest.map(|session| session.id.clone()),
                latest_harness: latest.map(|session| session.harness.clone()),
                latest_session_at: latest
                    .and_then(|session| activity_key(session).0)
                    .map(|timestamp| timestamp.timestamp_millis()),
                open_prs: status.fetched.map(|_| status.remote.pulls.len()),
                failing_checks: status.fetched.map(|_| failing_checks),
                top_action,
                switch_recommendation,
                catch_up,
            },
        ));
    }
    cards.sort_by(|a, b| a.0.cmp(&b.0));
    cards.into_iter().map(|(_, card)| card).collect()
}

fn stable_key(value: impl Serialize) -> String {
    let bytes = serde_json::to_vec(&value).expect("a Mission Board key serializes to JSON");
    format!("{:x}", Sha256::digest(bytes))
}

fn triage_text(text: &str) -> String {
    Redactor::default().mask_teleport(text)
}

fn tracked_ask(ask: &Ask, statuses: &[ProjectStatus]) -> bool {
    ask.repo.is_empty()
        || statuses
            .iter()
            .any(|status| status.name.eq_ignore_ascii_case(&ask.repo))
}

fn triage_items(
    statuses: &[ProjectStatus],
    overview: &Overview,
    sessions: &MatchedSessions<'_>,
    advisor: &SwitchAdvisor<'_>,
) -> Vec<TriageItem> {
    let decision = |repo: &str, id, question: &str, ask: Option<&Ask>| TriageItem {
        id,
        kind: TriageKind::Decision,
        repo: triage_text(repo),
        repo_key: (!repo.is_empty()).then(|| stable_key(repo.to_lowercase())),
        ask_id: ask.map(Ask::revision),
        summary: triage_text(question),
        detail: "Owner decision blocking charter progress".into(),
        answer_options: ask
            .into_iter()
            .flat_map(|ask| &ask.options)
            .map(|option| triage_text(&option.label))
            .collect(),
        source_session_id: None,
        source_harness: None,
        teleport_destination: None,
    };
    let mut seen_questions = HashSet::new();
    let mut decisions = Vec::new();
    for ask in overview
        .asks
        .iter()
        .filter(|ask| tracked_ask(ask, statuses))
    {
        let repo = ask.repo.to_lowercase();
        let run = ask.dispatched_pr.as_ref().map(|pr| pr.parent_run_id);
        let id = stable_key(("ask", &repo, &ask.kind, ask.proposal, run));
        seen_questions.insert((repo.clone(), ask.question.as_str()));
        decisions.push((repo, decision(&ask.repo, id, &ask.question, Some(ask))));
    }
    for entry in overview.entries.iter().filter(|entry| !entry.draft) {
        let repo = entry.repo.to_lowercase();
        for question in &entry.charter.questions {
            if seen_questions.insert((repo.clone(), question.as_str())) {
                let id = stable_key(("question", &repo, question));
                decisions.push((repo.clone(), decision(&entry.repo, id, question, None)));
            }
        }
    }
    decisions.sort_by(|left, right| left.0.cmp(&right.0));
    let mut items = decisions
        .into_iter()
        .map(|(_, item)| item)
        .collect::<Vec<_>>();

    let mut repositories = statuses
        .iter()
        .filter(|status| !status.archived)
        .collect::<Vec<_>>();
    repositories.sort_by_cached_key(|status| status.name.to_lowercase());
    for status in repositories {
        let mut pulls = status
            .remote
            .pulls
            .iter()
            .filter(|pr| pr.checks == "failing")
            .collect::<Vec<_>>();
        if pulls.is_empty() {
            continue;
        }
        pulls.sort_by_key(|pr| pr.number);
        let repo = status.name.to_lowercase();
        let source = sessions
            .get(&repo)
            .and_then(|rows| latest_session(rows.iter().copied()));
        let destination = source.map(|session| {
            advisor
                .recommend(Some(&session.harness), Some(session))
                .and_then(|recommendation| recommendation.teleport_destination)
                .or_else(|| allowance_target(&session.harness))
                .unwrap_or(Target::Pi)
        });
        let repo_key = stable_key(&repo);
        let masked_repo = triage_text(&status.name);
        let source_id = source.map(|session| triage_text(&session.id));
        let source_harness = source.map(|session| triage_text(&session.harness));
        for pr in pulls {
            let number = pr.number;
            let detail = match pr.failing_checks.len() {
                0 => format!("Failing checks on PR #{number}"),
                1 => format!("1 failing check on PR #{number}"),
                count => format!("{count} failing checks on PR #{number}"),
            };
            items.push(TriageItem {
                id: stable_key(("pull", &repo, number)),
                kind: TriageKind::FailingPr,
                repo: masked_repo.clone(),
                repo_key: Some(repo_key.clone()),
                ask_id: None,
                summary: triage_text(&pr.title),
                detail,
                answer_options: Vec::new(),
                source_session_id: source_id.clone(),
                source_harness: source_harness.clone(),
                teleport_destination: destination,
            });
        }
    }
    items
}

fn cached_statuses<'a>(
    projects: &Projects,
    rows: &'a [CatalogSession],
    checkouts: &[PathBuf],
    now: i64,
) -> Result<(Vec<ProjectStatus>, MatchedSessions<'a>), Error> {
    let tracked = projects.tracked()?;
    let (mut matched, mut folders) =
        project_status::match_sessions(&tracked, rows, checkouts, &project_status::origin_of);
    let mut history = project_status::summarise(&mut matched, &mut folders, now);
    // Project status refresh can reconcile dispatches. Missions only looks at the last saved status.
    let db = projects.status_table()?;
    let statuses = tracked
        .iter()
        .map(|project| {
            let sessions = history
                .remove(&project.repo.name.to_lowercase())
                .unwrap_or_default();
            ProjectStatus::cached(&db, project, sessions)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((statuses, matched))
}

fn has_table(db: &Connection, name: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [name],
        |row| row.get(0),
    )
}

fn saved_handoffs(data: &Path) -> Result<Vec<Draft>, Error> {
    if let Some(db) = Extraction::saved_records(data)? {
        if has_table(&db, "handoffs")? {
            return Extraction::handoff_drafts(&db);
        }
    }
    Ok(Vec::new())
}

fn carryover_section(key: &str) -> Option<&'static str> {
    match key
        .trim()
        .trim_end_matches(':')
        .replace(['_', '-'], " ")
        .to_ascii_lowercase()
        .as_str()
    {
        "next" | "next action" | "next actions" | "next step" | "next steps" => Some("Next steps"),
        "open" | "unresolved work" => Some("Unresolved work"),
        "open decision" | "open decisions" => Some("Open decisions"),
        "blocker" | "blockers" => Some("Blockers"),
        _ => None,
    }
}

fn actionable_handoff_items(draft: &Draft) -> Vec<(&'static str, String)> {
    let mut items = Vec::new();
    let mut redactor = Redactor::default();
    for section in draft.sections.iter().filter(|section| section.included) {
        let default = carryover_section(&section.key);
        if default.is_none() && section.key != "decisions" {
            continue;
        }
        let mut label = default;
        let mut block = String::new();
        let mut tasks = Vec::new();
        let mut in_code = false;
        // Mask across line boundaries before parsing and again after Markdown is decoded.
        let masked = redactor.mask_teleport(&section.text);
        for event in Parser::new_ext(&masked, Options::ENABLE_TASKLISTS) {
            match event {
                Event::Start(Tag::Item) => tasks.push(false),
                Event::TaskListMarker(checked) => {
                    if let Some(task) = tasks.last_mut() {
                        *task = checked;
                    }
                }
                Event::Start(Tag::CodeBlock(_)) => in_code = true,
                Event::End(TagEnd::CodeBlock) => in_code = false,
                Event::Text(value) | Event::Code(value) if !in_code => block.push_str(&value),
                Event::SoftBreak | Event::HardBreak => block.push(' '),
                Event::End(TagEnd::Heading(_)) => {
                    label = carryover_section(&block).or(default);
                    block.clear();
                }
                Event::Start(Tag::List(_)) | Event::End(TagEnd::Item | TagEnd::Paragraph) => {
                    if tasks.last() != Some(&true) {
                        let plain = redactor.mask_teleport(&block);
                        let text = plain.split_whitespace().collect::<Vec<_>>().join(" ");
                        if let Some(heading) = carryover_section(&text) {
                            label = Some(heading);
                        } else if let Some(label) = label {
                            if !matches!(
                                text.trim_end_matches(['.', '!'])
                                    .to_ascii_lowercase()
                                    .as_str(),
                                "" | "none"
                                    | "none known"
                                    | "n/a"
                                    | "not applicable"
                                    | "no blockers"
                                    | "no open decisions"
                                    | "no unresolved work"
                                    | "no next steps"
                            ) {
                                items.push((label, text));
                            }
                        }
                    }
                    block.clear();
                    if matches!(event, Event::End(TagEnd::Item)) {
                        tasks.pop();
                    }
                }
                _ => {}
            }
        }
    }
    items
}

fn carryover_keywords(text: &str) -> HashSet<String> {
    static MASK: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"\[REDACTED:[a-z-]+\]").expect("valid redaction marker")
    });
    const COMMON: &[&str] = &[
        "about",
        "after",
        "also",
        "before",
        "check",
        "choose",
        "confirm",
        "continue",
        "decide",
        "done",
        "from",
        "have",
        "implement",
        "more",
        "next",
        "only",
        "resolve",
        "review",
        "should",
        "step",
        "steps",
        "task",
        "test",
        "that",
        "their",
        "then",
        "this",
        "update",
        "verify",
        "what",
        "when",
        "where",
        "with",
        "work",
        "would",
        "your",
    ];
    MASK.replace_all(text, " ")
        .to_lowercase()
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| word.chars().count() >= 4 && !COMMON.contains(word))
        .map(str::to_owned)
        .collect()
}

fn handoff_carryover(
    drafts: &[Draft],
    rows: &[CatalogSession],
    filter: Option<&str>,
    now: i64,
) -> Option<HandoffCarryoverSummary> {
    if drafts.is_empty() {
        return None;
    }
    let mut drafts = drafts
        .iter()
        // Opening an editor creates an empty manual draft before the owner saves it.
        .filter(|draft| {
            draft.revision > 1
                || draft.generation.is_some()
                || draft
                    .sections
                    .iter()
                    .any(|section| !section.text.trim().is_empty())
        })
        .filter_map(|draft| {
            Some((
                chrono::DateTime::parse_from_rfc3339(&draft.created).ok()?,
                draft,
            ))
        })
        .collect::<Vec<_>>();
    drafts.sort_by_key(|(at, _)| Reverse(*at));
    let projects_by_file: HashMap<_, _> = rows
        .iter()
        .map(|row| {
            (
                (row.source.as_str(), row.path.as_str()),
                row.project.as_str(),
            )
        })
        .collect();
    let activity = rows
        .iter()
        .filter(|row| row.kind == "main")
        .filter_map(|row| {
            let root = project_root(&row.project);
            (!root.is_empty()).then_some((activity_key(row).0?, root, row))
        })
        .collect::<Vec<_>>();
    let same_root = |a: &str, b: &str| same_project(a, b) || same_project(b, a);
    let filter = filter.map(project_key);
    let mut seen = Vec::<String>::new();
    let mut summary = HandoffCarryoverSummary::default();
    let mut redactor = Redactor::default();
    for (at, draft) in drafts {
        let items = actionable_handoff_items(draft);
        for hit in &draft.excerpts {
            let root = project_root(
                projects_by_file
                    .get(&(hit.source.as_str(), hit.path.as_str()))
                    .copied()
                    .filter(|project| !project.trim().is_empty())
                    // Old retained paths could have been clipped mid-credential.
                    .unwrap_or_else(|| {
                        if hit.project.chars().nth(1023).is_none() {
                            &hit.project
                        } else {
                            ""
                        }
                    }),
            );
            if root.is_empty()
                || filter.as_deref().is_some_and(|filter| {
                    let key = project_key(&root);
                    key != filter && project_name(&key) != filter
                })
                || seen.iter().any(|prior| same_root(&root, prior))
            {
                continue;
            }
            seen.push(root.clone());
            summary.total_projects_with_handoffs += 1;
            if items.is_empty() {
                continue;
            }
            let subsequent = activity.iter().filter(|(session_at, session_root, _)| {
                *session_at > at && same_root(session_root, &root)
            });
            let latest = subsequent
                .clone()
                .max_by_key(|(at, _, row)| (*at, row.id.as_str()));
            let latest_session_id = latest
                .map(|(_, _, row)| row.id.as_str())
                .filter(|id| !id.trim().is_empty())
                .map(|id| redactor.mask_teleport(id));
            let latest_harness = latest.map(|(_, _, row)| redactor.mask_teleport(&row.harness));
            let session_keywords = subsequent
                .map(|(_, _, row)| {
                    carryover_keywords(&redactor.mask_teleport(&format!(
                        "{}\n{}\n{}",
                        row.title, row.description, row.latest_message
                    )))
                })
                .collect::<Vec<_>>();
            let display_root = root
                .split_once(':')
                .filter(|(drive, path)| {
                    drive.len() == 1
                        && drive.as_bytes()[0].is_ascii_alphabetic()
                        && path.starts_with(['/', '\\'])
                })
                .map_or(root.as_str(), |(_, path)| path);
            let masked_root = redactor.mask_teleport(display_root);
            let project = redactor.mask_teleport(&project_name(&masked_root));
            let handoff_timestamp = at.timestamp_millis();
            let age_days = (now.saturating_sub(handoff_timestamp).max(0) / DAY_MS) as u64;
            for &(section, ref text) in &items {
                let words = carryover_keywords(text);
                // shortcut: shared words suggest follow-up, inspect dated evidence to confirm completion.
                let status = if session_keywords
                    .iter()
                    .any(|terms| terms.intersection(&words).take(2).count() == 2)
                {
                    summary.addressed_count += 1;
                    CarryoverStatus::LikelyAddressed
                } else {
                    summary.pending_count += 1;
                    CarryoverStatus::Pending
                };
                let text = if text.chars().nth(CARRYOVER_TEXT_LIMIT).is_some() {
                    text.chars()
                        .take(CARRYOVER_TEXT_LIMIT - 1)
                        .chain(['…'])
                        .collect()
                } else {
                    text.clone()
                };
                summary.items.push(CarryoverItem {
                    project: project.clone(),
                    section: section.into(),
                    text,
                    status,
                    handoff_timestamp,
                    age_days,
                    sessions_since_handoff: session_keywords.len() as u64,
                    latest_session_id: latest_session_id.clone(),
                    latest_harness: latest_harness.clone(),
                });
            }
        }
    }
    summary.items.sort_by(|a, b| {
        a.status
            .cmp(&b.status)
            .then_with(|| b.age_days.cmp(&a.age_days))
            .then_with(|| a.project.cmp(&b.project))
            .then_with(|| a.text.cmp(&b.text))
            .then_with(|| a.section.cmp(&b.section))
    });
    summary.items.truncate(CARRYOVER_ITEM_LIMIT);
    (!summary.items.is_empty()).then_some(summary)
}

fn pending_order_counts(db: &Connection) -> Result<HashMap<String, usize>, Error> {
    let mut counts = HashMap::new();
    if has_table(db, "work_orders")? {
        let mut stmt =
            db.prepare("SELECT body FROM work_orders WHERE state IN ('proposed', 'approved')")?;
        for body in stmt.query_map([], |row| row.get::<_, String>(0))? {
            if let Ok(order) = serde_json::from_str::<crate::work_orders::WorkOrder>(&body?) {
                *counts.entry(order.repo.to_lowercase()).or_default() += 1;
            }
        }
    }
    Ok(counts)
}

fn portfolio_velocity<'a>(
    repos: impl IntoIterator<Item = (&'a str, usize)>,
    plans: &HashMap<String, charters::Charter>,
    orders: &HashMap<String, usize>,
    sessions: &MatchedSessions<'_>,
    now: i64,
) -> Option<PortfolioVelocitySummary> {
    use VelocityStatus::*;
    let mut summary = PortfolioVelocitySummary::default();
    let mut redactor = Redactor::default();
    for (repo, open_prs) in repos {
        let key = repo.to_lowercase();
        let tier = plans.get(&key).map(|plan| plan.tier.as_str());
        let active_tier = tier.filter(|tier| matches!(*tier, "focus" | "active"));
        let pending_work_orders = orders.get(&key).copied().unwrap_or_default();
        let mut latest = None;
        let (mut sessions_7d, mut sessions_30d) = (0, 0);
        for &session in sessions.get(&key).into_iter().flatten() {
            let activity = activity_key(session);
            let days = activity
                .0
                .map(|at| (now.saturating_sub(at.timestamp_millis()).max(0) / DAY_MS) as u64);
            if let Some(days) = days {
                sessions_7d += u64::from(days < 7);
                sessions_30d += u64::from(days < 30);
            }
            if latest.is_none_or(|(prior, _, _)| activity > prior) {
                latest = Some((activity, days, session));
            }
        }
        let days_since_last_session = latest.and_then(|(_, days, _)| days);
        let stall_reason = if days_since_last_session.is_none_or(|days| days >= 7) {
            let quiet = days_since_last_session.map_or_else(
                || "No recorded session".into(),
                |days| format!("{days}d quiet"),
            );
            let pressure = [
                (open_prs, "open PR"),
                (pending_work_orders, "pending work order"),
            ]
            .into_iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, noun)| crate::digest::plural(count, noun))
            .collect::<Vec<_>>();
            if pressure.is_empty() {
                active_tier.map(|tier| format!("{quiet} on an active charter ({tier})"))
            } else {
                Some(format!("{quiet} with {}", pressure.join(" and ")))
            }
        } else {
            None
        };
        let (status, action) = if stall_reason.is_some() {
            summary.stalled_count += 1;
            let action = match (open_prs > 0, pending_work_orders > 0) {
                (true, _) => "Review the open PRs.",
                (_, true) => "Review the pending work orders.",
                _ => "Review the charter’s next step.",
            };
            (Stalled, action)
        } else if sessions_7d > 0 {
            summary.active_count += 1;
            (Active, "Continue the current work.")
        } else if sessions_30d > 0 {
            summary.cooling_count += 1;
            (Cooling, "Check whether work should resume.")
        } else {
            summary.idle_count += 1;
            (Idle, "Review the plan before starting work.")
        };
        let latest = latest.map(|(_, _, session)| session);
        summary.repos.push(RepoVelocityRow {
            repo: redactor.mask_teleport(repo),
            tier: tier.map(|tier| redactor.mask_teleport(tier)),
            status,
            sessions_7d,
            sessions_30d,
            days_since_last_session,
            open_prs,
            pending_work_orders,
            stall_reason: stall_reason.map(|reason| redactor.mask_teleport(&reason)),
            recommended_action: redactor.mask_teleport(action),
            latest_session_id: latest
                .filter(|session| !session.id.trim().is_empty())
                .map(|session| redactor.mask_teleport(&session.id)),
            latest_harness: latest.map(|session| redactor.mask_teleport(&session.harness)),
        });
    }
    let order = |row: &RepoVelocityRow| {
        (
            row.status,
            charters::tier_order(row.tier.as_deref().unwrap_or_default()),
            Reverse(row.days_since_last_session.unwrap_or(u64::MAX)),
        )
    };
    summary
        .repos
        .sort_by(|a, b| order(a).cmp(&order(b)).then(a.repo.cmp(&b.repo)));
    summary.total_tracked = summary.repos.len();
    (summary.total_tracked > 0).then_some(summary)
}

pub(crate) fn answer_triage_ask(
    projects: &Projects,
    rows: &[CatalogSession],
    revision: &str,
    label: &str,
    now: i64,
) -> Result<Option<String>, Error> {
    let (preferences, _, _) = suggestions::read_only_preferences(projects.data());
    let (statuses, _) = cached_statuses(projects, rows, &preferences.project_checkouts, now)?;
    let focus_limit = preferences.focus_limit;
    let overview = charters::overview(projects, &statuses, focus_limit, vec![], now)?;
    let reviewed = overview
        .asks
        .iter()
        .find(|ask| tracked_ask(ask, &statuses) && ask.revision() == revision)
        .ok_or_else(steering::stale_answer)?;
    let mut matching = reviewed
        .options
        .iter()
        .filter(|option| triage_text(&option.label).eq_ignore_ascii_case(label.trim()));
    let option = matching
        .next()
        .filter(|_| matching.next().is_none())
        .ok_or_else(|| Error {
            kind: "steering",
            message: "Choose one of the listed answers.".into(),
        })?;
    projects.answer_reviewed_ask(
        &overview.asks,
        reviewed,
        &option.label,
        None,
        focus_limit,
        now,
    )
}

pub(crate) fn for_catalog(
    data: &Path,
    rows: &[CatalogSession],
    now: i64,
) -> Result<MissionBoard, Error> {
    let projects = crate::projects::open(data)?;
    let (preferences, path, notice) = suggestions::read_only_preferences(data);
    let (statuses, matched) =
        cached_statuses(&projects, rows, &preferences.project_checkouts, now)?;
    let overview = charters::overview(
        &projects,
        &statuses,
        preferences.focus_limit,
        notice.into_iter().collect(),
        now,
    )?;
    let charters = overview
        .entries
        .iter()
        .filter(|entry| !entry.draft)
        .map(|entry| (entry.repo.to_lowercase(), entry.charter.clone()))
        .collect();
    let now_secs = (now.max(0) / 1_000) as u64;
    let (headroom, account_pace) = read_account_pace(&preferences, now_secs);
    let suggested = suggestions::suggest(
        &statuses,
        &charters,
        headroom,
        &preferences,
        &path,
        vec![],
        now,
    );
    let calibration = calibration();
    let switchable = configured_headroom(&suggested.headroom, &preferences.harnesses);
    let advisor = SwitchAdvisor {
        headroom: &switchable,
        calibration: &calibration,
        low_percent: if preferences.low_headroom_percent.is_finite() {
            preferences.low_headroom_percent.clamp(0.0, 100.0)
        } else {
            suggestions::Preferences::default().low_headroom_percent
        },
    };
    let missions = cards(
        &statuses,
        &overview,
        suggested.suggestions,
        &matched,
        &advisor,
        now,
    );
    let headroom_alerts = advisor.alerts(&missions, &matched);
    let placement_advisor = advisor.placement(&account_pace);
    let runway_schedule = runway_schedule(&suggested.headroom, &account_pace, now_secs);
    let portfolio_velocity = if statuses.is_empty() {
        None
    } else {
        let db = crate::sqlite::open_read_only(&data.join(crate::projects::DATABASE))?;
        portfolio_velocity(
            statuses
                .iter()
                .map(|status| (status.name.as_str(), status.remote.pulls.len())),
            &charters,
            &pending_order_counts(&db)?,
            &matched,
            now,
        )
    };
    let triage_items = triage_items(&statuses, &overview, &matched, &advisor);
    let mut notices = overview.notices;
    let handoff_carryover = match saved_handoffs(data) {
        Ok(drafts) => handoff_carryover(&drafts, rows, None, now),
        Err(_) => {
            notices.push("Saved handoffs could not be read for carryover.".into());
            None
        }
    };
    Ok(MissionBoard {
        missions,
        triage_items,
        portfolio_decisions: overview
            .asks
            .into_iter()
            .filter(|ask| ask.repo.is_empty())
            .map(|ask| ask.question)
            .collect(),
        headroom: suggested.headroom,
        spend_efficiency: spend_efficiency(&account_pace),
        portfolio_velocity,
        handoff_carryover,
        account_pace,
        runway_schedule,
        headroom_alerts,
        calibration,
        placement_advisor,
        notices,
    })
}

pub(crate) fn for_data(data: &Path) -> Result<MissionBoard, Error> {
    let catalog = crate::cli::open(data)?.catalog()?;
    for_catalog(data, &catalog.sessions, crate::cli::now())
}

pub(crate) fn carryover_for_catalog(
    data: &Path,
    rows: &[CatalogSession],
    project: Option<&str>,
    now: i64,
) -> Result<Option<HandoffCarryoverSummary>, Error> {
    let drafts = saved_handoffs(data)?;
    if drafts.is_empty() {
        return Ok(None);
    }
    Ok(handoff_carryover(&drafts, rows, project, now))
}

pub(crate) fn carryover_for_data(
    data: &Path,
    project: Option<&str>,
) -> Result<Option<HandoffCarryoverSummary>, Error> {
    let drafts = saved_handoffs(data)?;
    if drafts.is_empty() {
        return Ok(None);
    }
    let catalog = Sessions::for_existing_data(data.to_owned()).search_catalog()?;
    let rows = catalog
        .as_ref()
        .map_or(&[][..], |(_, catalog)| catalog.sessions.as_slice());
    Ok(handoff_carryover(&drafts, rows, project, crate::cli::now()))
}

pub(crate) fn velocity_for_catalog(
    data: &Path,
    rows: &[CatalogSession],
    now: i64,
) -> Result<Option<PortfolioVelocitySummary>, Error> {
    let path = data.join(crate::projects::DATABASE);
    if !path.try_exists()? {
        return Ok(None);
    }
    let db = crate::sqlite::open_read_only(&path)?;
    db.execute_batch("BEGIN")?;
    if !has_table(&db, "repos")? {
        return Ok(None);
    }
    let tracked = Projects::read_portfolio(&db, None)?.tracked;
    if tracked.is_empty() {
        return Ok(None);
    }
    let plans = if has_table(&db, "charters")? {
        Projects::read_charters(&db)?
    } else {
        HashMap::new()
    };
    let has_status = has_table(&db, "status")?;
    let repos = tracked
        .iter()
        .map(|project| {
            let open_prs = if has_status {
                ProjectStatus::cached(&db, project, Default::default())?
                    .remote
                    .pulls
                    .len()
            } else {
                0
            };
            Ok((project.repo.name.as_str(), open_prs))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let orders = pending_order_counts(&db)?;
    drop(db);
    let (preferences, _, _) = suggestions::read_only_preferences(data);
    let (matched, _) = project_status::match_sessions(
        &tracked,
        rows,
        &preferences.project_checkouts,
        &project_status::origin_of,
    );
    Ok(portfolio_velocity(repos, &plans, &orders, &matched, now))
}

pub(crate) fn velocity_for_data(data: &Path) -> Result<Option<PortfolioVelocitySummary>, Error> {
    let catalog = Sessions::for_existing_data(data.to_owned()).search_catalog()?;
    let rows = catalog
        .as_ref()
        .map_or(&[][..], |(_, catalog)| catalog.sessions.as_slice());
    velocity_for_catalog(data, rows, crate::cli::now())
}

pub(crate) fn read_account_pace(
    preferences: &suggestions::Preferences,
    now_secs: u64,
) -> (Vec<Headroom>, Vec<AccountPace>) {
    preferences
        .mdash_database
        .clone()
        .or_else(suggestions::mdash_default)
        .map(|path| suggestions::read_mdash_pace(&path, now_secs))
        .unwrap_or_default()
}

pub(crate) fn spend_for_data(data: &Path) -> Option<SpendEfficiencySummary> {
    let (preferences, _, _) = suggestions::read_only_preferences(data);
    let (_, pace) = read_account_pace(&preferences, (crate::cli::now().max(0) / 1_000) as u64);
    spend_efficiency(&pace)
}

fn route_redact(value: &str) -> String {
    let masked = Redactor::default().mask_teleport(value);
    let plain = crate::plain::plain_preview(&masked, 512);
    Redactor::default().mask_teleport(&plain)
}

fn route_unit_cost(cost_micros: Option<u64>, tokens: Option<u64>) -> Option<f64> {
    let tokens = tokens?;
    if tokens == 0 {
        None
    } else {
        cost_micros.map(|cost| cost as f64 / tokens as f64)
    }
}

fn route_has_usage(account: &AccountPace) -> bool {
    account.snapshot_tokens
        || account.requests_7d.is_some()
        || account.tokens_7d.is_some()
        || account.cost_micros_7d.is_some()
        || account.requests_30d.is_some()
        || account.tokens_30d.is_some()
        || account.cost_micros_30d.is_some()
}

fn route_runway_score(account: &AccountPace, room: Option<&Headroom>, now: u64) -> f64 {
    let Some(room) = room else {
        return if account.stale {
            20.0
        } else {
            account.remaining_percent.unwrap_or(45.0).clamp(0.0, 100.0)
        };
    };
    if room.stale || account.stale {
        return 20.0;
    }
    let mut score = room.remaining_percent.clamp(0.0, 100.0);
    match account.lasts_to_reset {
        Some(false) => score -= 25.0,
        Some(true) => score += 5.0,
        None => (),
    }
    if room.remaining_percent >= 70.0
        && room
            .resets_at
            .is_some_and(|reset| reset > now && reset - now <= 3_600)
    {
        score += 5.0;
    }
    score.clamp(0.0, 100.0)
}

fn route_reset_in(reset: u64, now: u64) -> String {
    let seconds = reset.saturating_sub(now);
    if seconds == 0 {
        return "now".into();
    }
    let minutes = seconds.div_ceil(60);
    if minutes < 60 {
        format!("in {minutes}m")
    } else if minutes < 24 * 60 {
        format!("in {}h {}m", minutes / 60, minutes % 60)
    } else {
        format!("in {}d {}h", minutes / (24 * 60), minutes % (24 * 60) / 60)
    }
}

fn route_runway_note(account: &AccountPace, room: Option<&Headroom>, now: u64) -> String {
    let note = match room {
        Some(room) if room.stale || account.stale => {
            format!(
                "Quota reading is stale; {:.0}% was last recorded.",
                room.remaining_percent
            )
        }
        Some(room) => {
            let window = route_redact(&room.window);
            let reset = room
                .resets_at
                .map(|at| format!("resets {}", route_reset_in(at, now)))
                .unwrap_or_else(|| "reset timing unavailable".into());
            let pace = match account.lasts_to_reset {
                Some(true) => " Recent pace is on track for reset.",
                Some(false) => " Recent pace may use the allowance before reset.",
                None => "",
            };
            format!(
                "{:.0}% remains in {window}; {reset}.{pace}",
                room.remaining_percent
            )
        }
        None => "Quota runway unavailable; no local reset reading.".into(),
    };
    route_redact(&note)
}

fn route_tradeoff_note(
    account: &AccountPace,
    rate_7d: Option<f64>,
    rate_30d: Option<f64>,
) -> String {
    let mut note = match (rate_7d, rate_30d) {
        (Some(week), Some(month)) if week < month * 0.9 => {
            "Estimated cost uses 7d unit cost; it is below the 30d average.".to_owned()
        }
        (Some(week), Some(month)) if week > month * 1.1 => {
            "Estimated cost uses 7d unit cost; it is above the 30d average.".to_owned()
        }
        (Some(_), Some(_)) => {
            "Estimated cost uses 7d unit cost; it is near the 30d average.".into()
        }
        (Some(_), None) => "Estimated cost uses 7d unit cost; 30d comparison unavailable.".into(),
        (None, Some(_)) => "7d unit cost unavailable; 30d efficiency informs ranking.".into(),
        (None, None) => "No token cost baseline; estimated cost unavailable.".into(),
    };
    if account.history_limited {
        note.push_str(" Usage history is limited.");
    }
    route_redact(&note)
}

fn route_markdown_cell(value: &str) -> String {
    crate::digest::literal(&route_redact(value))
}

fn build_route_preview(
    request: &RoutePreviewRequest,
    headroom: &[Headroom],
    pace: &[AccountPace],
    now: u64,
) -> RoutePreviewReport {
    let accounts = if pace.iter().any(route_has_usage) {
        pace.iter()
            .filter(|account| {
                route_has_usage(account)
                    || account.remaining_percent.is_some()
                    || headroom
                        .iter()
                        .any(|room| room.harness.eq_ignore_ascii_case(account.provider))
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let costs = accounts
        .iter()
        .map(|account| {
            let week = route_unit_cost(account.cost_micros_7d, account.tokens_7d);
            let month = route_unit_cost(account.cost_micros_30d, account.tokens_30d);
            match (week, month) {
                (Some(week), Some(month)) => Some(week * 0.7 + month * 0.3),
                (Some(week), None) => Some(week),
                (None, Some(month)) => Some(month),
                (None, None) => None,
            }
        })
        .collect::<Vec<_>>();
    let min_cost = costs.iter().flatten().copied().min_by(f64::total_cmp);
    let max_cost = costs.iter().flatten().copied().max_by(f64::total_cmp);
    let mut ranked = accounts
        .iter()
        .zip(costs)
        .map(|(account, cost)| {
            let room = headroom
                .iter()
                .find(|room| room.harness.eq_ignore_ascii_case(account.provider));
            let efficiency_score = match (cost, min_cost, max_cost) {
                (Some(cost), Some(min), Some(max)) if max > min => {
                    (100.0 * (max - cost) / (max - min)).clamp(0.0, 100.0)
                }
                (Some(_), Some(_), Some(_)) => 50.0,
                _ => 50.0,
            };
            let runway_score = route_runway_score(account, room, now);
            let weight = request.profile.runway_weight();
            let score = (runway_score * weight + efficiency_score * (1.0 - weight))
                .round()
                .clamp(0.0, 100.0) as u32;
            let rate_7d = route_unit_cost(account.cost_micros_7d, account.tokens_7d);
            let rate_30d = route_unit_cost(account.cost_micros_30d, account.tokens_30d);
            let constrained = account.stale
                || room.is_some_and(|room| {
                    room.stale
                        || room.remaining_percent <= suggestions::DEFAULT_LOW_HEADROOM_PERCENT
                })
                || account.lasts_to_reset == Some(false);
            let fit_label = if constrained {
                "constrained"
            } else if score >= 65
                && room.is_some_and(|room| !room.stale && room.remaining_percent >= 50.0)
            {
                "best_fit"
            } else {
                "viable"
            };
            let estimated_cost =
                rate_7d.map(|cost| cost * request.estimated_tokens as f64 / 1_000_000.0);
            (
                score,
                account.provider,
                account,
                room,
                rate_7d,
                rate_30d,
                estimated_cost,
                fit_label,
            )
        })
        .collect::<Vec<_>>();
    if let Some(min_viable_score) = ranked
        .iter()
        .filter(|entry| entry.7 != "constrained")
        .map(|entry| entry.0)
        .min()
    {
        let constrained_cap = min_viable_score.saturating_sub(1);
        for entry in &mut ranked {
            if entry.7 == "constrained" && entry.0 > constrained_cap {
                entry.0 = constrained_cap;
            }
        }
    }
    ranked.sort_by(|left, right| {
        (left.7 == "constrained")
            .cmp(&(right.7 == "constrained"))
            .then_with(|| right.0.cmp(&left.0))
            .then_with(|| left.1.cmp(right.1))
    });
    let candidates = ranked
        .iter()
        .map(
            |(score, _, account, room, rate_7d, rate_30d, estimated_cost, fit_label)| {
                RouteCandidate {
                    provider: route_redact(account.provider),
                    score: *score,
                    fit_label: (*fit_label).into(),
                    estimated_cost_usd: *estimated_cost,
                    runway_note: route_runway_note(account, *room, now),
                    tradeoff_note: route_tradeoff_note(account, *rate_7d, *rate_30d),
                }
            },
        )
        .collect::<Vec<_>>();
    let recommended_provider = ranked
        .iter()
        .find(|entry| entry.7 != "constrained")
        .map(|entry| route_redact(entry.1));
    let mut report = RoutePreviewReport {
        profile: request.profile,
        estimated_tokens: request.estimated_tokens,
        accounts_evaluated: candidates.len(),
        recommended_provider,
        candidates,
        markdown: String::new(),
    };
    report.markdown = if report.accounts_evaluated == 0 {
        format!(
            "# Route Preview: {}\n\nNo usage history recorded for the available accounts; no routing recommendation was made.\n",
            request.profile.key()
        )
    } else {
        let mut markdown = format!(
            "# Route Preview: {}\n\nEstimated workload: {} tokens.\n\n| Rank | Provider | Score | Fit | Estimated cost | Quota runway | Trade-off |\n| ---: | --- | ---: | --- | ---: | --- | --- |\n",
            request.profile.key(),
            request.estimated_tokens
        );
        for (index, candidate) in report.candidates.iter().enumerate() {
            let cost = candidate
                .estimated_cost_usd
                .map_or_else(|| "Unavailable".into(), |cost| format!("${cost:.2}"));
            let _ = writeln!(
                markdown,
                "| {} | {} | {} | {} | {} | {} | {} |",
                index + 1,
                route_markdown_cell(&candidate.provider),
                candidate.score,
                candidate.fit_label,
                cost,
                route_markdown_cell(&candidate.runway_note),
                route_markdown_cell(&candidate.tradeoff_note),
            );
        }
        match &report.recommended_provider {
            Some(provider) => {
                let _ = writeln!(
                    markdown,
                    "\nRecommendation: **{}**.",
                    route_markdown_cell(provider)
                );
            }
            None => {
                markdown.push_str("\nNo recommendation: all observed accounts are constrained.\n")
            }
        }
        markdown
    };
    report
}

pub(crate) fn route_preview_for_data(
    data: &Path,
    request: RoutePreviewRequest,
) -> RoutePreviewReport {
    let (preferences, _, _) = suggestions::read_only_preferences(data);
    let now = (crate::cli::now().max(0) / 1_000) as u64;
    let (headroom, pace) = read_account_pace(&preferences, now);
    build_route_preview(&request, &headroom, &pace, now)
}

fn redacted_plain(value: &str) -> String {
    let mut redactor = Redactor::default();
    let masked = redactor.mask_teleport(value);
    let plain = crate::plain::plain_preview(&masked, usize::MAX);
    // Removing inline markup can join parts of an address or credential.
    redactor.mask_teleport(&plain)
}

fn brief_field(value: &str) -> String {
    crate::digest::literal(&redacted_plain(value))
}

impl HandoffCarryoverSummary {
    pub(crate) fn markdown(&self, heading: &str, limit: usize) -> String {
        let projects = crate::digest::plural(self.total_projects_with_handoffs, "project");
        let mut text = format!(
            "{heading} Handoff Carryover\n\n{projects} · {} pending · {} likely addressed\n\n",
            self.pending_count, self.addressed_count,
        );
        for item in self.items.iter().take(limit) {
            let status = match item.status {
                CarryoverStatus::Pending => "Pending",
                CarryoverStatus::LikelyAddressed => "Likely addressed",
            };
            let _ = writeln!(
                text,
                "- **{}** · {} · {}d old · {status} — {}",
                crate::digest::literal(&item.project),
                item.section,
                item.age_days,
                crate::digest::literal(&item.text)
            );
        }
        let shown = limit.min(self.items.len());
        let total = self.pending_count + self.addressed_count;
        if shown < total {
            let _ = writeln!(text, "\nShowing {shown} of {total} items.");
        }
        text
    }
}

impl PortfolioVelocitySummary {
    pub(crate) fn markdown(&self) -> String {
        self.markdown_rows("#", self.repos.iter())
    }

    fn markdown_rows<'a>(
        &self,
        heading: &str,
        rows: impl Iterator<Item = &'a RepoVelocityRow>,
    ) -> String {
        let mut text = format!(
            "{heading} Portfolio Velocity & Stall Watch\n\n{} tracked · {} stalled · {} cooling · {} active · {} idle\n",
            self.total_tracked, self.stalled_count, self.cooling_count, self.active_count, self.idle_count,
        );
        for (i, row) in rows.enumerate() {
            if i == 0 {
                text.push('\n');
            }
            let _ = write!(text, "- **{}**", brief_field(&row.repo));
            if let Some(tier) = &row.tier {
                let _ = write!(text, " ({})", brief_field(tier));
            }
            let detail = row
                .stall_reason
                .as_deref()
                .map(brief_field)
                .unwrap_or_else(|| {
                    row.days_since_last_session.map_or_else(
                        || "No recorded session".into(),
                        |days| format!("{days}d since last session"),
                    )
                });
            let _ = writeln!(
                text,
                " · {} · {detail} · {} sessions in 7d / {} in 30d · {}",
                row.status.label(),
                row.sessions_7d,
                row.sessions_30d,
                brief_field(&row.recommended_action),
            );
        }
        text
    }
}

pub(crate) fn spend_efficiency(pace: &[AccountPace]) -> Option<SpendEfficiencySummary> {
    let mut accounts = Vec::new();
    let (mut total_micros_7d, mut total_micros_30d) = (0_u128, 0_u128);
    let (mut total_tokens_7d, mut total_requests_7d) = (0_u64, 0_u64);
    for account in pace {
        if [
            account.requests_7d,
            account.tokens_7d,
            account.cost_micros_7d,
            account.requests_30d,
            account.tokens_30d,
            account.cost_micros_30d,
        ]
        .iter()
        .all(Option::is_none)
        {
            continue;
        }
        let micros_7d = account.cost_micros_7d.unwrap_or_default();
        let micros_30d = account.cost_micros_30d.unwrap_or_default();
        let cost_usd_7d = micros_7d as f64 / 1_000_000.0;
        let tokens_7d = account.tokens_7d.unwrap_or_default();
        let requests_7d = account.requests_7d.unwrap_or_default();
        let trend = SpendTrend::from_cost(micros_7d, micros_30d);
        let note = [
            Some(trend.note()),
            account
                .cost_micros_7d
                .is_none()
                .then_some("No 7-day pricing recorded."),
            account
                .history_limited
                .then_some("Usage history read limit reached."),
            account.pace_label.as_deref(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
        accounts.push(AccountEfficiencyRow {
            provider: redacted_plain(account.provider),
            cost_usd_7d,
            cost_usd_30d: micros_30d as f64 / 1_000_000.0,
            tokens_7d,
            requests_7d,
            tokens_per_request_7d: tokens_7d.checked_div(requests_7d),
            cost_per_million_tokens_7d: (tokens_7d > 0)
                .then(|| cost_usd_7d * 1_000_000.0 / tokens_7d as f64),
            trend,
            note: redacted_plain(&note),
        });
        total_micros_7d += u128::from(micros_7d);
        total_micros_30d += u128::from(micros_30d);
        total_tokens_7d = total_tokens_7d.saturating_add(tokens_7d);
        total_requests_7d = total_requests_7d.saturating_add(requests_7d);
    }
    if accounts.is_empty() {
        return None;
    }
    accounts.sort_by(|a, b| {
        b.cost_usd_7d
            .total_cmp(&a.cost_usd_7d)
            .then_with(|| b.tokens_7d.cmp(&a.tokens_7d))
            .then_with(|| a.provider.cmp(&b.provider))
    });
    let total_cost_usd_7d = total_micros_7d as f64 / 1_000_000.0;
    let total_cost_usd_30d = total_micros_30d as f64 / 1_000_000.0;
    Some(SpendEfficiencySummary {
        total_cost_usd_7d,
        total_cost_usd_30d,
        total_tokens_7d,
        total_requests_7d,
        week_share_of_30d_pct: (total_cost_usd_30d > 0.0)
            .then(|| 100.0 * total_cost_usd_7d / total_cost_usd_30d),
        accounts,
    })
}

pub(crate) fn spend_dollars(value: f64) -> String {
    let amount = format!("${value:.6}");
    let end = amount.trim_end_matches('0').len().max(amount.len() - 4);
    amount[..end].to_owned()
}

impl SpendEfficiencySummary {
    pub(crate) fn markdown(&self, heading: &str) -> String {
        let share = self
            .week_share_of_30d_pct
            .map_or_else(|| "—".into(), |value| format!("{value:.1}%"));
        let mut text = format!(
            "{heading} Weekly Spend & Efficiency\n\n7d spend {} · 30d spend {} · 7d share of 30d {share} · 7d tokens {} · 7d requests {}\n\n",
            spend_dollars(self.total_cost_usd_7d), spend_dollars(self.total_cost_usd_30d),
            self.total_tokens_7d, self.total_requests_7d,
        );
        for account in &self.accounts {
            let per_request = account
                .tokens_per_request_7d
                .map_or_else(|| "—".into(), |value| value.to_string());
            let per_million = account
                .cost_per_million_tokens_7d
                .map_or_else(|| "—".into(), spend_dollars);
            let _ = writeln!(
                text,
                "- **{}** · {} · {} 7d / {} 30d · {per_request} tokens/req · {per_million} / 1M tokens",
                brief_field(&account.provider), account.trend.label(),
                spend_dollars(account.cost_usd_7d), spend_dollars(account.cost_usd_30d),
            );
            let _ = writeln!(text, "  - {}", brief_field(&account.note));
        }
        text
    }
}

type AccountsByHarness<'a> = BTreeMap<&'a str, (Option<&'a Headroom>, Option<&'a AccountPace>)>;

fn accounts_by_harness<'a>(
    headroom: &'a [Headroom],
    pace: &'a [AccountPace],
) -> AccountsByHarness<'a> {
    let mut accounts = AccountsByHarness::new();
    for room in headroom {
        accounts.entry(&room.harness).or_default().0 = Some(room);
    }
    for account in pace {
        accounts.entry(account.provider).or_default().1 = Some(account);
    }
    accounts
}

fn reset_countdown(resets_at: Option<u64>, now_secs: u64) -> String {
    let Some(reset) = resets_at else {
        return "Reset unknown".into();
    };
    let minutes = reset.saturating_sub(now_secs).div_ceil(60);
    let hours = minutes / 60;
    match (hours, minutes) {
        (_, 0) => "Reset imminent".into(),
        (24.., _) => format!("Resets in {}d {}h", hours / 24, hours % 24),
        (1.., _) => format!("Resets in {hours}h {}m", minutes % 60),
        _ => format!("Resets in {minutes}m"),
    }
}

pub(crate) fn runway_schedule(
    headroom: &[Headroom],
    account_pace: &[AccountPace],
    now_secs: u64,
) -> Vec<RunwayItem> {
    use RunwayStatus::*;
    let mut items = Vec::new();
    for (harness, (room, pace)) in accounts_by_harness(headroom, account_pace) {
        if harness == "OpenRouter" {
            continue;
        }
        let resets_at = room.and_then(|room| room.resets_at);
        let (status, advice) = match room {
            None => (
                Stale,
                "Check the latest allowance before starting heavy work",
            ),
            Some(room) if room.stale || resets_at.is_some_and(|reset| reset <= now_secs) => (
                Stale,
                "Refresh the stale allowance reading before starting heavy work",
            ),
            Some(room) if room.remaining_percent <= 0.0 => (
                Exhausted,
                "Wait for fresh allowance before starting more work",
            ),
            Some(room)
                if room.remaining_percent < suggestions::DEFAULT_LOW_HEADROOM_PERCENT
                    || pace.and_then(|pace| pace.lasts_to_reset) == Some(false) =>
            {
                (
                    Hot,
                    "Wait for the allowance reset before running heavy batches",
                )
            }
            Some(room) if room.remaining_percent < RUNWAY_WATCH_PERCENT => (
                Watch,
                "Check remaining allowance before starting a long batch",
            ),
            Some(_) => (
                Comfortable,
                "Current allowance leaves room for larger batches",
            ),
        };
        let pace_label = pace
            .and_then(|pace| pace.pace_label.as_deref())
            .or_else(|| room.and_then(|room| room.pace_hint))
            .map(redacted_plain)
            .filter(|label| !label.is_empty());
        items.push(RunwayItem {
            harness: redacted_plain(harness),
            remaining_percent: room.map(|room| room.remaining_percent),
            status,
            window_label: room.map_or_else(String::new, |room| redacted_plain(&room.window)),
            resets_at,
            resets_in_label: reset_countdown(resets_at, now_secs),
            daily_requests_7d: pace
                .and_then(|pace| pace.requests_7d)
                .map(|requests| requests as f64 / 7.0),
            daily_tokens_7d: pace
                .and_then(|pace| pace.tokens_7d)
                .map(|tokens| tokens / 7),
            daily_cost_usd_7d: pace
                .and_then(|pace| pace.cost_micros_7d)
                .map(|micros| micros as f64 / 7_000_000.0),
            pace_label,
            guidance: redacted_plain(&format!("{advice} on {harness}.")),
        });
    }
    let order = |item: &RunwayItem| {
        (
            item.status.urgency(),
            item.resets_at.is_none(),
            item.resets_at.is_some_and(|reset| reset <= now_secs),
            item.resets_at,
        )
    };
    items.sort_by(|a, b| {
        order(a)
            .cmp(&order(b))
            .then_with(|| a.harness.cmp(&b.harness))
    });
    items
}

fn brief_guidance(text: &mut String, recommendation: &SwitchRecommendation) {
    let _ = writeln!(text, "  - {}", brief_field(&recommendation.reason));
    if let Some(hint) = &recommendation.effort_hint {
        let _ = writeln!(text, "  - {}", brief_field(hint));
    }
}

fn brief_usage(text: &mut String, account: &AccountPace) {
    for (period, requests, tokens, cost) in [
        (
            "7d",
            account.requests_7d,
            account.tokens_7d,
            account.cost_micros_7d,
        ),
        (
            "30d",
            account.requests_30d,
            account.tokens_30d,
            account.cost_micros_30d,
        ),
    ] {
        let values = [
            requests.map(|n| format!("{n} {}", if n == 1 { "request" } else { "requests" })),
            tokens.map(|n| format!("{n} {}", if n == 1 { "token" } else { "tokens" })),
            cost.map(|micros| {
                let fraction = format!("{:06}", micros % 1_000_000);
                let digits = fraction.trim_end_matches('0').len().max(2);
                format!("${}.{} API price", micros / 1_000_000, &fraction[..digits])
            }),
        ];
        let usage = values.into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let usage = if usage.is_empty() {
            "No observed usage"
        } else {
            &usage
        };
        let _ = writeln!(text, "  - {period} observed · {usage}");
    }
    if account.snapshot_tokens {
        text.push_str("  - Includes UTC daily snapshot tokens\n");
    }
}

fn brief_headroom(text: &mut String, board: &MissionBoard) {
    let accounts = accounts_by_harness(&board.headroom, &board.account_pace);
    if accounts.is_empty() && board.headroom_alerts.is_empty() {
        return;
    }
    text.push_str("\n## Account Headroom & Pace\n\n");
    for (harness, (room, pace)) in accounts {
        let remaining = room
            .map(|room| room.remaining_percent)
            .or_else(|| pace.and_then(|pace| pace.remaining_percent));
        let allowance = remaining.map_or_else(
            || "No allowance reading".into(),
            |p| format!("{p:.0}% remaining"),
        );
        let _ = write!(text, "- **{}** · {allowance}", brief_field(harness));
        if room.is_some_and(|room| room.stale) || pace.is_some_and(|pace| pace.stale) {
            text.push_str(" · Stale reading");
        }
        if let Some(window) = room
            .map(|room| brief_field(&room.window))
            .filter(|window| !window.is_empty())
        {
            let _ = write!(text, " · {window}");
        }
        text.push('\n');
        let hint = pace
            .and_then(|pace| pace.pace_label.as_deref())
            .or_else(|| room.and_then(|room| room.pace_hint));
        if let Some(hint) = hint {
            let _ = writeln!(text, "  - {}", brief_field(hint));
        }
        if let Some(pace) = pace {
            brief_usage(text, pace);
        }
    }
    for alert in &board.headroom_alerts {
        let _ = writeln!(
            text,
            "- **{} headroom is low**",
            brief_field(&alert.harness)
        );
        if let Some(recommendation) = &alert.switch_recommendation {
            brief_guidance(text, recommendation);
        }
    }
    if board
        .account_pace
        .iter()
        .any(|account| account.history_limited)
    {
        text.push_str("\nUsage history read limit reached.\n");
    }
}

fn brief_runway(text: &mut String, schedule: &[RunwayItem]) {
    if schedule.is_empty() {
        return;
    }
    text.push_str("\n## Quota Reset & Runway\n\n");
    for item in schedule {
        let remaining = item.remaining_percent.map_or_else(
            || "No allowance reading".into(),
            |percent| format!("{percent:.0}% remaining"),
        );
        let _ = write!(
            text,
            "- **{}** · {} · {remaining} · {}",
            brief_field(&item.harness),
            item.status.label(),
            item.resets_in_label
        );
        if !item.window_label.is_empty() {
            let _ = write!(text, " · {}", brief_field(&item.window_label));
        }
        text.push('\n');
        let usage = [
            item.daily_requests_7d
                .map(|requests| format!("{requests:.2} requests/day")),
            item.daily_tokens_7d
                .map(|tokens| format!("{tokens} tokens/day")),
            item.daily_cost_usd_7d.map(|cost| {
                let cost = format!("{cost:.7}");
                format!("${}/day", cost.trim_end_matches('0').trim_end_matches('.'))
            }),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        if !usage.is_empty() {
            let _ = writeln!(text, "  - 7d average · {usage}");
        }
        if let Some(pace) = &item.pace_label {
            let _ = writeln!(text, "  - {}", brief_field(pace));
        }
        let _ = writeln!(text, "  - {}", brief_field(&item.guidance));
    }
}

fn brief_placement(text: &mut String, recommendations: &[PlacementRecommendation]) {
    if recommendations.is_empty() {
        return;
    }
    text.push_str("\n## Placement Advisor\n\n");
    for recommendation in recommendations {
        let _ = write!(
            text,
            "- **{}** · {} · `{}`",
            brief_field(&recommendation.label),
            brief_field(&recommendation.recommended_harness),
            brief_field(&recommendation.launch_command)
        );
        if let Some(remaining) = recommendation.remaining_percent {
            let _ = write!(text, " · {remaining:.0}% remaining");
        }
        if let Some(pace) = &recommendation.pace_status {
            let _ = write!(text, " · {}", brief_field(pace));
        }
        if let Some(fallback) = &recommendation.fallback_harness {
            let _ = write!(text, " · Fallback to {}", brief_field(fallback));
        }
        let _ = writeln!(text, "\n  - {}", brief_field(&recommendation.rationale));
    }
}

pub(crate) fn morning_brief(board: &MissionBoard, handoffs: &[HandoffHistoryEntry]) -> String {
    let owners = board.missions.iter().filter(|mission| mission.needs_owner);
    let stale = board
        .missions
        .iter()
        .filter_map(|mission| Some((mission, mission.catch_up.as_ref()?)));
    let actions = board
        .missions
        .iter()
        .filter_map(|mission| Some((mission, mission.top_action.as_ref()?)));
    let total = crate::digest::plural(board.missions.len(), "mission");
    let owner_count = owners.clone().count();
    let stale_count = stale.clone().count();
    let alerts = crate::digest::plural(board.headroom_alerts.len(), "low-headroom alert");
    let mut text = format!(
        "# Morning Portfolio Brief\n\n{total} · {owner_count} {} owner attention · {stale_count} stale · {alerts}\n",
        if owner_count == 1 { "needs" } else { "need" },
    );
    if owner_count > 0 || !board.portfolio_decisions.is_empty() {
        text.push_str("\n## Needs Owner Attention\n\n");
        for decision in &board.portfolio_decisions {
            let _ = writeln!(text, "- **Portfolio decision** {}", brief_field(decision));
        }
        for mission in owners {
            let _ = writeln!(text, "- **{}**", brief_field(&mission.repo));
            for (label, value) in [("Goal", &mission.goal), ("Milestone", &mission.milestone)] {
                let value = brief_field(value);
                if !value.is_empty() {
                    let _ = writeln!(text, "  - **{label}** {value}");
                }
            }
            for decision in &mission.open_decisions {
                let _ = writeln!(text, "  - **Decision** {}", brief_field(decision));
            }
            if let Some(checks) = mission.failing_checks.filter(|&checks| checks > 0) {
                let noun = if checks == 1 { "PR" } else { "PRs" };
                let _ = writeln!(text, "  - {checks} {noun} with failing checks");
            }
        }
    }
    if let Some(summary) = &board.portfolio_velocity {
        text.push('\n');
        text.push_str(
            &summary.markdown_rows(
                "##",
                summary
                    .repos
                    .iter()
                    .filter(|row| row.status == VelocityStatus::Stalled),
            ),
        );
    }
    if let Some(summary) = &board.handoff_carryover {
        text.push('\n');
        text.push_str(&summary.markdown("##", 5));
    }
    brief_headroom(&mut text, board);
    if let Some(summary) = &board.spend_efficiency {
        text.push('\n');
        text.push_str(&summary.markdown("##"));
    }
    brief_runway(&mut text, &board.runway_schedule);
    brief_placement(&mut text, &board.placement_advisor);
    if actions.clone().next().is_some() {
        text.push_str("\n## Top Recommended Actions\n\n");
        for (mission, action) in actions {
            let _ = writeln!(
                text,
                "- **{}** · {} · {}",
                brief_field(&mission.repo),
                brief_field(&action.task),
                brief_field(&action.harness)
            );
            if let Some(recommendation) = &mission.switch_recommendation {
                brief_guidance(&mut text, recommendation);
            }
        }
    }
    if stale_count > 0 {
        text.push_str("\n## Stale Catch-Ups (>24h)\n\n");
        for (mission, digest) in stale {
            let _ = writeln!(
                text,
                "- **{}** · {}h stale · {}",
                brief_field(&mission.repo),
                digest.stale_hours,
                brief_field(&digest.last_harness)
            );
            let _ = writeln!(
                text,
                "  - **Last summary** {}",
                brief_field(&digest.last_summary)
            );
            let _ = writeln!(text, "  - **Next** {}", brief_field(&digest.next_step));
        }
    }
    if !handoffs.is_empty() {
        text.push_str("\n## Recent Cross-Account Handoffs\n\n");
        let mut recent = handoffs.iter().collect::<Vec<_>>();
        recent.sort_by_key(|entry| Reverse(entry.recorded_at));
        for entry in recent.into_iter().take(5) {
            text.push_str("- ");
            if let Some(repo) = entry
                .mission_repo
                .as_deref()
                .map(brief_field)
                .filter(|repo| !repo.is_empty())
            {
                let _ = write!(text, "**{repo}** · ");
            }
            let _ = write!(
                text,
                "{} → {}",
                brief_field(&entry.source_harness),
                brief_field(&entry.destination_harness)
            );
            if let Some(at) = chrono::DateTime::from_timestamp_millis(entry.recorded_at) {
                let _ = write!(text, " · {}", at.format("%Y-%m-%d %H:%M UTC"));
            }
            text.push('\n');
            let summary = brief_field(&entry.summary_preview);
            if !summary.is_empty() {
                let _ = writeln!(text, "  - {summary}");
            }
        }
    }
    text
}

impl MissionBoard {
    pub(crate) fn markdown(&self) -> String {
        let mut text = String::from("# Mission Board\n\n");
        for notice in &self.notices {
            let _ = writeln!(text, "{notice}\n");
        }
        if !self.headroom.is_empty() || !self.calibration.is_empty() {
            text.push_str("## Account headroom and calibration\n\n");
            for room in &self.headroom {
                let _ = writeln!(
                    text,
                    "- {} · {:.0}% remaining{}{}",
                    room.harness,
                    room.remaining_percent,
                    if room.stale { " · Stale reading" } else { "" },
                    room.pace_hint
                        .map_or_else(String::new, |hint| format!(" · {hint}"))
                );
            }
            for alert in &self.headroom_alerts {
                let _ = writeln!(text, "- **{} headroom is low**", alert.harness);
                if let Some(recommendation) = &alert.switch_recommendation {
                    let _ = writeln!(text, "  {}", recommendation.reason);
                    if let Some(hint) = &recommendation.effort_hint {
                        let _ = writeln!(text, "  {hint}");
                    }
                }
            }
            for rating in &self.calibration {
                let _ = writeln!(
                    text,
                    "- {} model-effort feedback · {}% rated right across {} rated turns{}",
                    rating.harness,
                    rating.agreement_percent,
                    rating.rated_count,
                    if rating.skew.is_empty() {
                        String::new()
                    } else {
                        format!(" · {} skew", rating.skew.join(" / "))
                    }
                );
            }
            text.push('\n');
        }
        for (needs_owner, title) in [(true, "Needs your decision"), (false, "Active missions")] {
            let _ = writeln!(text, "## {title}\n");
            if needs_owner {
                for question in &self.portfolio_decisions {
                    let _ = writeln!(text, "- {question}");
                }
            }
            for mission in self
                .missions
                .iter()
                .filter(|mission| mission.needs_owner == needs_owner)
            {
                let _ = writeln!(text, "### {} · {}", mission.repo, mission.tier);
                if !mission.goal.is_empty() {
                    let _ = writeln!(text, "\n{}", mission.goal);
                }
                if !mission.milestone.is_empty() {
                    let _ = writeln!(text, "\n**Milestone** {}", mission.milestone);
                }
                for question in &mission.open_decisions {
                    let _ = writeln!(text, "- {question}");
                }
                if let (Some(pulls), Some(checks)) = (mission.open_prs, mission.failing_checks) {
                    let _ = writeln!(
                        text,
                        "\n{pulls} open PRs · {checks} with failing checks (last GitHub check)"
                    );
                } else {
                    text.push_str("\nGitHub status unavailable.\n");
                }
                if let Some(action) = &mission.top_action {
                    let _ = writeln!(
                        text,
                        "\n**Next** {} · {}\n{}",
                        action.task, action.harness, action.reason
                    );
                    if !action.harness_reasons.is_empty() {
                        let _ = writeln!(text, "{}", action.harness_reasons.join(" · "));
                    }
                }
                if let Some(recommendation) = &mission.switch_recommendation {
                    let _ = writeln!(text, "\n{}", recommendation.reason);
                    if let Some(hint) = &recommendation.effort_hint {
                        let _ = writeln!(text, "{hint}");
                    }
                }
                if let (Some(id), Some(harness)) =
                    (&mission.latest_session_id, &mission.latest_harness)
                {
                    let _ = writeln!(text, "\n**Latest session** {harness} · `{id}`");
                }
                let sessions = HARNESSES.map(|harness| {
                    format!("{harness} {}", mission.session_counts_by_harness[harness])
                });
                let _ = writeln!(
                    text,
                    "**Sessions in the last 7 days** {}",
                    sessions.join(" · ")
                );
                text.push('\n');
            }
        }
        if self.missions.is_empty() && self.portfolio_decisions.is_empty() {
            text.push_str("No active missions. Track projects in Projects to get started.\n");
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        charters::Change,
        project_status::{Pull, Remote},
        projects::{Decision, GitHub, RemoteRepo},
        suggestions::Preferences,
    };
    use serde_json::json;
    use std::fs;

    fn room(harness: &str, remaining_percent: f64) -> Headroom {
        Headroom {
            harness: harness.into(),
            remaining_percent,
            window: "5h".into(),
            resets_at: None,
            observed_at: 1_000,
            stale: false,
            pace_hint: None,
        }
    }

    #[test]
    fn switch_advice_only_recommends_configured_harnesses() {
        let headroom = [
            room("Codex", 10.0),
            room("Claude Code", 45.0),
            room("Antigravity", 84.0),
        ];
        let advise = |harnesses: &[&str]| {
            let configured = configured_headroom(
                &headroom,
                &harnesses.iter().map(|h| h.to_string()).collect::<Vec<_>>(),
            );
            let advisor = SwitchAdvisor {
                headroom: &configured,
                calibration: &[],
                low_percent: 20.0,
            };
            let recommendation = advisor.recommend(Some("Codex"), None).unwrap();
            let placed = advisor
                .placement(&[])
                .into_iter()
                .map(|choice| choice.recommended_harness)
                .collect::<Vec<_>>();
            (
                recommendation.recommended_harness,
                recommendation.teleport_destination,
                placed,
            )
        };
        let (harness, destination, placed) = advise(&["Codex", "claude code"]);
        assert_eq!(harness, "Claude Code");
        assert_eq!(destination, Some(Target::Claude));
        assert!(placed.iter().all(|choice| choice != "Antigravity"));
        let (harness, destination, _) = advise(&["Codex", "Claude Code", "Antigravity"]);
        assert_eq!(harness, "Antigravity");
        assert_eq!(destination, Some(Target::Antigravity));
    }

    fn weekly_usage(provider: &'static str) -> AccountPace {
        AccountPace {
            provider,
            remaining_percent: None,
            stale: false,
            requests_7d: Some(10),
            tokens_7d: Some(703),
            cost_micros_7d: Some(875_000),
            requests_30d: None,
            tokens_30d: None,
            cost_micros_30d: None,
            pace_label: None,
            lasts_to_reset: None,
            snapshot_tokens: false,
            history_limited: false,
        }
    }

    #[test]
    fn spend_rolls_up_both_windows_and_sorts_by_cost_tokens_then_provider() {
        let pace = [
            ("Codex", 2_000_000, 12_500_000, 200_000, 4),
            ("Claude Code", 2_000_000, 10_000_000, 100_000, 2),
            ("OpenRouter", 4_000_000, 10_000_000, 1_000_000, 6),
            ("Antigravity", 2_000_000, 7_500_000, 200_000, 8),
        ]
        .map(|(provider, week, month, tokens, requests)| AccountPace {
            cost_micros_7d: Some(week),
            cost_micros_30d: Some(month),
            tokens_7d: Some(tokens),
            requests_7d: Some(requests),
            ..weekly_usage(provider)
        });

        let summary = spend_efficiency(&pace).unwrap();
        assert_eq!(summary.total_cost_usd_7d, 10.0);
        assert_eq!(summary.total_cost_usd_30d, 40.0);
        assert_eq!(summary.week_share_of_30d_pct, Some(25.0));
        assert_eq!(summary.total_tokens_7d, 1_500_000);
        assert_eq!(summary.total_requests_7d, 20);
        assert_eq!(
            summary
                .accounts
                .iter()
                .map(|row| row.provider.as_str())
                .collect::<Vec<_>>(),
            ["OpenRouter", "Antigravity", "Codex", "Claude Code"]
        );
        let codex = &summary.accounts[2];
        assert_eq!((codex.cost_usd_7d, codex.cost_usd_30d), (2.0, 12.5));
        assert_eq!((codex.tokens_7d, codex.requests_7d), (200_000, 4));
        assert_eq!(codex.tokens_per_request_7d, Some(50_000));
        assert_eq!(codex.cost_per_million_tokens_7d, Some(10.0));
    }

    #[test]
    fn spend_trends_use_daily_rates_and_include_both_thresholds() {
        for (week, month, trend) in [
            (8_400_000, Some(30_000_000), "accelerating"),
            (8_399_999, Some(30_000_000), "steady"),
            (5_600_001, Some(30_000_000), "steady"),
            (5_600_000, Some(30_000_000), "cooling"),
            (0, Some(30_000_000), "cooling"),
            (0, Some(0), "unknown"),
            (0, None, "unknown"),
        ] {
            let summary = spend_efficiency(&[AccountPace {
                cost_micros_7d: Some(week),
                cost_micros_30d: month,
                tokens_7d: Some(0),
                requests_7d: Some(0),
                ..weekly_usage("Codex")
            }])
            .unwrap();
            let exported = serde_json::to_value(summary).unwrap();
            assert_eq!(exported["accounts"][0]["trend"], trend);
            assert_eq!(exported["accounts"][0]["tokensPerRequest7d"], json!(null));
            assert_eq!(
                exported["accounts"][0]["costPerMillionTokens7d"],
                json!(null)
            );
            assert_eq!(exported["weekShareOf30dPct"].is_null(), trend == "unknown");
        }
    }

    #[test]
    fn spend_ignores_allowance_only_rows_and_masks_provider_and_pace_text() {
        let no_usage = AccountPace {
            remaining_percent: Some(75.0),
            requests_7d: None,
            tokens_7d: None,
            cost_micros_7d: None,
            ..weekly_usage("Claude Code")
        };
        assert!(spend_efficiency(&[]).is_none());
        assert!(spend_efficiency(std::slice::from_ref(&no_usage)).is_none());
        let summary = spend_efficiency(&[
            no_usage,
            AccountPace {
                requests_7d: None,
                tokens_7d: None,
                cost_micros_7d: None,
                tokens_30d: Some(200_000),
                pace_label: Some(
                    "Pace for planner@example.test with token=synthetic-pace-secret".into(),
                ),
                history_limited: true,
                ..weekly_usage("operator@example.test with API_KEY=synthetic-provider-secret")
            },
        ])
        .unwrap();
        let exported = serde_json::to_value(&summary).unwrap();
        assert_eq!(summary.accounts.len(), 1);
        assert_eq!(
            exported["accounts"][0]["provider"],
            "[REDACTED:email] with API_KEY=[REDACTED:secret-value]"
        );
        for output in [exported.to_string(), summary.markdown("##")] {
            assert!(output.contains("No 7-day pricing recorded"));
            assert!(output.contains("Usage history read limit reached"));
            assert!(!output.contains("@example.test"));
            assert!(!output.contains("synthetic-"));
        }
        assert!(summary.accounts[0]
            .note
            .contains("Pace for [REDACTED:email] with token=[REDACTED:secret-value]"));
    }

    #[test]
    fn runway_counts_down_from_the_snapshot_time() {
        let now = 100_000;
        for (resets_at, label) in [
            (Some(now + 52 * 3_600 + 17 * 60), "Resets in 2d 4h"),
            (Some(now + 195 * 60), "Resets in 3h 15m"),
            (Some(now + 20 * 60), "Resets in 20m"),
            (Some(now + 1), "Resets in 1m"),
            (Some(now), "Reset imminent"),
            (Some(now - 1), "Reset imminent"),
            (None, "Reset unknown"),
        ] {
            let headroom = [Headroom {
                resets_at,
                ..room("Codex", 60.0)
            }];
            let result = serde_json::to_value(runway_schedule(&headroom, &[], now)).unwrap();
            assert_eq!(result[0]["resetsAt"], json!(resets_at));
            assert_eq!(result[0]["resetsInLabel"], label);
        }
    }

    #[test]
    fn runway_prioritizes_urgent_resets_and_joins_seven_day_usage() {
        let now = 1_000;
        let mut headroom = [
            ("No reset", 5.0, None),
            ("Antigravity", 0.0, Some(2_800)),
            ("Comfortable", 50.0, Some(1_300)),
            ("Codex", 74.0, Some(2_200)),
            ("Batch", 19.0, Some(2_200)),
            ("Claude Code", 20.0, Some(1_600)),
            ("Past reset", 0.0, Some(now)),
            ("Old reading", 90.0, Some(1_600)),
        ]
        .map(|(harness, remaining, resets_at)| Headroom {
            resets_at,
            stale: harness == "Old reading",
            ..room(harness, remaining)
        });
        let mut pace = [
            AccountPace {
                lasts_to_reset: Some(false),
                ..weekly_usage("Codex")
            },
            AccountPace {
                requests_7d: Some(0),
                tokens_7d: None,
                cost_micros_7d: Some(0),
                ..weekly_usage("Usage only")
            },
            weekly_usage("OpenRouter"),
        ];
        let items = serde_json::to_value(runway_schedule(&headroom, &pace, now)).unwrap();
        let rows = items.as_array().unwrap();
        let ordered = rows
            .iter()
            .map(|row| {
                (
                    row["harness"].as_str().unwrap(),
                    row["status"].as_str().unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            ordered,
            [
                ("Batch", "hot"),
                ("Codex", "hot"),
                ("Antigravity", "exhausted"),
                ("No reset", "hot"),
                ("Claude Code", "watch"),
                ("Comfortable", "comfortable"),
                ("Old reading", "stale"),
                ("Past reset", "stale"),
                ("Usage only", "stale"),
            ]
        );
        assert_eq!(rows[1]["remainingPercent"], 74.0);
        assert_eq!(rows[1]["dailyRequests7d"], 1.4285714285714286);
        assert_eq!(rows[1]["dailyTokens7d"], 100);
        assert_eq!(rows[1]["dailyCostUsd7d"], 0.125);
        assert_eq!(
            rows[1]["guidance"],
            "Wait for the allowance reset before running heavy batches on Codex."
        );
        assert!(rows[2]["dailyRequests7d"].is_null());
        assert!(rows[8]["remainingPercent"].is_null());
        assert_eq!(rows[8]["dailyRequests7d"], 0.0);
        assert!(rows[8]["dailyTokens7d"].is_null());
        assert_eq!(rows[8]["dailyCostUsd7d"], 0.0);
        headroom.reverse();
        pace.reverse();
        assert_eq!(
            serde_json::to_value(runway_schedule(&headroom, &pace, now)).unwrap(),
            items
        );
    }

    #[test]
    fn runway_masks_harness_window_pace_and_guidance_before_serializing() {
        let harness = "Codex for harness@example.test with token=synthetic-harness-secret";
        let headroom = [Headroom {
            window: "5h for window@example.test\nwith API_KEY=synthetic-window-secret".into(),
            ..room(harness, 84.0)
        }];
        let pace = [AccountPace {
            pace_label: Some(
                "Pace for planner@example.test with token=synthetic-pace-secret".into(),
            ),
            ..weekly_usage(harness)
        }];
        let schedule = runway_schedule(&headroom, &pace, 1_000);
        let items = serde_json::to_value(&schedule).unwrap();
        let item = &items[0];
        assert_eq!(
            item["harness"],
            "Codex for [REDACTED:email] with token=[REDACTED:secret-value]"
        );
        assert_eq!(
            item["windowLabel"],
            "5h for [REDACTED:email] with API_KEY=[REDACTED:secret-value]"
        );
        assert_eq!(
            item["paceLabel"],
            "Pace for [REDACTED:email] with token=[REDACTED:secret-value]"
        );
        assert!(item["guidance"].as_str().unwrap().starts_with(
            "Current allowance leaves room for larger batches on Codex for [REDACTED:email] with token=[REDACTED:secret-value]"
        ));
        let mut brief = String::new();
        brief_runway(&mut brief, &schedule);
        for exported in [items.to_string(), brief] {
            assert!(!exported.contains("@example.test"));
            assert!(!exported.contains("synthetic-"));
        }
    }

    #[test]
    fn placement_penalizes_allowance_that_is_running_out_before_reset() {
        let data = tempfile::tempdir().unwrap();
        let database = data.path().canonicalize().unwrap().join("usage.sqlite");
        let db = rusqlite::Connection::open(&database).unwrap();
        db.execute_batch("CREATE TABLE latest (observed_at INTEGER, snapshot TEXT);")
            .unwrap();
        let now = 100_000;
        for (provider, remaining, hours_to_reset) in [("codex", 74, 4), ("claude", 66, 2)] {
            db.execute(
                "INSERT INTO latest VALUES (?1, ?2)",
                rusqlite::params![
                    now - 60,
                    json!({"provider": provider, "windows": [{
                        "remainingPercent": remaining, "resetsAt": now + hours_to_reset * 3600,
                        "durationMins": 300, "label": "5h"
                    }]})
                    .to_string(),
                ],
            )
            .unwrap();
        }
        let (headroom, account_pace) = suggestions::read_mdash_pace(&database, now as u64);
        let advisor = SwitchAdvisor {
            headroom: &headroom,
            calibration: &[],
            low_percent: 20.0,
        };
        let recommendations = advisor.placement(&account_pace);
        assert_eq!(recommendations.len(), 4);
        for recommendation in recommendations {
            assert_eq!(recommendation.recommended_harness, "Claude Code");
            assert_eq!(
                recommendation.pace_status.as_deref(),
                Some("On pace to reset")
            );
            assert_eq!(recommendation.fallback_harness.as_deref(), Some("Codex"));
        }
        let codex = headroom
            .iter()
            .find(|room| room.harness == "Codex")
            .unwrap();
        let recommendations = SwitchAdvisor {
            headroom: std::slice::from_ref(codex),
            ..advisor
        }
        .placement(&account_pace);
        assert_eq!(recommendations[0].recommended_harness, "Codex");
        assert_eq!(
            recommendations[0].pace_status.as_deref(),
            Some("Running hot before reset")
        );
    }

    #[test]
    fn placement_prefers_calibration_for_long_work_when_live_headroom_is_close() {
        let calibration = [
            Calibration {
                harness: "Codex",
                rated_count: 30,
                agreement_percent: 60,
                skew: vec!["too-low"],
            },
            Calibration {
                harness: "Claude Code",
                rated_count: 20,
                agreement_percent: 90,
                skew: vec![],
            },
        ];
        let headroom = [room("Codex", 84.0), room("Claude Code", 76.0)];
        let advisor = SwitchAdvisor {
            headroom: &headroom,
            calibration: &calibration,
            low_percent: 20.0,
        };
        let recommendations = advisor.placement(&[]);
        let picks = recommendations
            .iter()
            .map(|recommendation| {
                (
                    recommendation.profile.as_str(),
                    recommendation.label.as_str(),
                    recommendation.recommended_harness.as_str(),
                    recommendation.recommended_target,
                    recommendation.launch_command.as_str(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            picks,
            [
                (
                    "heavy_build",
                    "Heavy Build / Refactor",
                    "Claude Code",
                    Some(Target::Claude),
                    "claude"
                ),
                (
                    "quick_fix",
                    "Quick Fix / Triage",
                    "Codex",
                    Some(Target::Codex),
                    "codex"
                ),
                (
                    "deep_research",
                    "Deep Research / Design",
                    "Claude Code",
                    Some(Target::Claude),
                    "claude"
                ),
                (
                    "code_review",
                    "Code Review / Audit",
                    "Codex",
                    Some(Target::Codex),
                    "codex"
                ),
            ]
        );
        assert!(recommendations[0]
            .rationale
            .contains("Model-effort ratings show no consistent skew"));
        assert!(!recommendations[1].rationale.contains("Model-effort"));

        let bigger_gap = [room("Codex", 96.0), room("Claude Code", 76.0)];
        assert!(SwitchAdvisor {
            headroom: &bigger_gap,
            ..advisor
        }
        .placement(&[])
        .iter()
        .all(|choice| choice.recommended_harness == "Codex"));

        let tie = [room("Codex", 80.0), room("Antigravity", 80.0)];
        for tied in [&tie[..], &[tie[1].clone(), tie[0].clone()]] {
            let recommendations = SwitchAdvisor {
                headroom: tied,
                calibration: &[],
                ..advisor
            }
            .placement(&[]);
            assert!(recommendations
                .iter()
                .all(|choice| choice.recommended_harness == "Antigravity"));
        }
    }

    #[test]
    fn placement_keeps_stale_blocked_and_low_readings_behind_healthy_alternatives() {
        let headroom = [
            Headroom {
                stale: true,
                ..room("Codex", 100.0)
            },
            room("Claude Code", 0.0),
            room("Antigravity", 20.0),
            room("Pi", 21.0),
        ];
        let advisor = SwitchAdvisor {
            headroom: &headroom,
            calibration: &[],
            low_percent: 20.0,
        };
        for recommendation in advisor.placement(&[]) {
            assert_eq!(recommendation.recommended_target, Some(Target::Pi));
            assert_eq!(recommendation.launch_command, "pi");
            assert_eq!(recommendation.remaining_percent, Some(21.0));
            assert!(recommendation.fallback_harness.is_none());
        }

        for (rooms, harness, percent) in [
            (&headroom[..3], "Antigravity", Some(20.0)),
            (&headroom[..2], "Codex", None),
            (&headroom[1..2], "Claude Code", Some(0.0)),
        ] {
            let recommendations = SwitchAdvisor {
                headroom: rooms,
                ..advisor
            }
            .placement(&[]);
            assert_eq!(recommendations.len(), 4);
            for recommendation in recommendations {
                assert_eq!(recommendation.recommended_harness, harness);
                assert_eq!(recommendation.remaining_percent, percent);
                assert!(recommendation
                    .rationale
                    .contains("All allowance readings are low, exhausted, or stale"));
            }
        }
        assert!(SwitchAdvisor {
            headroom: &[],
            ..advisor
        }
        .placement(&[])
        .is_empty());
    }

    #[test]
    fn placement_masks_dynamic_labels_and_rationale_before_serializing() {
        let headroom = [Headroom {
            window: "5h for allowance@example.test with API_KEY=synthetic-window-secret".into(),
            ..room("Codex", 84.0)
        }];
        let pace = AccountPace {
            provider: "Codex",
            remaining_percent: Some(84.0),
            stale: false,
            requests_7d: None,
            tokens_7d: None,
            cost_micros_7d: None,
            requests_30d: None,
            tokens_30d: None,
            cost_micros_30d: None,
            pace_label: Some(
                "Pace for planner@example.test with token=synthetic-pace-secret".into(),
            ),
            lasts_to_reset: None,
            snapshot_tokens: false,
            history_limited: false,
        };
        let recommendations = SwitchAdvisor {
            headroom: &headroom,
            calibration: &[],
            low_percent: 20.0,
        }
        .placement(&[pace]);
        let json = serde_json::to_value(&recommendations).unwrap();
        assert_eq!(
            json[0]["paceStatus"],
            "Pace for [REDACTED:email] with token=[REDACTED:secret-value]"
        );
        assert_eq!(json[0]["rationale"], "Codex has 84% live headroom in the 5h for [REDACTED:email] with API_KEY=[REDACTED:secret-value] window.");
        assert!(!json.to_string().contains("@example.test"));
        assert!(!json.to_string().contains("synthetic-"));
    }

    #[test]
    fn morning_brief_uses_ranked_missions_and_the_five_newest_handoffs() {
        let mission = |repo: &str, task: &str| MissionCard {
            repo: repo.into(),
            repo_key: stable_key(repo.to_lowercase()),
            tier: "focus".into(),
            goal: String::new(),
            milestone: String::new(),
            needs_owner: false,
            open_decisions: vec![],
            session_counts_by_harness: BTreeMap::new(),
            latest_session_id: Some("unexported-session-id".into()),
            latest_harness: Some("Claude Code".into()),
            latest_session_at: None,
            open_prs: Some(1),
            failing_checks: Some(0),
            top_action: Some(MissionAction {
                task: task.into(),
                reason: "Unexported action details".into(),
                harness: "Codex".into(),
                harness_reasons: vec![],
            }),
            switch_recommendation: None,
            catch_up: None,
        };
        let mut headroom = vec![room("Claude Code", 12.0), room("Codex", 84.0)];
        headroom[0].window = "  ".into();
        let advisor = SwitchAdvisor {
            headroom: &headroom,
            calibration: &[],
            low_percent: 20.0,
        };
        let mut owner = mission(
            "repo-owner@example.test/reader",
            "Verify export for action@example.test",
        );
        owner.goal = "Restore exports for goal@example.test using password=q4!\n<img src=\"https://example.test/image\">".into();
        owner.milestone = "Back up milestone@example.test".into();
        owner.needs_owner = true;
        owner.open_decisions =
            vec!["Ask decision@example.test about API_KEY=brief-synthetic-decision".into()];
        owner.failing_checks = Some(1);
        owner.switch_recommendation = advisor.recommend(Some("Claude Code"), None);
        owner.switch_recommendation.as_mut().unwrap().effort_hint =
            Some("Consider higher effort".into());
        owner.catch_up = Some(CatchUpDigest {
            stale_hours: 24,
            last_harness: "Claude Code".into(),
            session_id: "unexported-catch-up-id".into(),
            last_summary: "Checked catchup@example.test\n```text\nSynthetic raw log\n```".into(),
            open_decisions_count: 1,
            next_step: "Rotate token=brief-synthetic-next".into(),
        });
        let alerts = vec![HeadroomAlert {
            harness: "Claude Code".into(),
            switch_recommendation: advisor.recommend(Some("Claude Code"), None).map(
                |mut recommendation| {
                    recommendation.reason = "Consult alert@example.test".into();
                    recommendation
                },
            ),
        }];
        let mut board = MissionBoard {
            missions: vec![owner, mission("example/backup", "Check restored backups")],
            triage_items: vec![],
            portfolio_decisions: vec!["Approve the rollout with portfolio@example.test".into()],
            headroom,
            account_pace: vec![AccountPace {
                provider: "Codex",
                remaining_percent: Some(84.0),
                stale: false,
                requests_7d: Some(3),
                tokens_7d: Some(120),
                cost_micros_7d: Some(250_000),
                requests_30d: Some(5),
                tokens_30d: Some(200),
                cost_micros_30d: None,
                pace_label: Some("42.0% allowance per hour until reset".into()),
                lasts_to_reset: None,
                snapshot_tokens: true,
                history_limited: true,
            }],
            spend_efficiency: None,
            portfolio_velocity: None,
            handoff_carryover: None,
            headroom_alerts: alerts,
            runway_schedule: vec![],
            calibration: vec![],
            placement_advisor: vec![],
            notices: vec!["Unexported diagnostic path".into()],
        };
        board.spend_efficiency = spend_efficiency(&board.account_pace);
        board.runway_schedule = runway_schedule(&board.headroom, &board.account_pace, 1_000);
        board.placement_advisor = SwitchAdvisor {
            headroom: &board.headroom,
            calibration: &board.calibration,
            low_percent: 20.0,
        }
        .placement(&board.account_pace);
        board.placement_advisor[0]
            .label
            .push_str(" for planning@example.test using API_KEY=brief-synthetic-placement");
        let handoffs = [2, 7, 3, 5, 1, 6, 4].map(|number| HandoffHistoryEntry {
            id: "unexported-handoff-id".into(),
            recorded_at: number * 1_000,
            mission_repo: Some(if number == 6 { " " } else { "example/reader" }.into()),
            source_session_id: "unexported-source-id".into(),
            source_harness: "Claude Code".into(),
            destination_harness: "Codex".into(),
            destination_target: Target::Codex,
            summary_preview: format!(
                "Handoff {number} for handoff@example.test via API_KEY=brief-synthetic-handoff"
            ),
        });

        let brief = morning_brief(&board, &handoffs);
        assert_eq!(brief, morning_brief(&board, &handoffs));
        assert!(brief.starts_with("# Morning Portfolio Brief\n\n2 missions · 1 needs owner attention · 1 stale · 1 low-headroom alert\n"));
        assert_eq!(
            brief
                .lines()
                .filter(|line| line.starts_with("## "))
                .collect::<Vec<_>>(),
            [
                "## Needs Owner Attention",
                "## Account Headroom & Pace",
                "## Weekly Spend & Efficiency",
                "## Quota Reset & Runway",
                "## Placement Advisor",
                "## Top Recommended Actions",
                "## Stale Catch-Ups (>24h)",
                "## Recent Cross-Account Handoffs",
            ]
        );
        for expected in [
            r"\[REDACTED:email\]/reader",
            r"Restore exports for \[REDACTED:email\] using password=\[REDACTED:secret-value\]",
            r#"\<img src="https://example.test/image"\>"#,
            r"Back up \[REDACTED:email\]",
            r"Ask \[REDACTED:email\] about API\_KEY=\[REDACTED:secret-value\]",
            r"Approve the rollout with \[REDACTED:email\]",
            "1 PR with failing checks",
            "- **Claude Code** · 12% remaining\n",
            "84% remaining",
            r"42\.0% allowance per hour until reset",
            "7d observed · 3 requests · 120 tokens · $0.25 API price",
            "30d observed · 5 requests · 200 tokens",
            "Includes UTC daily snapshot tokens",
            "Usage history read limit reached.",
            "Claude Code headroom is low",
            "7d spend $0.25 · 30d spend $0.00 · 7d share of 30d — · 7d tokens 120 · 7d requests 3",
            "- **Codex** · Unknown · $0.25 7d / $0.00 30d · 40 tokens/req · $2083.333333 / 1M tokens",
            "- **Claude Code** · Hot · 12% remaining · Reset unknown\n",
            "- **Codex** · Comfortable · 84% remaining · Reset unknown · 5h\n",
            "7d average · 0.43 requests/day · 17 tokens/day · $0.0357143/day",
            "Wait for the allowance reset before running heavy batches on Claude Code.",
            "- **Quick Fix / Triage** · Codex · `codex` · 84% remaining",
            r"Heavy Build / Refactor for \[REDACTED:email\] using API\_KEY=\[REDACTED:secret-value\]",
            "Codex has 84% live headroom in the 5h window",
            r"Consult \[REDACTED:email\]",
            r"Verify export for \[REDACTED:email\] · Codex",
            "Codex has 84% available.",
            "Consider higher effort",
            "24h stale · Claude Code",
            r"Checked \[REDACTED:email\]",
            r"Rotate token=\[REDACTED:secret-value\]",
            "Claude Code → Codex",
            r"Handoff 7 for \[REDACTED:email\] via API\_KEY=\[REDACTED:secret-value\]",
        ] {
            assert!(brief.contains(expected), "missing {expected} in:\n{brief}");
        }
        assert!(
            brief.find("Verify export").unwrap() < brief.find("Check restored backups").unwrap()
        );
        let handoff_summaries = brief
            .lines()
            .filter_map(|line| line.trim().strip_prefix("- Handoff ")?.chars().next())
            .collect::<String>();
        assert_eq!(handoff_summaries, "76543");
        let exported = serde_json::to_value(&board).unwrap();
        assert_eq!(exported["spendEfficiency"]["totalCostUsd7d"], 0.25);
        for private in [
            "@example.test",
            "q4!",
            "brief-synthetic-",
            "unexported-",
            "Unexported diagnostic path",
            "Synthetic raw log",
            "<img src=\"https://example.test/image\">",
            "- **** · ",
        ] {
            assert!(!brief.contains(private), "brief exposed {private}");
        }
    }

    #[test]
    fn morning_brief_omits_empty_sections() {
        let board = MissionBoard {
            missions: vec![],
            triage_items: vec![],
            portfolio_decisions: vec![],
            headroom: vec![],
            account_pace: vec![],
            spend_efficiency: spend_efficiency(&[]),
            portfolio_velocity: None,
            handoff_carryover: None,
            runway_schedule: runway_schedule(&[], &[], 1_000),
            headroom_alerts: vec![],
            calibration: vec![],
            placement_advisor: vec![],
            notices: vec!["No m-dash usage readings found".into()],
        };
        assert_eq!(
            morning_brief(&board, &[]),
            "# Morning Portfolio Brief\n\n0 missions · 0 need owner attention · 0 stale · 0 low-headroom alerts\n"
        );
        let exported = serde_json::to_value(&board).unwrap();
        assert!(exported.get("triageItems").is_none());
        assert!(exported.get("placementAdvisor").is_none());
        assert!(exported.get("runwaySchedule").is_none());
        assert!(exported.get("spendEfficiency").is_none());
        assert!(exported.get("portfolioVelocity").is_none());
        assert!(exported.get("handoffCarryover").is_none());
    }

    #[test]
    fn low_or_blocked_harness_switches_to_the_highest_live_headroom() {
        for remaining in [0.0, 20.0] {
            let headroom = [
                room("Claude Code", remaining),
                room("Codex", 68.0),
                room("Antigravity", 84.0),
            ];
            let advisor = SwitchAdvisor {
                headroom: &headroom,
                calibration: &[],
                low_percent: 20.0,
            };
            let recommendation = advisor.recommend(Some("Claude Code"), None).unwrap();
            assert!(recommendation.should_switch);
            assert_eq!(recommendation.recommended_harness, "Antigravity");
            assert_eq!(
                recommendation.teleport_destination,
                Some(Target::Antigravity)
            );
            assert_eq!(recommendation.headroom_summary, "84% remaining");
            assert!(recommendation.source_session_id.is_none());
        }
    }

    #[test]
    fn equal_headroom_keeps_the_current_harness_and_breaks_other_ties_by_name() {
        let headroom = [room("Codex", 84.0), room("Antigravity", 84.0)];
        let advisor = SwitchAdvisor {
            headroom: &headroom,
            calibration: &[],
            low_percent: 20.0,
        };
        let continuing = advisor.recommend(Some("Codex"), None).unwrap();
        assert_eq!(continuing.teleport_destination, Some(Target::Codex));
        assert!(!continuing.should_switch);
        assert_eq!(
            advisor.recommend(None, None).unwrap().teleport_destination,
            Some(Target::Antigravity)
        );
    }

    #[test]
    fn healthy_current_harness_is_preferred_and_stale_readings_are_excluded() {
        let headroom = [
            room("Claude Code", 72.0),
            room("Codex", 84.0),
            Headroom {
                stale: true,
                ..room("Antigravity", 100.0)
            },
        ];
        let advisor = SwitchAdvisor {
            headroom: &headroom,
            calibration: &[],
            low_percent: 20.0,
        };
        let continuing = advisor.recommend(Some("Claude Code"), None).unwrap();
        assert!(!continuing.should_switch);
        assert_eq!(continuing.teleport_destination, Some(Target::Claude));
        assert_eq!(continuing.reason, "Continue in Claude Code (72% headroom).");

        let starting = advisor.recommend(None, None).unwrap();
        assert!(starting.should_switch);
        assert_eq!(starting.teleport_destination, Some(Target::Codex));
        assert_eq!(starting.reason, "Start in Codex (84% headroom available).");
        assert!(SwitchAdvisor {
            headroom: &[],
            ..advisor
        }
        .recommend(None, None)
        .is_none());
    }

    #[test]
    fn should_switch_always_matches_a_destination_change() {
        // 1. Healthy current harness with >= HEALTHY_SWITCH_GAIN (25%) switches consistently.
        let healthy_gap = [room("Claude Code", 50.0), room("Codex", 84.0)];
        let advisor = SwitchAdvisor {
            headroom: &healthy_gap,
            calibration: &[],
            low_percent: 20.0,
        };
        let rec = advisor.recommend(Some("Claude Code"), None).unwrap();
        assert_eq!(rec.recommended_harness, "Codex");
        assert!(rec.should_switch);
        assert_eq!(
            rec.reason,
            "Claude Code has 50% remaining. Codex has 84% available."
        );

        // 2. Blocked current harness (0%) switches even when best has < LOW_SWITCH_GAIN (10%).
        let blocked = [room("Claude Code", 0.0), room("Codex", 5.0)];
        let advisor = SwitchAdvisor {
            headroom: &blocked,
            calibration: &[],
            low_percent: 20.0,
        };
        let rec = advisor.recommend(Some("Claude Code"), None).unwrap();
        assert_eq!(rec.recommended_harness, "Codex");
        assert!(rec.should_switch);
        assert_eq!(
            rec.reason,
            "Claude Code has 0% remaining. Codex has 5% available."
        );

        // 3. Current harness without live headroom (e.g. Pi or stale reading) switches with accurate reason.
        let stale_current = [
            Headroom {
                stale: true,
                ..room("Claude Code", 90.0)
            },
            room("Codex", 84.0),
        ];
        let advisor = SwitchAdvisor {
            headroom: &stale_current,
            calibration: &[],
            low_percent: 20.0,
        };
        for current in ["Pi", "Claude Code"] {
            let rec = advisor.recommend(Some(current), None).unwrap();
            assert_eq!(rec.recommended_harness, "Codex");
            assert!(rec.should_switch);
            assert_eq!(
                rec.reason,
                format!("Switch from {current} to Codex (84% headroom available).")
            );
        }
    }

    struct Account(Vec<RemoteRepo>);
    impl GitHub for Account {
        fn owned(&self) -> Result<Vec<RemoteRepo>, Error> {
            Ok(self.0.clone())
        }
        fn repo(&self, _: &str) -> Result<RemoteRepo, Error> {
            unreachable!()
        }
    }

    fn velocity_projects(data: &Path, names: &[&str], now: i64) -> Projects {
        let projects = crate::projects::open(data).unwrap();
        let repos = names
            .iter()
            .map(|repo| RemoteRepo {
                name: (*repo).into(),
                url: format!("https://github.com/{repo}"),
                description: String::new(),
                private: true,
                archived: false,
                fork: false,
                pushed_at: charters::today(now),
            })
            .collect();
        projects.scan(&Account(repos), now).unwrap();
        projects
            .decide(
                &names.iter().map(|name| (*name).into()).collect::<Vec<_>>(),
                Decision::Tracked,
                now,
            )
            .unwrap();
        projects
    }

    fn velocity_session(folder: &str, id: &str, at: i64) -> CatalogSession {
        let time = chrono::DateTime::from_timestamp_millis(at)
            .unwrap()
            .to_rfc3339();
        serde_json::from_value(json!({
            "id":id, "source":"fixture", "path":"chat.jsonl", "session":"fixture-session",
            "harness":"Codex", "kind":"main", "title":"Work on export", "titleOrigin":"Opening request",
            "project":format!("/synthetic/{folder}"), "started":time, "lastActive":time,
            "description":"Implement offline export", "latestMessage":"Synthetic progress", "passages":8,
        })).unwrap()
    }

    fn save_carryover_fixture(
        data: &Path,
        id: &str,
        created: &str,
        project: &str,
        sections: &[(&str, &str, bool)],
    ) {
        let sessions = Sessions::for_existing_data(data.to_owned());
        let extraction = crate::extraction::Extraction::new(data.to_owned(), sessions).unwrap();
        let sections = sections
            .iter()
            .map(|(key, text, included)| json!({"key": key, "text": text, "included": included}))
            .collect::<Vec<_>>();
        let draft = json!({
            "id": id, "created": created, "title": "Private title token=title-secret editor@example.test",
            "revision": 2, "included": [], "sections": sections,
            "excerpts": [{"id": "evidence", "source": "retained", "path": "old.jsonl", "offset": 0,
                "length": 1, "line": 1, "digest": "fixture", "session": "old", "project": project,
                "timestamp": created, "role": "user", "text": "Retained evidence"}],
        });
        extraction
            .db()
            .unwrap()
            .execute(
                "INSERT INTO handoffs(id,value) VALUES(?1,?2)",
                rusqlite::params![id, draft.to_string()],
            )
            .unwrap();
    }

    #[test]
    fn carryover_uses_the_latest_handoff_and_subsequent_sessions_in_order() {
        let data = tempfile::tempdir().unwrap();
        let at = "2026-11-25T12:00:00Z";
        let older = "2026-11-23T12:00:00Z";
        let handoff_at = crate::digest::parse_time(at);
        let now = handoff_at + 3 * DAY_MS;
        save_carryover_fixture(data.path(), "latest", at, "/synthetic/reader", &[
            ("next", "- [x] Ship the welcome screen\n- [ ] Verify **offline export**\n- Pick storage migration\n  schedule.", true),
            ("open", "Open decisions:\n1. Choose encryption policy\n\n## Blockers\n- Waiting on sandbox approval\n\n## Unresolved work\nNone.", true),
            ("blockers", "A hidden blocker", false),
            ("decisions", "Selected a default theme", true),
        ]);
        // An older draft can appear later in database insertion order.
        save_carryover_fixture(
            data.path(),
            "old",
            older,
            "/SYNTHETIC/Reader/",
            &[("next", "Remove the obsolete migration", true)],
        );
        for repo in ["zeta", "alpha"] {
            save_carryover_fixture(
                data.path(),
                repo,
                older,
                &format!("/synthetic/{repo}"),
                &[("next", "Review the rendering pipeline", true)],
            );
        }
        save_carryover_fixture(
            data.path(),
            "clean",
            at,
            "/synthetic/clean",
            &[("open", "No blockers.", true)],
        );
        let session = |project, id, time, title| {
            let mut row = velocity_session(project, id, time);
            row.title = title;
            row.description = String::new();
            row.latest_message = String::new();
            row
        };
        let mut unrelated = session(
            "reader",
            "unrelated",
            now,
            "Encryption policy and storage migration".into(),
        );
        unrelated.project = "/elsewhere/reader".into();
        let mut worker = session("reader", "worker", now, "Sandbox approval".into());
        worker.kind = "worker".into();
        let mut latest = session(
            "reader",
            "latest-session",
            now,
            "Review work and update notes".into(),
        );
        latest.project = "/synthetic/reader/.claude/worktrees/slice/src".into();
        latest.harness = "Pi".into();
        let rows = [
            latest,
            unrelated,
            worker,
            session(
                "reader",
                "addressed",
                now - DAY_MS,
                "Offline export validation".into(),
            ),
            session("reader", "old", handoff_at - 1, "Encryption policy".into()),
            session(
                "reader",
                "same-time",
                handoff_at,
                "Storage migration schedule".into(),
            ),
        ];

        let board = for_catalog(data.path(), &rows, now).unwrap();
        let board_json = serde_json::to_value(&board).unwrap();
        let summary = &board_json["handoffCarryover"];
        assert_eq!(summary["totalProjectsWithHandoffs"], 4);
        assert_eq!(summary["pendingCount"], 5);
        assert_eq!(summary["addressedCount"], 1);
        let items = summary["items"].as_array().unwrap();
        assert_eq!(
            items
                .iter()
                .map(|item| (
                    item["project"].as_str().unwrap(),
                    item["section"].as_str().unwrap(),
                    item["text"].as_str().unwrap(),
                    item["status"].as_str().unwrap(),
                ))
                .collect::<Vec<_>>(),
            [
                (
                    "alpha",
                    "Next steps",
                    "Review the rendering pipeline",
                    "pending"
                ),
                (
                    "zeta",
                    "Next steps",
                    "Review the rendering pipeline",
                    "pending"
                ),
                (
                    "reader",
                    "Open decisions",
                    "Choose encryption policy",
                    "pending"
                ),
                (
                    "reader",
                    "Next steps",
                    "Pick storage migration schedule.",
                    "pending"
                ),
                (
                    "reader",
                    "Blockers",
                    "Waiting on sandbox approval",
                    "pending"
                ),
                (
                    "reader",
                    "Next steps",
                    "Verify offline export",
                    "likely_addressed"
                ),
            ]
        );
        assert_eq!(items[0]["ageDays"], 5);
        assert_eq!(items[0]["sessionsSinceHandoff"], 0);
        assert!(items[0]["latestSessionId"].is_null());
        assert!(items[0]["latestHarness"].is_null());
        for item in &items[2..] {
            assert_eq!(item["handoffTimestamp"], handoff_at);
            assert_eq!(item["ageDays"], 3);
            assert_eq!(item["sessionsSinceHandoff"], 2);
            assert_eq!(item["latestSessionId"], "latest-session");
            assert_eq!(item["latestHarness"], "Pi");
        }
        let mut reversed = rows;
        reversed.reverse();
        let reversed = for_catalog(data.path(), &reversed, now).unwrap();
        assert_eq!(
            serde_json::to_value(&reversed).unwrap()["handoffCarryover"],
            *summary
        );
        let brief = morning_brief(&board, &[]);
        assert!(brief.contains("## Handoff Carryover"));
        assert!(brief.contains("5 pending · 1 likely addressed"));
        assert!(brief.contains("Choose encryption policy"));
        assert!(brief.contains("Showing 5 of 6 items."));
        assert!(!brief.contains("Remove the obsolete migration"));
    }

    #[test]
    fn carryover_omits_an_actionless_handoff() {
        let data = tempfile::tempdir().unwrap();
        save_carryover_fixture(
            data.path(),
            "empty",
            "2026-11-25T12:00:00Z",
            "/synthetic/reader",
            &[
                ("next", "- [x] Ship the welcome screen", true),
                ("open", "N/A", true),
                ("objective", "Build a reader", true),
                ("blockers", "Requires a release window", false),
            ],
        );
        let board = for_catalog(data.path(), &[], crate::cli::now()).unwrap();
        assert!(serde_json::to_value(&board)
            .unwrap()
            .get("handoffCarryover")
            .is_none());
        assert!(!morning_brief(&board, &[]).contains("Handoff Carryover"));
        assert!(carryover_for_data(data.path(), None).unwrap().is_none());
    }

    #[test]
    fn carryover_masks_fields_before_bounding_and_caps_rows_without_losing_totals() {
        let data = tempfile::tempdir().unwrap();
        let token = format!("ghp_{}", "z".repeat(36));
        let text = format!(
            "- Audit owner&#64;example.test and {token} {}\n- Record token=\n  fixture-multiline-secret",
            "界".repeat(260),
        );
        let additional = (0..32)
            .map(|n| format!("- Synchronization check {n:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        save_carryover_fixture(
            data.path(),
            "private",
            "2026-11-25T12:00:00Z",
            "/synthetic/owner@example.test",
            &[("next", &text, true), ("open", &additional, true)],
        );
        let now = crate::digest::parse_time("2026-11-28T12:00:00Z");
        let mut row = velocity_session(
            "owner@example.test",
            &format!("session@example.test {token}"),
            now,
        );
        row.harness = "Codex operator@example.test".into();
        let board = for_catalog(data.path(), &[row], now).unwrap();
        let summary = board.handoff_carryover.as_ref().unwrap();
        assert_eq!(summary.total_projects_with_handoffs, 1);
        assert_eq!(summary.pending_count, 34);
        assert_eq!(summary.addressed_count, 0);
        assert_eq!(summary.items.len(), 30);
        let item = &summary.items[0];
        assert_eq!(item.project, "[REDACTED:email]");
        assert_eq!(
            item.latest_session_id.as_deref(),
            Some("[REDACTED:email] [REDACTED:github-token]")
        );
        assert_eq!(
            item.latest_harness.as_deref(),
            Some("Codex [REDACTED:email]")
        );
        assert!(item
            .text
            .starts_with("Audit [REDACTED:email] and [REDACTED:github-token]"));
        assert_eq!(item.text.chars().count(), 240);
        assert!(item.text.ends_with('…'));
        assert_eq!(
            summary.items[1].text,
            "Record token= [REDACTED:secret-value]"
        );
        let markdown = summary.markdown("#", usize::MAX);
        assert!(markdown.contains("Showing 30 of 34 items."));
        for output in [
            serde_json::to_string(summary).unwrap(),
            markdown,
            morning_brief(&board, &[]),
        ] {
            for private in [
                &token,
                "@example.test",
                "title-secret",
                "fixture-multiline-secret",
            ] {
                assert!(
                    !output.contains(private),
                    "Carryover exposed fixture text: {private}"
                );
            }
        }
    }

    #[test]
    fn portfolio_velocity_counts_cached_pressure_and_sessions_in_deterministic_order() {
        let data = tempfile::tempdir().unwrap();
        let now = crate::digest::parse_time("2026-11-29T15:00:00Z");
        let projects = velocity_projects(
            data.path(),
            &[
                "me/focus-boundary",
                "me/focus-z",
                "me/focus-a",
                "me/another",
                "me/pr-only",
                "me/order-only",
                "me/cold",
                "me/cool",
                "me/current",
            ],
            now,
        );
        for (repo, tier) in [
            ("me/focus-boundary", "focus"),
            ("me/focus-z", "focus"),
            ("me/focus-a", "focus"),
            ("me/another", "active"),
            ("me/cold", "maintain"),
            ("me/current", "active"),
        ] {
            projects
                .set_charter(
                    repo,
                    &Change {
                        tier: Some(tier.into()),
                        ..Default::default()
                    },
                    None,
                    3,
                    now,
                )
                .unwrap();
        }
        let remote = Remote {
            pulls: vec![
                Pull {
                    number: 1,
                    ..Default::default()
                },
                Pull {
                    number: 2,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        projects
            .status_table()
            .unwrap()
            .execute(
                "INSERT INTO status(name,value,fetched) VALUES('me/pr-only',?1,?2)",
                rusqlite::params![serde_json::to_string(&remote).unwrap(), now],
            )
            .unwrap();
        let db = projects.orders_db().unwrap();
        for (repo, state) in [
            ("Me/Order-Only", "proposed"),
            ("me/order-only", "approved"),
            ("me/cold", "started"),
            ("me/cold", "finished"),
        ] {
            Projects::insert_order(
                &db,
                state,
                &mut crate::work_orders::WorkOrder {
                    repo: repo.into(),
                    state: state.into(),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        drop(db);
        let mut rows = [
            ("focus-boundary", "boundary-chat", 7),
            ("focus-z", "z-chat", 10),
            ("focus-a", "a-chat", 10),
            ("another", "older-chat", 20),
            ("pr-only", "pr-chat", 14),
            ("cold", "old-chat", 30),
            ("cool", "cool-chat", 7),
            ("current", "current-old", 30),
            ("current", "current-recent", 29),
        ]
        .into_iter()
        .map(|(folder, id, days)| velocity_session(folder, id, now - days * DAY_MS))
        .collect::<Vec<_>>();
        let mut fallback =
            velocity_session("current", "latest-at-boundary", now - 7 * DAY_MS + 1_000);
        fallback.last_active.clear();
        fallback.harness = "Pi".into();
        let mut worker = velocity_session("focus-boundary", "worker", now);
        worker.kind = "worker".into();
        rows.extend([fallback, worker]);

        let board = for_catalog(data.path(), &rows, now).unwrap();
        let summary = board.portfolio_velocity.as_ref().unwrap();
        let exported = serde_json::to_value(&board).unwrap();
        let json = &exported["portfolioVelocity"];
        assert_eq!(json["totalTracked"], 9);
        assert_eq!(
            (
                summary.stalled_count,
                summary.cooling_count,
                summary.active_count,
                summary.idle_count
            ),
            (6, 1, 1, 1)
        );
        assert_eq!(
            summary
                .repos
                .iter()
                .map(|row| (row.repo.as_str(), row.status))
                .collect::<Vec<_>>(),
            [
                ("me/focus-a", VelocityStatus::Stalled),
                ("me/focus-z", VelocityStatus::Stalled),
                ("me/focus-boundary", VelocityStatus::Stalled),
                ("me/another", VelocityStatus::Stalled),
                ("me/order-only", VelocityStatus::Stalled),
                ("me/pr-only", VelocityStatus::Stalled),
                ("me/cool", VelocityStatus::Cooling),
                ("me/current", VelocityStatus::Active),
                ("me/cold", VelocityStatus::Idle),
            ]
        );
        let boundary = &json["repos"][2];
        assert_eq!(boundary["daysSinceLastSession"], 7);
        assert_eq!(boundary["sessions7d"], 0);
        assert_eq!(boundary["sessions30d"], 1);
        assert_eq!(boundary["latestSessionId"], "boundary-chat");
        let orders = &json["repos"][4];
        assert_eq!(orders["pendingWorkOrders"], 2);
        assert!(orders["daysSinceLastSession"].is_null());
        assert!(orders["latestSessionId"].is_null());
        assert_eq!(
            orders["stallReason"],
            "No recorded session with 2 pending work orders"
        );
        assert_eq!(json["repos"][5]["stallReason"], "14d quiet with 2 open PRs");
        assert_eq!(json["repos"][5]["openPrs"], 2);
        assert!(json["repos"][6]["tier"].is_null());
        let current = &json["repos"][7];
        assert_eq!(current["sessions7d"], 1);
        assert_eq!(current["sessions30d"], 2);
        assert_eq!(current["daysSinceLastSession"], 6);
        assert_eq!(current["latestSessionId"], "latest-at-boundary");
        assert_eq!(current["latestHarness"], "Pi");
        assert_eq!(json["repos"][8]["pendingWorkOrders"], 0);
        assert_eq!(json["repos"][8]["sessions30d"], 0);

        rows.reverse();
        let reversed = for_catalog(data.path(), &rows, now).unwrap();
        assert_eq!(
            serde_json::to_value(&reversed.portfolio_velocity).unwrap(),
            *json
        );
        let brief = morning_brief(&board, &[]);
        let watch = brief
            .split("## Portfolio Velocity & Stall Watch\n")
            .nth(1)
            .unwrap();
        let section = watch.split("\n## ").next().unwrap();
        assert!(section.contains("9 tracked · 6 stalled · 1 cooling · 1 active · 1 idle"));
        assert!(section.contains("14d quiet with 2 open PRs"));
        assert!(!section.contains("me/current"));
    }

    #[test]
    fn portfolio_velocity_omits_the_summary_with_no_tracked_projects() {
        let data = tempfile::tempdir().unwrap();
        let now = crate::cli::now();
        let projects = velocity_projects(data.path(), &["me/ignored"], now);
        projects
            .decide(&["me/ignored".into()], Decision::Ignored, now)
            .unwrap();
        let board = for_catalog(data.path(), &[], now).unwrap();
        assert!(board.portfolio_velocity.is_none());
        assert!(serde_json::to_value(&board)
            .unwrap()
            .get("portfolioVelocity")
            .is_none());
        assert!(!morning_brief(&board, &[]).contains("Portfolio Velocity & Stall Watch"));
    }

    #[test]
    fn portfolio_velocity_masks_dynamic_fields_and_omits_private_work_notes() {
        let data = tempfile::tempdir().unwrap();
        let now = crate::digest::parse_time("2026-11-29T15:00:00Z");
        let token = format!("ghp_{}", "x".repeat(36));
        let repo = format!("owner@example.test/{token}");
        let projects = velocity_projects(data.path(), &[&repo], now);
        let plan = charters::Charter {
            repo: repo.clone(),
            tier: "tier@example.test".into(),
            ..Default::default()
        };
        projects
            .charter_db()
            .unwrap()
            .execute(
                "INSERT INTO charters(repo,text,pending) VALUES(?1,?2,0)",
                rusqlite::params![repo, plan.to_text()],
            )
            .unwrap();
        Projects::insert_order(
            &projects.orders_db().unwrap(),
            "draft",
            &mut crate::work_orders::WorkOrder {
                repo: repo.clone(),
                state: "proposed".into(),
                notes: "email staff@example.test token=velocity-test-secret".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let mut session = velocity_session(
            &token,
            &format!("session@example.test {token}"),
            now - 8 * DAY_MS,
        );
        session.harness = "Codex operator@example.test".into();
        let board = for_catalog(data.path(), &[session], now).unwrap();
        let summary = board.portfolio_velocity.as_ref().unwrap();
        let row = &summary.repos[0];
        assert_eq!(row.repo, "[REDACTED:email]/[REDACTED:github-token]");
        assert_eq!(row.tier.as_deref(), Some("[REDACTED:email]"));
        assert_eq!(
            row.latest_session_id.as_deref(),
            Some("[REDACTED:email] [REDACTED:github-token]")
        );
        assert_eq!(
            row.latest_harness.as_deref(),
            Some("Codex [REDACTED:email]")
        );
        assert_eq!(
            row.stall_reason.as_deref(),
            Some("8d quiet with 1 pending work order")
        );
        let brief = morning_brief(&board, &[]);
        for output in [
            serde_json::to_string(summary).unwrap(),
            summary.markdown(),
            brief,
        ] {
            for private in [&token, "@example.test", "velocity-test-secret"] {
                assert!(
                    !output.contains(private),
                    "velocity exposed fixture text: {private}"
                );
            }
        }
    }

    #[test]
    fn board_puts_owner_decisions_and_failing_checks_before_ranked_focus_work() {
        let data = tempfile::tempdir().unwrap();
        let projects = crate::projects::open(data.path()).unwrap();
        let now = crate::digest::parse_time("2026-11-29T15:00:00Z");
        let plans = [
            ("me/focus-later", "focus", 2),
            ("me/focus-first", "focus", 1),
            ("me/red", "maintain", 1),
            ("me/owner", "active", 1),
            ("me/parked", "parked", 1),
        ];
        let account = Account(
            plans
                .iter()
                .map(|(repo, _, _)| RemoteRepo {
                    name: (*repo).into(),
                    url: format!("https://github.com/{repo}"),
                    description: String::new(),
                    private: true,
                    archived: false,
                    fork: false,
                    pushed_at: "2026-11-29T14:30:00Z".into(),
                })
                .collect(),
        );
        projects.scan(&account, now).unwrap();
        let names = plans.map(|(repo, _, _)| repo.into());
        projects.decide(&names, Decision::Tracked, now).unwrap();
        for (repo, tier, rank) in plans {
            let mut change = Change {
                tier: Some(tier.into()),
                rank: Some(rank),
                ..Default::default()
            };
            if repo == "me/owner" {
                change.goal = Some("Make setup self-serve".into());
                change.milestone = Some("Verify offline setup".into());
                change.questions = Some(vec!["Which paths should work offline?".into()]);
            }
            projects.set_charter(repo, &change, None, 3, now).unwrap();
        }
        projects
            .propose_charter_change(
                "me/owner",
                &Change {
                    goal: Some("Verify both platforms".into()),
                    ..Default::default()
                },
                "",
                "",
                now,
            )
            .unwrap();

        let tracked = projects.tracked().unwrap();
        let mut rows = HARNESSES.into_iter().enumerate().map(|(i, harness)| {
            serde_json::from_value::<CatalogSession>(json!({
                "id":format!("calculated-id-{i}"), "source":"synthetic", "path":format!("session-{i}.jsonl"),
                "session":format!("native-id-{i}"), "harness":harness, "kind":"main", "title":"Work on setup",
                "titleOrigin":"Opening request", "project":"/synthetic/owner", "started":"2026-11-29T10:00:00Z",
                "lastActive":format!("2026-11-29T1{i}:30:00Z"), "description":"Implement offline setup",
                "latestMessage":"Synthetic progress", "passages":8
            })).unwrap()
        }).collect::<Vec<_>>();
        let mut approval = rows[3].clone();
        approval.id = "approval".into();
        approval.kind = "approval".into();
        approval.last_active = "2026-11-29T14:45:00Z".into();
        let mut worker = approval.clone();
        worker.id = "worker".into();
        worker.kind = "worker".into();
        let mut stub = approval.clone();
        stub.id = "empty-stub".into();
        stub.kind = "main".into();
        stub.passages = 0;
        stub.description.clear();
        stub.latest_message.clear();
        rows.extend([approval, worker, stub]);
        rows[3].latest_message = format!(
            "Verified setup for owner@example.test using sk-{} credentials. {}",
            "s".repeat(29),
            "Remaining work ".repeat(40)
        );
        let (mut matched, mut folders) =
            project_status::match_sessions(&tracked, &rows, &[], &|_| {
                project_status::Origin::Unknown
            });
        let mut history = project_status::summarise(&mut matched, &mut folders, now);
        let statuses = tracked
            .iter()
            .map(|project| {
                let mut status = ProjectStatus::cached(
                    &projects.status_table().unwrap(),
                    project,
                    history.remove(&project.repo.name).unwrap_or_default(),
                )
                .unwrap();
                status.fetched = Some(now);
                if project.repo.name == "me/red" {
                    status.remote = Remote {
                        pulls: vec![Pull {
                            number: 3,
                            title: "Export".into(),
                            checks: "failing".into(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    };
                }
                status
            })
            .collect::<Vec<_>>();
        let overview = charters::overview(&projects, &statuses, 3, vec![], now).unwrap();
        let suggested = suggestions::suggest(
            &statuses,
            &projects.charters().unwrap(),
            vec![],
            &Preferences::default(),
            &data.path().join(suggestions::PREFERENCES),
            vec![],
            now,
        );
        let advisor = SwitchAdvisor {
            headroom: &[],
            calibration: &[],
            low_percent: 20.0,
        };
        let board_cards = cards(
            &statuses,
            &overview,
            suggested.suggestions,
            &matched,
            &advisor,
            now,
        );
        assert_eq!(
            board_cards
                .iter()
                .map(|card| card.repo.as_str())
                .collect::<Vec<_>>(),
            ["me/owner", "me/red", "me/focus-first", "me/focus-later"]
        );
        let owner = &board_cards[0];
        assert!(owner.needs_owner);
        assert_eq!(owner.open_decisions[0], "Which paths should work offline?");
        assert_eq!(owner.open_decisions.len(), 2);
        assert_eq!(owner.goal, "Make setup self-serve");
        assert_eq!(owner.milestone, "Verify offline setup");
        assert_eq!(owner.latest_session_id.as_deref(), Some("calculated-id-3"));
        assert_eq!(owner.latest_harness.as_deref(), Some("Antigravity"));
        assert_eq!(
            owner.latest_session_at,
            Some(crate::digest::parse_time("2026-11-29T13:30:00Z"))
        );
        assert!(owner.catch_up.is_none());
        assert!(owner.switch_recommendation.is_none());
        assert_eq!(
            owner.session_counts_by_harness,
            BTreeMap::from(HARNESSES.map(|harness| (harness, 1)))
        );
        let red = &board_cards[1];
        assert!(!red.needs_owner);
        assert_eq!(red.open_prs, Some(1));
        assert_eq!(red.failing_checks, Some(1));
        assert!(red.catch_up.is_none());
        assert_eq!(
            red.top_action.as_ref().unwrap().task,
            "Fix the failing checks on #3 Export"
        );

        let headroom = [
            room("Antigravity", 8.0),
            room("Claude Code", 12.0),
            room("Codex", 89.0),
        ];
        let advisor = SwitchAdvisor {
            headroom: &headroom,
            ..advisor
        };
        let board_cards = cards(&statuses, &overview, vec![], &matched, &advisor, now);
        let recommendation = serde_json::to_value(&board_cards[0].switch_recommendation).unwrap();
        assert_eq!(recommendation["sourceSessionId"], "calculated-id-3");
        assert_eq!(recommendation["teleportDestination"], "codex");
        let alerts = serde_json::to_value(advisor.alerts(&board_cards, &matched)).unwrap();
        assert_eq!(alerts[0]["harness"], "Antigravity");
        assert_eq!(
            alerts[0]["switchRecommendation"]["sourceSessionId"],
            "calculated-id-3"
        );
        assert_eq!(alerts[1]["harness"], "Claude Code");
        assert_eq!(
            alerts[1]["switchRecommendation"]["sourceSessionId"],
            "calculated-id-0"
        );

        for delta in [0, 1] {
            let now = crate::digest::parse_time(&rows[3].last_active) + 86_400_000 + delta;
            let board_cards = cards(&statuses, &overview, vec![], &matched, &advisor, now);
            let owner = &board_cards[0];
            if delta == 0 {
                assert!(owner.catch_up.is_none());
            } else {
                assert_eq!(
                    serde_json::to_value(&owner.catch_up).unwrap(),
                    json!({
                        "staleHours": 24, "lastHarness": "Antigravity", "sessionId": "calculated-id-3",
                        "lastSummary": "Verified setup for [REDACTED:email] using [REDACTED:openai-key] credentials.",
                        "openDecisionsCount": 2, "nextStep": "Which paths should work offline?"
                    })
                );
            }
        }

        let mut legacy = rows[3].clone();
        legacy.last_active.clear();
        let matched = HashMap::from([("me/owner".into(), vec![&legacy])]);
        let now = crate::digest::parse_time(&legacy.started) + 86_400_001;
        let board_cards = cards(&statuses, &overview, vec![], &matched, &advisor, now);
        assert_eq!(
            board_cards[0].catch_up.as_ref().unwrap().session_id,
            legacy.id
        );
    }

    #[test]
    fn triage_serializes_open_decisions_before_cached_pr_failures_with_masked_text() {
        let data = tempfile::tempdir().unwrap();
        let projects = crate::projects::open(data.path()).unwrap();
        let now = crate::digest::parse_time("2026-11-29T15:00:00Z");
        let headroom = [room("Claude Code", 12.0), room("Codex", 84.0)];
        let snapshot = |rows: &[CatalogSession], headroom: &[Headroom]| {
            let (statuses, sessions) = cached_statuses(&projects, rows, &[], now).unwrap();
            let overview = charters::overview(&projects, &statuses, 3, vec![], now).unwrap();
            let advisor = SwitchAdvisor {
                headroom,
                calibration: &[],
                low_percent: 20.0,
            };
            serde_json::to_value(triage_items(&statuses, &overview, &sessions, &advisor)).unwrap()
        };
        assert_eq!(snapshot(&[], &[]), json!([]));

        let token = format!("ghp_{}", "0".repeat(36));
        let failing_repo = format!("test/{token}");
        let owner_repo = "test/z-owner";
        let names = [failing_repo.as_str(), owner_repo];
        projects
            .scan(
                &Account(
                    names
                        .iter()
                        .map(|name| RemoteRepo {
                            name: (*name).into(),
                            url: format!("https://github.com/{name}"),
                            description: String::new(),
                            private: true,
                            archived: false,
                            fork: false,
                            pushed_at: "2026-11-29T14:30:00Z".into(),
                        })
                        .collect(),
                ),
                now,
            )
            .unwrap();
        projects
            .decide(&names.map(String::from), Decision::Tracked, now)
            .unwrap();
        projects
            .set_charter(
                owner_repo,
                &Change {
                    tier: Some("maintain".into()),
                    questions: Some(vec!["Confirm with owner@example.test?".into()]),
                    ..Default::default()
                },
                None,
                3,
                now,
            )
            .unwrap();
        projects
            .propose_charter_change(
                owner_repo,
                &Change {
                    goal: Some("Rotate token=fixture-password".into()),
                    ..Default::default()
                },
                "",
                "",
                now,
            )
            .unwrap();
        let remote = Remote {
            pulls: vec![
                Pull {
                    number: 15,
                    title: "Earlier cached failure".into(),
                    checks: "failing".into(),
                    ..Default::default()
                },
                Pull {
                    number: 14,
                    title: "Repair export for ci@example.test with password=short".into(),
                    checks: "failing".into(),
                    failing_checks: vec!["lint".into(), "build".into()],
                    ..Default::default()
                },
                Pull {
                    number: 16,
                    title: "Passing checks".into(),
                    checks: "passing".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        projects
            .status_table()
            .unwrap()
            .execute(
                "INSERT INTO status(name, value, fetched) VALUES (?1, ?2, ?3)",
                rusqlite::params![failing_repo, serde_json::to_string(&remote).unwrap(), now],
            )
            .unwrap();
        let latest_id = "a".repeat(64);
        let latest: CatalogSession = serde_json::from_value(json!({
            "id": latest_id, "source": "synthetic", "path": "session.jsonl", "session": "native-id",
            "harness": "Claude Code", "kind": "main", "title": "Work on export", "titleOrigin": "Opening request",
            "project": format!("/synthetic/{token}"), "started": "2026-11-29T10:00:00Z",
            "lastActive": "2026-11-29T12:30:00Z", "description": "Implement export",
            "latestMessage": "Synthetic progress", "passages": 8
        })).unwrap();
        let newer_worker = CatalogSession {
            id: "worker-id".into(),
            kind: "worker".into(),
            last_active: "2026-11-29T14:45:00Z".into(),
            ..latest.clone()
        };
        let rows = [latest, newer_worker];
        let result = snapshot(&rows, &headroom);
        let triage = result.as_array().expect("triage items");
        assert_eq!(
            triage
                .iter()
                .map(|item| item["kind"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["decision", "decision", "failing_pr", "failing_pr"]
        );
        let ask = triage
            .iter()
            .find(|item| item["askId"].is_string())
            .unwrap();
        let overview = charters::overview(&projects, &[], 3, vec![], now).unwrap();
        assert_eq!(ask["askId"], overview.asks[0].revision());
        assert_eq!(ask["answerOptions"], json!(["accept", "reject"]));
        assert!(triage
            .iter()
            .any(|item| item["askId"].is_null()
                && item["summary"] == "Confirm with [REDACTED:email]?"));
        let pull = &triage[2];
        assert_eq!(pull["repo"], "test/[REDACTED:github-token]");
        assert_eq!(
            pull["summary"],
            "Repair export for [REDACTED:email] with password=[REDACTED:secret-value]"
        );
        assert_eq!(pull["detail"], "2 failing checks on PR #14");
        assert_eq!(pull["sourceSessionId"], latest_id);
        assert_eq!(pull["sourceHarness"], "Claude Code");
        assert_eq!(pull["teleportDestination"], "codex");
        assert_eq!(snapshot(&rows, &[])[2]["teleportDestination"], "claude");
        assert_eq!(triage[3]["detail"], "Failing checks on PR #15");
        let serialized = result.to_string();
        for private in [
            "@example.test",
            "fixture-password",
            "password=short",
            token.as_str(),
            "worker-id",
        ] {
            assert!(!serialized.contains(private), "triage exposed {private}");
        }
        assert_eq!(snapshot(&rows, &headroom), result);
        assert!(snapshot(&[], &headroom)[2]["sourceSessionId"].is_null());

        let revision = ask["askId"].as_str().unwrap();
        assert_eq!(
            answer_triage_ask(&projects, &rows, revision, "missing", now)
                .unwrap_err()
                .message,
            "Choose one of the listed answers."
        );
        assert_eq!(snapshot(&rows, &headroom), result);
        projects
            .decide(&[owner_repo.into()], Decision::Ignored, now)
            .unwrap();
        assert_eq!(snapshot(&rows, &headroom), json!(triage[2..]));
        assert_eq!(
            answer_triage_ask(&projects, &rows, revision, "accept", now)
                .unwrap_err()
                .message,
            steering::stale_answer().message
        );
        projects
            .decide(&[owner_repo.into()], Decision::Tracked, now)
            .unwrap();
        answer_triage_ask(&projects, &rows, revision, "accept", now).unwrap();
        assert_eq!(
            projects.charters().unwrap()[owner_repo].goal,
            "Rotate token=[REDACTED:secret-value]"
        );
        assert!(snapshot(&rows, &headroom)
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["askId"] != revision));
        assert_eq!(
            answer_triage_ask(&projects, &rows, revision, "accept", now)
                .unwrap_err()
                .message,
            steering::stale_answer().message
        );
        assert!(!data.path().join(suggestions::PREFERENCES).exists());
    }

    #[test]
    fn calibration_reports_only_valid_ratings_and_flags_each_direction_at_the_threshold() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().canonicalize().unwrap();
        let model_effort = home.join("model-effort");
        let feedback = model_effort.join("feedback.jsonl");
        assert!(read_calibration(&home, "Codex").is_none());
        assert!(!model_effort.exists());
        fs::create_dir(&model_effort).unwrap();
        fs::write(&feedback, b"broken\n{\"verdict\":\"unknown\"}\n\xff").unwrap();
        assert!(read_calibration(&home, "Codex").is_none());

        let ratings = |verdicts: &[&str]| {
            verdicts
                .iter()
                .map(|verdict| format!("{{\"verdict\":\"{verdict}\"}}\n"))
                .collect::<String>()
        };
        fs::write(
            &feedback,
            ratings(&["too-low", "too-low", "right", "right"]),
        )
        .unwrap();
        assert!(read_calibration(&home, "Codex").unwrap().skew.is_empty());

        let original = format!(
            "broken\n{}{{",
            ratings(&["too-low", "too-low", "right", "too-high", "too-high"])
        );
        fs::write(&feedback, &original).unwrap();
        let calibration = read_calibration(&home, "Codex").unwrap();
        assert_eq!(calibration.harness, "Codex");
        assert_eq!(calibration.rated_count, 5);
        assert_eq!(calibration.agreement_percent, 20);
        // Two low and two high misses cancel out: no net skew.
        assert!(calibration.skew.is_empty());
        assert_eq!(fs::read_to_string(&feedback).unwrap(), original);

        // Re-rating a turn replaces its earlier rating, also across the rotated log.
        let turn = |verdict: &str, ts: &str, decision: &str| {
            format!("{{\"verdict\":\"{verdict}\",\"ts\":\"{ts}\",\"sessionId\":\"s\",\"decisionTs\":\"{decision}\"}}\n")
        };
        fs::write(
            model_effort.join("feedback.jsonl.1"),
            [
                turn("too-low", "2026-01-01T00:00:01Z", "d1"),
                turn("too-low", "2026-01-01T00:00:02Z", "d1"),
            ]
            .concat(),
        )
        .unwrap();
        fs::write(
            &feedback,
            [
                turn("too-low", "2026-01-01T00:00:03Z", "d1"),
                turn("too-low", "2026-01-01T00:00:04Z", "d1"),
                turn("right", "2026-01-01T00:00:05Z", "d1"),
            ]
            .concat(),
        )
        .unwrap();
        let calibration = read_calibration(&home, "Codex").unwrap();
        assert_eq!(calibration.rated_count, 1);
        assert_eq!(calibration.agreement_percent, 100);
        assert!(calibration.skew.is_empty());
        fs::remove_file(model_effort.join("feedback.jsonl.1")).unwrap();

        fs::write(
            &feedback,
            ratings(&["too-high", "too-high", "right", "right", "right"]),
        )
        .unwrap();
        let calibration = [read_calibration(&home, "Codex").unwrap()];
        let headroom = [room("Claude Code", 12.0), room("Codex", 84.0)];
        let advisor = SwitchAdvisor {
            headroom: &headroom,
            calibration: &calibration,
            low_percent: 20.0,
        };
        assert_eq!(
            advisor
                .recommend(Some("Claude Code"), None)
                .unwrap()
                .effort_hint
                .as_deref(),
            Some("model-effort skew: too-high (consider lower effort)")
        );
        fs::OpenOptions::new()
            .write(true)
            .open(&feedback)
            .unwrap()
            .set_len(FEEDBACK_LIMIT + 1)
            .unwrap();
        assert!(read_calibration(&home, "Codex").is_none());
    }

    #[test]
    fn calibration_refuses_symlinked_files_and_directories() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().canonicalize().unwrap();
        let model_effort = home.join("model-effort");
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("feedback.jsonl");
        fs::write(&target, b"{\"verdict\":\"right\"}\n").unwrap();
        fs::create_dir(&model_effort).unwrap();
        let feedback = model_effort.join("feedback.jsonl");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &feedback).unwrap();
        #[cfg(windows)]
        if let Err(error) = std::os::windows::fs::symlink_file(&target, &feedback) {
            // Windows requires Developer Mode or the symlink privilege.
            assert_eq!(error.raw_os_error(), Some(1314), "{error}");
        } else {
            assert!(read_calibration(&home, "Claude Code").is_none());
            fs::remove_file(&feedback).unwrap();
        }
        #[cfg(unix)]
        {
            assert!(read_calibration(&home, "Claude Code").is_none());
            fs::remove_file(&feedback).unwrap();
        }
        fs::remove_dir(&model_effort).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), &model_effort).unwrap();
        #[cfg(windows)]
        if let Err(error) = std::os::windows::fs::symlink_dir(outside.path(), &model_effort) {
            assert_eq!(error.raw_os_error(), Some(1314), "{error}");
        }
        assert!(read_calibration(&home, "Claude Code").is_none());
    }
}

#[cfg(test)]
mod route_preview_tests {
    use super::*;

    fn pace(
        provider: &'static str,
        remaining: Option<f64>,
        lasts_to_reset: Option<bool>,
        cost_7d: u64,
        cost_30d: u64,
    ) -> AccountPace {
        AccountPace {
            provider,
            remaining_percent: remaining,
            stale: false,
            requests_7d: Some(1),
            tokens_7d: Some(1_000_000),
            cost_micros_7d: Some(cost_7d),
            requests_30d: Some(4),
            tokens_30d: Some(4_000_000),
            cost_micros_30d: Some(cost_30d * 4),
            pace_label: None,
            lasts_to_reset,
            snapshot_tokens: false,
            history_limited: false,
        }
    }

    fn headroom(provider: &str, remaining: f64, now: u64) -> Headroom {
        Headroom {
            harness: provider.into(),
            remaining_percent: remaining,
            window: "5-hour window".into(),
            resets_at: Some(now + 3_600),
            observed_at: now - 60,
            stale: false,
            pace_hint: None,
        }
    }

    fn sample_data(now: u64) -> (Vec<Headroom>, Vec<AccountPace>) {
        (
            vec![
                headroom("Claude Code", 85.0, now),
                headroom("Codex", 25.0, now),
            ],
            vec![
                pace(
                    "Claude Code",
                    Some(85.0),
                    Some(true),
                    10_000_000,
                    10_000_000,
                ),
                pace("Codex", Some(25.0), Some(false), 100_000, 400_000),
                pace("OpenRouter", None, None, 50_000, 200_000),
            ],
        )
    }

    #[test]
    fn every_profile_ranks_deterministically_and_uses_7d_cost_for_estimates() {
        let now = 1_800_000_000;
        let (headroom, pace) = sample_data(now);
        let profiles = [
            (RouteProfile::DeepPlan, "Claude Code"),
            (RouteProfile::HeavyBuild, "Claude Code"),
            (RouteProfile::QuickTriage, "OpenRouter"),
            (RouteProfile::Research, "OpenRouter"),
        ];
        for (profile, expected_top) in profiles {
            let request = RoutePreviewRequest::new(profile, 250_000).unwrap();
            let first = build_route_preview(&request, &headroom, &pace, now);
            let second = build_route_preview(&request, &headroom, &pace, now);
            assert_eq!(
                serde_json::to_value(&first).unwrap(),
                serde_json::to_value(&second).unwrap(),
                "{profile:?}"
            );
            assert_eq!(first.accounts_evaluated, 3);
            assert_eq!(first.candidates[0].provider, expected_top);
            assert!(first
                .candidates
                .windows(2)
                .all(|pair| pair[0].score >= pair[1].score));
        }
        let deep = build_route_preview(
            &RoutePreviewRequest::new(RouteProfile::DeepPlan, 250_000).unwrap(),
            &headroom,
            &pace,
            now,
        );
        let claude = deep
            .candidates
            .iter()
            .find(|candidate| candidate.provider == "Claude Code")
            .unwrap();
        assert_eq!(claude.estimated_cost_usd, Some(2.5));
        assert_eq!(claude.fit_label, "best_fit");
        assert!(claude.runway_note.contains("resets in 1h 0m"));
        assert!(claude.tradeoff_note.contains("near the 30d average"));
        assert_eq!(deep.recommended_provider.as_deref(), Some("Claude Code"));

        let mut later_reset = headroom.clone();
        later_reset[0].resets_at = Some(now + 7_200);
        let later = build_route_preview(
            &RoutePreviewRequest::new(RouteProfile::DeepPlan, 250_000).unwrap(),
            &later_reset,
            &pace,
            now,
        );
        let later_claude = later
            .candidates
            .iter()
            .find(|candidate| candidate.provider == "Claude Code")
            .unwrap();
        assert!(claude.score > later_claude.score);
    }

    #[test]
    fn constrained_candidates_and_empty_usage_history_are_clear() {
        let now = 1_800_000_000;
        let (headroom, pace) = sample_data(now);
        let report = build_route_preview(
            &RoutePreviewRequest::new(RouteProfile::HeavyBuild, 1_000).unwrap(),
            &headroom,
            &pace,
            now,
        );
        assert_eq!(
            report
                .candidates
                .iter()
                .find(|candidate| candidate.provider == "Codex")
                .unwrap()
                .fit_label,
            "constrained"
        );
        let empty = build_route_preview(
            &RoutePreviewRequest::new(RouteProfile::Research, DEFAULT_ROUTE_TOKENS).unwrap(),
            &headroom,
            &[],
            now,
        );
        assert_eq!(empty.accounts_evaluated, 0);
        assert_eq!(empty.recommended_provider, None);
        assert!(empty.candidates.is_empty());
        assert!(empty.markdown.contains("No usage history"));
    }

    #[test]
    fn constrained_cheaper_account_never_outranks_viable_or_live_headroom_account() {
        let now = 1_800_000_000;
        let exhausted_codex_room = headroom("Codex", 0.0, now);
        let healthy_claude_room = headroom("Claude Code", 85.0, now);
        let cheaper_codex = pace("Codex", Some(0.0), Some(false), 500_000, 1_000_000);
        let pricier_claude = pace("Claude Code", Some(85.0), Some(true), 10_000_000, 1_000_000);

        let quick = build_route_preview(
            &RoutePreviewRequest::new(RouteProfile::QuickTriage, 100_000).unwrap(),
            &[exhausted_codex_room.clone(), healthy_claude_room.clone()],
            &[
                pace("Codex", Some(0.0), Some(false), 500_000, 1_000_000),
                pricier_claude,
            ],
            now,
        );
        assert_eq!(quick.recommended_provider.as_deref(), Some("Claude Code"));
        assert_eq!(quick.candidates[0].provider, "Claude Code");
        assert_ne!(quick.candidates[0].fit_label, "constrained");
        assert_eq!(quick.candidates[1].provider, "Codex");
        assert_eq!(quick.candidates[1].fit_label, "constrained");

        // Account with live headroom but no recorded usage_events still participates
        // when another account has usage history.
        let mut live_only_claude = pace("Claude Code", Some(90.0), None, 0, 0);
        live_only_claude.requests_7d = None;
        live_only_claude.requests_30d = None;
        live_only_claude.tokens_7d = None;
        live_only_claude.tokens_30d = None;
        live_only_claude.cost_micros_7d = None;
        live_only_claude.cost_micros_30d = None;
        assert!(!route_has_usage(&live_only_claude));
        let with_live_only = build_route_preview(
            &RoutePreviewRequest::new(RouteProfile::Research, 100_000).unwrap(),
            &[
                exhausted_codex_room.clone(),
                headroom("Claude Code", 90.0, now),
            ],
            &[
                pace("Codex", Some(0.0), Some(false), 500_000, 1_000_000),
                live_only_claude,
            ],
            now,
        );
        assert_eq!(with_live_only.accounts_evaluated, 2);
        assert_eq!(
            with_live_only.recommended_provider.as_deref(),
            Some("Claude Code")
        );
        assert_eq!(with_live_only.candidates[0].provider, "Claude Code");

        // All observed accounts constrained -> no recommended provider.
        let exhausted_claude_room = headroom("Claude Code", 5.0, now);
        let constrained_claude = pace("Claude Code", Some(5.0), Some(false), 1_000_000, 1_000_000);
        let all_constrained = build_route_preview(
            &RoutePreviewRequest::new(RouteProfile::HeavyBuild, 100_000).unwrap(),
            &[exhausted_codex_room, exhausted_claude_room],
            &[cheaper_codex, constrained_claude],
            now,
        );
        assert_eq!(all_constrained.accounts_evaluated, 2);
        assert_eq!(all_constrained.recommended_provider, None);
        assert!(all_constrained
            .candidates
            .iter()
            .all(|candidate| candidate.fit_label == "constrained"));
    }

    #[test]
    fn request_rejects_bad_profiles_tokens_and_unknown_fields() {
        for value in [
            r#"{"profile":"other"}"#,
            r#"{"profile":"research","estimatedTokens":999}"#,
            r#"{"profile":"research","estimatedTokens":50000001}"#,
            r#"{"profile":"research","extra":true}"#,
        ] {
            assert!(
                serde_json::from_str::<RoutePreviewRequest>(value).is_err(),
                "{value}"
            );
        }
        let defaulted: RoutePreviewRequest =
            serde_json::from_str(r#"{"profile":"research"}"#).unwrap();
        assert_eq!(defaulted.estimated_tokens, DEFAULT_ROUTE_TOKENS);
    }

    #[test]
    fn route_preview_masks_provider_and_reset_labels_in_json_and_markdown() {
        let now = 1_800_000_000;
        let mut room = headroom("owner@example.test", 80.0, now);
        room.window = "token=route-secret".into();
        let account = pace(
            "owner@example.test",
            Some(80.0),
            Some(true),
            1_000_000,
            4_000_000,
        );
        let report = build_route_preview(
            &RoutePreviewRequest::new(RouteProfile::Research, 250_000).unwrap(),
            &[room],
            &[account],
            now,
        );
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("[REDACTED:email]"));
        assert!(json.contains("[REDACTED:secret-value]"));
        for output in [&json, &report.markdown] {
            assert!(!output.contains("owner@example.test"));
            assert!(!output.contains("route-secret"));
            assert!(output.contains("REDACTED"));
        }
    }
}
