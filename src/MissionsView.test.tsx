import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { beforeAll, expect, test, vi } from 'vitest'
import { App } from './App'

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => ({ invoke }))
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }))
vi.mock('@tauri-apps/api/window', () => ({ getCurrentWindow: () => ({ onCloseRequested: async () => () => {} }) }))

beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true }
  HTMLDialogElement.prototype.close = function () { this.open = false }
})

const emptyBoard = {
  missions: [], portfolioDecisions: [], headroom: [], accountPace: [], headroomAlerts: [], calibration: [], notices: [],
  recentHandoffs: [], morningBriefMarkdown: '# Morning Portfolio Brief\n',
}

const runwaySchedule = [
  {
    harness: 'Codex', status: 'hot', remainingPercent: 14, windowLabel: '5-hour window', resetsAt: 10_000,
    resetsInLabel: 'Resets in 3h 15m', dailyRequests7d: 12.5, dailyTokens7d: 800, dailyCostUsd7d: 0.125,
    paceLabel: 'Allowance is running out before reset', guidance: 'Hold heavy batches on Codex until the reset.',
  },
  {
    harness: 'Claude Code', status: 'stale', remainingPercent: null, windowLabel: '', resetsAt: null,
    resetsInLabel: 'Reset unknown', dailyRequests7d: null, dailyTokens7d: null, dailyCostUsd7d: null,
    paceLabel: null, guidance: 'Check the latest allowance before starting heavy work.',
  },
]

function openMissionsWithBoard(board: object = emptyBoard, memory?: () => Promise<unknown>) {
  invoke.mockImplementation(async (command: string) => {
    if (command === 'mission_board') return board
    if (command === 'session_catalog') return { sessions: [], warnings: [] }
    if (command === 'last_session_scan') return null
    if (command === 'search_cross_repo_memory') return memory?.()
    if (command === 'preview_session_teleport') return {
      prompt: 'Resume the export session.', launchCommand: 'codex', git: null,
      maskedCount: 1, redactionNotice: 'Email masked.',
    }
    return []
  })
  render(<App />)
  fireEvent.click(screen.getByRole('button', { name: 'Missions' }))
}

const routeReport = {
  profile: 'heavy_build', estimatedTokens: 400_000, accountsEvaluated: 2, recommendedProvider: 'Claude Code',
  candidates: [
    { provider: 'Claude Code', score: 87, fitLabel: 'best_fit', estimatedCostUsd: 1.2,
      runwayNote: '82% remains in 5-hour window; resets in 3h.', tradeoffNote: '7d unit cost is near the 30d average.' },
    { provider: 'Codex', score: 42, fitLabel: 'constrained', estimatedCostUsd: 0.4,
      runwayNote: '18% remains in weekly window; resets in 2d.', tradeoffNote: 'Estimated cost uses 7d unit cost.' },
  ],
  markdown: '# Route Preview: heavy_build\n\nRecommendation: Claude Code.\n',
}

function openMissionsWithRouteResult(preview: () => Promise<unknown>) {
  invoke.mockImplementation(async (command: string) => {
    if (command === 'mission_board') return emptyBoard
    if (command === 'session_catalog') return { sessions: [], warnings: [] }
    if (command === 'last_session_scan') return null
    if (command === 'preview_account_routing') return preview()
    return []
  })
  render(<App />)
  fireEvent.click(screen.getByRole('button', { name: 'Missions' }))
}

test('simulates a route for the selected profile and token budget, then copies the recommendation', async () => {
  const writeText = vi.fn().mockRejectedValueOnce(new Error('Clipboard denied')).mockResolvedValue(undefined)
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } })
  openMissionsWithRouteResult(async () => routeReport)
  const card = within(await screen.findByRole('region', { name: 'Try a route' }))
  const profile = card.getByLabelText('Workload profile')
  const tokens = card.getByLabelText('Estimated tokens')
  const simulate = card.getByRole('button', { name: 'Simulate route' })
  expect(simulate).toBeEnabled()
  expect(invoke).not.toHaveBeenCalledWith('preview_account_routing', expect.anything())
  fireEvent.change(profile, { target: { value: 'heavy_build' } })
  fireEvent.change(tokens, { target: { value: '400000' } })
  fireEvent.click(simulate)
  const rows = await card.findAllByRole('listitem')
  expect(rows).toHaveLength(2)
  expect(within(rows[0]).getByText('1. Claude Code')).toBeVisible()
  expect(within(rows[0]).getByText('best fit')).toBeVisible()
  expect(within(rows[0]).getByText(/Score 87\/100 · Estimated cost \$1\.20/)).toBeVisible()
  expect(within(rows[1]).getByText('2. Codex')).toBeVisible()
  expect(within(rows[1]).getByText('constrained')).toBeVisible()
  expect(card.getByText('Claude Code', { exact: true })).toBeVisible()
  expect(invoke).toHaveBeenCalledWith('preview_account_routing', {
    request: { profile: 'heavy_build', estimatedTokens: 400_000 },
  })

  const copy = card.getByRole('button', { name: 'Copy Recommendation' })
  fireEvent.click(copy)
  expect(await card.findByText('Clipboard unavailable.')).toHaveAttribute('role', 'status')
  fireEvent.click(copy)
  expect(await card.findByText('Recommendation copied.')).toHaveAttribute('role', 'status')
  expect(writeText.mock.calls).toEqual([[routeReport.markdown], [routeReport.markdown]])
})

test('shows empty usage history and simulator errors without hiding the Mission Board', async () => {
  let fail = false
  openMissionsWithRouteResult(async () => {
    if (fail) throw new Error('Local quota data unavailable.')
    return { ...routeReport, accountsEvaluated: 0, recommendedProvider: null, candidates: [], markdown: '# Route Preview\n\nNo usage history.' }
  })
  const card = within(await screen.findByRole('region', { name: 'Try a route' }))
  fireEvent.click(card.getByRole('button', { name: 'Simulate route' }))
  expect(await card.findByText('No local usage history is available to rank accounts.')).toHaveAttribute('role', 'status')
  expect(card.queryByRole('button', { name: 'Copy Recommendation' })).toBeNull()
  fail = true
  fireEvent.click(card.getByRole('button', { name: 'Simulate route' }))
  expect(await card.findByText('Local quota data unavailable.')).toHaveAttribute('role', 'alert')
  expect(screen.getByRole('region', { name: 'Try a route' })).toBeVisible()
})

test('shows constrained banner and singular account count when all observed accounts are constrained', async () => {
  openMissionsWithRouteResult(async () => ({
    ...routeReport,
    accountsEvaluated: 1,
    recommendedProvider: null,
    candidates: [routeReport.candidates[1]],
  }))
  const card = within(await screen.findByRole('region', { name: 'Try a route' }))
  fireEvent.click(card.getByRole('button', { name: 'Simulate route' }))
  expect(await card.findByText(/All observed accounts are constrained\./)).toBeVisible()
  expect(card.getByText(/1 account evaluated/)).toBeVisible()
})

const weeklyReviewPacket = {
  windowDays: 14,
  generatedLabel: 'Last 14 days · Nov 19, 2026 – Dec 2, 2026 · Generated Dec 2, 2026 4:10 PM',
  sectionsIncluded: ['Timeline & Activity', 'Spend & Efficiency', 'Allowance and resets', 'Portfolio Velocity', 'Carried-over next steps'],
  summaryMetrics: {
    sessionsInWindow: 12,
    activeProjects: 3,
    backgroundRuns: 2,
    cachedTokensInWindow: 45_000,
    trackedRepos: 4,
    stalledRepos: 1,
    activeRepos: 2,
    pendingCarryover: 3,
    addressedCarryover: 1,
    recentHandoffs: 2,
    spendUsd7d: 6.5,
    spendUsd30d: 24.0,
    spendTokens7d: 500_000,
    runwayAccounts: 3,
    constrainedRunwayAccounts: 1,
  },
  markdown: '# Weekly AI Operations Review Packet\n\n_Last 14 days_\n\n## Timeline & Activity\n\n12 main sessions across 3 active projects\n',
  html: '<!DOCTYPE html><html lang="en"><head><meta http-equiv="Content-Security-Policy" content="default-src \'none\'; style-src \'unsafe-inline\'"></head><body><main>Weekly packet</main></body></html>',
}

function openMissionsWithWeeklyPacket(exporter: (args: unknown) => Promise<unknown>) {
  invoke.mockImplementation(async (command: string, args?: unknown) => {
    if (command === 'mission_board') return emptyBoard
    if (command === 'session_catalog') return { sessions: [], warnings: [] }
    if (command === 'last_session_scan') return null
    if (command === 'export_weekly_review_packet') return exporter(args)
    return []
  })
  render(<App />)
  fireEvent.click(screen.getByRole('button', { name: 'Missions' }))
}

