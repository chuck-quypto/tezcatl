use crate::{
    digest::{literal, project_key, project_name, project_root},
    extraction::Extraction,
    redaction::Redactor,
    sessions::{CatalogSession, Hit, Sessions},
    vault::Result,
};
use chrono::{DateTime, FixedOffset, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::Path};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CrossSearchKind {
    #[default]
    All,
    Sessions,
    Handoffs,
    Lessons,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct CrossSearchQuery {
    pub query: String,
    pub project: Option<String>,
    pub harness: Option<String>,
    pub kind: CrossSearchKind,
    pub since_days: Option<u32>,
    pub limit: usize,
}

impl Default for CrossSearchQuery {
    fn default() -> Self {
        Self {
            query: String::new(),
            project: None,
            harness: None,
            kind: CrossSearchKind::All,
            since_days: None,
            limit: 15,
        }
    }
}

impl CrossSearchQuery {
    fn validate(mut self) -> Result<Self> {
        self.query = self.query.trim().to_owned();
        if self.query.is_empty() {
            return Err(error("Give words to search for."));
        }
        for value in [&mut self.project, &mut self.harness].into_iter().flatten() {
            *value = value.trim().to_owned();
            if value.is_empty() {
                return Err(error("Project and harness filters must contain text."));
            }
        }
        if self
            .since_days
            .is_some_and(|days| !(1..=3650).contains(&days))
        {
            return Err(error("--since must be a whole number from 1 to 3650."));
        }
        if !(1..=50).contains(&self.limit) {
            return Err(error("--limit must be a whole number from 1 to 50."));
        }
        Ok(self)
    }

    fn includes(&self, kind: CrossSearchKind) -> bool {
        self.kind == CrossSearchKind::All || self.kind == kind
    }
}

#[derive(Debug, Default, Serialize)]
pub struct CountsByKind {
    pub sessions: usize,
    pub handoffs: usize,
    pub lessons: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CrossSearchHit {
    pub id: String,
    pub kind: CrossSearchKind,
    pub title: String,
    pub project: String,
    pub harness: String,
    pub timestamp: String,
    pub snippet: String,
    pub session_id: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CrossSearchResponse {
    pub query: String,
    pub total_matches: usize,
    pub returned: usize,
    pub counts_by_kind: CountsByKind,
    pub hits: Vec<CrossSearchHit>,
    pub markdown: String,
}

fn error(message: &str) -> crate::vault::Error {
    crate::vault::Error {
        kind: "search",
        message: message.to_owned(),
    }
}

fn mask(text: &str) -> String {
    Redactor::default().mask_teleport(text)
}

fn one_line(text: &str) -> String {
    mask(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn snippet(text: &str, phrase: &str) -> String {
    // Mask the complete value before taking a bounded preview, even for a match inside a secret.
    let line = one_line(text);
    let folded = line.to_lowercase();
    let at = phrase
        .split_whitespace()
        .filter_map(|word| folded.find(word))
        .min()
        .or_else(|| folded.find("[redacted:"))
        .unwrap_or(0);
    let mut bytes = 0;
    let before = line
        .chars()
        .take_while(|ch| {
            let prior = bytes;
            bytes += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
            prior < at
        })
        .count();
    let start = before.saturating_sub(60);
    let mut chars = line.chars().skip(start);
    let context: String = chars.by_ref().take(238).collect();
    let prefix = if start > 0 { "…" } else { "" };
    let suffix = if chars.next().is_some() { "…" } else { "" };
    format!("{prefix}{}{suffix}", context.trim())
}

struct Matches<'a> {
    phrase: &'a str,
    missing: Vec<&'a str>,
    rank: u8,
    snippet: Option<String>,
}

impl Matches<'_> {
    // `true` means later passages cannot improve the rank or the snippet.
    fn content(&mut self, text: &str) -> bool {
        let folded = text.to_lowercase();
        self.missing.retain(|word| !folded.contains(word));
        if folded.contains(self.phrase) {
            self.rank = self.rank.max(1);
        }
        if self.snippet.is_none()
            && self
                .phrase
                .split_whitespace()
                .any(|word| folded.contains(word))
        {
            self.snippet = Some(snippet(text, self.phrase));
        }
        self.missing.is_empty() && self.rank > 0 && self.snippet.is_some()
    }
}

struct Entry<'a> {
    id: &'a str,
    kind: CrossSearchKind,
    title: &'a str,
    project: &'a str,
    harness: &'a str,
    timestamp: &'a str,
}

struct RankedHit {
    rank: u8,
    at: Option<DateTime<FixedOffset>>,
    hit: CrossSearchHit,
}

type CatalogByFile<'a> = HashMap<(&'a str, &'a str), &'a CatalogSession>;

struct Search<'a> {
    phrase: &'a str,
    project: Option<String>,
    harness: Option<String>,
    cutoff: Option<DateTime<Utc>>,
    hits: Vec<RankedHit>,
}

impl Search<'_> {
    fn accepts_origin(&self, project: &str, harness: &str) -> bool {
        self.project
            .as_ref()
            .is_none_or(|filter| project_key(project).contains(filter))
            && self
                .harness
                .as_ref()
                .is_none_or(|filter| harness.to_lowercase().contains(filter))
    }

    fn origin<'a>(
        &self,
        catalog: &CatalogByFile<'a>,
        evidence: impl IntoIterator<Item = &'a Hit>,
        fallback_harness: &'a str,
    ) -> Option<(&'a str, &'a str)> {
        let mut evidence = evidence.into_iter().peekable();
        if evidence.peek().is_none() {
            return self
                .accepts_origin("", fallback_harness)
                .then_some(("", fallback_harness));
        }
        evidence.find_map(|hit| {
            let row = catalog.get(&(hit.source.as_str(), hit.path.as_str()));
            let project = row
                .map(|row| row.project.as_str())
                .filter(|value| !value.is_empty())
                // An older retained excerpt may have clipped the original path mid-secret.
                .unwrap_or_else(|| {
                    if hit.project.chars().nth(1023).is_none() {
                        &hit.project
                    } else {
                        ""
                    }
                });
            let harness = row
                .map(|row| row.harness.as_str())
                .filter(|harness| *harness != "Unknown")
                .or_else(|| {
                    hit.identity
                        .as_ref()
                        .map(|identity| identity.harness.as_str())
                })
                .unwrap_or(fallback_harness);
            self.accepts_origin(project, harness)
                .then_some((project, harness))
        })
    }

    fn add(
        &mut self,
        entry: Entry<'_>,
        content: impl FnOnce(&mut Matches<'_>) -> Result<()>,
    ) -> Result<()> {
        let at = DateTime::parse_from_rfc3339(entry.timestamp).ok();
        if self
            .cutoff
            .is_some_and(|cutoff| at.is_none_or(|at| at < cutoff))
        {
            return Ok(());
        }
        let title = entry.title.to_lowercase();
        let project = entry.project.to_lowercase();
        let words = self.phrase.split_whitespace();
        let title_match = words.clone().all(|term| title.contains(term));
        let rank = if title.contains(self.phrase) {
            3
        } else if title_match {
            2
        } else {
            u8::from(project.contains(self.phrase))
        };
        let mut matched = Matches {
            phrase: self.phrase,
            missing: words
                .filter(|term| !title.contains(term) && !project.contains(term))
                .collect(),
            rank,
            snippet: None,
        };
        content(&mut matched)?;
        if matched.missing.is_empty() {
            let id = mask(entry.id);
            let project = mask(entry.project);
            let title = one_line(entry.title);
            let fallback = if title_match || matched.rank >= 2 {
                &title
            } else {
                &project
            };
            let excerpt = matched
                .snippet
                .unwrap_or_else(|| snippet(fallback, self.phrase));
            self.hits.push(RankedHit {
                rank: matched.rank,
                at,
                hit: CrossSearchHit {
                    session_id: (entry.kind == CrossSearchKind::Sessions).then(|| id.clone()),
                    id,
                    kind: entry.kind,
                    title,
                    project: one_line(&project_name(&project_root(&project))),
                    harness: one_line(if entry.harness.is_empty() {
                        "Unknown"
                    } else {
                        entry.harness
                    }),
                    timestamp: at.map_or_else(String::new, |at| mask(&at.to_rfc3339())),
                    snippet: excerpt,
                },
            });
        }
        Ok(())
    }
}

