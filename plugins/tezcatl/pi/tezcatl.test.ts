import { expect, test, vi } from 'vitest'
import { tezcatl, cliPath, type Pi } from './tezcatl'
import { join } from 'node:path'

test('hooks find the installed CLI on each supported platform', () => {
  expect(cliPath('darwin')).toBe('/Applications/Tezcatl.app/Contents/MacOS/tezcatl-cli')
  expect(cliPath('win32', 'C:/Users/test/AppData/Local')).toBe(join('C:/Users/test/AppData/Local', 'Tezcatl', 'tezcatl-cli.exe'))
  expect(cliPath('win32')).toBe('')
  expect(cliPath('linux')).toBe('tezcatl-cli')
})

// A stand-in for Pi's extension API that records handlers so the test can fire events.
function fakePi() {
  const handlers: Record<string, (event: unknown, ctx: { cwd: string }) => unknown> = {}
  const pi = { on: (event: string, handler: (event: unknown, ctx: { cwd: string }) => unknown) => { handlers[event] = handler } } as unknown as Pi
  const fire = (event: string, fields: object = {}) => handlers[event]({ type: event, ...fields }, { cwd: 'C:\\work\\app' })
  return { pi, fire }
}

test('a new session sends the handoff pointer with its first request only', async () => {
  const hook = vi.fn(async () => 'Tezcatl has a saved handoff for this project.\n')
  const { pi, fire } = fakePi()
  tezcatl(pi, hook, vi.fn())
  fire('session_start', { reason: 'startup' })
  expect(hook).toHaveBeenCalledWith('session-start', JSON.stringify({ cwd: 'C:\\work\\app' }))
  expect(await fire('before_agent_start')).toEqual({ message: { customType: 'tezcatl-handoff', content: 'Tezcatl has a saved handoff for this project.', display: false } })
  expect(await fire('before_agent_start')).toBeUndefined()
  fire('session_start', { reason: 'new' })
  expect(await fire('before_agent_start')).toBeDefined()
})

test('a reloaded, resumed or forked session already holds its pointer, so none is added', async () => {
  const hook = vi.fn(async () => 'Tezcatl has a saved handoff for this project.')
  const { pi, fire } = fakePi()
  tezcatl(pi, hook, vi.fn())
  for (const reason of ['reload', 'resume', 'fork']) {
    fire('session_start', { reason })
    expect(await fire('before_agent_start')).toBeUndefined()
  }
  expect(hook).not.toHaveBeenCalled()
})

test('no saved handoff adds nothing, and each settled run refreshes the index', async () => {
  const refresh = vi.fn()
  const { pi, fire } = fakePi()
  tezcatl(pi, async () => '', refresh)
  fire('session_start', { reason: 'startup' })
  expect(await fire('before_agent_start')).toBeUndefined()
  fire('agent_settled', { aborted: false })
  fire('agent_settled', { aborted: true })
  expect(refresh).toHaveBeenCalledTimes(2)
})