test('builds a weekly review packet only on user click, previews metrics and sections, and copies Markdown or HTML', async () => {
  const writeText = vi.fn()
    .mockRejectedValueOnce(new Error('Clipboard denied'))
    .mockResolvedValue(undefined)
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } })
  openMissionsWithWeeklyPacket(async () => weeklyReviewPacket)

  const card = within(await screen.findByRole('region', { name: 'Weekly review' }))
  const windowSelect = card.getByLabelText('Review window')
  const buildButton = card.getByRole('button', { name: 'Build weekly review' })
  expect(windowSelect).toHaveValue('7')
  expect(buildButton).toBeEnabled()
  expect(card.queryByRole('button', { name: 'Copy Markdown' })).toBeNull()
  expect(card.queryByRole('button', { name: 'Copy HTML' })).toBeNull()
  expect(invoke).not.toHaveBeenCalledWith('export_weekly_review_packet', expect.anything())

  fireEvent.change(windowSelect, { target: { value: '14' } })
  fireEvent.click(buildButton)

  expect(await card.findByText(weeklyReviewPacket.generatedLabel)).toBeVisible()
  expect(invoke).toHaveBeenCalledWith('export_weekly_review_packet', {
    request: { days: 14, format: 'markdown' },
  })
  const sections = within(card.getByRole('list', { name: 'Sections included' }))
  for (const section of weeklyReviewPacket.sectionsIncluded) {
    expect(sections.getByText(section)).toBeVisible()
  }
  const metrics = within(card.getByLabelText('Weekly packet metrics'))
  expect(metrics.getByText('12')).toBeVisible()
  expect(metrics.getByText('1 / 4')).toBeVisible()
  expect(metrics.getByText('$6.50')).toBeVisible()
  expect(metrics.getByText('1 / 3')).toBeVisible()

  const copyMd = card.getByRole('button', { name: 'Copy Markdown' })
  const copyHtml = card.getByRole('button', { name: 'Copy HTML' })
  fireEvent.click(copyMd)
  expect(await card.findByText('Clipboard unavailable.')).toHaveAttribute('role', 'status')
  fireEvent.click(copyMd)
  expect(await card.findByText('Markdown packet copied.')).toHaveAttribute('role', 'status')
  fireEvent.click(copyHtml)
  expect(await card.findByText('HTML packet copied.')).toHaveAttribute('role', 'status')
  expect(writeText.mock.calls).toEqual([
    [weeklyReviewPacket.markdown],
    [weeklyReviewPacket.markdown],
    [weeklyReviewPacket.html],
  ])
})

test('ignores stale async weekly packet builds when window changes and shows empty state or errors cleanly', async () => {
  let resolveSlow!: (value: unknown) => void
  let call = 0
  const thirtyDayPacket = {
    ...weeklyReviewPacket,
    windowDays: 30,
    generatedLabel: 'Last 30 days · Empty packet',
    sectionsIncluded: [],
    summaryMetrics: {
      sessionsInWindow: 0, activeProjects: 0, backgroundRuns: 0, cachedTokensInWindow: null,
      trackedRepos: 0, stalledRepos: 0, activeRepos: 0, pendingCarryover: 0, addressedCarryover: 0,
      recentHandoffs: 0, spendUsd7d: null, spendUsd30d: null, spendTokens7d: null,
      runwayAccounts: 0, constrainedRunwayAccounts: 0,
    },
  }
  openMissionsWithWeeklyPacket(async () => {
    call += 1
    if (call === 1) {
      return new Promise(resolve => { resolveSlow = resolve })
    }
    if (call === 2) {
      return thirtyDayPacket
    }
    throw new Error('Weekly synthesis failed.')
  })

  const card = within(await screen.findByRole('region', { name: 'Weekly review' }))
  fireEvent.click(card.getByRole('button', { name: 'Build weekly review' }))
  expect(card.getByRole('button', { name: 'Building…' })).toBeDisabled()

  fireEvent.change(card.getByLabelText('Review window'), { target: { value: '30' } })
  const rebuild = card.getByRole('button', { name: 'Build weekly review' })
  expect(rebuild).toBeEnabled()
  fireEvent.click(rebuild)

  expect(await card.findByText('Last 30 days · Empty packet')).toBeVisible()
  expect(card.getByText('No local AI operations data recorded for this window.')).toBeVisible()

  // Resolve the earlier 7d/14d request out-of-order and confirm it does not overwrite the 30d packet.
  resolveSlow(weeklyReviewPacket)
  await waitFor(() => {
    expect(card.queryByText(weeklyReviewPacket.generatedLabel)).toBeNull()
  })
  expect(card.getByText('Last 30 days · Empty packet')).toBeVisible()

  fireEvent.click(card.getByRole('button', { name: 'Build weekly review' }))
  expect(await card.findByRole('alert')).toHaveTextContent('Weekly synthesis failed.')
})

test('Quick-Find searches with filters, copies the digest, and opens Teleport in preview-only mode', async () => {
  const markdown = '# Cross-repo memory\n\nExport for [REDACTED:email].\n'
  const writeText = vi.fn().mockRejectedValueOnce(new Error('Clipboard denied')).mockResolvedValue(undefined)
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } })
  openMissionsWithBoard(emptyBoard, async () => ({
    query: 'offline export', totalMatches: 2, returned: 1, countsByKind: { sessions: 2, handoffs: 0, lessons: 0 },
    hits: [{ id: 'indexed-export', kind: 'sessions', title: 'Offline export', project: 'reader', harness: 'Codex',
      timestamp: '2026-11-30T10:30:00Z', snippet: 'Export for [REDACTED:email].', sessionId: 'indexed-export' }],
    markdown,
  }))
  const card = within(screen.getByRole('region', { name: 'Search past work' }))
  expect(card.getByRole('button', { name: 'Search' })).toBeDisabled()
  expect(invoke).not.toHaveBeenCalledWith('search_cross_repo_memory', expect.anything())
  fireEvent.change(card.getByRole('searchbox', { name: 'Words to find' }), { target: { value: '  offline export  ' } })
  fireEvent.change(card.getByLabelText('Project'), { target: { value: 'reader' } })
  fireEvent.change(card.getByLabelText('Memory harness'), { target: { value: 'Codex' } })
  fireEvent.change(card.getByLabelText('Kind'), { target: { value: 'sessions' } })
  fireEvent.change(card.getByLabelText('Since'), { target: { value: '7' } })
  fireEvent.click(card.getByRole('button', { name: 'Search' }))
  expect(await card.findByText('Export for [REDACTED:email].')).toBeVisible()
  expect(invoke).toHaveBeenCalledWith('search_cross_repo_memory', {
    query: { query: 'offline export', project: 'reader', harness: 'Codex', kind: 'sessions', sinceDays: 7 },
  })
  expect(card.getByText('Showing 1 of 2 matches')).toBeVisible()
  const hit = within(card.getByRole('listitem'))
  for (const text of ['Offline export', 'Session', 'reader', 'Codex']) expect(hit.getByText(text)).toBeVisible()

  expect(writeText).not.toHaveBeenCalled()
  const copy = card.getByRole('button', { name: 'Copy as Markdown' })
  fireEvent.click(copy)
  expect(await card.findByText('Clipboard unavailable.')).toHaveAttribute('role', 'status')
  fireEvent.click(copy)
  expect(await card.findByText('Markdown digest copied.')).toHaveAttribute('role', 'status')
  expect(writeText.mock.calls).toEqual([[markdown], [markdown]])

  invoke.mockClear()
  fireEvent.click(hit.getByRole('button', { name: 'Teleport' }))
  const modal = within(screen.getByRole('dialog', { name: 'Teleport preview' }))
  expect(await modal.findByDisplayValue('Resume the export session.')).toBeVisible()
  expect(modal.getByLabelText('Launch command (preview only)')).toHaveAttribute('readonly')
  fireEvent.click(modal.getByRole('button', { name: 'Copy teleport prompt' }))
  expect(await modal.findByText('Teleport prompt copied.')).toBeVisible()
  expect(invoke.mock.calls).toEqual([['preview_session_teleport', {
    request: { sessionId: 'indexed-export', target: 'codex', targetAccountNote: null },
  }]])
})

