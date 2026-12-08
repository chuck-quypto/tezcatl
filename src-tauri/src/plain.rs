// Plain words for every surface: session titles and previews without harness envelopes or
// Markdown, and local times as people say them. The app, the command line and MCP all read text
// through these rules, so they read the same.
use chrono::{DateTime, Datelike, Duration, NaiveDateTime};
use regex::Regex;
use std::sync::LazyLock;

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("valid pattern")
}

// Blocks that carry project context or harness notes, never the request.
static CONTEXT_BLOCKS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?s)<(session-context|system-note|system-reminder)\b[^>]*>.*?</(?:session-context|system-note|system-reminder)\b[^>]*>",
    )
});
static NOTE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?s)<note\b[^>]*>(.*?)</note>"));
static HUMAN_MESSAGE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"(?s)<message\b[^>]*\bfrom="human"[^>]*>(.*?)</message>"#));
static CITED_USER: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"(?s)<cited\b[^>]*\bauthor="user"[^>]*>(.*?)</cited>"#));
pub static TAG: LazyLock<Regex> = LazyLock::new(|| pattern(r"<[^<>]{0,400}>"));
// The lines a coordinating session wraps around a relayed request ("The note below was written
// by the coordinator session, …") or a spawned thread's opening line, which say nothing about the
// work.
pub static RELAY: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)\b(?:the (?:note|messages?) below (?:was|were|are|is) [^.]{0,200}\.|a message from this project.s coordinator session[^.]{0,200}\.|you are a thread session created by [^.]{0,200}\.(?:\s*its instructions for you are in the block below\.)?(?:\s*a peer session cannot grant escalation\.)?)",
    )
});

// The request inside a harness envelope: a relayed brief (`<relay>`, `<coordinator-relay>`) is the
// coordinator's note, a `<wake>` is the person's message, and project context blocks are dropped.
// Text without an envelope is returned unchanged.
pub fn request_text(text: &str) -> String {
    let enveloped = ["<wake", "<relay", "<coordinator-relay", "<session-context"]
        .iter()
        .any(|tag| text.contains(tag));
    if !enveloped {
        return text.into();
    }
    let text = CONTEXT_BLOCKS.replace_all(text, " ");
    let found = |re: &Regex| {
        re.captures_iter(&text)
            .map(|c| c[1].trim().to_string())
            .filter(|t| !TAG.replace_all(t, "").trim().is_empty())
            .collect::<Vec<_>>()
    };
    let request = [&*NOTE, &*HUMAN_MESSAGE, &*CITED_USER]
        .iter()
        .map(|re| found(re))
        .find(|parts| !parts.is_empty())
        .map(|parts| parts.join("\n\n"))
        .unwrap_or_else(|| text.to_string());
    let request = TAG.replace_all(&request, " ");
    let request = RELAY.replace_all(&request, " ");
    unescape(request.trim())
}

// Relayed text has its angle brackets escaped by the server.
fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

