# Moving from Blackglass

Tezcatl was called Blackglass before its open source release. An install of Blackglass moves over
in one sitting. Your data is copied, never moved: the Blackglass folder stays as a backup until you
delete it.

## What carries over by itself

The first time Tezcatl or `tezcatl-cli` starts, it copies the Blackglass data folder to Tezcatl's,
and writes `migrated-from-blackglass.txt` there when the copy is complete. Databases are copied as
consistent snapshots, so an agent's running Blackglass MCP server does not have to stop first.

| | Blackglass | Tezcatl |
| --- | --- | --- |
| Windows data | `%LOCALAPPDATA%\app.blackglass.desktop` | `%LOCALAPPDATA%\net.chuckdudley.tezcatl` |
| macOS data | `~/Library/Application Support/app.blackglass.desktop` | `~/Library/Application Support/net.chuckdudley.tezcatl` |
| Linux data | `~/.local/share/app.blackglass.desktop` | `~/.local/share/net.chuckdudley.tezcatl` |

If the copy fails (for example a file is locked), Tezcatl says so and tries again on the next
start. Until a copy completes, nothing Tezcatl writes is kept.

Tezcatl still recognises what Blackglass left in your files: adoption markers in notes, the
`.blackglass-trash` folder, and its own past extraction and generation runs in harness logs.
UI preferences come across on Windows; on macOS and Linux they reset once.

## Steps

1. Quit Blackglass.
2. Install Tezcatl (see the [user guide](USER_GUIDE.md#install)) and open it once. Check that **Sessions**
   and **Projects** show what Blackglass showed.
3. Point your harnesses at the new CLI. On Windows:

   ```powershell
   claude mcp remove --scope user blackglass
   claude mcp add --scope user tezcatl -- "$env:LOCALAPPDATA\Tezcatl\tezcatl-cli.exe" mcp
   codex mcp remove blackglass
   codex mcp add tezcatl -- "$env:LOCALAPPDATA\Tezcatl\tezcatl-cli.exe" mcp
   pi mcp remove blackglass
   pi mcp add tezcatl -- "$env:LOCALAPPDATA\Tezcatl\tezcatl-cli.exe" mcp
   ```

   On macOS use `/Applications/Tezcatl.app/Contents/MacOS/tezcatl-cli` as the command.
4. Swap the plugin: `claude plugin uninstall blackglass@blackglass`, then add the Tezcatl checkout
   as a marketplace and install `tezcatl@tezcatl` in Claude Code and Codex. Codex asks you to trust
   the two hooks once in `/hooks`.
5. In `~/.pi/agent/settings.json`, replace the Blackglass extension path with
   `plugins/tezcatl/pi/tezcatl.ts` in the Tezcatl checkout.
6. If the background dispatch schedule was on, run `tezcatl-cli dispatch schedule on`. It removes the
   Blackglass schedule and adds Tezcatl's.
7. Restart your agent sessions so they load the new MCP server and hooks.
8. Uninstall Blackglass. Once Tezcatl has worked for a while, delete the old data folder.
