// Tezcatl for Pi: the same two hooks as Claude Code and Codex (plugins/tezcatl/hooks). A new
// session gets a one-line pointer to the project's latest handoff with its first request, and each
// settled run refreshes the index in a detached process, so Pi never waits for Tezcatl.
// Listed in the `extensions` setting of ~/.pi/agent/settings.json; Pi loads TypeScript directly.
import { spawn } from 'node:child_process'
import { join } from 'node:path'

// The parts of Pi's ExtensionAPI this uses (see @earendil-works/pi-coding-agent extensions/types.ts).
type Context = { cwd: string }
type SessionStart = { reason: 'startup' | 'reload' | 'new' | 'resume' | 'fork' }
type PointerMessage = { message: { customType: string; content: string; display: boolean } }
export type Pi = {
  on(event: 'session_start', handler: (event: SessionStart, ctx: Context) => void): unknown
  on(event: 'before_agent_start', handler: (event: unknown, ctx: Context) => Promise<PointerMessage | undefined>): unknown
  on(event: 'agent_settled', handler: (event: unknown, ctx: Context) => void): unknown
}
// Runs `tezcatl-cli hook <event>` with `input` on stdin and resolves with its output.
export type Hook = (event: string, input: string) => Promise<string>

// Where each platform's package installs the CLI; the Linux package puts it on the PATH.
export const cliPath = (platform: string, localAppData?: string) => platform === 'darwin'
  ? '/Applications/Tezcatl.app/Contents/MacOS/tezcatl-cli'
  : platform === 'win32' ? (localAppData ? join(localAppData, 'Tezcatl', 'tezcatl-cli.exe') : '')
  : 'tezcatl-cli'
const cli = cliPath(process.platform, process.env.LOCALAPPDATA)

// Any problem (no CLI, a slow index, an error) yields nothing: a session is never blocked or broken.
// The first request waits for the pointer, so the limit is short.
const runHook: Hook = (event, input) => new Promise(resolve => {
  if (!cli) return resolve('')
  let output = ''
  const child = spawn(cli, ['hook', event], { windowsHide: true, stdio: ['pipe', 'pipe', 'ignore'] })
  const timer = setTimeout(() => { child.kill(); resolve('') }, 5_000)
  child.stdout.setEncoding('utf8')
  child.stdout.on('data', (chunk: string) => { output += chunk })
  child.on('error', () => { clearTimeout(timer); resolve('') })
  child.on('close', code => { clearTimeout(timer); resolve(code === 0 ? output : '') })
  child.stdin.on('error', () => {})
  child.stdin.end(input)
})

// `hook session-end` starts its own detached refresh and returns; it is not awaited either.
const refreshDetached = () => {
  if (!cli) return
  try { spawn(cli, ['hook', 'session-end'], { windowsHide: true, detached: true, stdio: 'ignore' }).on('error', () => {}).unref() }
  catch { /* No CLI: nothing to refresh. */ }
}

export function tezcatl(pi: Pi, hook: Hook = runHook, refresh: () => void = refreshDetached) {
  let pointer: Promise<string> | undefined
  // Pi saves the pointer in the session, so a reloaded, resumed or forked session already has it.
  pi.on('session_start', (event, ctx) => {
    pointer = event.reason === 'startup' || event.reason === 'new' ? hook('session-start', JSON.stringify({ cwd: ctx.cwd })) : undefined
  })
  pi.on('before_agent_start', async () => {
    const text = (await pointer)?.trim()
    pointer = undefined
    return text ? { message: { customType: 'tezcatl-handoff', content: text, display: false } } : undefined
  })
  // `agent_settled` is Pi's last event of a run: no retry, compaction or queued work follows.
  pi.on('agent_settled', () => refresh())
}

export default function (pi: Pi) { tezcatl(pi) }
