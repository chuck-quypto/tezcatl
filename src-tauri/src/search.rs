use crate::vault::{Entry, Error, Workspace};
use serde::Serialize;
use std::{collections::BTreeMap, sync::Arc, time::SystemTime};

#[derive(Clone)]
struct Document {
    path: String,
    title: String,
    text: String,
    revision: String,
    lower: String,
    metadata: Metadata,
    fingerprint: (u64, SystemTime),
    parsed: crate::links::Parsed,
}

#[derive(Debug, Serialize)]
pub struct Hit {
    pub path: String,
    pub title: String,
    pub context: String,
    #[serde(flatten)]
    pub metadata: Metadata,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Metadata {
    pub tags: Vec<String>,
    pub created: Option<String>,
    pub diagnostics: Vec<String>,
}

#[derive(Clone, Default)]
pub struct NoteSearch {
    pub root: String,
    documents: BTreeMap<String, Arc<Document>>,
    pub diagnostics: Vec<String>,
}

// Total note text one index holds; each note is also capped by the vault reader.
const INDEX_BUDGET: u64 = 512 * 1024 * 1024;

impl NoteSearch {
    pub fn link_context(&self, path: &str, text: &str) -> crate::links::LinkContext {
        let parsed = crate::links::parse(text);
        let mut notes: BTreeMap<&str, &crate::links::Parsed> = self
            .documents
            .values()
            .map(|doc| (doc.path.as_str(), &doc.parsed))
            .collect();
        notes.insert(path, &parsed);
        crate::links::Resolver::new(notes).context(path, &parsed, self.diagnostics.clone())
    }
    pub fn scan(workspace: &Workspace) -> Result<Self, Error> {
        Self::default().refresh(workspace, &[], |_, _| true)
    }

    pub fn refresh(
        &self,
        workspace: &Workspace,
        changed: &[String],
        mut progress: impl FnMut(usize, usize) -> bool,
    ) -> Result<Self, Error> {
        let mut discovered = 0;
        let (root, tree) = workspace.note_tree(&mut || {
            discovered += 1;
            progress(discovered, 0)
        })?;
        let mut paths = Vec::new();
        collect(&tree, &mut paths);
        let changed: std::collections::HashSet<_> = changed.iter().collect();
        let total = paths.len();
        let mut documents = BTreeMap::new();
        let mut diagnostics = Vec::new();
        let mut indexed = 0u64;
        for (i, path) in paths.into_iter().enumerate() {
            if !progress(i, total) {
                return Err(Error {
                    kind: "cancelled",
                    message: "Note scan cancelled.".into(),
                });
            }
            let loaded = (|| {
                let fingerprint = workspace.fingerprint(&path)?;
                if self.root == root && !changed.contains(&path) {
                    if let Some(doc) = self
                        .documents
                        .get(&path)
                        .filter(|doc| doc.fingerprint == fingerprint)
                    {
                        return Ok::<_, Error>(Some(doc.clone()));
                    }
                }
                let note = workspace.open_note_for_scan(&path)?;
                Ok((!note.missing).then(|| {
                    Arc::new(Document::new(
                        path.clone(),
                        note.text,
                        note.revision,
                        fingerprint,
                    ))
                }))
            })();
            match loaded {
                Ok(Some(doc)) if indexed + doc.text.len() as u64 > INDEX_BUDGET => {
                    diagnostics.push(format!(
                        "{path}: The vault has more than 512 MiB of note text, so this note was not indexed."
                    ));
                }
                Ok(Some(doc)) => {
                    indexed += doc.text.len() as u64;
                    documents.insert(path, doc);
                }
                Ok(None) => (),
                Err(error) => diagnostics.push(format!("{path}: {}", error.message)),
            }
        }
        if !progress(total, total) {
            return Err(Error {
                kind: "cancelled",
                message: "Note scan cancelled.".into(),
            });
        }
        Ok(Self {
            root,
            documents,
            diagnostics,
        })
    }

    pub fn count(&self) -> usize {
        self.documents.len()
    }

    pub fn bytes(&self) -> u64 {
        self.documents.values().map(|doc| doc.fingerprint.0).sum()
    }

    pub fn folders(&self) -> Vec<String> {
        let mut folders = std::collections::BTreeSet::new();
        for path in self.documents.keys() {
            let mut parent = path.as_str();
            while let Some((folder, _)) = parent.rsplit_once('/') {
                folders.insert(folder.to_owned());
                parent = folder;
            }
        }
        folders.into_iter().collect()
    }

