# Tezcatl

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/hero-dark.webp">
  <img src="docs/assets/hero-light.webp" alt="" width="1280" height="720">
</picture>

**Reflections of your Claude Code, Codex, Pi and Antigravity journeys, and a vision of what comes next.**

*Tezcatl* (TESS-kaht-l) is Nahuatl for "mirror". It is a desktop companion that
shows you what your Claude Code, Codex, Antigravity and Pi sessions did today,
where each GitHub project stands, and what to work on next, with which agent.

<p align="center">
  <img src="docs/assets/today.png" alt="Tezcatl's Today screen: a morning report, then each project's sessions with where they left off" width="900">
</p>

Tezcatl runs on your computer. It reads your agents' session logs, keeps its index
locally, and has no account, server or telemetry.

## What it does

- **Today:** every agent session that ran today, grouped by project, with what it
  did, whether it is still active, token and tool counts, and a one-click
  **Continue**.
- **Sessions:** a local, searchable index of all your Claude Code, Codex, Antigravity
  and Pi chats, with per-turn activity.
- **Handoffs and summaries:** generated from real chats by the Codex, Claude Code or
  Antigravity CLI you already sign in to, with secrets masked. You can preview the exact text before
  it is sent (one-click **Continue** sends it straight away), and nothing is written to
  your notes until you approve it.
- **Projects:** the GitHub repositories you choose to track, with pull requests,
  checks, issues and your sessions on each; one ranked next step per project with
  a suggested agent and a ready-to-paste prompt; and a short morning report.
- **Missions:** one board across projects and agent accounts: what needs you,
  carried-over next steps, project momentum, account headroom and spend (from
  [m-dash](https://github.com/chuck-quypto/m-dash) if you use it), where to run the
  next piece of work, and a printable weekly review.
- **Plans and decisions:** a goal, milestone and priority for each project, and a
  short list of the decisions only you can make. Plans stay on your computer unless
  you choose a private GitHub repository for them.
- **Lessons:** the problems that keep coming back across your chats, such as agents
  handing you blocked steps, grouped into patterns with their evidence, a root-cause
  session prompt, and a check after two weeks on whether your fix is holding.
- **For agents:** `tezcatl-cli` and an MCP server give coding agents the same
  index, and hooks point every new session at its project's latest handoff.
- **Antigravity:** sessions from the Antigravity CLI, App and IDE are indexed like the
  others, with activity, summaries and handoffs, headroom-aware suggestions and hooks.
- **Teleport:** continue a chat in another agent or account through a handoff, for
  example when one runs low on allowance.
- **Running approved tasks (experimental):** tasks you approve run unattended in a
  fresh clone and come back as draft pull requests. Off until you turn it on per project.

## Download

Installers are on the [Releases page](https://github.com/chuck-quypto/tezcatl/releases).
The [project page](https://chuckdudley.net/projects/tezcatl/) has an overview.

| Platform | Package | Notes |
| --- | --- | --- |
| Windows 10/11 x64 | Per-user NSIS setup `.exe` | Not Authenticode-signed; SmartScreen may warn on first run |
| macOS 12+ on Apple Silicon | Developer ID signed, notarized `.dmg` | Intel builds are not provided |
| Ubuntu 24.04+ x64 | `.deb` (beta) | Unsigned; puts `tezcatl-cli` on your `PATH` |

Each release lists SHA-256 checksums and GitHub build attestations; see
[verifying a download](RELEASING.md#verify-a-download).

You'll want at least one of [Claude Code](https://docs.anthropic.com/en/docs/claude-code),
[Codex](https://github.com/openai/codex), [Antigravity](https://antigravity.google/) or
[Pi](https://github.com/badlogic/pi-mono),
and the [GitHub CLI](https://cli.github.com/) signed in for Projects.

### Known issues in 0.5.0

- If Tezcatl reports that it couldn't read some files, its session index may be damaged.
  Use **Settings → Index maintenance** to rebuild it; your session logs, handoffs and
  reviews are kept ([#8](https://github.com/chuck-quypto/tezcatl/issues/8)).
- New installs suggest Codex first and leave Antigravity out of suggestions. Edit
  `harnesses` and `default` in [`routing.toml`](docs/USER_GUIDE.md#harness-choices-routingtoml)
  to match the agents you use ([#9](https://github.com/chuck-quypto/tezcatl/issues/9)).

Fixes are tracked in the [0.5.1 milestone](https://github.com/chuck-quypto/tezcatl/milestone/1).

## Quick start

1. Install and open Tezcatl.
2. Tezcatl finds the session folders of Claude Code, Codex, Antigravity and Pi on your computer
   and offers to use them. Choose **Use these folders**.
3. Open **Projects** and choose which of your GitHub repositories to track.
4. Let your agents use it too:

   ```sh
   claude mcp add --scope user tezcatl -- <CLI> mcp
   codex mcp add tezcatl -- <CLI> mcp
   ```

   where `<CLI>` is `"$env:LOCALAPPDATA\Tezcatl\tezcatl-cli.exe"` on Windows,
   `/Applications/Tezcatl.app/Contents/MacOS/tezcatl-cli` on macOS and `tezcatl-cli`
   on Linux. [Connect your agents](docs/USER_GUIDE.md#connect-your-agents) also adds
   the hooks plugin, the Pi extension and the Antigravity MCP entry and hooks.

The [user guide](docs/USER_GUIDE.md) covers every screen, the CLI, all MCP tools,
the Claude Code, Codex, Antigravity and Pi hooks, and `routing.toml`. Read
[privacy and storage](docs/PRIVACY.md) to see exactly what is read, stored and sent.

## Develop

Prerequisites: Node.js 24.15+, Rust 1.90+, and Xcode on macOS, the Microsoft C++
build tools and WebView2 on Windows, or the WebKitGTK development packages on Linux.
Rust process tests also need Python.

```sh
npm ci
npm run tauri -- dev
```

Check a change:

```sh
npm run typecheck && npm run lint && npm test && npm run build
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
```

Plain Cargo builds embed the built frontend, so run `npm run build` first. Tests
use disposable folders and synthetic sessions
([fixture notes](src-tauri/tests/fixtures/README.md)). See
[CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request.

## About the name

Tezcatl is the Nahuatl word for mirror; polished obsidian mirrors were made and
valued across Mesoamerica. The name is used with respect for the Nahua people and
their living language. Tezcatl uses no religious imagery: its icon is a plain
obsidian mirror holding mist.

## License

Tezcatl is licensed under the [Apache License 2.0](LICENSE); see [NOTICE](NOTICE)
and [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt). The name and icon are
covered by [TRADEMARKS.md](TRADEMARKS.md).

Tezcatl is an independent project. It is not affiliated with or endorsed by
Anthropic, OpenAI, Google, GitHub or the Pi project.