test('Quick-Find shows empty results and search errors, and keeps Teleport off saved lessons', async () => {
  const memory = vi.fn()
    .mockResolvedValueOnce({ totalMatches: 0, returned: 0, hits: [], markdown: '' })
    .mockRejectedValueOnce({ message: "Couldn't read saved handoffs and lessons." })
    .mockResolvedValueOnce({
      totalMatches: 1, returned: 1, countsByKind: { sessions: 0, handoffs: 0, lessons: 1 },
      hits: [{ id: 'saved-lesson', kind: 'lessons', title: 'Preserve the old export', project: 'reader', harness: 'Claude Code',
        timestamp: '', snippet: 'Check the previous format before changing it.', sessionId: null }],
      markdown: '# Redacted digest',
    })
  openMissionsWithBoard(emptyBoard, memory)
  const card = within(screen.getByRole('region', { name: 'Search past work' }))
  const words = card.getByRole('searchbox', { name: 'Words to find' })
  const search = card.getByRole('button', { name: 'Search' })
  fireEvent.change(words, { target: { value: 'export' } })
  fireEvent.click(search)
  expect(await card.findByText('Nothing matches those words.')).toHaveAttribute('role', 'status')
  expect(card.queryByRole('button', { name: 'Copy as Markdown' })).toBeNull()
  fireEvent.click(search)
  expect(await card.findByRole('alert')).toHaveTextContent("Couldn't read saved handoffs and lessons.")
  expect(card.queryByText('Nothing matches those words.')).toBeNull()
  fireEvent.click(search)
  expect(await card.findByText('Preserve the old export')).toBeVisible()
  expect(card.queryByRole('alert')).toBeNull()
  expect(card.queryByRole('button', { name: 'Teleport' })).toBeNull()
})

const spendEfficiency = {
  totalCostUsd7d: 4, totalCostUsd30d: 10, weekShareOf30dPct: 40, totalTokens7d: 1200, totalRequests7d: 2,
  accounts: [
    {
      provider: 'Codex', costUsd7d: 4, costUsd30d: 10, tokens7d: 1000, requests7d: 2,
      tokensPerRequest7d: 500, costPerMillionTokens7d: 4000, trend: 'accelerating',
      note: 'Daily recorded spend is at least 20% higher than the 30-day average.',
    },
    {
      provider: 'OpenRouter', costUsd7d: 0, costUsd30d: 0, tokens7d: 200, requests7d: 0,
      tokensPerRequest7d: null, costPerMillionTokens7d: 0, trend: 'unknown',
      note: 'No 30-day spend baseline. No 7-day pricing recorded.',
    },
  ],
}

test('shows the weekly spend comparison, efficiency metrics and trend badges', async () => {
  openMissionsWithBoard({ ...emptyBoard, spendEfficiency })
  const card = within(await screen.findByRole('region', { name: 'Spend this week' }))
  for (const label of ['7d spend', '30d spend', '7d share of 30d', '7d tokens', '$4.00', '$10.00', '40%', '1,200']) {
    expect(card.getByText(label)).toBeVisible()
  }
  const [codex, openrouter] = card.getAllByRole('listitem').map(row => within(row))
  expect(codex.getByText('Codex')).toBeVisible()
  expect(codex.getByText('Accelerating')).toBeVisible()
  expect(codex.getByText('$4.00 7d · $10.00 30d')).toBeVisible()
  expect(codex.getByText('500 tokens/req · $4,000.00 / 1M tokens')).toBeVisible()
  expect(openrouter.getByText('OpenRouter')).toBeVisible()
  expect(openrouter.getByText('Unknown')).toBeVisible()
  expect(openrouter.getByText('— tokens/req · $0.00 / 1M tokens')).toBeVisible()
  expect(openrouter.getByText(/No 7-day pricing recorded/)).toBeVisible()
})

test('copies the spend summary only on request and reports clipboard failure and retry', async () => {
  const writeText = vi.fn().mockRejectedValueOnce(new Error('Clipboard denied')).mockResolvedValue(undefined)
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } })
  openMissionsWithBoard({ ...emptyBoard, spendEfficiency })
  const card = within(await screen.findByRole('region', { name: 'Spend this week' }))
  const button = card.getByRole('button', { name: 'Copy spend summary' })
  expect(writeText).not.toHaveBeenCalled()
  invoke.mockClear()
  fireEvent.click(button)
  expect(await card.findByText('Clipboard unavailable.')).toHaveAttribute('role', 'status')
  fireEvent.click(button)
  expect(await card.findByText('Spend summary copied.')).toHaveAttribute('role', 'status')
  const summary = [
    'Spend this week', '',
    '7d spend $4.00 · 30d spend $10.00 · 7d share of 30d 40% · 7d tokens 1,200', '',
    'Codex · Accelerating', '$4.00 7d · $10.00 30d', '500 tokens/req · $4,000.00 / 1M tokens',
    spendEfficiency.accounts[0].note, '',
    'OpenRouter · Unknown', '$0.00 7d · $0.00 30d', '— tokens/req · $0.00 / 1M tokens',
    spendEfficiency.accounts[1].note,
  ].join('\n')
  expect(writeText.mock.calls).toEqual([[summary], [summary]])
  expect(invoke).not.toHaveBeenCalled()
})

test('omits the spend summary when no usage history is available', async () => {
  openMissionsWithBoard()
  await screen.findByRole('region', { name: 'Account headroom and calibration' })
  expect(screen.queryByRole('region', { name: 'Spend this week' })).toBeNull()
  expect(screen.queryByRole('button', { name: 'Copy spend summary' })).toBeNull()
})

const portfolioVelocity = {
  stalledCount: 1, coolingCount: 1, activeCount: 1, idleCount: 1, totalTracked: 4,
  repos: [
    { repo: 'me/export', tier: 'focus', status: 'stalled', daysSinceLastSession: 14,
      sessions7d: 0, sessions30d: 2, openPrs: 2, pendingWorkOrders: 0,
      stallReason: '14d quiet with 2 open PRs', recommendedAction: 'Review the open PRs.',
      latestSessionId: 'indexed-export', latestHarness: 'Codex' },
    { repo: 'me/docs', tier: null, status: 'cooling', daysSinceLastSession: 9,
      sessions7d: 0, sessions30d: 1, openPrs: 0, pendingWorkOrders: 0,
      stallReason: null, recommendedAction: 'Check whether work should resume.',
      latestSessionId: 'indexed-docs', latestHarness: 'Pi' },
    { repo: 'me/app', tier: 'active', status: 'active', daysSinceLastSession: 1,
      sessions7d: 2, sessions30d: 3, openPrs: 0, pendingWorkOrders: 0,
      stallReason: null, recommendedAction: 'Continue the current work.',
      latestSessionId: 'indexed-app', latestHarness: 'Claude Code' },
    { repo: 'me/archive', tier: 'parked', status: 'idle', daysSinceLastSession: null,
      sessions7d: 0, sessions30d: 0, openPrs: 0, pendingWorkOrders: 0,
      stallReason: null, recommendedAction: 'Review the plan before starting work.',
      latestSessionId: null, latestHarness: null },
  ],
}

test('shows portfolio velocity and filters to stalled repositories', async () => {
  openMissionsWithBoard({ ...emptyBoard, portfolioVelocity })
  const card = within(await screen.findByRole('region', { name: 'Project momentum' }))
  const totals = within(card.getByLabelText('Velocity totals'))
  for (const label of ['Stalled', 'Cooling', 'Active', 'Idle']) expect(totals.getByText(label)).toBeVisible()
  expect(totals.getAllByText('1')).toHaveLength(4)
  expect(card.getAllByRole('listitem')).toHaveLength(4)
  const idle = card.getAllByRole('listitem').find(row => row.textContent?.includes('me/archive'))!
  expect(within(idle).getByText(/No recorded session/)).toBeVisible()
  expect(within(idle).queryByRole('button', { name: 'Resume / Teleport' })).toBeNull()

  const filter = within(card.getByRole('group', { name: 'Velocity status' })).getByRole('button', { name: 'Stalled' })
  fireEvent.click(filter)
  expect(filter).toHaveAttribute('aria-pressed', 'true')
  const row = within(card.getByRole('listitem'))
  expect(row.getByText('me/export')).toBeVisible()
  expect(row.getByText(/Last session 14 days ago/)).toHaveTextContent('0 sessions this week · 2 in 30 days')
  expect(row.getByText('14d quiet with 2 open PRs')).toBeVisible()
  expect(card.queryByText('me/docs')).toBeNull()
  expect(screen.getByRole('region', { name: 'Search past work' })).toBeVisible()
})

test('copies the portfolio velocity digest and reports clipboard failure and retry', async () => {
  const writeText = vi.fn().mockRejectedValueOnce(new Error('Clipboard denied')).mockResolvedValue(undefined)
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } })
  openMissionsWithBoard({ ...emptyBoard, portfolioVelocity })
  const card = within(await screen.findByRole('region', { name: 'Project momentum' }))
  const copy = card.getByRole('button', { name: 'Copy momentum summary' })
  expect(writeText).not.toHaveBeenCalled()
  invoke.mockClear()
  fireEvent.click(copy)
  expect(await card.findByText('Clipboard unavailable.')).toHaveAttribute('role', 'status')
  fireEvent.click(copy)
  expect(await card.findByText('Momentum summary copied.')).toHaveAttribute('role', 'status')
  const digest = writeText.mock.calls[0][0]
  expect(writeText.mock.calls).toEqual([[digest], [digest]])
  expect(digest).toContain('Project momentum')
  expect(digest).toContain('Stalled 1 · Cooling 1 · Active 1 · Idle 1')
  expect(digest).toContain('14d quiet with 2 open PRs')
  expect(digest).toContain('Review the open PRs.')
  expect(digest).toContain('me/archive')
  expect(invoke).not.toHaveBeenCalled()
})