pub(crate) fn for_data(data: &Path, query: CrossSearchQuery) -> Result<CrossSearchResponse> {
    search(&Sessions::for_existing_data(data.to_owned()), query)
}

pub(crate) fn search(sessions: &Sessions, query: CrossSearchQuery) -> Result<CrossSearchResponse> {
    let query = query.validate()?;
    if !sessions.data_dir().is_dir() {
        return Err(error(
            "No Tezcatl data found. Open Tezcatl once or pass --data.",
        ));
    }
    let phrase = query
        .query
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let mut search = Search {
        phrase: &phrase,
        project: query.project.as_deref().map(project_key),
        harness: query.harness.as_deref().map(str::to_lowercase),
        cutoff: query
            .since_days
            .map(|days| Utc::now() - TimeDelta::days(i64::from(days))),
        hits: Vec::new(),
    };
    let index_error =
        |_| error("Couldn't read indexed sessions. Open Tezcatl and check the Sessions view.");
    let store_error = |_| error("Couldn't read saved handoffs and lessons.");
    let indexed = sessions.search_catalog().map_err(index_error)?;
    let saved = Extraction::saved_records(sessions.data_dir()).map_err(store_error)?;
    // A database may predate saved handoffs or lesson results.
    let has_table = |db: &rusqlite::Connection, name: &str| {
        db.table_exists(None, name)
            .map_err(|_| error("Couldn't read saved handoffs and lessons."))
    };

    if let Some((db, catalog)) = &indexed {
        if query.includes(CrossSearchKind::Sessions) {
            let mut summaries = HashMap::new();
            if let Some(saved) = saved.as_ref().filter(|_| !catalog.sessions.is_empty()) {
                if has_table(saved, "work_results")? {
                    let ids = catalog
                        .sessions
                        .iter()
                        .map(|row| row.id.clone())
                        .collect::<Vec<_>>();
                    for summary in
                        Extraction::saved_session_summaries(saved, &ids).map_err(store_error)?
                    {
                        summaries.insert(summary.catalog_id.clone(), summary);
                    }
                }
            }
            for row in &catalog.sessions {
                if !search.accepts_origin(&row.project, &row.harness) {
                    continue;
                }
                search.add(
                    Entry {
                        id: &row.id,
                        kind: CrossSearchKind::Sessions,
                        title: &row.title,
                        project: &row.project,
                        harness: &row.harness,
                        timestamp: if row.last_active.is_empty() {
                            &row.started
                        } else {
                            &row.last_active
                        },
                    },
                    |matched| {
                        if let Some(summary) = summaries.get(&row.id) {
                            if matched.content(&summary.summary)
                                || matched.content(&summary.title)
                                || summary
                                    .sections
                                    .iter()
                                    .any(|section| matched.content(&section.text))
                            {
                                return Ok(());
                            }
                        }
                        if matched.missing.is_empty() && matched.rank >= 2 {
                            return Ok(());
                        }
                        Sessions::search_records(db, row, |text| matched.content(text))
                            .map_err(index_error)
                    },
                )?;
            }
        }
    }

    if let Some(db) = &saved {
        let catalog: CatalogByFile<'_> = indexed
            .iter()
            .flat_map(|(_, catalog)| &catalog.sessions)
            .map(|row| ((row.source.as_str(), row.path.as_str()), row))
            .collect();
        if query.includes(CrossSearchKind::Handoffs) && has_table(db, "handoffs")? {
            for draft in Extraction::handoff_drafts(db).map_err(store_error)? {
                let runner = draft
                    .generation
                    .as_ref()
                    .map_or("Unknown", |generation| &generation.runner);
                if let Some((project, harness)) = search.origin(&catalog, &draft.excerpts, runner) {
                    search.add(
                        Entry {
                            id: &draft.id,
                            kind: CrossSearchKind::Handoffs,
                            title: &draft.title,
                            project,
                            harness,
                            timestamp: &draft.created,
                        },
                        |matched| {
                            draft
                                .sections
                                .iter()
                                .filter(|section| section.included)
                                .any(|section| matched.content(&section.text));
                            Ok(())
                        },
                    )?;
                }
            }
        }
        if query.includes(CrossSearchKind::Lessons) && has_table(db, "work_results")? {
            for result in Extraction::saved_work_results(db, "lessons").map_err(store_error)? {
                for (index, item) in result
                    .items
                    .iter()
                    .enumerate()
                    .filter(|(_, item)| item.state != "rejected")
                {
                    let evidence = item.evidence.iter().map(|entry| &entry.source);
                    if let Some((project, harness)) =
                        search.origin(&catalog, evidence, &result.runner)
                    {
                        search.add(
                            Entry {
                                id: &format!("{}:{index}", result.id),
                                kind: CrossSearchKind::Lessons,
                                title: &item.title,
                                project,
                                harness,
                                timestamp: &result.created,
                            },
                            |matched| {
                                if !matched.content(&result.summary) {
                                    item.sections
                                        .iter()
                                        .any(|section| matched.content(&section.text));
                                }
                                Ok(())
                            },
                        )?;
                    }
                }
            }
        }
    }

    search.hits.sort_by(|left, right| {
        right
            .rank
            .cmp(&left.rank)
            .then_with(|| right.at.cmp(&left.at))
            .then_with(|| left.hit.id.cmp(&right.hit.id))
    });
    let total_matches = search.hits.len();
    let mut counts_by_kind = CountsByKind::default();
    for entry in &search.hits {
        match entry.hit.kind {
            CrossSearchKind::Sessions => counts_by_kind.sessions += 1,
            CrossSearchKind::Handoffs => counts_by_kind.handoffs += 1,
            CrossSearchKind::Lessons => counts_by_kind.lessons += 1,
            CrossSearchKind::All => unreachable!(),
        }
    }
    let hits = search
        .hits
        .into_iter()
        .take(query.limit)
        .map(|entry| entry.hit)
        .collect::<Vec<_>>();
    let query = mask(&query.query);
    let markdown = markdown(&query, total_matches, &hits);
    Ok(CrossSearchResponse {
        query,
        total_matches,
        returned: hits.len(),
        counts_by_kind,
        hits,
        markdown,
    })
}

