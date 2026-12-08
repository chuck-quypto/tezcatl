# Sanitized session fixtures

These are tiny authored records with invented text, identifiers, paths and timestamps. They preserve observed installed record shapes; no personal transcript content or credentials are copied into Git.

`codex.jsonl` covers the installed rollout metadata, user/agent messages and tool-output forms. Event summaries and encrypted reasoning are excluded.

`claude.jsonl` covers Claude Code archives under `projects`: user string content, assistant text blocks, and user tool-result blocks containing strings or text arrays. A bounded schema-only inspection of 17 installed archives found version labels 2.1.33, 2.1.257, 2.1.286, 2.1.288 and 2.1.289. The fixture represents their common shapes, including UUID/parent UUID, session, cwd, timestamp, Git branch and sidechain metadata. These version labels are observations, not a universal format compatibility claim.

Claude text and tool-result text are searchable. Thinking, images, tool invocations, attachments, progress and known control/history records are excluded; unknown record/block shapes and invalid text blocks produce scan diagnostics while supported text in the same record remains available. Unknown additional metadata fields are retained only in the source. Malformed JSON, oversized and unfinished records use the shared scanner's visible handling. The viewer shows the selected Claude record with parent/sidechain labels; it omits neighboring records rather than joining alternate paths. No Claude process or recorded tool is launched.

The native picker suggests `CLAUDE_CONFIG_DIR/projects`, or `%USERPROFILE%/.claude/projects`, and permits an explicit custom folder. See the [official Claude transcript storage documentation](https://code.claude.com/docs/en/sessions#where-transcripts-are-stored). Enabling a folder authorizes read-only scans, never source writes. Previously skipped records can be rescanned with **Rebuild session index**; review/adoption storage is separate.

`pi.jsonl` covers installed Pi session format **v3**: user/assistant/tool-result text, extension custom-message text, non-text model/thinking entries between messages, and a fork with two children of one root. Schema-only inspection found three v3 archives; installed `@earendil-works/pi-coding-agent` is 0.87.1. The installed package's [session format source](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/src/core/session-manager.ts) documents the header and parent links. Legacy v1/v2 and unknown header versions are diagnosed rather than migrated. The authored optional parent-session path remains a label and is never followed automatically.

Pi context follows only the selected entry's original archive parent chain, crossing non-text entries without rendering them. It returns at most nine text excerpts and walks at most 128 entries. Missing, duplicate, cyclic or forward parents stop context with a warning; sibling branches are never joined. Fingerprints of traversed non-text parents are checked too. Compaction summaries/context edits remain inert metadata: this is original archive evidence, not reconstruction of model-visible context or replay of tools. Thinking/images/tool calls, known control/history records and extension state are excluded. Unknown roles/content/entry shapes are reported. Linear continuations and branched sessions share incremental, cancellation, restart, replacement/deletion and source-disable checks.

The Pi picker suggests `PI_CODING_AGENT_DIR/sessions`, or `%USERPROFILE%/.pi/agent/sessions`, with custom selection supported. It does not launch Pi.