test('resumes a velocity row through the preview-only Teleport flow', async () => {
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: vi.fn().mockResolvedValue(undefined) } })
  openMissionsWithBoard({ ...emptyBoard, portfolioVelocity })
  const card = within(await screen.findByRole('region', { name: 'Project momentum' }))
  fireEvent.click(within(card.getByRole('group', { name: 'Velocity status' })).getByRole('button', { name: 'Stalled' }))
  invoke.mockClear()
  fireEvent.click(card.getByRole('button', { name: 'Resume / Teleport' }))
  const modal = within(screen.getByRole('dialog', { name: 'Teleport preview' }))
  expect(await modal.findByDisplayValue('Resume the export session.')).toBeVisible()
  fireEvent.click(modal.getByRole('button', { name: 'Copy teleport prompt' }))
  expect(await modal.findByText('Teleport prompt copied.')).toBeVisible()
  expect(invoke.mock.calls).toEqual([['preview_session_teleport', {
    request: { sessionId: 'indexed-export', target: 'codex', targetAccountNote: null },
  }]])
})

test('omits the velocity card when the portfolio is absent', async () => {
  openMissionsWithBoard()
  await screen.findByRole('region', { name: 'Account headroom and calibration' })
  expect(screen.queryByRole('region', { name: 'Project momentum' })).toBeNull()
  expect(screen.queryByRole('button', { name: 'Copy momentum summary' })).toBeNull()
})

const handoffCarryover = {
  totalProjectsWithHandoffs: 2, pendingCount: 1, addressedCount: 1,
  items: [
    { project: 'reader', section: 'Open decisions', text: 'Choose the export retention window.', status: 'pending',
      handoffTimestamp: 1000, ageDays: 6, sessionsSinceHandoff: 0, latestSessionId: null, latestHarness: null },
    { project: 'publisher', section: 'Next steps', text: 'Verify offline publishing for [REDACTED:email].', status: 'likely_addressed',
      handoffTimestamp: 2000, ageDays: 2, sessionsSinceHandoff: 1, latestSessionId: 'new-publish-session', latestHarness: 'Pi' },
  ],
}

test('shows actionable handoffs and filters pending and likely addressed items', async () => {
  openMissionsWithBoard({ ...emptyBoard, handoffCarryover, portfolioVelocity })
  const card = within(await screen.findByRole('region', { name: 'Carried-over next steps' }))
  const totals = within(card.getByLabelText('Carryover totals'))
  expect(totals.getByText('Pending')).toBeVisible()
  expect(totals.getByText('Likely addressed')).toBeVisible()
  expect(totals.getAllByText('1')).toHaveLength(2)
  const filters = within(card.getByRole('group', { name: 'Carryover status' }))
  expect(filters.getByRole('button', { name: 'All' })).toHaveAttribute('aria-pressed', 'true')
  expect(card.getAllByRole('listitem')).toHaveLength(2)

  const pending = filters.getByRole('button', { name: 'Pending' })
  fireEvent.click(pending)
  expect(pending).toHaveAttribute('aria-pressed', 'true')
  const row = within(card.getByRole('listitem'))
  for (const text of ['reader', 'Open decisions', '6d old', 'Choose the export retention window.']) {
    expect(row.getByText(text)).toBeVisible()
  }
  expect(row.queryByRole('button', { name: 'Resume / Teleport' })).toBeNull()

  fireEvent.click(filters.getByRole('button', { name: 'Addressed' }))
  expect(within(card.getByRole('listitem')).getByText('Likely addressed')).toBeVisible()
  expect(card.getByText('Verify offline publishing for [REDACTED:email].')).toBeVisible()
  expect(card.queryByText('reader')).toBeNull()
  expect(screen.getByRole('region', { name: 'Project momentum' })).toBeVisible()
  expect(screen.getByRole('region', { name: 'Search past work' })).toBeVisible()
  expect(screen.getByRole('button', { name: 'Copy morning brief' })).toBeEnabled()
})

test('copies the full carryover digest on request and reports clipboard errors', async () => {
  const writeText = vi.fn().mockRejectedValueOnce(new Error('Clipboard denied')).mockResolvedValue(undefined)
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } })
  openMissionsWithBoard({ ...emptyBoard, handoffCarryover })
  const card = within(await screen.findByRole('region', { name: 'Carried-over next steps' }))
  fireEvent.click(within(card.getByRole('group', { name: 'Carryover status' })).getByRole('button', { name: 'Pending' }))
  const copy = card.getByRole('button', { name: 'Copy carried-over steps' })
  expect(writeText).not.toHaveBeenCalled()
  invoke.mockClear()
  fireEvent.click(copy)
  expect(await card.findByText('Clipboard unavailable.')).toHaveAttribute('role', 'status')
  fireEvent.click(copy)
  expect(await card.findByText('Carryover digest copied.')).toHaveAttribute('role', 'status')
  const digest = writeText.mock.calls[1][0]
  expect(digest).toContain('Carried-over next steps')
  expect(digest).toContain('1 pending · 1 likely addressed')
  expect(digest).toContain('Choose the export retention window.')
  expect(digest).toContain('Verify offline publishing for [REDACTED:email].')
  expect(invoke).not.toHaveBeenCalled()
})

test('opens the latest carryover session through preview-only Teleport', async () => {
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: vi.fn().mockResolvedValue(undefined) } })
  openMissionsWithBoard({ ...emptyBoard, handoffCarryover })
  const card = within(await screen.findByRole('region', { name: 'Carried-over next steps' }))
  invoke.mockClear()
  fireEvent.click(card.getByRole('button', { name: 'Resume / Teleport' }))
  const modal = within(screen.getByRole('dialog', { name: 'Teleport preview' }))
  expect(await modal.findByDisplayValue('Resume the export session.')).toBeVisible()
  fireEvent.click(modal.getByRole('button', { name: 'Copy teleport prompt' }))
  expect(await modal.findByText('Teleport prompt copied.')).toBeVisible()
  expect(invoke.mock.calls).toEqual([['preview_session_teleport', {
    request: { sessionId: 'new-publish-session', target: 'pi', targetAccountNote: null },
  }]])
})

test('omits handoff carryover when no summary is present', async () => {
  openMissionsWithBoard()
  await screen.findByRole('region', { name: 'Account headroom and calibration' })
  expect(screen.queryByRole('region', { name: 'Carried-over next steps' })).toBeNull()
  expect(screen.queryByRole('button', { name: 'Copy carried-over steps' })).toBeNull()
})

test('shows reset countdowns, status badges, and observed daily burn on the runway card', async () => {
  openMissionsWithBoard({ ...emptyBoard, runwaySchedule })
  const card = within(await screen.findByRole('region', { name: 'Allowance and resets' }))
  const [first, second] = card.getAllByRole('listitem')
  const codex = within(first)
  const claude = within(second)
  for (const label of ['Codex', 'Hot', '14% remaining', 'Resets in 3h 15m', '5-hour window',
    '12.5 requests/day · 800 tokens/day · $0.125/day', runwaySchedule[0].paceLabel!, runwaySchedule[0].guidance]) {
    expect(codex.getByText(label)).toBeVisible()
  }
  for (const label of ['Claude Code', 'Stale', 'No allowance reading', 'Reset unknown', runwaySchedule[1].guidance]) {
    expect(claude.getByText(label)).toBeVisible()
  }
  expect(claude.queryByText(/\/day/)).toBeNull()
})

test('copies only the runway summary and reports clipboard failure and retry success inline', async () => {
  const writeText = vi.fn().mockRejectedValueOnce(new Error('Clipboard denied')).mockResolvedValue(undefined)
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } })
  openMissionsWithBoard({ ...emptyBoard, runwaySchedule })
  const card = within(await screen.findByRole('region', { name: 'Allowance and resets' }))
  const button = card.getByRole('button', { name: 'Copy allowance summary' })
  expect(writeText).not.toHaveBeenCalled()
  invoke.mockClear()
  fireEvent.click(button)
  expect(await card.findByText('Clipboard unavailable.')).toHaveAttribute('role', 'status')
  fireEvent.click(button)
  expect(await card.findByText('Allowance summary copied.')).toHaveAttribute('role', 'status')
  const summary = [
    'Allowance and resets', '',
    'Codex · Hot · 14% remaining · Resets in 3h 15m · 5-hour window',
    '7d average · 12.5 requests/day · 800 tokens/day · $0.125/day',
    runwaySchedule[0].paceLabel, runwaySchedule[0].guidance, '',
    'Claude Code · Stale · No allowance reading · Reset unknown', runwaySchedule[1].guidance,
  ].join('\n')
  expect(writeText.mock.calls).toEqual([[summary], [summary]])
  expect(invoke).not.toHaveBeenCalled()
})

