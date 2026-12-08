use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reference {
    pub target: String,
    pub heading: Option<String>,
    pub label: String,
    pub start: usize,
    pub end: usize,
    pub line: usize,
    #[serde(skip)]
    bytes: std::ops::Range<usize>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub path: String,
    pub line: Option<usize>,
    pub heading_missing: bool,
}

#[derive(Debug, Serialize)]
pub struct Outgoing {
    #[serde(flatten)]
    pub reference: Reference,
    pub candidates: Vec<Candidate>,
}

#[derive(Debug, Serialize)]
pub struct Backlink {
    pub path: String,
    pub line: usize,
    pub label: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkContext {
    pub outgoing: Vec<Outgoing>,
    pub backlinks: Vec<Backlink>,
    pub ambiguous_backlinks: Vec<Backlink>,
    pub diagnostics: Vec<String>,
}

#[derive(Clone, Default)]
pub(crate) struct Parsed {
    pub links: Vec<Reference>,
    headings: Vec<(String, usize)>,
}

pub(crate) fn parse(text: &str) -> Parsed {
    let mut result = Parsed::default();
    let options = Options::ENABLE_WIKILINKS
        | Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
    let mut heading = None;
    let mut cursor = 0;
    let mut utf16 = 0;
    let mut line = 1;
    // Link/heading starts arrive in source order. Count each intervening prefix once,
    // rather than rescanning the entire note for every reference.
    let mut position = |start: usize| {
        let prefix = &text[cursor..start];
        utf16 += prefix.encode_utf16().count();
        line += prefix.bytes().filter(|b| *b == b'\n').count();
        cursor = start;
        (utf16, line)
    };
    for (event, span) in Parser::new_ext(text, options).into_offset_iter() {
        match event {
            Event::Start(Tag::Link {
                link_type: LinkType::WikiLink { .. },
                ..
            }) => {
                // Embeds are deliberately outside this slice.
                if span.start > 0 && text.as_bytes()[span.start - 1] == b'!' {
                    continue;
                }
                let Some(body) = text[span.clone()]
                    .strip_prefix("[[")
                    .and_then(|s| s.strip_suffix("]]"))
                else {
                    continue;
                };
                let (destination, alias) = body
                    .split_once('|')
                    .map_or((body, None), |(target, alias)| (target, Some(alias)));
                let (target, fragment) = destination
                    .split_once('#')
                    .map_or((destination, None), |(target, heading)| {
                        (target, Some(heading.trim().to_owned()))
                    });
                if destination.trim().is_empty() || body.contains(['\n', '\r']) {
                    continue;
                }
                let (start, line) = position(span.start);
                result.links.push(Reference {
                    target: target.trim().replace('\\', "/"),
                    heading: fragment,
                    label: alias.unwrap_or(destination).trim().into(),
                    start,
                    end: start + text[span.clone()].encode_utf16().count(),
                    line,
                    bytes: span,
                });
            }
            Event::Start(Tag::Heading { .. }) => {
                heading = Some((String::new(), position(span.start).1))
            }
            Event::Text(value) | Event::Code(value) if heading.is_some() => {
                heading.as_mut().unwrap().0.push_str(&value)
            }
            Event::SoftBreak | Event::HardBreak if heading.is_some() => {
                heading.as_mut().unwrap().0.push(' ')
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some(value) = heading.take() {
                    result.headings.push(value)
                }
            }
            _ => (),
        }
    }
    result
}

pub(crate) fn stem(path: &str) -> &str {
    if path.to_lowercase().ends_with(".md") {
        &path[..path.len() - 3]
    } else {
        path
    }
}

pub(crate) struct Resolver<'a> {
    notes: BTreeMap<&'a str, &'a Parsed>,
    explicit: BTreeMap<String, Vec<&'a str>>,
    names: BTreeMap<String, Vec<&'a str>>,
}