    pub fn tags(&self) -> Vec<String> {
        self.documents
            .values()
            .flat_map(|doc| doc.metadata.tags.iter().cloned())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    pub fn query(&self, query: &str, folder: &str, tag: &str) -> Vec<Hit> {
        self.query_buffer(query, folder, tag, None)
    }

    pub fn query_buffer(
        &self,
        query: &str,
        folder: &str,
        tag: &str,
        buffer: Option<(&str, &str)>,
    ) -> Vec<Hit> {
        let query = query.trim().to_lowercase();
        let terms: Vec<_> = query.split_whitespace().collect();
        let mut ranked = Vec::new();
        let overlay = buffer
            .filter(|(path, _)| self.documents.contains_key(*path))
            .map(|(path, text)| {
                Document::new(
                    path.into(),
                    text.into(),
                    self.documents[path].revision.clone(),
                    self.documents[path].fingerprint,
                )
            });
        for indexed in self.documents.values() {
            let doc = overlay
                .as_ref()
                .filter(|doc| doc.path == indexed.path)
                .unwrap_or(indexed);
            if !folder.is_empty() && !doc.path.starts_with(&format!("{folder}/")) {
                continue;
            }
            if !tag.is_empty()
                && !doc
                    .metadata
                    .tags
                    .iter()
                    .any(|t| t.eq_ignore_ascii_case(tag.trim_start_matches('#')))
            {
                continue;
            }
            let title = doc.title.to_lowercase();
            if !terms
                .iter()
                .all(|t| title.contains(t) || doc.lower.contains(t))
            {
                continue;
            }
            let rank = if title == query {
                0
            } else if terms.iter().all(|t| title.contains(t)) {
                1
            } else if terms.iter().any(|t| title.contains(t)) {
                2
            } else {
                3
            };
            ranked.push((rank, doc));
        }
        ranked.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.path.cmp(&b.1.path)));
        ranked
            .into_iter()
            .take(100)
            .map(|(_, doc)| Hit {
                path: doc.path.clone(),
                title: doc.title.clone(),
                context: context(doc, &terms),
                metadata: doc.metadata.clone(),
            })
            .collect()
    }
}

fn context(doc: &Document, terms: &[&str]) -> String {
    let at = terms
        .iter()
        .filter_map(|term| doc.lower.find(term))
        .min()
        .unwrap_or(0);
    let mut lower_bytes = 0;
    let mut original_chars = 0usize;
    for ch in doc.text.chars() {
        if lower_bytes >= at {
            break;
        }
        lower_bytes += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        original_chars += 1;
    }
    let start = original_chars.saturating_sub(60);
    let excerpt: String = doc
        .text
        .chars()
        .skip(start)
        .take(if start > 0 { 239 } else { 240 })
        .collect();
    let excerpt = excerpt.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("{}{excerpt}", if start > 0 { "…" } else { "" })
}

impl Document {
    fn new(path: String, text: String, revision: String, fingerprint: (u64, SystemTime)) -> Self {
        let title = path
            .rsplit('/')
            .next()
            .unwrap_or(&path)
            .rsplit_once('.')
            .map_or(path.as_str(), |(name, _)| name)
            .to_owned();
        let parsed = crate::links::parse(&text);
        let metadata = metadata(&text);
        Self {
            lower: text.to_lowercase(),
            metadata,
            parsed,
            path,
            title,
            text,
            fingerprint,
            revision,
        }
    }
}

pub fn metadata(text: &str) -> Metadata {
    let mut result = Metadata::default();
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    if lines.next() != Some("---") {
        return result;
    }
    let mut yaml = String::new();
    let mut closed = false;
    for line in lines {
        if line == "---" || line == "..." {
            closed = true;
            break;
        }
        yaml.push_str(line);
        yaml.push('\n');
        if yaml.len() > 65_536 {
            result
                .diagnostics
                .push("Frontmatter exceeds 64 KiB; metadata was not parsed.".into());
            return result;
        }
    }
    if !closed {
        result
            .diagnostics
            .push("Frontmatter has no closing delimiter.".into());
        return result;
    }
    // Only deserialize data; file includes, properties and other extensions are disabled.
    let value: serde_json::Value = match serde_saphyr::from_str(&yaml) {
        Ok(value) => value,
        Err(error) => {
            result
                .diagnostics
                .push(format!("Invalid YAML frontmatter: {error}"));
            return result;
        }
    };
    if value.is_null() {
        return result;
    }
    let Some(map) = value.as_object() else {
        result
            .diagnostics
            .push("Frontmatter must be a YAML mapping.".into());
        return result;
    };
    if let Some(tags) = map.get("tags") {
        match tags {
            serde_json::Value::String(tag) => {
                result.tags.push(tag.trim().trim_start_matches('#').into())
            }
            serde_json::Value::Array(tags) if tags.iter().all(|tag| tag.is_string()) => {
                result.tags.extend(tags.iter().map(|tag| {
                    tag.as_str()
                        .unwrap()
                        .trim()
                        .trim_start_matches('#')
                        .to_owned()
                }))
            }
            _ => result
                .diagnostics
                .push("tags must be a string or a list of strings.".into()),
        }
        result.tags.retain(|tag| !tag.is_empty());
        result.tags.sort();
        result.tags.dedup();
    }
    for field in ["created", "creation_date"] {
        if let Some(value) = map.get(field) {
            let valid = value.as_str().filter(|s| {
                (s.len() == 10 && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok())
                    || chrono::DateTime::parse_from_rfc3339(s).is_ok()
                    || chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f").is_ok()
            });
            if let Some(date) = valid {
                if result.created.is_none() {
                    result.created = Some(date.into());
                }
            } else {
                result
                    .diagnostics
                    .push(format!("{field} must be an ISO date or date-time."));
            }
        }
    }
    result
}

fn collect(entries: &[Entry], paths: &mut Vec<String>) {
    for entry in entries {
        if entry.directory {
            collect(&entry.children, paths);
        } else {
            paths.push(entry.path.clone());
        }
    }
}
