// Best-effort masking of likely secrets before text leaves this PC. Pattern matching, not a guarantee.
use crate::vault::Error;
use regex::{Captures, Regex};
use std::{collections::BTreeMap, ops::Range, sync::LazyLock};

pub const VERSION: &str = "redaction-v6";
/// Masked items by kind, merged across a request for its preview notice.
pub type Masked = BTreeMap<String, usize>;

struct Token {
    kind: &'static str,
    label: &'static str,
    regex: Regex,
}
// The mask and outbound guard share these patterns. Group 1 preserves an underscore or
// escaped JSON whitespace before a token when there is no word boundary.
static TOKENS: LazyLock<Vec<Token>> = LazyLock::new(|| {
    [
        // An excerpt can end inside a key, so an unterminated block runs to the end.
        ("private-key", "private key", false, r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----(?s:.*?)(?:-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----|\z)"),
        ("jwt", "JWT", true, r"eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}"),
        ("anthropic-key", "Anthropic key", true, r"sk-ant-[A-Za-z0-9_-]{20,}"),
        ("openai-key", "OpenAI key", true, r"sk-(?:proj-|svcacct-|admin-)?[A-Za-z0-9_-]{20,}"),
        ("stripe-key", "Stripe key", true, r"(?:sk|rk|pk)_(?:live|test)_[A-Za-z0-9]{16,}"),
        ("github-token", "GitHub token", true, r"(?:gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{30,})"),
        ("gitlab-token", "GitLab token", true, r"glpat-[A-Za-z0-9_-]{20,}"),
        ("aws-access-key", "AWS access key", true, r"(?:AKIA|ASIA)[0-9A-Z]{16}\b"),
        ("google-api-key", "Google API key", true, r"AIza[0-9A-Za-z_-]{35}"),
        ("slack-token", "Slack token", true, r"xox[abprs]-[A-Za-z0-9-]{10,}"),
        ("slack-webhook", "Slack webhook", true, r"https://hooks\.slack\.com/services/[A-Za-z0-9_/]+"),
        ("sendgrid-key", "SendGrid key", true, r"SG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}"),
        ("npm-token", "npm token", true, r"npm_[A-Za-z0-9]{36}\b"),
        ("huggingface-token", "Hugging Face token", true, r"hf_[A-Za-z0-9]{30,}\b"),
        // Basic and lower-case schemes only inside an Authorization header; elsewhere they are prose.
        ("bearer-token", "bearer token", true, r#"(?:Bearer\s+[A-Za-z0-9._~+/=-]{16,}|(?i:authorization(?:\\*["'])?\s*:\s*(?:\\*["'])?(?:bearer\s+[A-Za-z0-9._~+/=-]{12,}|basic\s+[A-Za-z0-9._~+/=-]+)))"#),
    ]
    .into_iter()
    .map(|(kind, label, bounded, body)| Token {
        kind,
        label,
        regex: Regex::new(&if bounded {
            format!(r"(?:(\\[nrt]|_)|\b)({body})")
        } else {
            format!("()({body})")
        })
        .expect("valid redaction pattern"),
    })
    .collect()
});
static URL_PASSWORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:\\[nrt]|_|\b)([A-Za-z][A-Za-z0-9+.-]*://[^\s:/@?#]*:)([^\s/@?#]+)@")
        .expect("valid URL pattern")
});
static SAS_SIGNATURE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"([?&]sig=)([^&\s"'#]{6,})"#).expect("valid SAS pattern"));
static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(?:"[^"\r\n]+"|[\w.!#$%&'*+/=?^_`{|}~-]+)@(?:[\w-]+\.)+[\w-]+|\b[\w.+-]+@[\w-]+\b"#,
    )
    .expect("valid email pattern")
});
const KEYWORDS: &str = r"secret|token|passw(?:or)?d|pwd|api[_-]?key|private[_-]?key|access[_-]?key|account[_-]?key|signing[_-]?key|encryption[_-]?key|credential";
// `NAME=value` or `"name": "value"` where NAME sounds secret (or ends in a `pass` segment);
// the key stays and the value goes.
static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"(?i)(?:\\[nrt]|\b)([a-z0-9_.-]*(?:{KEYWORDS})[a-z0-9_.-]*|(?:[a-z0-9_.-]*[_.-])?pass)(\\?["']?\s*[=:]\s*)(\\?"[^"\n]*?\\?"|'[^'\n]*'|[^\s"',;\\]+)"#
    ))
    .expect("valid assignment pattern")
});
// `--token VALUE`, `--password=VALUE` and `setx API_KEY VALUE` on command lines.
static ARGUMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"(?i)(--?(?:token|password|passwd|pwd|secret|api-?key|access-token|auth-token|client-secret)(?:=|\s+)|\bsetx\s+[a-z0-9_]*(?:{KEYWORDS})[a-z0-9_]*\s+)("[^"\n]*"|'[^'\n]*'|[^\s"']+)"#
    ))
    .expect("valid argument pattern")
});
const CODE_WORDS: &[&str] = &[
    "string",
    "number",
    "boolean",
    "integer",
    "option",
    "optional",
    "required",
    "undefined",
    "unknown",
    "nullable",
];
// Keys that describe a secret rather than hold one, by their last word.
const METADATA: &[&str] = &[
    "name",
    "type",
    "url",
    "uri",
    "endpoint",
    "path",
    "file",
    "env",
    "var",
    "header",
    "field",
    "kind",
    "id",
    "count",
    "usage",
    "limit",
    "budget",
    "length",
    "len",
    "size",
    "ttl",
    "expiry",
    "expires",
    "expiration",
    "timeout",
    "prefix",
    "format",
    "dir",
    "tokens",
    "mode",
    "provider",
    "source",
    "scope",
    "scopes",
    "store",
    "storage",
    "helper",
    "location",
];