test.each([[], undefined])('omits the runway card when the schedule is empty or absent (%j)', async (schedule) => {
  openMissionsWithBoard(schedule ? { ...emptyBoard, runwaySchedule: schedule } : emptyBoard)
  await screen.findByRole('region', { name: 'Account headroom and calibration' })
  expect(screen.queryByRole('region', { name: 'Allowance and resets' })).toBeNull()
  expect(screen.queryByRole('button', { name: 'Copy allowance summary' })).toBeNull()
})

const placementAdvisor = [
  { profile: 'heavy_build', label: 'Heavy Build / Refactor', rationale: 'Claude Code has consistent model-effort ratings.' },
  { profile: 'quick_fix', label: 'Quick Fix / Triage', rationale: 'Codex has the most live headroom.' },
  { profile: 'deep_research', label: 'Deep Research / Design', rationale: 'Claude Code has steady pace for longer work.' },
  { profile: 'code_review', label: 'Code Review / Audit', rationale: 'Codex has room for the next review.' },
].map((work, index) => index % 2 === 0 ? {
  ...work, recommendedHarness: 'Claude Code', recommendedTarget: 'claude', fallbackHarness: 'Codex',
  remainingPercent: 76, paceStatus: 'On pace to reset', launchCommand: 'claude',
} : {
  ...work, recommendedHarness: 'Codex', recommendedTarget: 'codex', fallbackHarness: 'Claude Code',
  remainingPercent: 84, paceStatus: 'On pace to reset', launchCommand: 'codex',
})

test('shows all placement profiles, their live headroom, pace, and rationale', async () => {
  invoke.mockImplementation(async (command: string) => {
    if (command === 'mission_board') return { ...emptyBoard, placementAdvisor }
    if (command === 'session_catalog') return { sessions: [], warnings: [] }
    if (command === 'last_session_scan') return null
    return []
  })
  render(<App />)
  fireEvent.click(screen.getByRole('button', { name: 'Missions' }))
  const advisor = within(await screen.findByRole('region', { name: 'Where to run work' }))
  const rows = advisor.getAllByRole('listitem')
  expect(rows).toHaveLength(4)
  for (const [index, work] of placementAdvisor.entries()) {
    const row = within(rows[index])
    expect(row.getByRole('heading', { name: work.label })).toBeVisible()
    expect(row.getByText(work.recommendedHarness, { exact: true })).toBeVisible()
    expect(row.getByText(`${work.remainingPercent}% remaining`)).toBeVisible()
    expect(row.getByText(work.paceStatus)).toBeVisible()
    expect(row.getByText(work.rationale)).toBeVisible()
    expect(row.queryByRole('button', { name: /Teleport/ })).toBeNull()
  }
})

test('copies the selected placement command and shows inline clipboard feedback', async () => {
  const writeText = vi.fn().mockResolvedValue(undefined).mockRejectedValueOnce(new Error('Clipboard denied'))
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } })
  invoke.mockImplementation(async (command: string) => {
    if (command === 'mission_board') return { ...emptyBoard, placementAdvisor }
    if (command === 'session_catalog') return { sessions: [], warnings: [] }
    if (command === 'last_session_scan') return null
    return []
  })
  render(<App />)
  fireEvent.click(screen.getByRole('button', { name: 'Missions' }))
  const advisor = within(await screen.findByRole('region', { name: 'Where to run work' }))
  const [, quickFix] = advisor.getAllByRole('listitem')
  const row = within(quickFix)
  const button = row.getByRole('button', { name: 'Copy command' })
  invoke.mockClear()
  fireEvent.click(button)
  expect(await row.findByText('Clipboard unavailable. Select the command to copy it manually.')).toBeVisible()
  fireEvent.click(button)
  expect(await row.findByText('Command copied.')).toHaveAttribute('role', 'status')
  expect(writeText.mock.calls).toEqual([['codex'], ['codex']])
  expect(invoke).not.toHaveBeenCalled()
})

test('opens a copy-only Teleport preview for the newest eligible mission session and recommended target', async () => {
  const older = {
    repo: 'example/older', repoKey: 'older', tier: 'focus', goal: '', milestone: '', needsOwner: true, openDecisions: [],
    sessionCountsByHarness: {}, latestSessionId: 'older-session', latestHarness: 'Claude Code', latestSessionAt: 1,
    openPrs: null, failingChecks: null, topAction: null, switchRecommendation: null, catchUp: null,
  }
  const latest = { ...older, repo: 'example/latest', repoKey: 'latest', needsOwner: false,
    latestSessionId: 'latest-session', latestHarness: 'Pi', latestSessionAt: 2 }
  const unavailable = { ...latest, repo: 'example/unavailable', repoKey: 'unavailable', latestSessionId: null, latestSessionAt: 3 }
  const writeText = vi.fn().mockResolvedValue(undefined)
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } })
  invoke.mockImplementation(async (command: string) => {
    if (command === 'mission_board') return {
      ...emptyBoard, missions: [older, unavailable, latest],
      placementAdvisor: [{ ...placementAdvisor[0], recommendedTarget: null }, ...placementAdvisor.slice(1)],
    }
    if (command === 'preview_session_teleport') return {
      session: { id: 'latest-session', sourceTool: 'Pi', project: 'latest', turnCount: 2 },
      target: 'codex', prompt: 'Resume the indexed session', launchCommand: 'codex',
      git: null, maskedCount: 0, redactionNotice: 'Preview is ready.',
    }
    if (command === 'session_catalog') return { sessions: [], warnings: [] }
    if (command === 'last_session_scan') return null
    return []
  })
  render(<App />)
  fireEvent.click(screen.getByRole('button', { name: 'Missions' }))
  const advisor = within(await screen.findByRole('region', { name: 'Where to run work' }))
  const [heavyBuild, quickFix] = advisor.getAllByRole('listitem')
  expect(within(heavyBuild).queryByRole('button', { name: 'Preview teleport' })).toBeNull()
  invoke.mockClear()
  fireEvent.click(within(quickFix).getByRole('button', { name: 'Preview teleport' }))
  const dialog = within(screen.getByRole('dialog', { name: 'Teleport preview' }))
  expect(dialog.getByLabelText('Destination tool')).toHaveValue('codex')
  const command = await dialog.findByLabelText('Launch command (preview only)')
  expect(command).toHaveValue('codex')
  expect(command).toHaveAttribute('readonly')
  expect(dialog.getByLabelText('Teleport prompt')).toHaveValue('Resume the indexed session')
  fireEvent.click(dialog.getByRole('button', { name: 'Copy launch command' }))
  expect(await dialog.findByText('Launch command copied.')).toBeVisible()
  fireEvent.click(dialog.getByRole('button', { name: 'Copy teleport prompt' }))
  expect(await dialog.findByText('Teleport prompt copied.')).toBeVisible()
  expect(writeText.mock.calls).toEqual([['codex'], ['Resume the indexed session']])
  expect(invoke.mock.calls).toEqual([['preview_session_teleport', {
    request: { sessionId: 'latest-session', target: 'codex', targetAccountNote: null },
  }]])
})

test.each([{ placementAdvisor: [] }, {}])('omits the placement card without recommendations (%j)', async (emptyPlacement) => {
  invoke.mockImplementation(async (command: string) => {
    if (command === 'mission_board') return { ...emptyBoard, ...emptyPlacement }
    if (command === 'session_catalog') return { sessions: [], warnings: [] }
    if (command === 'last_session_scan') return null
    return []
  })
  render(<App />)
  fireEvent.click(screen.getByRole('button', { name: 'Missions' }))
  await screen.findByRole('region', { name: 'Account headroom and calibration' })
  expect(screen.queryByRole('region', { name: 'Where to run work' })).toBeNull()
})

