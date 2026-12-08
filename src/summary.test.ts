import { expect, test } from 'vitest'
import { continuedSince, type SessionSummary } from './summary'

const summary: SessionSummary = {
  catalogId: 'chat', resultId: 'summary', title: 'Planning', summary: 'Plan reviewed.',
  sections: [], state: 'pending', runner: 'codex', model: 'test',
  created: '2026-10-06T12:05:00Z', through: '2026-10-06T12:00:00Z',
}

test.each([
  ['2026-10-06T11:59:00Z', false],
  ['2026-10-06T12:01:00Z', false],
  ['2026-10-06T12:01:00.001Z', true],
])('activity at %s marks the chat as continued: %s', (lastActive, expected) => {
  expect(continuedSince(summary, lastActive)).toBe(expected)
})
