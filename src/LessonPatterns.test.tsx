import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { expect, test, vi } from 'vitest'
import { LessonPatterns, type Pattern } from './LessonPatterns'

const native = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => native)

const hit = { id: 'h1', source: 's', path: 'a.jsonl', offset: 0, length: 1, line: 3, digest: 'd', session: 'a', project: 'C:/work/alpha', timestamp: '2026-10-10T10:00:00Z', role: 'assistant', text: 'Please run this one-liner.' }
const pattern = (state: Pattern['state'], extra: Partial<Pattern> = {}): Pattern => ({
  topic: 'handoffs', title: 'Agents hand blocked steps back to you', about: 'An agent stops and asks you to act.', count: 3, sessions: 2, projects: ['alpha', 'beta'], days: 2, waits: 3, cost: 9,
  signals: [{ kind: 'handoff', quote: 'Please run this one-liner.', project: 'alpha', hit }], state, verdict: null, before: 0, after: 0, suggestedFix: 'session', prompt: 'I want to fix a recurring problem at its root.', ...extra,
})

test('a recurring pattern shows its cost and evidence, copies a root-cause prompt and starts watching an adopted fix', async () => {
  let current = pattern({ state: 'open', since: 0, fix: '', note: '', history: [] })
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'lesson_patterns') return [current]
    if (command === 'set_lesson_pattern') { current = pattern({ state: args?.value as string, since: 1_792_454_400, fix: args?.fix as string, note: args?.note as string, history: [] }, { verdict: 'tooEarly', suggestedFix: 'session' }); return current.state }
    throw Error(command)
  })
  const user = userEvent.setup()
  const clipboard = vi.spyOn(navigator.clipboard, 'writeText')
  const onEvidence = vi.fn()
  render(<LessonPatterns visible onEvidence={onEvidence} />)
  const card = await screen.findByRole('article', { name: 'Agents hand blocked steps back to you' })
  expect(card).toHaveTextContent('Seen 3 times in 2 chats across alpha, beta, on 2 days. Work waited on you 3 times.')
  expect(card).toHaveTextContent('Suggested fix: a root-cause session.')
  await user.click(within(card).getByRole('button', { name: 'Copy root-cause session prompt' }))
  expect(clipboard).toHaveBeenCalledWith('I want to fix a recurring problem at its root.')
  await user.click(within(card).getByText('Evidence (1 most recent)'))
  await user.click(within(card).getByRole('button', { name: 'Open source passage' }))
  expect(onEvidence).toHaveBeenCalledWith(hit)
  await user.click(within(card).getByRole('button', { name: 'I adopted a fix' }))
  await user.selectOptions(within(card).getByLabelText('Kind of fix'), 'rule')
  await user.type(within(card).getByLabelText('What you changed and where (optional)'), 'Rule in AGENTS.md')
  await user.click(within(card).getByRole('button', { name: 'Start watching' }))
  expect(native.invoke).toHaveBeenCalledWith('set_lesson_pattern', { topic: 'handoffs', value: 'watching', fix: 'rule', note: 'Rule in AGENTS.md', until: null })
  expect(await screen.findByText('Watching')).toBeInTheDocument()
  expect(screen.getByText(/Too early to tell/)).toBeInTheDocument()
})

test('a fix that is not holding says so and points to the next kind of fix', async () => {
  native.invoke.mockReset()
  native.invoke.mockResolvedValue([pattern({ state: 'watching', since: 1_790_000_000, fix: 'rule', note: '', history: [] }, { verdict: 'notWorking', before: 6, after: 7, suggestedFix: 'session' })])
  render(<LessonPatterns visible onEvidence={vi.fn()} />)
  expect(await screen.findByText(/Not working: it is happening at its old rate/)).toBeInTheDocument()
  expect(screen.getByText(/6 times in the month before, 7 since/)).toBeInTheDocument()
  expect(screen.getByText(/Next, try a root-cause session rather than rewording the same fix/)).toBeInTheDocument()
})

test('no recurring patterns is said plainly', async () => {
  native.invoke.mockReset()
  native.invoke.mockResolvedValue([])
  render(<LessonPatterns visible onEvidence={vi.fn()} />)
  expect(await screen.findByText('No recurring patterns in the last 60 days.')).toBeInTheDocument()
})

test('the fix choice follows an escalated suggestion when the pattern refreshes', async () => {
  const watching = { state: 'watching', since: 1_790_000_000, fix: 'rule', note: '', history: [] }
  const onEvidence = vi.fn()
  native.invoke.mockReset()
  native.invoke.mockResolvedValue([pattern(watching, { verdict: 'tooEarly', suggestedFix: 'rule' })])
  const user = userEvent.setup()
  const { rerender } = render(<LessonPatterns visible onEvidence={onEvidence} />)
  await user.click(await screen.findByRole('button', { name: 'Try a different fix' }))
  expect(screen.getByLabelText('Kind of fix')).toHaveValue('rule')
  native.invoke.mockResolvedValue([pattern(watching, { verdict: 'notWorking', suggestedFix: 'session' })])
  rerender(<LessonPatterns visible={false} onEvidence={onEvidence} />)
  rerender(<LessonPatterns visible onEvidence={onEvidence} />)
  expect(await screen.findByText(/Not working/)).toBeInTheDocument()
  expect(screen.getByLabelText('Kind of fix')).toHaveValue('session')
})