test('submits a triage answer only on Submit, keeps it on error, and refreshes after success', async () => {
  const decision = {
    id: 'decision-1', kind: 'decision', repo: 'example/reader', repoKey: 'reader', askId: 'reviewed-revision',
    summary: 'Change the export milestone?', detail: 'Owner decision blocking charter progress', answerOptions: ['next', 'keep'],
  }
  let answered = false
  let attempts = 0
  invoke.mockImplementation(async (command: string) => {
    switch (command) {
      case 'mission_board': return answered ? emptyBoard : { ...emptyBoard, triageItems: [decision] }
      case 'answer_ask':
        if (attempts++ === 0) throw new Error('The decision could not be saved. Try again.')
        answered = true
        return null
      case 'session_catalog': return { sessions: [], warnings: [] }
      case 'last_session_scan': return null
      default: return []
    }
  })
  render(<App />)
  fireEvent.click(screen.getByRole('button', { name: 'Missions' }))
  const triage = within(await screen.findByRole('region', { name: 'Needs attention (1)' }))
  expect(triage.getByText('example/reader')).toBeVisible()
  expect(triage.getByText(decision.summary)).toBeVisible()
  expect(triage.queryByRole('textbox', { name: 'Your answer' })).toBeNull()
  invoke.mockClear()
  fireEvent.click(triage.getByRole('button', { name: 'Answer' }))
  expect(triage.getByText('Choose from next, keep.')).toBeVisible()
  const input = triage.getByRole('textbox', { name: 'Your answer' })
  const submit = triage.getByRole('button', { name: 'Submit answer' })
  expect(submit).toBeDisabled()
  fireEvent.change(input, { target: { value: 'next' } })
  fireEvent.keyDown(input, { key: 'Enter' })
  expect(invoke).not.toHaveBeenCalled()

  const answerCall = ['answer_ask', { reviewed: { revision: 'reviewed-revision' }, label: 'next' }]
  fireEvent.click(submit)
  expect(await triage.findByRole('alert')).toHaveTextContent('The decision could not be saved. Try again.')
  expect(input).toHaveValue('next')
  expect(invoke.mock.calls).toEqual([answerCall])

  fireEvent.click(submit)
  await waitFor(() => expect(screen.queryByRole('region', { name: /^Needs attention/ })).toBeNull())
  expect(invoke.mock.calls).toEqual([answerCall, answerCall, ['mission_board']])
})

test('filters the triage inbox and opens only a prefilled Teleport preview for a failing PR', async () => {
  const decision = {
    id: 'question-1', kind: 'decision', repo: 'example/[REDACTED:email]', repoKey: 'reader', askId: null,
    summary: 'Which platforms need exports?', detail: 'Owner decision blocking charter progress',
  }
  const pr = {
    id: 'pr-14', kind: 'failing_pr', repo: 'example/[REDACTED:email]', repoKey: 'reader',
    summary: 'Repair offline export', detail: '2 failing checks on PR #14',
    sourceSessionId: 'indexed-reader', sourceHarness: 'Claude Code', teleportDestination: 'codex',
  }
  const unavailable = { ...pr, id: 'pr-21', repo: 'example/backup', repoKey: 'backup', summary: 'Repair backups',
    detail: 'Failing checks on PR #21', sourceSessionId: null, sourceHarness: null, teleportDestination: null }
  const mission = {
    tier: 'focus', goal: '', milestone: '', needsOwner: false, openDecisions: [], sessionCountsByHarness: {},
    openPrs: 1, failingChecks: 1, topAction: null, switchRecommendation: null, catchUp: null,
  }
  const missions = [
    { ...mission, repo: 'example/reader', repoKey: 'reader', needsOwner: true, latestHarness: 'Claude Code', latestSessionId: 'indexed-reader',
      switchRecommendation: { recommendedHarness: 'Codex', shouldSwitch: true, reason: 'Codex has more headroom.', headroomSummary: '84% remaining' },
      catchUp: { staleHours: 25, lastHarness: 'Claude Code', sessionId: 'indexed-reader', lastSummary: 'Export checks failed.',
        openDecisionsCount: 1, nextStep: 'Check export' } },
    { ...mission, repo: 'example/backup', repoKey: 'backup', latestHarness: null, latestSessionId: null },
  ]
  invoke.mockImplementation(async (command: string) => {
    switch (command) {
      case 'mission_board': return { ...emptyBoard, missions, triageItems: [decision, pr, unavailable] }
      case 'build_session_teleport': return { prompt: 'Resume the export session', launchCommand: 'codex', git: null, maskedCount: 0, redactionNotice: 'Preview is ready.' }
      case 'session_catalog': return { sessions: [], warnings: [] }
      case 'last_session_scan': return null
      default: return []
    }
  })
  render(<App />)
  fireEvent.click(screen.getByRole('button', { name: 'Missions' }))
  const inbox = await screen.findByRole('region', { name: 'Needs attention (3)' })
  const [question, failure, noSession] = within(inbox).getAllByRole('listitem')
  expect(question).toHaveTextContent(decision.summary)
  expect(within(question).queryByRole('button', { name: 'Answer' })).toBeNull()
  expect(failure).toHaveTextContent('2 failing checks on PR #14')
  expect(noSession).toHaveTextContent(unavailable.summary)
  expect(within(noSession).queryByRole('button', { name: 'Teleport to fix' })).toBeNull()

  fireEvent.click(screen.getByRole('button', { name: 'Needs you (1)' }))
  expect(inbox).toHaveAccessibleName('Needs attention (1)')
  expect(within(inbox).queryByText(pr.summary)).toBeNull()
  fireEvent.click(screen.getByRole('button', { name: 'Quiet over a day (1)' }))
  expect(inbox).toHaveAccessibleName('Needs attention (2)')
  expect(within(inbox).queryByText(unavailable.summary)).toBeNull()
  const harness = screen.getByRole('combobox', { name: 'Harness' })
  fireEvent.change(harness, { target: { value: 'Pi' } })
  expect(screen.queryByRole('region', { name: /^Needs attention/ })).toBeNull()
  fireEvent.change(harness, { target: { value: 'Codex' } })

  invoke.mockClear()
  fireEvent.click(screen.getByRole('button', { name: 'Teleport to fix' }))
  const dialog = within(screen.getByRole('dialog', { name: 'Move session' }))
  expect(dialog.getByLabelText('Destination tool')).toHaveValue('codex')
  const preview = await dialog.findByLabelText('Launch command (preview only)')
  expect(preview).toHaveValue('codex')
  expect(preview).toHaveAttribute('readonly')
  expect(dialog.getByLabelText('Teleport prompt')).toHaveValue('Resume the export session')
  expect(invoke.mock.calls).toEqual([['build_session_teleport', {
    request: { sessionId: 'indexed-reader', target: 'codex', targetAccountNote: null },
  }]])
})

test('copies the exact morning brief and opens a selectable preview if the clipboard fails', async () => {
  const markdown = '# Morning Portfolio Brief\n\n1 mission · 0 need owner attention\n'
  const writeText = vi.fn().mockResolvedValue(undefined).mockRejectedValueOnce(new Error('Clipboard denied'))
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } })
  invoke.mockImplementation(async (command: string) => {
    if (command === 'mission_board') return { ...emptyBoard, morningBriefMarkdown: markdown }
    if (command === 'session_catalog') return { sessions: [], warnings: [] }
    if (command === 'last_session_scan') return null
    return []
  })
  render(<App />)
  fireEvent.click(screen.getByRole('button', { name: 'Missions' }))
  await screen.findByRole('region', { name: 'Account headroom and calibration' })
  expect(screen.queryByRole('region', { name: /^Needs attention/ })).toBeNull()

  const copy = screen.getByRole('button', { name: 'Copy morning brief' })
  const preview = { name: 'Morning brief Markdown' }
  expect(screen.queryByRole('textbox', preview)).toBeNull()
  invoke.mockClear()
  fireEvent.click(copy)
  expect(await screen.findByText('Clipboard unavailable. Select the preview to copy it manually.')).toHaveAttribute('role', 'status')
  expect(screen.getByRole('textbox', preview)).toHaveValue(markdown)
  expect(screen.getByRole('textbox', preview)).toHaveAttribute('readonly')
  expect(writeText).toHaveBeenLastCalledWith(markdown)

  fireEvent.click(screen.getByRole('button', { name: 'Hide brief' }))
  fireEvent.click(screen.getByRole('button', { name: 'Preview brief' }))
  expect(screen.getByRole('textbox', preview)).toHaveValue(markdown)
  fireEvent.click(copy)
  expect(await screen.findByText('Copied')).toHaveAttribute('role', 'status')
  expect(screen.queryByText(/Clipboard unavailable/)).toBeNull()
  expect(writeText).toHaveBeenLastCalledWith(markdown)
  expect(invoke).not.toHaveBeenCalled()
})