pub fn label(kind: &str) -> &str {
    match kind {
        "email" => "email address",
        "url-password" => "URL password",
        "secret-value" => "secret value",
        _ => TOKENS
            .iter()
            .find(|token| token.kind == kind)
            .map_or("secret", |token| token.label),
    }
}

// Ordinary hyphenated words can follow `sk-`; real keys mix cases and digits.
fn plausible(kind: &str, secret: &str) -> bool {
    kind != "openai-key"
        || (secret.chars().any(|c| c.is_ascii_digit())
            && secret.chars().any(|c| c.is_ascii_uppercase()))
}

fn unmasked_url_password(captures: &Captures) -> Option<Range<usize>> {
    let value = captures.get(2)?;
    (value.as_str() != "[REDACTED:url-password]").then(|| value.range())
}

fn secret_key(key: &str) -> bool {
    let key = key.trim_matches(['\\', '"', '\'']);
    let last = key.rsplit(['_', '.', '-']).next().unwrap_or(key);
    // camelCase keys end at their last capital: `tokenEndpoint` describes, `apiKey` holds.
    let bytes = last.as_bytes();
    let last = (1..bytes.len())
        .rev()
        .find(|&i| bytes[i].is_ascii_uppercase() && bytes[i - 1].is_ascii_lowercase())
        .map_or(last, |i| &last[i..]);
    !(key.to_ascii_lowercase().contains("tokeniz")
        || METADATA.contains(&last.to_ascii_lowercase().as_str()))
}