fn markdown(query: &str, total: usize, hits: &[CrossSearchHit]) -> String {
    let mut report = format!("# Cross-repo memory\n\nSearch: {}\n\n", literal(query));
    if hits.is_empty() {
        report.push_str("No memory matches.\n");
        return report;
    }
    report.push_str(&format!("Showing {} of {total} matches.\n", hits.len()));
    for hit in hits {
        let kind = match hit.kind {
            CrossSearchKind::Sessions => "Session",
            CrossSearchKind::Handoffs => "Handoff",
            CrossSearchKind::Lessons => "Lesson",
            CrossSearchKind::All => unreachable!(),
        };
        let date = DateTime::parse_from_rfc3339(&hit.timestamp).map_or_else(
            |_| "Date unavailable".to_owned(),
            |date| date.date_naive().to_string(),
        );
        report.push_str(&format!(
            "\n- **{}** · {kind} · {} · {} · {date}\n  > {}\n",
            literal(&hit.title),
            literal(&hit.project),
            literal(&hit.harness),
            literal(&hit.snippet)
        ));
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{handoff::Input, session_work::*};
    use serde_json::json;
    use std::fs;

    fn archive(codex: &str, claude: &str) -> (tempfile::TempDir, tempfile::TempDir, Sessions) {
        let source = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        if !codex.is_empty() {
            fs::write(source.path().join("codex.jsonl"), codex).unwrap();
        }
        if !claude.is_empty() {
            fs::write(source.path().join("claude.jsonl"), claude).unwrap();
        }
        let sessions = Sessions::new(data.path().into()).unwrap();
        sessions.enable(source.path()).unwrap();
        sessions.scan(|_| true).unwrap();
        (source, data, sessions)
    }

    fn find(sessions: &Sessions, words: &str) -> CrossSearchResponse {
        search(
            sessions,
            CrossSearchQuery {
                query: words.into(),
                ..Default::default()
            },
        )
        .unwrap()
    }

    fn save_work(extraction: &Extraction, result: WorkResult) {
        extraction
            .db()
            .unwrap()
            .execute(
                "INSERT INTO work_results VALUES(?1,?2)",
                rusqlite::params![result.id, serde_json::to_string(&result).unwrap()],
            )
            .unwrap();
    }

    fn work_result(
        id: &str,
        title: &str,
        summary: &str,
        created: String,
        source: Hit,
    ) -> WorkResult {
        WorkResult {
            id: id.into(),
            purpose: "lessons".into(),
            input_id: "synthetic-input".into(),
            revision: 1,
            created,
            model: "fixture".into(),
            runner: "Claude Code".into(),
            version: "fixture".into(),
            elapsed_ms: 0,
            summary: summary.into(),
            notices: vec![],
            subject: String::new(),
            through: String::new(),
            items: vec![WorkItem {
                title: title.into(),
                sections: vec![],
                state: "kept".into(),
                owner_edited: false,
                original: WorkContent {
                    title: title.into(),
                    sections: vec![],
                },
                answers: String::new(),
                evidence: vec![WorkEvidence {
                    quote: source.text.clone(),
                    source,
                    session_title: "Fixture".into(),
                }],
            }],
        }
    }

    #[test]
    fn combines_terms_across_indexed_messages_handoffs_and_saved_lessons() {
        let recent = (Utc::now() - TimeDelta::days(2)).date_naive().to_string();
        let codex = include_str!("../tests/fixtures/codex.jsonl").replace("2026-10-05", &recent);
        let claude = include_str!("../tests/fixtures/claude.jsonl").replace(
            "Keep the violet archive portable.",
            "Plan lunar navigation.",
        );
        let (_source, data, sessions) = archive(&codex, &claude);
        let extraction = Extraction::new(data.path().into(), sessions.clone()).unwrap();
        let evidence = sessions
            .search("lunar")
            .unwrap()
            .into_iter()
            .find(|hit| hit.path == "codex.jsonl")
            .unwrap();
        let ids = [evidence.id.clone()];
        let preview = extraction.preview(&ids).unwrap();
        let draft = extraction.create_handoff(&ids, &preview.id).unwrap();
        let mut sections = draft.sections;
        sections[0].text = "Record the lunar timing before starting again.".into();
        extraction
            .save_handoff(
                &draft.id,
                draft.revision,
                Input {
                    title: "Navigation handoff".into(),
                    sections,
                    included: draft.included,
                },
            )
            .unwrap();
        save_work(
            &extraction,
            work_result(
                "lesson",
                "Navigation lesson",
                "Check lunar timing first.",
                (Utc::now() - TimeDelta::days(9)).to_rfc3339(),
                evidence.clone(),
            ),
        );

        let words = "  PROJECT LUNAR navigation  ";
        let response = find(&sessions, words);
        assert_eq!(response.query, "PROJECT LUNAR navigation");
        assert_eq!(response.total_matches, 4);
        assert_eq!(response.counts_by_kind.sessions, 2);
        assert_eq!(response.counts_by_kind.handoffs, 1);
        assert_eq!(response.counts_by_kind.lessons, 1);
        for hit in &response.hits {
            assert_eq!(
                hit.kind == CrossSearchKind::Sessions,
                hit.session_id.is_some()
            );
        }
        assert_eq!(find(&sessions, "lunar absentword").total_matches, 0);
        let filtered = |project: Option<&str>, harness: Option<&str>, kind, since_days, limit| {
            search(
                &sessions,
                CrossSearchQuery {
                    query: words.into(),
                    project: project.map(str::to_owned),
                    harness: harness.map(str::to_owned),
                    kind,
                    since_days,
                    limit,
                },
            )
            .unwrap()
        };
        let selected = filtered(
            Some("  SANITIZED/PROJ "),
            Some("coDEX"),
            CrossSearchKind::All,
            Some(7),
            1,
        );
        assert_eq!(selected.total_matches, 2);
        assert_eq!(selected.returned, 1);
        assert_eq!(selected.counts_by_kind.sessions, 1);
        assert_eq!(selected.counts_by_kind.handoffs, 1);
        assert_eq!(selected.counts_by_kind.lessons, 0);
        assert_eq!(
            filtered(None, Some("claude"), CrossSearchKind::All, None, 15).total_matches,
            1
        );
        let lessons = filtered(None, None, CrossSearchKind::Lessons, None, 15);
        assert_eq!(lessons.hits[0].title, "Navigation lesson");
        assert_eq!(lessons.hits[0].harness, "Codex");
        assert!(lessons.markdown.contains("Lesson · project · Codex"));
        assert_eq!(
            filtered(Some("missing"), None, CrossSearchKind::All, None, 15).returned,
            0
        );

        // The summary text is searchable on its session, including results saved before `subject`.
        let row = sessions
            .catalog()
            .unwrap()
            .sessions
            .into_iter()
            .find(|row| row.harness == "Codex")
            .unwrap();
        let input = extraction.preview_summary(&row.id).unwrap();
        let mut summary = work_result(
            "summary",
            "New status",
            "Refine provenance.",
            Utc::now().to_rfc3339(),
            evidence,
        );
        summary.purpose = "summary".into();
        summary.input_id = input.id;
        save_work(&extraction, summary);
        let summary = find(&sessions, "project provenance");
        assert_eq!(summary.total_matches, 1);
        assert_eq!(summary.hits[0].session_id.as_deref(), Some(row.id.as_str()));
        assert_eq!(summary.hits[0].snippet, "Refine provenance.");
    }

    #[test]
    fn sorts_by_title_and_phrase_then_timestamp_and_id_before_applying_limit() {
        let (_source, data, sessions) = archive(include_str!("../tests/fixtures/codex.jsonl"), "");
        let extraction = Extraction::new(data.path().into(), sessions.clone()).unwrap();
        let evidence = sessions.search("moon").unwrap().remove(0);
        for (id, title, body, date) in [
            (
                "newer-loose",
                "Portable artifacts",
                "Use the digest for export.",
                "2026-10-08T00:00:00Z",
            ),
            (
                "later-phrase",
                "Portable artifacts",
                "Save the export digest.",
                "2026-10-07T08:00:00Z",
            ),
            (
                "equal-b",
                "Portable artifacts",
                "Save the export digest.",
                "2026-10-07T09:00:00+01:00",
            ),
            (
                "older-title",
                "Export digest",
                "Portable artifacts.",
                "2026-10-06T00:00:00Z",
            ),
        ] {
            save_work(
                &extraction,
                work_result(id, title, body, date.into(), evidence.clone()),
            );
        }
        let response = search(
            &sessions,
            CrossSearchQuery {
                query: "export digest".into(),
                limit: 3,
                ..Default::default()
            },
        )
        .unwrap();
        let ids = response
            .hits
            .iter()
            .map(|hit| hit.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["older-title:0", "equal-b:0", "later-phrase:0"]);
        assert_eq!(response.total_matches, 4);
        assert_eq!(response.counts_by_kind.lessons, 4);
    }

    #[test]
    fn masks_titles_paths_queries_and_complete_records_before_cropping_digest_snippets() {
        let api_key = "sk-proj-abcdefghijklmnopqrstuvwxyz0123456789";
        let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
        let project_email = "project@example.test";
        let title_email = "title@example.test";
        let query_email = "findme@example.test";
        let title = format!("Export for {title_email} API_KEY={api_key}");
        // The index splits this GitHub token into two chunks in one message.
        let body = format!(
            "{} {query_email} {token} export works for person@example.test. {}",
            "a".repeat(32_744),
            "retained text ".repeat(40)
        );
        let mut lines = include_str!("../tests/fixtures/claude.jsonl")
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>();
        lines[0]["cwd"] = json!(format!("C:\\synthetic\\{project_email}"));
        lines[1]["message"]["content"][1]["text"] = json!(body);
        lines.push(
            json!({"type":"custom-title","sessionId":"sanitized-claude","customTitle":title}),
        );
        let claude = lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>();
        let (_source, _data, sessions) = archive("", &claude);
        let response = find(&sessions, &format!("export {query_email}"));
        assert_eq!(response.total_matches, 1);
        assert!(response.query.contains("[REDACTED:email]"));
        let hit = &response.hits[0];
        assert!(hit.title.contains("[REDACTED:openai-key]"), "{}", hit.title);
        assert_eq!(hit.project, "[REDACTED:email]");
        assert!(
            hit.snippet.contains("[REDACTED:github-token] export works"),
            "{}",
            hit.snippet
        );
        assert!(hit.snippet.chars().count() <= 240);
        assert!(hit.snippet.starts_with('…') && hit.snippet.ends_with('…'));
        let output = serde_json::to_string(&response).unwrap();
        for sensitive in [
            project_email,
            title_email,
            query_email,
            "person@example.test",
            api_key,
            token,
            "ghp_abcdef",
            "0123456789",
        ] {
            assert!(!output.contains(sensitive), "{sensitive} leaked: {output}");
        }
        assert!(response.markdown.contains("REDACTED:github-token"));
    }

    #[test]
    fn searching_an_empty_data_directory_initializes_no_stores() {
        let data = tempfile::tempdir().unwrap();
        let result = for_data(
            data.path(),
            CrossSearchQuery {
                query: "missing".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(result.total_matches, 0);
        assert!(result.markdown.contains("No memory matches."));
        assert_eq!(fs::read_dir(data.path()).unwrap().count(), 0);
    }
}