impl<'a> Resolver<'a> {
    pub fn moved_references(
        &self,
        path: &str,
        text: &str,
        source: &str,
        destination: &str,
    ) -> (String, Vec<Backlink>) {
        let parsed = parse(text);
        let mut rewritten = text.to_owned();
        let mut ambiguous = Vec::new();
        for reference in parsed.links.iter().rev() {
            if reference.target.is_empty() {
                continue;
            }
            let candidates = self.resolve(reference, path);
            if !candidates
                .iter()
                .any(|candidate| candidate.path.to_lowercase() == source.to_lowercase())
            {
                continue;
            }
            if candidates.len() != 1 {
                ambiguous.push(Backlink {
                    path: path.into(),
                    line: reference.line,
                    label: reference.label.clone(),
                });
                continue;
            }
            let body = &text[reference.bytes.start + 2..reference.bytes.end - 2];
            let target = body.split(['#', '|']).next().unwrap();
            let leading = target.len() - target.trim_start().len();
            let start = reference.bytes.start + 2 + leading;
            let end = reference.bytes.start + 2 + target.trim_end().len();
            let mut replacement = if reference.target.to_lowercase().ends_with(".md") {
                destination.to_owned()
            } else {
                stem(destination).to_owned()
            };
            if !replacement.contains('/') {
                replacement.insert(0, '/');
            }
            rewritten.replace_range(start..end, &replacement);
        }
        ambiguous.reverse();
        (rewritten, ambiguous)
    }
    pub fn new(notes: BTreeMap<&'a str, &'a Parsed>) -> Self {
        let mut explicit: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        let mut names: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        for path in notes.keys() {
            explicit
                .entry(stem(path).to_lowercase())
                .or_default()
                .push(path);
            names
                .entry(stem(path.rsplit('/').next().unwrap()).to_lowercase())
                .or_default()
                .push(path);
        }
        Self {
            notes,
            explicit,
            names,
        }
    }

    pub fn resolve(&self, reference: &Reference, source: &str) -> Vec<Candidate> {
        let target = reference.target.as_str();
        let paths = if target.is_empty() {
            vec![source]
        } else if target.contains('/') {
            self.explicit
                .get(&stem(target.trim_start_matches('/')).to_lowercase())
                .cloned()
                .unwrap_or_default()
        } else {
            self.names
                .get(&stem(target).to_lowercase())
                .cloned()
                .unwrap_or_default()
        };
        paths
            .into_iter()
            .map(|path| {
                let line = reference.heading.as_ref().and_then(|wanted| {
                    self.notes
                        .get(path)?
                        .headings
                        .iter()
                        .find(|(name, _)| {
                            name.to_lowercase() == wanted.to_lowercase()
                                || name.to_lowercase().replace(' ', "-") == wanted.to_lowercase()
                        })
                        .map(|(_, line)| *line)
                });
                Candidate {
                    path: path.into(),
                    line,
                    heading_missing: reference.heading.is_some() && line.is_none(),
                }
            })
            .collect()
    }

    pub fn context(&self, source: &str, current: &Parsed, diagnostics: Vec<String>) -> LinkContext {
        let outgoing = current
            .links
            .iter()
            .map(|reference| Outgoing {
                reference: reference.clone(),
                candidates: self.resolve(reference, source),
            })
            .collect();
        let mut backlinks = Vec::new();
        let mut ambiguous_backlinks = Vec::new();
        for (path, document) in &self.notes {
            for reference in &document.links {
                let candidates = self.resolve(reference, path);
                if candidates
                    .iter()
                    .any(|candidate| candidate.path.to_lowercase() == source.to_lowercase())
                {
                    let backlink = Backlink {
                        path: (*path).into(),
                        line: reference.line,
                        label: reference.label.clone(),
                    };
                    if candidates.len() == 1 {
                        backlinks.push(backlink)
                    } else {
                        ambiguous_backlinks.push(backlink)
                    }
                }
            }
        }
        LinkContext {
            outgoing,
            backlinks,
            ambiguous_backlinks,
            diagnostics,
        }
    }
}
