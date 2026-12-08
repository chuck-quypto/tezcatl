import { expect, test } from 'vitest'
import { morningDigest, reportForApp } from './morning'
import { rememberOwner } from './plain'

rememberOwner(['me/app', 'me/old'])

const report = `# Portfolio report · 2026-10-15

Since the last report.

## Decisions needed

- **me/app** met its milestone Beta. Recommended: set the next one.
- Should other/repo stay tracked? **Recommended: yes** (it moved). Options: yes / no. Answer: \`tezcatl-cli projects answer other/repo stale "<option>"\`.
- 3 more decisions: \`tezcatl-cli projects decisions\`.
- 2 work orders wait for your approval: Projects, or \`tezcatl-cli projects orders\`.

## What moved

### me/app

- Opened #12 Board

### other/lib

- Merged or closed #3 Fix

Quiet: me/old.

## Blocked

- me/app: #12 Board has failing checks

## Next

1. **me/app**: Fix the failing checks on #12 Board (Codex)
2. **other/lib**: #4 Docs (Claude Code, start with a review)
`

test('the morning digest keeps decisions, blockers, the next tasks and the projects that moved, in plain words', () => {
  expect(morningDigest(report)).toEqual({
    decisions: ['app met its milestone Beta.', 'Should other/repo stay tracked?', '2 tasks wait for your approval: Projects.'],
    moreDecisions: 3,
    blocked: ['app: #12 Board has failing checks'],
    next: ['app: Fix the failing checks on #12 Board (Codex)', 'other/lib: #4 Docs (Claude Code, start with a review)'],
    moved: ['app', 'other/lib'],
  })
})

test('a quiet report has nothing to list', () => {
  expect(morningDigest('# Portfolio report\n\n## What moved\n\nNothing moved in the tracked projects.\n\n## Blocked\n\nNothing is blocked.\n\n## Next\n\nNothing to suggest.\n'))
    .toEqual({ decisions: [], moreDecisions: 0, blocked: [], next: [], moved: [] })
})

test('the app copy of the report drops command-line hints and says plan and task', () => {
  const text = reportForApp('Allowance (m-dash): Codex 40% left.\n\n- 2 projects without a charter, so Tezcatl cannot tell what you want from them: a, b. Confirm the drafts in Projects, or ask an agent for the charter interview.\n- 1 work order waits for your approval: Projects, or `tezcatl-cli projects orders`.\n- Ship? **Recommended: yes** (ready). Options: yes / no. Answer: `tezcatl-cli projects answer a ship "<option>"`.\n')
  expect(text).not.toMatch(/tezcatl-cli|charter|work order|m-dash/)
  expect(text).toContain('without a plan')
  expect(text).toContain('1 task waits for your approval: Projects.')
  expect(text).toContain('Allowance left: Codex 40% left.')
})