// Values next to secret-sounding names are often code, types, references, URLs or usage numbers.
fn looks_secret(value: &str, separator: &str) -> bool {
    let quoted = value.trim_start_matches('\\').starts_with(['"', '\'']);
    let inner = value.trim_matches(['\\', '"', '\'']);
    if inner.chars().count() < 6
        || inner.starts_with(['[', '$', '%', '{', '<'])
        || inner.starts_with("http://")
        || inner.starts_with("https://")
        || inner
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '_'))
    {
        return false;
    }
    if quoted {
        return true;
    }
    let letters = inner.chars().all(|c| c.is_ascii_alphabetic());
    !(inner.contains(['(', ')', '<', '>', '{', '}', '[', ']'])
        || CODE_WORDS.contains(&inner.to_ascii_lowercase().as_str())
        // Identifiers and paths: `access_token`, `process.env.API_KEY`, `config::TOKEN`.
        || (inner
            .chars()
            .all(|c| c.is_ascii_alphabetic() || matches!(c, '_' | '.' | ':'))
            && inner.contains(['_', '.', ':']))
        // Type and function names: `AccessToken`, `getToken`.
        || (letters && inner.chars().skip(1).any(|c| c.is_ascii_uppercase()))
        // A plain lower-case word after a colon is prose or a label, not an assignment.
        || (letters && separator.contains(':') && inner.chars().all(|c| c.is_ascii_lowercase())))
}

fn signature_value(captures: &Captures) -> Option<Range<usize>> {
    let value = captures.get(2)?;
    (value.as_str() != "[REDACTED:secret-value]").then(|| value.range())
}

fn mask_literal(value: &str, separator: &str, cross_account: bool) -> bool {
    if cross_account {
        // In a cross-account packet even a short password or ordinary word may be private.
        !value
            .trim_start_matches(['\\', '"', '\''])
            .starts_with("[REDACTED:")
    } else {
        looks_secret(value, separator)
    }
}

fn argument_value(captures: &Captures, cross_account: bool) -> Option<Range<usize>> {
    let value = captures.get(2)?;
    mask_literal(value.as_str(), "=", cross_account).then(|| value.range())
}

fn assignment_value(captures: &Captures, cross_account: bool) -> Option<Range<usize>> {
    let value = captures.get(3)?;
    (secret_key(&captures[1]) && mask_literal(value.as_str(), &captures[2], cross_account))
        .then(|| value.range())
}

/// Masks text and counts what it masked, so a preview can say what was hidden.
#[derive(Default)]
pub struct Redactor {
    counts: Masked,
}
impl Redactor {
    fn count(&mut self, kind: &str) {
        *self.counts.entry(kind.into()).or_default() += 1;
    }
    pub fn mask(&mut self, text: &str) -> String {
        self.mask_range(text, 0..text.len())
    }

    /// A packet may move to another account. Mask personal addresses as well as credentials.
    pub(crate) fn mask_teleport(&mut self, text: &str) -> String {
        let text = self.mask_field(text, 0..text.len(), true);
        EMAIL
            .replace_all(&text, |_: &Captures| {
                self.count("email");
                "[REDACTED:email]"
            })
            .into_owned()
    }

    /// Match on the complete record. A chunk touching a secret gets its whole mask.
    pub(crate) fn mask_range(&mut self, text: &str, range: Range<usize>) -> String {
        self.mask_field(text, range, false)
    }

    fn mask_field(&mut self, text: &str, mut range: Range<usize>, cross_account: bool) -> String {
        let mut text = text.to_owned();
        for token in TOKENS.iter() {
            text = self.replace(text, &mut range, &token.regex, token.kind, |captures| {
                let secret = captures.get(2)?;
                if !cross_account && !plausible(token.kind, secret.as_str()) {
                    return None;
                }
                let mut span = secret.range();
                if token.kind == "bearer-token" {
                    span.start = span.end - secret.as_str().split_whitespace().next_back()?.len();
                }
                Some(span)
            });
        }
        text = self.replace(
            text,
            &mut range,
            &URL_PASSWORD,
            "url-password",
            unmasked_url_password,
        );
        text = self.replace(
            text,
            &mut range,
            &SAS_SIGNATURE,
            "secret-value",
            signature_value,
        );
        text = self.replace(text, &mut range, &ARGUMENT, "secret-value", |c| {
            argument_value(c, cross_account)
        });
        text = self.replace(text, &mut range, &ASSIGNMENT, "secret-value", |c| {
            assignment_value(c, cross_account)
        });
        if range == (0..text.len()) {
            text
        } else {
            text[range].to_owned()
        }
    }