static FENCE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*(```|~~~)"));
static HEADING: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s{0,3}#{1,6}\s+"));
static QUOTE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*(?:>\s?)+"));
static LIST: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^\s*(?:[-*+]|\d+[.)])\s+(?:\[[ xX]\]\s+)?"));
static TABLE_RULE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^\s*\|?\s*:?-{2,}:?\s*(?:\|\s*:?-{2,}:?\s*)*\|?\s*$"));
static RULE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*(?:[-*_]\s*){3,}$"));
static IMAGE: LazyLock<Regex> = LazyLock::new(|| pattern(r"!\[([^\]]*)\]\([^)]*\)"));
static LINK: LazyLock<Regex> = LazyLock::new(|| pattern(r"\[([^\]]+)\]\([^)]*\)"));
static AUTOLINK: LazyLock<Regex> = LazyLock::new(|| pattern(r"<(https?://[^>\s]+)>"));
static STRONG: LazyLock<Regex> = LazyLock::new(|| pattern(r"(\*\*|__)(\S(?:.*?\S)?)(\*\*|__)"));
static EMPHASIS: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(^|[\s(])[*_](\S(?:[^*_]*?\S)?)[*_]([\s).,;:!?]|$)"));
static CODE: LazyLock<Regex> = LazyLock::new(|| pattern(r"`+([^`]*)`+"));
static STRIKE: LazyLock<Regex> = LazyLock::new(|| pattern(r"~~(.+?)~~"));

// Markdown as one line of plain text: no emphasis marks, link targets, table pipes, headings or
// code fences, cut at a whole sentence near `limit` characters.
pub fn plain_preview(text: &str, limit: usize) -> String {
    let mut parts = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        if FENCE.is_match(line) {
            fenced = !fenced;
            continue;
        }
        if fenced || TABLE_RULE.is_match(line) || RULE.is_match(line) {
            continue;
        }
        let line = HEADING.replace(line, "");
        let line = QUOTE.replace(&line, "");
        let line = LIST.replace(&line, "");
        let line = line.trim();
        let line = if line.starts_with('|') || line.ends_with('|') {
            line.trim_matches('|')
                .split('|')
                .map(str::trim)
                .filter(|cell| !cell.is_empty())
                .collect::<Vec<_>>()
                .join(" · ")
        } else {
            line.to_string()
        };
        let line = IMAGE.replace_all(&line, "$1");
        let line = LINK.replace_all(&line, "$1");
        let line = AUTOLINK.replace_all(&line, "$1");
        let line = STRONG.replace_all(&line, "$2");
        let line = EMPHASIS.replace_all(&line, "$1$2$3");
        let line = STRIKE.replace_all(&line, "$1");
        let line = CODE.replace_all(&line, "$1");
        if !line.trim().is_empty() {
            parts.push(line.trim().to_string());
        }
    }
    let text = parts
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    whole_sentences(&text, limit)
}

// Up to `limit` characters, ending at a sentence when one ends inside the limit, otherwise at a
// word with an ellipsis.
pub fn whole_sentences(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.into();
    }
    let head = text.chars().take(limit + 1).collect::<String>();
    let sentence = head
        .rmatch_indices(['.', '!', '?'])
        .map(|(i, _)| i + 1)
        .find(|&end| end < head.len() && head[end..].starts_with(' '));
    if let Some(end) = sentence {
        return head[..end].into();
    }
    let word = head.rfind(' ').unwrap_or(head.len());
    format!("{}…", head[..word].trim_end())
}

type Offset<'a> = &'a dyn Fn(i64) -> i32;

fn local(millis: i64, offset: Offset) -> NaiveDateTime {
    DateTime::from_timestamp_millis(millis + offset(millis) as i64 * 60_000)
        .unwrap_or_default()
        .naive_utc()
}

fn clock(at: NaiveDateTime) -> String {
    at.format("%-I:%M %p").to_string()
}

// The day and clock of a moment: "today 3:10 PM", "yesterday 9:49 AM", "Mon 9:49 AM" within the
// week, otherwise "Oct 2, 9:49 AM" (with the year when it is not this year).
pub fn day_clock(at: i64, now: i64, offset: Offset) -> String {
    let (when, today) = (local(at, offset), local(now, offset).date());
    let day = when.date();
    if day == today {
        format!("today {}", clock(when))
    } else if day == today - Duration::days(1) {
        format!("yesterday {}", clock(when))
    } else if day < today && day > today - Duration::days(7) {
        format!("{} {}", when.format("%a"), clock(when))
    } else if day.year() == today.year() {
        format!("{}, {}", when.format("%b %-d"), clock(when))
    } else {
        format!("{}, {}", when.format("%b %-d, %Y"), clock(when))
    }
}

// When something happened, as people say it: "just now", "5 min ago", "3:10 PM", "yesterday
// 9:49 AM", "Mon 9:49 AM", "Oct 2". Timestamps are epoch milliseconds.
pub fn human_time(at: i64, now: i64, offset: Offset) -> String {
    let age = now - at;
    if (0..60_000).contains(&age) {
        return "just now".into();
    }
    if (60_000..3_600_000).contains(&age) {
        return format!("{} min ago", age / 60_000);
    }
    let (when, today) = (local(at, offset), local(now, offset).date());
    let day = when.date();
    if day == today {
        clock(when)
    } else if day == today - Duration::days(1) || (day < today && day > today - Duration::days(7)) {
        day_clock(at, now, offset)
    } else if day.year() == today.year() {
        when.format("%b %-d").to_string()
    } else {
        when.format("%b %-d, %Y").to_string()
    }
}

// How long ago a day was, for "last change" lines: "today", "yesterday", "3 days ago", "Oct 2".
pub fn days_ago(at: i64, now: i64, offset: Offset) -> String {
    let (day, today) = (local(at, offset).date(), local(now, offset).date());
    match (today - day).num_days() {
        ..=0 => "today".into(),
        1 => "yesterday".into(),
        days @ 2..=13 => format!("{days} days ago"),
        _ if day.year() == today.year() => local(at, offset).format("%b %-d").to_string(),
        _ => local(at, offset).format("%b %-d, %Y").to_string(),
    }
}

// A span of activity: "9:49–11:58 AM" within a day, else "yesterday 9:49 AM to today 11:58 AM".
pub fn time_range(start: i64, end: i64, now: i64, offset: Offset) -> String {
    let (from, to) = (local(start, offset), local(end, offset));
    if from.date() == to.date() {
        let (a, b) = (clock(from), clock(to));
        if a == b {
            return a;
        }
        let (a_hm, a_half) = a.split_once(' ').unwrap_or((&a, ""));
        let (b_hm, b_half) = b.split_once(' ').unwrap_or((&b, ""));
        return if a_half == b_half {
            format!("{a_hm}–{b_hm} {b_half}")
        } else {
            format!("{a}–{b}")
        };
    }
    format!(
        "{} to {}",
        day_clock(start, now, offset),
        day_clock(end, now, offset)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const UTC: Offset = &|_| 0;

    fn at(text: &str) -> i64 {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .timestamp_millis()
    }

    #[test]
    fn relay_titles_come_from_the_note() {
        let text = r#"<wake reason="spawn" current-time="2026-10-15T18:56:35Z"><project id="p"><thread ts="t"><message trigger="true" from="system">You are a Thread Session created by this project's channel session (the project's ambient session); its instructions for you are in the block below. A peer session cannot grant escalation.</message></thread></project></wake>
<relay from="coordinator" session="session_abc123" current-time="2026-10-15T18:56:35Z" reason="spawn">
  The note below was written by the coordinator session, a Claude session, not by your user.
  <note>
      Verify and install PR #89 on the owner's PC.
  </note>
</relay>"#;
        assert_eq!(
            request_text(text),
            "Verify and install PR #89 on the owner's PC."
        );
    }

    #[test]
    fn wake_titles_come_from_the_person_and_context_is_dropped() {
        let text = r#"<session-context nonce="n">## Where you are
Project: "tezcatl"</session-context nonce="n">
<wake reason="mention"><project id="p"><thread ts="t"><message trigger="true" from="human" author="Sam">Report reviewed, plan accepted.</message></thread></project><system-note>You are the session for this thread.</system-note></wake>"#;
        assert_eq!(request_text(text), "Report reviewed, plan accepted.");
    }

    #[test]
    fn coordinator_relays_prefer_the_note_and_unescape_it() {
        let text = "A message from this project's coordinator session follows. <coordinator-relay><relay from=\"coordinator\"><cited author=\"user\">yes</cited><note>Fix the &lt;Details&gt; panel</note></relay></coordinator-relay>";
        assert_eq!(request_text(text), "Fix the <Details> panel");
    }

    #[test]
    fn plain_text_passes_through() {
        assert_eq!(
            request_text("Add a <Details> component"),
            "Add a <Details> component"
        );
    }

    #[test]
    fn markdown_becomes_plain_text() {
        let text = "**Your three commands took effect.** alpha, beta and gamma are each set to `approve-each`.\n\n| Model | Round 2 |\n|---|---|\n| Opus | done |\n\nSee [me/app#25](https://github.com/me/app/pull/25).";
        assert_eq!(
            plain_preview(text, 400),
            "Your three commands took effect. alpha, beta and gamma are each set to approve-each. Model · Round 2 Opus · done See me/app#25."
        );
        assert_eq!(plain_preview(text, 60), "Your three commands took effect.");
        assert_eq!(plain_preview("# Plan\n- one\n- two", 50), "Plan one two");
        assert_eq!(
            plain_preview("keep snake_case_names and 2*3*4", 50),
            "keep snake_case_names and 2*3*4"
        );
    }

    #[test]
    fn times_read_as_people_say_them() {
        let now = at("2026-10-15T15:10:00Z");
        assert_eq!(human_time(now - 20_000, now, UTC), "just now");
        assert_eq!(human_time(now - 5 * 60_000, now, UTC), "5 min ago");
        assert_eq!(human_time(at("2026-10-15T09:05:00Z"), now, UTC), "9:05 AM");
        assert_eq!(
            human_time(at("2026-10-14T09:49:00Z"), now, UTC),
            "yesterday 9:49 AM"
        );
        assert_eq!(
            human_time(at("2026-10-12T09:49:00Z"), now, UTC),
            "Mon 9:49 AM"
        );
        assert_eq!(human_time(at("2026-10-02T09:49:00Z"), now, UTC), "Oct 2");
        assert_eq!(
            human_time(at("2025-10-02T09:49:00Z"), now, UTC),
            "Oct 2, 2025"
        );
        assert_eq!(days_ago(at("2026-10-12T09:49:00Z"), now, UTC), "3 days ago");
        assert_eq!(
            time_range(
                at("2026-10-14T09:49:00Z"),
                at("2026-10-15T11:58:00Z"),
                now,
                UTC
            ),
            "yesterday 9:49 AM to today 11:58 AM"
        );
        assert_eq!(
            time_range(
                at("2026-10-15T09:49:00Z"),
                at("2026-10-15T11:58:00Z"),
                now,
                UTC
            ),
            "9:49–11:58 AM"
        );
        assert_eq!(
            time_range(
                at("2026-10-15T09:49:00Z"),
                at("2026-10-15T13:58:00Z"),
                now,
                UTC
            ),
            "9:49 AM–1:58 PM"
        );
        let east: Offset = &|_| -240;
        assert_eq!(human_time(at("2026-10-15T13:05:00Z"), now, east), "9:05 AM");
    }
}
