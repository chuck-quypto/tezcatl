# Privacy and storage

Tezcatl runs on your computer. It has no server, account or telemetry.

## What it reads

- Session logs from the session folders you choose in **Settings**, such as
  `~/.claude/projects`, `~/.codex/sessions`, `~/.gemini/antigravity-cli/brain`
  (plus Antigravity App and IDE `brain` folders) and `~/.pi/agent/sessions`. It only
  reads them; it never changes or deletes an agent's logs.
- GitHub data for the projects you choose to track, through the GitHub CLI you are
  already signed in to (`gh`). Tezcatl never reads its token.
- Optionally, [m-dash](https://github.com/chuck-quypto/m-dash)'s local usage
  database, for remaining allowance and observed request, token, and API-price
  totals by provider. Read-only.
- Codex's `config.toml` and `session_index.jsonl`, and Antigravity's
  `cache/conversation_metadata.json` beside its `brain` folder, for chat titles,
  workspace folders and model info. Read-only.
- The Markdown folder you open in **Notes**.
- On **Move / Teleport…**, local Git metadata in the selected session’s workspace and
  line statistics for eligible source and documentation paths. The packet masks recognised
  credentials and email addresses before preview or copy. Tool output bodies stay out of
  the packet. The clipboard changes only when you choose a copy action.

## What it stores

Everything is kept in one data folder, which survives updates. Uninstalling keeps it
(on Windows, unless you tick the uninstaller's option to delete application data).

| Platform | Folder |
| --- | --- |
| Windows | `%LOCALAPPDATA%\net.chuckdudley.tezcatl` |
| macOS | `~/Library/Application Support/net.chuckdudley.tezcatl` |
| Linux | `~/.local/share/net.chuckdudley.tezcatl` |

It holds the session index (excerpts of your sessions, so it is as sensitive as
the logs), generated summaries and handoffs, project status, reports and
`routing.toml`. Nothing is encrypted.

A few things live outside it, so deleting the data folder leaves them behind:

- In your Notes folder: notes you remove (in `.tezcatl-trash`), notes agents save with the
  MCP `record_note` tool (in `agent-notes`), and insights and handoffs you adopt.
- If you turned on running approved tasks, its schedule: a Task Scheduler task on
  Windows, a launchd agent on macOS or a systemd user timer on Linux. Run
  `tezcatl-cli dispatch schedule off` before deleting the folder.

Project plans are kept in the data folder. If you name a private GitHub repository
in `routing.toml` (`portfolio_repo`), they are also synced there, so they follow you
between computers.

## What leaves your computer

- **Generation:** when you ask for a summary, handoff, work package or lessons, or press
  **Continue**, Tezcatl sends the selected session excerpts to the Codex, Claude Code or
  Antigravity CLI you are signed in to, which sends them to OpenAI, Anthropic or Google under your
  subscription. Recognised secrets (API keys, tokens, private keys, passwords in
  URLs and similar) are masked first. The CLI runs with tool execution blocked and its
  output validated. Antigravity cannot turn off your own hooks and MCP servers for a run,
  so Tezcatl refuses Antigravity generation while `~/.gemini` configures any besides its own.
- **GitHub:** project status, and plans if you chose to sync them, go through `gh`.
- **Running approved tasks** (experimental, off by default): an approved task runs a coding
  agent in a fresh clone, which works under that agent's own terms, then Tezcatl
  pushes a branch and opens a draft pull request. The push can start the repository's CI
  before you review the change. Tezcatl refuses to push agent changes to CI files, but the
  CI still runs the agent's code, so keep secrets and deploy credentials out of
  pull-request and branch workflows in repositories you dispatch to.

Nothing else is sent anywhere.
