import { expect, test } from 'vitest'
import type { CatalogSession } from './sessionCatalog'
import { compactCount, countsText, listedProjects, quietLogs, timeRange, type ProjectActivity } from './today'

// Grouping, windows and the work log are tested in Rust (src-tauri/tests/today_digest.rs, cli.rs).
const at = (day: number, hour: number, minute = 0) => new Date(2026, 9, day, hour, minute).toISOString()
const row = (started: string, lastActive: string) => ({ started, lastActive }) as CatalogSession
const group = (name: string, sessions: number, workers: number, approvals: number) =>
  ({ key: name, name, path: name, lastActive: 0, sessions: Array(sessions).fill(row(at(8, 7), at(8, 8))), workers, approvals }) as ProjectActivity

test('a session spanning local days shows both days in plain words', () => {
  const now = new Date(2026, 9, 8, 12)
  expect(timeRange(row(at(5, 9), at(8, 8)), now)).toMatch(/^Mon 9:00\sAM to today 8:00\sAM$/)
  expect(timeRange(row(at(7, 9), at(8, 8)), now)).toMatch(/^yesterday 9:00\sAM to today 8:00\sAM$/)
  expect(timeRange(row(at(8, 7), at(8, 8)), now)).toMatch(/^7:00–8:00\sAM$/)
  expect(timeRange(row(at(1, 9), at(8, 8)), now)).toMatch(/^Oct 1, 9:00\sAM to today/)
})

test('counts read compactly', () => {
  expect([compactCount(999), compactCount(12_345), compactCount(1_250_000)]).toEqual(['999', '12.3k', '1.3M'])
  expect(countsText({ tokens: 12_345, toolCalls: 4 })).toBe('12.3k tokens · 4 tool calls')
  expect(countsText({ tokens: null, toolCalls: 1 })).toBe('1 tool call')
})

test('projects with only background runs or approval checks fold into one line', () => {
  const groups = [group('app', 1, 0, 0), group('checkout-1', 0, 1, 0), group('checkout-2', 0, 1, 0), group('review', 0, 0, 1)]
  expect(listedProjects(groups).map(item => item.name)).toEqual(['app'])
  expect(quietLogs(groups)).toBe('2 background runs and 1 approval check in 3 other projects')
  expect(quietLogs(listedProjects(groups))).toBe('')
})
