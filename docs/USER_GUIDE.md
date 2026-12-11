# Tezcatl user guide

*Reflections of your Claude Code, Codex, Pi and Antigravity journeys, and a vision of what comes next.*

Everything Tezcatl does, screen by screen, and how coding agents use it. For a short
overview, see the [README](../README.md). To see exactly what is read, stored and sent, see
[privacy and storage](PRIVACY.md).

- [Install](#install): [Windows](#windows), [macOS](#macos), [Linux (beta)](#linux-beta),
  [connect your agents](#connect-your-agents)
- [Today](#today)
- [Sessions](#sessions)
- [Summaries, handoffs and work packages](#summaries-handoffs-and-work-packages)
- [Projects](#projects)
- [Missions](#missions)
- [Notes](#notes)
- [Settings](#settings)
- [For agents: CLI, MCP and hooks](#for-agents-cli-mcp-and-hooks)
- [Build from source](#build-from-source)

## Install

Installers are on the [Releases page](https://github.com/chuck-quypto/tezcatl/releases).
Upgrading from Blackglass, Tezcatl's earlier name? See
[Moving from Blackglass](migrating-from-blackglass.md).

Where things live:

| | App and CLI | Data |
| --- | --- | --- |
| Windows | `%LOCALAPPDATA%\Tezcatl\` | `%LOCALAPPDATA%\net.chuckdudley.tezcatl` |
| macOS | `/Applications/Tezcatl.app` | `~/Library/Application Support/net.chuckdudley.tezcatl` |
| Linux | `/usr/bin/tezcatl`, `/usr/bin/tezcatl-cli` | `~/.local/share/net.chuckdudley.tezcatl` |

The data folder holds your session folder list, the session index, saved handoffs and
summaries, plans and `routing.toml`. It survives updates. Uninstalling keeps it too (on
Windows, unless you tick the uninstaller's option to delete application data). See
[privacy and storage](PRIVACY.md) for what is kept elsewhere.

### Windows

Run `Tezcatl_<version>_x64-setup.exe`. It installs for the current user, with no
administrator prompt, at `%LOCALAPPDATA%\Tezcatl\`: `tezcatl.exe` (the app) and
`tezcatl-cli.exe` (the CLI and MCP server). It needs WebView2, which Windows 10 and 11
normally include. The installer is not Authenticode-signed, so SmartScreen may warn the
first time: choose **More info**, then **Run anyway**.

Updating while agents run is safe. Agents keep `tezcatl-cli.exe mcp` running, which locks
the file, so the installer renames the running copy to `tezcatl-cli.replaced-*.exe` and
installs the new one beside it. Agents use the new CLI once their sessions restart, and the
next install or the uninstaller removes the old copies.

### macOS

Requires macOS 12 or later on Apple Silicon. Open the DMG and drag **Tezcatl.app** to
**Applications**. It is signed with a Developer ID and notarized by Apple. The CLI is inside
the app at `/Applications/Tezcatl.app/Contents/MacOS/tezcatl-cli`.

Quit Tezcatl before replacing it, then restart your agents so their MCP servers use the new
CLI.

### Linux (beta)

The Ubuntu package is a beta: it is built and installed on Ubuntu 24.04 in CI on every
release, but it is not signed and has seen less everyday use than the Windows and Mac
builds. It needs x86-64 Ubuntu 24.04 or later, or a Debian-based distribution of the same
age with WebKitGTK 4.1.

```sh
sudo apt install ./Tezcatl_<version>_amd64.deb
```

That installs the app (open it from your applications menu, or run `tezcatl`) and puts
`tezcatl-cli` on your `PATH`. Remove it with `sudo apt remove tezcatl`; your data folder is
kept. Other distributions can [build from source](#build-from-source).

### Connect your agents

Tezcatl works on its own, but agents can use it too. Do these once per computer.

**1. Register the MCP server** with each harness you use. The CLI path depends on your
platform:

| Platform | CLI |
| --- | --- |
| Windows (PowerShell) | `"$env:LOCALAPPDATA\Tezcatl\tezcatl-cli.exe"` |
| macOS | `/Applications/Tezcatl.app/Contents/MacOS/tezcatl-cli` |
| Linux | `tezcatl-cli` |

```sh
claude mcp add --scope user tezcatl -- <CLI> mcp
codex mcp add tezcatl -- <CLI> mcp
pi mcp add tezcatl -- <CLI> mcp
```

For Antigravity (CLI, App and IDE), add a `tezcatl` stdio entry in `~/.gemini/config/mcp_config.json` pointing to `<CLI>` with `args: ["mcp"]`, and add the `SessionStart` / `Stop` hooks from `plugins/tezcatl/antigravity/hooks.json` to `~/.gemini/config/hooks.json` (using `<CLI> hook antigravity-session-start` and `<CLI> hook antigravity-stop`). Restricted Antigravity generation runs only while these are the sole hooks and MCP servers there, and counts them as Tezcatl's only when `<CLI>` is the installed `tezcatl-cli`: its full path as one word or in double quotes, or a bare name that your `PATH` finds it under first.

**2. Install the plugin** for Claude Code and Codex. It adds two hooks: when a session
starts, a one-line pointer to the project's latest handoff; when it ends (in Codex, at the
end of each turn), a background refresh of the index.

```sh
claude plugin marketplace add chuck-quypto/tezcatl
claude plugin install tezcatl@tezcatl --scope user
```

Codex reads the marketplace from a clone of this repository:

```sh
git clone https://github.com/chuck-quypto/tezcatl
codex plugin marketplace add /path/to/tezcatl
codex plugin add tezcatl@tezcatl
```

Codex then asks you to trust each hook once: run `/hooks` in an interactive session. It
asks again when a new version changes a hook.

**3. Add the Pi extension.** It does the same two things for Pi. The installer puts it next
to the app:

| Platform | Pi extension |
| --- | --- |
| Windows | `%LOCALAPPDATA%\Tezcatl\pi\tezcatl.ts` |
| macOS | `/Applications/Tezcatl.app/Contents/Resources/pi/tezcatl.ts` |
| Linux | `/usr/lib/Tezcatl/pi/tezcatl.ts` |

Add that path to `extensions` in `~/.pi/agent/settings.json`. It takes effect in the next
Pi session. A refresh only indexes Pi chats when Pi's session folder is one of Tezcatl's
session folders.

## Today

Today is the start screen. The first time you open Tezcatl, it looks for the session
folders of Claude Code, Codex, Antigravity and Pi on this computer and offers to use them; **Choose
folders…** lets you pick others. You can change them later in [Settings](#settings).

Today lists every session that started or was active in the period, grouped by project.
Worktrees are grouped with their repository. Each session shows:

- its time span, and whether it is active now or new since you last looked
- token and tool-call counts (Codex, Claude Code and Antigravity main chats)
- its last assistant message, quoted rather than summarized
- its saved summary, if you made one, marked when the chat has continued since

Choose Today, Yesterday, Last 24 hours, Last 7 days, or a chosen day. **Last 7 days** covers
today and the previous six local calendar days. Use **Repository** and **Harness** to narrow
the list. **Copy work digest** copies the selected period and filters as Markdown with
credentials and email addresses masked. Background runs and subagents contribute to the
project counts.

In the weekly or filtered view, use **Read** to inspect a session or **Move / Teleport…**
to prepare a continuation preview. The unfiltered day views also offer **Continue in a new
session** for supported harnesses. When Projects is set up, a **This morning** card at the
top of Today shows the morning report.

## Sessions

Sessions browses your main chats by date, title, project or text. A chat has three views:

- **Read conversation** shows the indexed text.
- **Activity** (Codex, Claude Code and Antigravity) shows per-turn tokens, timing, models and tool calls.
- **Search passages** searches every indexed passage. Selected passages can become a
  handoff, or a reviewed note through **Insights**.

Choose **Move / Teleport…** on Today or in a session overview to continue a Claude Code,
Codex, Pi or Antigravity chat under another account or tool. Select the destination and
optionally label the account. Review the masked prompt, choose **Copy teleport prompt**,
and paste it into a fresh chat signed in to that account. **Copy launch command** copies a
shell preview for opening the destination. You control when it runs.

Teleport works locally. It includes the six most recent user goals and assistant replies
on the selected branch, up to ten tool actions with their recorded outcomes, and any linked
project plan and pending owner decisions. **Refresh preview** picks up complete new turns
and current Git changes. Git lists up to 40 modified or staged paths and 40 untracked paths.
The working-tree list uses file metadata, so a timestamp-only change can appear. Line
statistics cover eligible tracked source and documentation files.

## Summaries, handoffs and work packages

Tezcatl can write these from your Codex or Claude Code main chats, using a CLI you already
sign in to:

- **Summary** (one chat): what happened, where it stands, and the next step. Today shows the
  latest one until you reject it.
- **Handoff** (one to five chats): objective, current state, decisions, constraints,
  unresolved work and next action, ready to paste into a new chat.
- **Work package** (one to five chats): turns a plan you agreed in a chat into
  instructions for the next one.

Manual handoffs from selected passages work without a model.

Every run works the same way:

1. **Review the input.** The preview shows the exact text that will be sent. Likely secrets
   are masked as `[REDACTED:kind]` and counted. Masking is pattern matching, not a guarantee,
   so read the preview before sending. A request is capped at 384 KiB. A Claude Code chat
   contributes only its current branch; rewound branches, sidechains and compaction
   summaries are left out and counted.
2. **Choose a runner.** Codex (`codex` 0.153.4 or newer, signed in with ChatGPT), Claude
   Code (`claude` 2.1.289 or newer, signed in with a Claude subscription) or Antigravity
   (`agy` 1.5.0 or newer, signed in with Google AI). API keys are not
   supported. Before each run, Tezcatl checks that the CLI still accepts every option it
   passes. An older or unrecognized version can be accepted with **Use this Codex version
   anyway** (or Claude Code); the choice is remembered for that exact version.
3. **Generate.** Each runner is locked down: Codex runs in a read-only sandbox that ignores
   your config and project instructions; Claude Code gets no tools beyond structured
   output. Neither gets MCP servers, hooks or memory. Every quote in the result must appear
   word for word in the input, or nothing is saved.
4. **Review and approve.** Results are kept on this computer with the runner and model that
   made them. A summary shows on Today straight away until you reject it; handoffs, work
   packages and lessons stay drafts, and nothing goes into your notes until you approve it.
   One-click **Continue** skips the preview and sends the chat straight away.

Tezcatl finds the runners on your `PATH` and in the usual install folders, including
`~/.local/bin`, `~/.npm-global/bin` and `/usr/local/bin` (and Homebrew and the Codex app on
macOS), so they are found even when the app is opened from a desktop menu.

### Lessons

**Lessons** (in Sessions) finds the problems that keep coming back, so you can fix them once
at the root instead of correcting an agent again and again.

- **Finding them.** Tezcatl looks through the last 60 days of your main chats for moments
  where you pushed back, repeated an instruction, asked to undo something or checked on
  stalled work, and for moments where an agent handed you a step to do yourself, such as
  approving a prompt or running a command. This runs on your computer and sends nothing.
- **Patterns.** These moments are grouped by what they are about, for example *agents hand
  blocked steps back to you* or *work drifts outside what you asked*. A pattern appears once
  it shows up in two chats or on two days, and patterns are ranked by what they cost you:
  how often, across how many projects, and how often work waited on you. Each pattern lists
  its evidence, and **Open source passage** shows the moment in its chat.
- **Fixing the cause.** Each pattern suggests a kind of fix: a written rule, a root-cause
  session, a setting or tool change, or a decision only you can make. **Copy root-cause
  session prompt** gives you an opening prompt, with the evidence, for a session that works
  out the cause with you before anything is changed.
- **Making it stick.** When you have made a change, choose **I adopted a fix** and say what
  kind it was. Tezcatl keeps counting the pattern and, after two weeks, tells you whether the
  fix is working, partly working or not working. A fix that is not holding points you to the
  next, stronger kind of fix rather than another wording of the same one, and the fixes
  already tried stay listed with how they did.
- You can also **Snooze a week**, mark a pattern **Won't fix**, or **Reopen** it.

**Look closer at chosen chats** (under Lessons) still asks the Codex or Claude Code CLI to
read two to five chats from one project and propose wording for recurring corrections, with
quotes from at least two chats behind each one.

## Projects

Projects follows the GitHub repositories you choose, using the
[GitHub CLI](https://cli.github.com/) you are signed in to (`gh auth login`).

### Choose projects

The first time, Projects lists your repositories as a checklist. The ones you leave
unchecked are set aside. Later checks ask only about repositories that are new since, and
never about archived ones. Under **Manage projects** you can stop tracking a project, track
a set-aside one, or add another owner's repository by `owner/name`. The list is checked
again when it is more than six hours old, or on **Check GitHub now**.

### The board

Projects are grouped by tier: **Focus** (at most three), **Active**, **Maintain**,
**Parked** and **Done**. Each card shows the project's health, its current milestone and
progress, the suggested next step, and when it last moved.

**Needs you** at the top lists what only you can settle: failing checks and merge
conflicts, tasks waiting for approval, decisions (each with a recommended answer), changes
to a plan proposed from your chats, and projects with no plan yet. Most take one tap; an
answered decision stays quiet for a week.

### A project's page

Open a card to see four tabs:

- **Overview:** open pull requests with checks, reviews and conflicts; ready issues; recent
  merges; and a link to GitHub.
- **Work:** the suggested next step with a ready-to-paste prompt, and tasks.
- **Plan:** your intent for the project (see below).
- **Activity:** your recent sessions on it, recent merges, and its plan or handoff document.

GitHub answers are kept for 15 minutes; **Refresh** asks again.

### Plans

A plan records what you want from a project:

- its tier and end goal
- what "done" looks like
- the current milestone, its done-when list and target date
- how often you want to hear about it
- notes for agents, open questions and a dated log of your decisions

Projects without a plan show a draft Tezcatl made from GitHub and your sessions; **Confirm
plan** accepts it as it stands or after your edits. **Copy interview prompt** (in Manage
projects) starts a short interview in Claude Code, Codex or Pi that fills plans in through
MCP. Changes an agent proposed from your chats wait in **Needs you**, marked **From your
chats**, for you to accept or reject.

Under each plan, a briefing says where the project stands against its milestone: which
done-when items have evidence (a merged pull request, a closed issue or a commit that speaks
to it, or an item you ticked with `[x]`), when it last moved, and whether it is **Milestone
met**, **At risk** (target date close or past), **Stalled** (quiet for longer than you asked
to hear about it) or **Drifting** (work on a parked project, or merges that touch none of
the milestone).

Plans are Markdown files kept on this computer. To back them up to a private GitHub
repository and share them between computers, set `portfolio_repo` in `routing.toml` to
`"you/portfolio"`, or delete the line to use `<your GitHub login>/portfolio`, created on
first use. Synced plans are checked every 15 minutes and on **Sync plans**, and two
computers' changes are merged field by field. A shared or organization-owned plans
repository still syncs, but its plans cannot authorize unattended runs: that needs a
repository your signed-in account owns with no other collaborators.

### Suggested next work and the morning report

Each project gets one ranked next step, most pressing first: red checks, conflicts,
requested changes, pull requests ready to merge, the handoff's next action, then ready
issues. Your plans weigh in: focus outranks active, which outranks maintain; work toward
the current milestone and stalled focus projects rise; parked and done projects show up only
for red checks or conflicts. Issues blocked by another open issue are never suggested.

Each suggestion names a harness, with reasons. The choice weighs how much allowance each
harness has left (read from [m-dash](https://github.com/chuck-quypto/m-dash) if you use
it), a fresh perspective after a long run in one harness, and your default.

The **morning report** covers what moved since the last one (commits, pull requests,
checks, sessions), what is blocked, and the top five next steps. It is made the first time
anything asks after 6:00 each day, or on **New report**, and earlier reports are kept. On
your review day (Monday by default) it adds a **weekly review**: milestones met, projects
gone quiet, tier changes to consider and a proposed focus set.

### Tasks

Tasks turn the top suggestions into reviewable work: what to do, its scope, done-when checks
from the milestone, the harness, the branch and a starting prompt with your plan's notes for
agents. **Approve**, edit or **Reject** each; a rejected task is never proposed again.
**Run it myself (copy prompt)** copies an approved task's prompt for you to paste into its
harness.

### Running approved tasks (experimental)

Tezcatl can also run approved tasks on its own and bring them back as draft pull requests.
It is off until you allow it for a project:

```sh
tezcatl-cli projects charter owner/name autonomy approve-each
tezcatl-cli projects charter owner/name runs-per-day 2
tezcatl-cli dispatch schedule on
```

The schedule runs `tezcatl-cli dispatch` every 15 minutes, through Task Scheduler on
Windows, launchd on macOS and a systemd user timer on Linux, so it works with the app
closed. Under **approve-each**, each run requires your unattended approval for the current task revision. Tezcatl
also checks that dispatch is enabled, the project allows the run and has budget left,
the harness has allowance left, and nothing else is running.

What a run can and cannot do:

- It works in a fresh clone in Tezcatl's data folder, with Codex or Claude Code (not Pi).
- The agent can commit but cannot push. Tezcatl checks the result, then pushes the branch
  and opens a draft pull request, or updates the existing draft the task is about.
- It never pushes to the default branch and never merges.
- A run is stopped after an hour.
- Failing checks can produce up to two repair orders on the same draft PR. Each run counts
  against the daily budget. A standing grant for `fix-checks` or an unfinished matching
  milestone item can authorize the repair automatically.
- **Dispatched PRs** in Today counts merges since the previous report alongside the current
  checks, repairs and reviews. Projects keeps the merged history. A green, mergeable PR appears in
  **Needs you** for review on GitHub. A conflict or exhausted repair limit asks for your
  decision. **Snooze** quiets that decision for seven days. **Close order** ends local
  follow-through and leaves the PR on GitHub for you.

**Pause** in the Projects strip, or `tezcatl-cli dispatch pause`, stops new runs. Only you
can resume.

### Harness choices: `routing.toml`

`routing.toml` in the data folder tunes suggestions; **Open routing file** in Settings or
Manage projects opens it. Each setting is explained in the file:

| Setting | Default | What it does |
| --- | --- | --- |
| `harnesses` | Codex, Claude Code | Harnesses to suggest: any of `"Codex"`, `"Claude Code"` and `"Antigravity"` |
| `default` | Codex | Used when nothing else decides |
| `fresh_after_sessions` | 3 | After this many chats in a row in one harness, suggest the other |
| `low_headroom_percent` | 20 | Avoid a harness with less allowance left than this |
| `morning_report_hour` | 6 | When the day's report is made |
| `focus_limit` | 3 | Most projects in Focus at once |
| `project_checkouts` | `[]` | Absolute paths of local Git checkouts whose origin can identify a tracked project |
| `review_day` | Monday | Day of the weekly review; `""` turns it off |
| `portfolio_repo` | `"local"` | Where plans are kept (see [Plans](#plans)) |
| `mdash_database` | m-dash's own | m-dash's usage database |

Session workspace labels match tracked projects by folder name. When a checkout is listed in
`project_checkouts`, Tezcatl can also match its GitHub origin. Use the actual local path of each
checkout. On Windows, use a local volume path such as `C:/work/project`.

## Missions

Missions is one board for the whole portfolio, across projects and agent accounts.
It reads the same index, project data and m-dash headroom as Today and Projects, and
changes nothing on its own.

- **Needs attention:** open decisions and blocked projects.
- **Carried-over next steps:** the next step each recent handoff named, and whether a
  later session picked it up. **Pick up where I left off** shows your most recent
  session and offers to continue it.
- **Project momentum:** sessions per project over the last 7 and 30 days, each marked
  active, cooling, stalled or idle, with a suggested next action.
- **Accounts and where to run work:** each account's headroom, pace, spend this week
  and next reset, read from m-dash when it is installed, and a suggested agent and
  account for the next piece of work. **Try a route** shows what a different choice
  would do to your allowance.
- **Search past work:** one search across sessions, handoffs and lessons.
- **Weekly review:** a printable summary of the week, with the sections you choose.
  **Session Teleport** continues a chat in another agent or account through a handoff.

## Notes

**Notes** opens a folder of Markdown notes about your work:

- editing with autosave and recovery drafts, in Edit, Split or Preview views
- wiki-links and backlinks
- search with folder and tag filters
- new notes and folders, rename or move (links are updated), and removed notes you can
  restore

Agents can add notes through MCP (`record_note`); they land in `agent-notes/` in the
last-opened notes folder and never overwrite anything.

## Settings

Open Settings with ⚙ in the sidebar.

- **Session folders:** the folders Tezcatl indexes, read-only. **Found on this computer**
  offers the standard folders it finds: `~/.claude/projects`, `~/.codex/sessions`,
  `~/.pi/agent/sessions` and the Antigravity CLI, App and IDE `brain` folders
  (`~/.gemini/antigravity-cli/brain`, `~/.gemini/antigravity/brain` and
  `~/.gemini/antigravity-ide/brain`), or their `CLAUDE_CONFIG_DIR`, `CODEX_HOME`,
  `PI_CODING_AGENT_DIR`, `ANTIGRAVITY_CLI_DIR`, `ANTIGRAVITY_APP_DIR` and
  `ANTIGRAVITY_IDE_DIR` equivalents. When a folder is one Codex day folder
  (`sessions/YYYY/MM/DD`), later day folders are added automatically.
- **Refresh:** check session files every 30 seconds while Tezcatl is open.
- **Index maintenance:** rebuild the session index from your session files. Saved handoffs
  and reviews are kept.

## For agents: CLI, MCP and hooks

`tezcatl-cli --help` lists every command. The main ones:

```sh
tezcatl-cli refresh                  # index changed session files
tezcatl-cli search moon navigation   # up to 20 matching passages
tezcatl-cli today --period yesterday # today, yesterday, last24, last7days or YYYY-MM-DD
tezcatl-cli handoff --project /path/to/repo   # latest saved handoff (default: this folder)
tezcatl-cli teleport --latest --project my-repo --to codex --account work
tezcatl-cli teleport SESSION_ID --to pi --json
tezcatl-cli projects                 # tracked projects and new repositories awaiting a choice
tezcatl-cli projects scan            # check GitHub for repositories
tezcatl-cli projects track owner/name   # or: projects untrack owner/name
tezcatl-cli projects status [--refresh] [owner/name]   # where each tracked project stands
tezcatl-cli projects next [--refresh] # the next step in each project, with a harness and prompt
tezcatl-cli projects report [--new]  # this morning's report, or a new one
tezcatl-cli projects charters [owner/name]   # plans, and drafts for projects without one
tezcatl-cli projects charter owner/name tier focus   # set a plan field (see --help)
tezcatl-cli projects briefing [owner/name]   # where each project stands against its milestone
tezcatl-cli projects decisions       # what only you can decide, with recommended answers
tezcatl-cli projects answer owner/name KIND "option"   # answer one
tezcatl-cli projects review          # the weekly review
tezcatl-cli projects interview [N]   # the next projects whose plans need your word
tezcatl-cli projects proposals       # changes agents proposed; projects accept|reject ID
tezcatl-cli projects orders          # tasks drafted from the top suggestions
tezcatl-cli projects order ID approve|start|finish   # or: reject REASON, or FIELD VALUE to edit
tezcatl-cli projects order ID approve REVISION --unattended
tezcatl-cli projects sync            # sync plans with the portfolio repository, if set
tezcatl-cli dispatch [status|pause|resume]   # run the next approved task, or check on runs
tezcatl-cli dispatch schedule on|off # run approved tasks every 15 minutes in the background
```

The CLI and MCP tools say "charter" for a plan and "work order" for a task.
Read the prompt and revision with `tezcatl-cli projects order ID`. Plain `approve` is for manual execution. To let Tezcatl run a task in the background, approve its displayed revision with `--unattended` or choose **Let Tezcatl run it** in Projects. An edit requires fresh consent for unattended execution.

`tezcatl-cli mcp` serves these tools over stdio:

| Tool | What it does |
| --- | --- |
| `search_sessions`, `today` | Search passages; list the day's sessions. Both index changed files first. |
| `latest_handoff` | The latest handoff for the agent's working folder |
| `teleport_session` | Redacted continuation prompt and launch preview. Supply `session_id` or `latest: true`, a `target`, and optionally `project` and `target_account_note`. |
| `list_projects`, `set_project_tracking` | Tracked and new repositories; record the owner's choice |
| `project_status` | Where tracked projects stand (or one `repo`, with its plan or handoff text) |
| `suggest_next_work` | Ranked next work per project, with a harness, reasons and a prompt |
| `portfolio_report` | This morning's report, or a new one with `new` |
| `project_charters`, `charter_interview`, `set_charter`, `propose_charter_change` | Read plans; interview the owner; record what they said; propose a change from their chats |
| `project_briefing` | Where each planned project stands against its milestone |
| `portfolio_decisions`, `answer_decision`, `steering_review` | What only the owner can decide; record an answer; the weekly review |
| `work_orders`, `decide_work_order` | List tasks; record approve, reject, start or finish |
| `dispatch_status`, `pause_dispatch` | What would run next and why; stop new runs (only the owner resumes) |
| `record_note` | Save a masked note to `agent-notes/` in the last-opened notes folder |

Session text that MCP tools return is masked the same way as text sent for generation.
Agents can't raise a project's autonomy, standing permissions or run budget, and can't approve a
task on a project that lets Tezcatl run tasks unattended: they propose, and you decide in
Tezcatl. Pausing also stops a run that is under way from pushing.

Scans from the app, the CLI and hooks share a lock file. A refresh is skipped while another
scan runs; a full scan, rebuild or folder removal waits up to 60 seconds, then refuses with
"A session scan is running…".

## Build from source

You need Node.js 24.15 or later and Rust 1.90 or later, plus:

- **Windows:** the Microsoft C++ build tools and WebView2.
- **macOS:** Xcode.
- **Linux:** the WebKitGTK development packages. On Ubuntu:
  `sudo apt install libwebkit2gtk-4.1-dev build-essential libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev`.

Run the app in development with `npm ci`, then `npm run tauri -- dev`.

To build installers:

```sh
npm ci
npm run installer          # Windows: src-tauri/target/release/bundle/nsis/
```

On Linux, build the package with its CLI:

```sh
npm ci
cargo build --manifest-path src-tauri/Cargo.toml --release --locked --bin tezcatl-cli
cp src-tauri/target/release/tezcatl-cli src-tauri/target/release/tezcatl-cli-x86_64-unknown-linux-gnu
npm run tauri -- build --bundles deb --config src-tauri/tauri.linux-installer.conf.json
```

On a Mac, a signed and notarized DMG needs a Developer ID certificate and a `notarytool`
keychain profile:

```sh
npm ci
export APPLE_SIGNING_IDENTITY='Developer ID Application: Your Name (TEAMID)'
export TEZCATL_NOTARY_PROFILE='your-notarytool-keychain-profile'
npm run installer:mac
```

`npm run installer:mac -- --sign-only` signs without uploading to Apple; that DMG lacks
Apple's notarization ticket. Output, receipts and checksums are kept under
`output/macos-release-*`.

To use the plugin from your own clone, add the clone's path as the marketplace instead of
`chuck-quypto/tezcatl`. After changing a hook, bump the version in
`plugins/tezcatl/.claude-plugin/plugin.json` and `.codex-plugin/plugin.json` (they follow
the app version), then run `claude plugin update tezcatl@tezcatl`.