test('combines focus and harness filters and keeps Teleport available on matching missions', async () => {
  const mission = {
    tier: 'focus', goal: '', milestone: '', needsOwner: false, openDecisions: [], sessionCountsByHarness: {},
    openPrs: null, failingChecks: null, topAction: null, switchRecommendation: null, catchUp: null,
  }
  const missions = [
    { ...mission, repo: 'example/owner', needsOwner: true, openDecisions: ['Approve offline export?'],
      latestSessionId: 'indexed-owner', latestHarness: 'Claude Code', switchRecommendation: {
        recommendedHarness: 'Codex', shouldSwitch: true, reason: 'Codex has more headroom.', headroomSummary: '84% remaining',
        sourceSessionId: 'indexed-owner', teleportDestination: 'codex', effortHint: null,
      } },
    { ...mission, repo: 'example/stale', latestSessionId: 'indexed-stale', latestHarness: 'Pi',
      catchUp: { staleHours: 24, lastHarness: 'Pi', sessionId: 'indexed-stale', lastSummary: 'Offline export is ready.',
        openDecisionsCount: 0, nextStep: 'Verify export' } },
    { ...mission, repo: 'example/fresh', latestSessionId: 'indexed-fresh', latestHarness: 'Antigravity' },
  ]
  invoke.mockImplementation(async (command: string) => {
    switch (command) {
      case 'mission_board': return { ...emptyBoard, missions }
      case 'session_catalog': return { sessions: [], warnings: [] }
      case 'last_session_scan': return null
      case 'build_session_teleport': return { prompt: 'Resume the stale Pi session', launchCommand: 'pi', git: null, maskedCount: 0, redactionNotice: 'No sensitive patterns detected.' }
      default: return []
    }
  })
  render(<App />)
  fireEvent.click(screen.getByRole('button', { name: 'Missions' }))
  await screen.findByText('example/owner')

  const all = screen.getByRole('button', { name: 'All' })
  const owner = screen.getByRole('button', { name: 'Needs you (1)' })
  const stale = screen.getByRole('button', { name: 'Quiet over a day (1)' })
  const harness = screen.getByRole('combobox', { name: 'Harness' })
  function expectRepos(...repos: string[]) {
    expect(screen.queryAllByRole('article').map(card => within(card).getByText(/^example\//).textContent)).toEqual(repos)
  }
  expect(all).toHaveAttribute('aria-pressed', 'true')
  expectRepos('example/owner', 'example/stale', 'example/fresh')
  invoke.mockClear()
  fireEvent.click(owner)
  expect(owner).toHaveAttribute('aria-pressed', 'true')
  expectRepos('example/owner')
  fireEvent.change(harness, { target: { value: 'Codex' } })
  expectRepos('example/owner')
  fireEvent.change(harness, { target: { value: 'Claude Code' } })
  expectRepos('example/owner')
  fireEvent.change(harness, { target: { value: 'Pi' } })
  expectRepos()
  expect(screen.getByText('No missions match the current filter')).toBeVisible()
  fireEvent.click(screen.getByRole('button', { name: 'Reset filters' }))
  expect(all).toHaveAttribute('aria-pressed', 'true')
  expect(harness).toHaveDisplayValue('All harnesses')
  expectRepos('example/owner', 'example/stale', 'example/fresh')
  fireEvent.change(harness, { target: { value: 'Antigravity' } })
  expectRepos('example/fresh')
  fireEvent.change(harness, { target: { value: 'Pi' } })
  expectRepos('example/stale')
  fireEvent.change(harness, { target: { value: '' } })
  fireEvent.click(stale)
  expectRepos('example/stale')
  expect(invoke).not.toHaveBeenCalled()

  fireEvent.click(screen.getByRole('button', { name: 'Preview teleport' }))
  const modal = within(screen.getByRole('dialog', { name: 'Move session' }))
  expect(modal.getByLabelText('Destination tool')).toHaveValue('pi')
  expect(await modal.findByDisplayValue('Resume the stale Pi session')).toBeVisible()
  expect(invoke.mock.calls).toEqual([['build_session_teleport', {
    request: { sessionId: 'indexed-stale', target: 'pi', targetAccountNote: null },
  }]])
})

test('opens a prefilled Teleport preview from mission recommendations and low-headroom alerts', async () => {
  const now = Math.floor(Date.now() / 1000)
  const recommendation = {
    recommendedHarness: 'Codex', shouldSwitch: true,
    reason: 'Claude Code has 12% remaining. Codex has 84% available.', headroomSummary: '84% remaining',
    sourceSessionId: 'indexed-latest', teleportDestination: 'codex',
    effortHint: 'model-effort skew: too-high (consider lower effort)',
  }
  const review = {
    repo: 'example/reader', tier: 'focus', goal: 'Make notes portable', milestone: 'Verify offline export',
    needsOwner: true, openDecisions: ['Should exports include attachments?'],
    sessionCountsByHarness: { 'Claude Code': 2, Codex: 4, Pi: 1, Antigravity: 3 },
    latestSessionId: 'indexed-latest', latestHarness: 'Claude Code', openPrs: 2, failingChecks: 1,
    switchRecommendation: recommendation,
    topAction: { task: 'Fix the export checks', reason: 'The export pull request is red.', harness: 'Codex', harnessReasons: [] },
  }
  const active = { ...review, repo: 'example/kiln', goal: 'Ship the first backup flow', milestone: '', needsOwner: false,
    openDecisions: [], latestSessionId: null, latestHarness: null, openPrs: null, failingChecks: null, topAction: null,
    switchRecommendation: { ...recommendation, sourceSessionId: null, reason: 'Continue in Codex (84% headroom).' } }
  invoke.mockImplementation(async (command: string) => {
    switch (command) {
      case 'session_catalog': return { sessions: [], warnings: [] }
      case 'last_session_scan': return null
      case 'mission_board': return {
        ...emptyBoard, missions: [review, active],
        headroomAlerts: [{ harness: 'Claude Code', switchRecommendation: {
          ...recommendation, sourceSessionId: 'other-session',
        } }],
        headroom: [
          { harness: 'Claude Code', remainingPercent: 12, window: 'Weekly', observedAt: now, resetsAt: now + 4500, stale: false },
          { harness: 'Codex', remainingPercent: 84, window: '5h', observedAt: now, resetsAt: now + 900, stale: false, paceHint: 'Plenty of expiring allowance before reset' },
          { harness: 'Antigravity', remainingPercent: 92, window: 'Gemini', observedAt: now - 2000, resetsAt: null, stale: true },
        ],
        calibration: [{ harness: 'Codex', agreementPercent: 60, ratedCount: 5, skew: ['too-high'] }],
      }
      case 'build_session_teleport': return { prompt: 'Continue from the indexed session', launchCommand: 'codex', git: null, maskedCount: 0, redactionNotice: 'No sensitive patterns detected.' }
      default: return []
    }
  })
  render(<App />)
  const tab = screen.getByRole('button', { name: 'Missions' })
  fireEvent.click(tab)
  expect(tab).toHaveAttribute('aria-current', 'page')

  const strip = within(await screen.findByRole('region', { name: 'Account headroom and calibration' }))
  expect(screen.queryByText('Recent handoffs', { selector: 'summary' })).toBeNull()
  expect(screen.queryByRole('region', { name: 'Account pace' })).toBeNull()
  expect(screen.queryByRole('heading', { name: 'Pick up where I left off' })).toBeNull()
  expect(strip.getByText('12% remaining')).toBeVisible()
  expect(strip.getByText('Resets in 1h 15m')).toBeVisible()
  expect(strip.getByText('92% remaining')).toBeVisible()
  expect(strip.getByText('Stale reading')).toBeVisible()
  expect(strip.getByText('Antigravity / Gemini')).toBeVisible()
  expect(strip.getByText('84% remaining')).toBeVisible()
  expect(strip.getByText('Plenty of expiring allowance before reset')).toBeVisible()
  expect(strip.getByText(/Codex model-effort feedback.*60% rated right.*5 rated turns.*net too high skew/i)).toBeVisible()

  const decisions = within(screen.getByRole('region', { name: 'Needs your decision' }))
  expect(decisions.getByText('Make notes portable')).toBeVisible()
  expect(decisions.getByText('Verify offline export')).toBeVisible()
  expect(decisions.getByText('Should exports include attachments?')).toBeVisible()
  expect(decisions.getByText('Claude Code 2')).toBeVisible()
  expect(decisions.getByText('Pi 1')).toBeVisible()
  expect(decisions.getByText('Antigravity 3')).toBeVisible()
  expect(decisions.getByText('1 PR with failing checks')).toBeVisible()
  expect(decisions.getByText('Fix the export checks')).toBeVisible()
  expect(decisions.getByText(recommendation.reason)).toBeVisible()
  const missions = within(screen.getByRole('region', { name: 'Active missions' }))
  expect(missions.getByText('Ship the first backup flow')).toBeVisible()
  expect(missions.getByText('Continue in Codex (84% headroom).')).toBeVisible()
  expect(missions.queryByText('Make notes portable')).toBeNull()
  expect(missions.queryByRole('button', { name: /Teleport|Continue in/ })).toBeNull()

  async function expectPreview(button: HTMLElement, sessionId: string, target: string) {
    fireEvent.click(button)
    const modal = within(screen.getByRole('dialog', { name: 'Move session' }))
    expect(modal.getByLabelText('Destination tool')).toHaveValue(target)
    expect(await modal.findByDisplayValue('Continue from the indexed session')).toBeVisible()
    expect(modal.getByLabelText('Launch command (preview only)')).toHaveAttribute('readonly')
    expect(invoke).toHaveBeenLastCalledWith('build_session_teleport', {
      request: { sessionId, target, targetAccountNote: null },
    })
    fireEvent.click(modal.getByRole('button', { name: 'Close' }))
  }
  await expectPreview(decisions.getByRole('button', { name: 'Switch to Codex' }), 'indexed-latest', 'codex')
  expect(strip.getByText('Claude Code headroom is low')).toBeVisible()
  expect(strip.getByText('model-effort skew: too-high (consider lower effort)')).toBeVisible()
  await expectPreview(strip.getByRole('button', { name: 'Switch to Codex' }), 'other-session', 'codex')
})

test('reopens a recent handoff as a preview and refreshes the drawer after a new copy', async () => {
  const saved = {
    id: 'saved-handoff', recordedAt: Date.now() - 120_000, missionRepo: 'example/reader',
    sourceSessionId: 'indexed-handoff', sourceHarness: 'Claude Code',
    destinationHarness: 'Codex', destinationTarget: 'codex', summaryPreview: '3 user turns · [REDACTED:email]',
  }
  let handoffs = [saved]
  let boardUnavailable = false
  const writeText = vi.fn().mockResolvedValue(undefined)
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } })
  invoke.mockImplementation(async (command: string, args) => {
    switch (command) {
      case 'session_catalog': return { sessions: [], warnings: [] }
      case 'last_session_scan': return null
      case 'mission_board':
        if (boardUnavailable) throw new Error('Mission Board unavailable')
        return { ...emptyBoard, recentHandoffs: handoffs,
          morningBriefMarkdown: `# Morning Portfolio Brief\n\n${handoffs.map(entry => `${entry.sourceHarness} → ${entry.destinationHarness}`).join('\n')}` }
      case 'list_session_handoffs': return handoffs
      case 'build_session_teleport': return {
        session: { id: saved.sourceSessionId, sourceTool: saved.sourceHarness, project: 'reader', turnCount: 3 },
        target: args.request.target, prompt: `Continue in ${args.request.target}`, launchCommand: args.request.target,
        git: null, maskedCount: 0, redactionNotice: 'No sensitive patterns detected.',
      }
      case 'record_session_handoff':
        handoffs = [{ ...saved, ...args.request, id: 'new-copy', recordedAt: Date.now(), destinationHarness: 'Pi' }, ...handoffs]
        return
      default: return []
    }
  })
  render(<App />)
  fireEvent.click(screen.getByRole('button', { name: 'Missions' }))

  const summary = await screen.findByText('Recent handoffs', { selector: 'summary' })
  expect(summary.closest('details')).not.toHaveAttribute('open')
  fireEvent.click(summary)
  expect(screen.getByText('Claude Code → Codex')).toBeVisible()
  expect(screen.getByText('example/reader')).toBeVisible()
  expect(screen.getByText('2 min ago')).toBeVisible()
  expect(screen.getByText(saved.summaryPreview)).toBeVisible()

  invoke.mockClear()
  fireEvent.click(screen.getByRole('button', { name: 'Reopen teleport' }))
  const modal = within(screen.getByRole('dialog', { name: 'Move session' }))
  expect(modal.getByLabelText('Destination tool')).toHaveValue('codex')
  expect(await modal.findByDisplayValue('Continue in codex')).toBeVisible()
  expect(modal.getByLabelText('Launch command (preview only)')).toHaveAttribute('readonly')
  expect(invoke.mock.calls).toEqual([['build_session_teleport', {
    request: { sessionId: saved.sourceSessionId, target: 'codex', targetAccountNote: null },
  }]])
  expect(writeText).not.toHaveBeenCalled()

  fireEvent.change(modal.getByLabelText('Destination tool'), { target: { value: 'pi' } })
  expect(await modal.findByDisplayValue('Continue in pi')).toBeVisible()
  fireEvent.click(modal.getByRole('button', { name: 'Copy teleport prompt' }))
  expect(await modal.findByText('Teleport prompt copied.')).toBeVisible()
  fireEvent.click(modal.getByRole('button', { name: 'Close' }))
  expect(await screen.findByText('Claude Code → Pi')).toBeVisible()
  expect(screen.getAllByText('example/reader')).toHaveLength(2)
  fireEvent.click(screen.getByRole('button', { name: 'Preview brief' }))
  expect(screen.getByRole('textbox', { name: 'Morning brief Markdown' })).toHaveValue('# Morning Portfolio Brief\n\nClaude Code → Pi\nClaude Code → Codex')

  boardUnavailable = true
  handoffs = [{ ...saved, id: 'next-handoff', destinationHarness: 'Antigravity' }, ...handoffs]
  fireEvent.click(screen.getByRole('button', { name: 'Refresh' }))
  expect(await screen.findByText('Claude Code → Antigravity')).toBeVisible()
  expect(screen.getByRole('button', { name: 'Copy morning brief' })).toBeDisabled()
  expect(screen.queryByRole('textbox', { name: 'Morning brief Markdown' })).toBeNull()
})

