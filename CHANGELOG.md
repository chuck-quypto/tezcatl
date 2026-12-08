# Changelog

Notable changes to Tezcatl. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.5.0-rc.3] - 2026-12-08

Third release candidate for 0.5.0. Session folders chosen before an upgrade are read again
when a newer folder was added after it; in rc.2 they stopped indexing.

## [0.5.0-rc.2] - 2026-12-08

Second release candidate for 0.5.0. It fixes saving notes on Windows, which failed in
rc.1, and gives Windows PowerShell checks longer to start.

## [0.5.0-rc.1] - 2026-12-08

Release candidate for 0.5.0, to check the installers on Windows, macOS and Ubuntu
before the release. It has the same changes as 0.5.0 below.

## [0.5.0] - 2026-12-09

Reflections of your Claude Code, Codex and Pi journeys, and a vision of what comes next.

First public release, for Windows x64 and Apple Silicon macOS, with a beta package for
Ubuntu 24.04 x64.

### Added
- **Today:** what each day's Claude Code, Codex and Pi sessions did, with token
  and tool counts, a summary first and one next action per chat.
- **Sessions:** a local, searchable index of every enabled agent's sessions,
  refreshed as they change.
- Reviewed summaries, handoffs and work packages generated from
  real chats by the Codex or Claude Code CLI you are signed in to, with secrets
  masked before anything leaves your computer.
- **Projects:** the GitHub repositories you choose to track, with pull requests,
  checks, issues, recent work and your sessions on each, and a ranked next step
  per project with a suggested agent.
- A morning portfolio report, project plans and the decisions only you can make.
  Plans stay on your computer unless you name a private GitHub repository for them.
- `tezcatl-cli` and an MCP server with the same index for coding agents, plus
  Claude Code, Codex and Pi hooks that point new sessions at the latest handoff.
  The Pi extension ships with the app.
- **Missions:** one board for where your work stands across projects and agent
  accounts: what needs attention, carried-over next steps, project momentum, account
  headroom and spend from m-dash, where to run the next piece of work, a route
  simulator, search across past sessions, handoffs and lessons, and a printable weekly
  review. **Session Teleport** continues a chat in another agent or account.
- First launch finds your agents' session folders and offers to use them.
- **Notes:** a plain Markdown folder with editor, preview, search and wiki-links.
- **Lessons:** recurring problems found across your chats on this computer, grouped
  into patterns and ranked by what they cost you, each with its evidence, a suggested
  kind of fix and a root-cause session prompt. Adopted fixes are watched, and a fix
  that is not holding points to a stronger one.

### Experimental
- **Antigravity:** session indexing, activity, headroom routing, hooks, generation runner, and supervised dispatch: discovers and indexes read-only Antigravity CLI, App, and IDE `transcript.jsonl` logs (with titles, workspace paths, and internal-run classification from `conversation_metadata.json`), reports per-turn tokens, models, and tool calls in Today and Sessions, accepts Antigravity main chats as input for summaries, handoffs, development packages, and lessons, reads Antigravity headroom from m-dash for project routing, adds `tezcatl-cli hook antigravity-session-start` / `antigravity-stop` plus `plugins/tezcatl/antigravity/hooks.json`, and supports restricted `agy` structured generation (with workspace `PreToolUse` tool-blocking hook and stream validation) and supervised dispatch.
- Running approved tasks: approved work runs unattended in a fresh clone and
  comes back as a draft pull request. Off until you enable it per project.

### Security
- Restricted Antigravity generation refuses to start while `~/.gemini` configures hooks or MCP servers other than Tezcatl's own, since Antigravity cannot turn them off for a run. A hook or server counts as Tezcatl's only when it runs the `tezcatl-cli` installed with Tezcatl, not merely a program with that name.
- Notes and session logs with other hard links are no longer read, and notes over 16 MiB (or past 512 MiB of indexed note text) are skipped with a diagnostic.
- The session-start hook pointer no longer repeats the model-written handoff title; agents read the handoff through the `latest_handoff` MCP tool.
- Unattended dispatch only takes its authority from a portfolio repository the signed-in account owns with no other collaborators, and refuses to push agent changes to CI or automation files (`.github/`, `.gitlab-ci.yml`, `Jenkinsfile` and similar).

### Notes
- Windows installers are not Authenticode-signed, and the Ubuntu package is not
  signed. Releases include SHA-256 checksums and GitHub build attestations instead.
- No automatic updater. Quit Tezcatl before installing a newer version; the data
  folder is kept.

[Unreleased]: https://github.com/chuck-quypto/tezcatl/compare/v0.5.0...HEAD
[0.5.0-rc.3]: https://github.com/chuck-quypto/tezcatl/releases/tag/v0.5.0-rc.3
[0.5.0-rc.2]: https://github.com/chuck-quypto/tezcatl/releases/tag/v0.5.0-rc.2
[0.5.0-rc.1]: https://github.com/chuck-quypto/tezcatl/releases/tag/v0.5.0-rc.1
[0.5.0]: https://github.com/chuck-quypto/tezcatl/releases/tag/v0.5.0