    fn replace(
        &mut self,
        text: String,
        range: &mut Range<usize>,
        pattern: &Regex,
        kind: &str,
        sensitive_span: impl Fn(&Captures) -> Option<Range<usize>>,
    ) -> String {
        let original = range.clone();
        let mut output = String::new();
        let mut copied = 0;
        for captures in pattern.captures_iter(&text) {
            let Some(found) = sensitive_span(&captures) else {
                continue;
            };
            output.push_str(&text[copied..found.start]);
            let start = output.len();
            output.push_str(&format!("[REDACTED:{kind}]"));
            if original.start < found.end && found.start < original.end {
                self.count(kind);
            }
            // Map both original byte boundaries through this replacement for the next rule.
            if original.start >= found.end {
                range.start = output.len() + (original.start - found.end);
            } else if original.start > found.start {
                range.start = start;
            }
            if original.end > found.start {
                range.end = output.len() + original.end.saturating_sub(found.end);
            }
            copied = found.end;
        }
        if copied == 0 {
            return text;
        }
        output.push_str(&text[copied..]);
        output
    }
    pub fn total(&self) -> usize {
        self.counts.values().sum()
    }
    pub fn notice(&self) -> Option<String> {
        notice(&self.counts)
    }
    pub fn into_counts(self) -> Masked {
        self.counts
    }
}

pub fn merge(into: &mut Masked, from: &Masked) {
    for (kind, count) in from {
        *into.entry(kind.clone()).or_default() += count;
    }
}

pub fn notice(counts: &Masked) -> Option<String> {
    let mut counts = counts.iter().collect::<Vec<_>>();
    counts.sort_by_key(|(kind, count)| (std::cmp::Reverse(**count), label(kind)));
    (!counts.is_empty()).then(|| {
        format!(
            "Masked before sending: {}.",
            counts
                .iter()
                .map(|(kind, count)| format!("{} ×{count}", label(kind)))
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

/// The kind of any whole-token secret or URL password still present in an outbound request.
pub fn unmasked_secret(request: &str) -> Option<&'static str> {
    TOKENS
        .iter()
        .find(|token| {
            token
                .regex
                .captures_iter(request)
                .any(|captures| plausible(token.kind, &captures[2]))
        })
        .map(|token| token.kind)
        .or_else(|| {
            URL_PASSWORD
                .captures_iter(request)
                .any(|captures| unmasked_url_password(&captures).is_some())
                .then_some("url-password")
        })
}

pub(crate) fn outbound_secret(request: &str) -> Option<&'static str> {
    unmasked_secret(request).or_else(|| {
        (SAS_SIGNATURE
            .captures_iter(request)
            .any(|c| signature_value(&c).is_some())
            || ARGUMENT
                .captures_iter(request)
                .any(|c| argument_value(&c, false).is_some())
            || ASSIGNMENT
                .captures_iter(request)
                .any(|c| assignment_value(&c, false).is_some()))
        .then_some("secret-value")
    })
}

pub(crate) fn require_safe_request(request: &str) -> Result<(), Error> {
    if let Some(kind) = outbound_secret(request) {
        return Err(crate::extraction::error(format!(
            "A {} was found unmasked in the outgoing request; nothing was sent. Review the input again.",
            label(kind)
        )));
    }
    Ok(())
}

/// A frozen request must have been prepared with the current masking rules.
pub fn require_current(marker: &str) -> Result<(), Error> {
    if marker != VERSION {
        return Err(crate::extraction::error("This input predates the current secret masking rules, so nothing was sent. Review the input again before generating."));
    }
    Ok(())
}