test.each([false, true])('shows observed account usage and previews a stale mission (switch recommendation %s)', async (switches) => {
  const target = switches ? 'antigravity' : 'codex'
  invoke.mockImplementation(async (command: string) => {
    switch (command) {
      case 'session_catalog': return { sessions: [], warnings: [] }
      case 'last_session_scan': return null
      case 'mission_board': return {
        ...emptyBoard,
        missions: [{
          repo: 'example/reader', tier: 'focus', goal: 'Make notes portable', milestone: '',
          needsOwner: false, openDecisions: [], sessionCountsByHarness: {},
          latestSessionId: 'indexed-stale', latestHarness: 'Claude Code', openPrs: null, failingChecks: null,
          topAction: { task: 'Verify offline export', reason: 'The next action in the handoff.', harness: 'Codex', harnessReasons: [] },
          switchRecommendation: switches ? {
            recommendedHarness: 'Antigravity', shouldSwitch: true, reason: 'Antigravity has more headroom.',
            headroomSummary: '36% remaining', sourceSessionId: 'indexed-stale', teleportDestination: target, effortHint: null,
          } : null,
          catchUp: { staleHours: 50, lastHarness: 'Claude Code', sessionId: 'indexed-stale',
            lastSummary: 'Export worked for [REDACTED:email].', openDecisionsCount: 0, nextStep: 'Verify offline export' },
        }],
        accountPace: [
          { provider: 'Codex', remainingPercent: 84, stale: false, paceLabel: '42.0% allowance per hour until reset',
            requests7d: 3, tokens7d: 120, costMicros7d: 250000, requests30d: 5, tokens30d: 200, costMicros30d: 350000,
            snapshotTokens: true, historyLimited: false },
          { provider: 'Antigravity', remainingPercent: 36, stale: true, paceLabel: null,
            requests7d: null, tokens7d: null, costMicros7d: null, requests30d: null, tokens30d: null, costMicros30d: null,
            snapshotTokens: false, historyLimited: false },
        ],
      }
      case 'build_session_teleport': return { prompt: 'Resume the indexed export session', launchCommand: target, git: null,
        maskedCount: 1, redactionNotice: 'Email masked.' }
      default: return []
    }
  })
  render(<App />)
  fireEvent.click(screen.getByRole('button', { name: 'Missions' }))

  const pace = within(await screen.findByRole('region', { name: 'Account pace' }))
  expect(pace.getByText('Codex')).toBeVisible()
  expect(pace.getByText('84% remaining')).toBeVisible()
  expect(pace.getByText('42.0% allowance per hour until reset')).toBeVisible()
  const price = (amount: number) => amount.toLocaleString(undefined, { style: 'currency', currency: 'USD' }).replace(/\s+/g, ' ')
  expect(pace.getByText(`${(3).toLocaleString()} requests · ${(120).toLocaleString()} tokens · ${price(0.25)} API price`)).toBeVisible()
  expect(pace.getByText(`${(5).toLocaleString()} requests · ${(200).toLocaleString()} tokens · ${price(0.35)} API price`)).toBeVisible()
  expect(pace.getByText('Includes UTC daily snapshot tokens')).toBeVisible()
  expect(pace.getByText('Antigravity')).toBeVisible()
  expect(pace.getByText('Stale reading')).toBeVisible()
  expect(pace.getByText('No observed usage')).toBeVisible()

  const digest = within(screen.getByRole('region', { name: 'Pick up where I left off' }))
  expect(digest.getByText('2d 2h ago · Claude Code')).toBeVisible()
  expect(digest.getByText('Export worked for [REDACTED:email].')).toBeVisible()
  expect(digest.getByText('Verify offline export')).toBeVisible()
  fireEvent.click(digest.getByRole('button', { name: 'Preview teleport' }))
  const modal = within(screen.getByRole('dialog', { name: 'Move session' }))
  expect(modal.getByLabelText('Destination tool')).toHaveValue(target)
  expect(await modal.findByDisplayValue('Resume the indexed export session')).toBeVisible()
  expect(modal.getByLabelText('Launch command (preview only)')).toHaveAttribute('readonly')
  expect(invoke).toHaveBeenLastCalledWith('build_session_teleport', {
    request: { sessionId: 'indexed-stale', target, targetAccountNote: null },
  })
})
