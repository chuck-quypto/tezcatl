// Invented projects, sessions and times; nothing here comes from a real account.
const now = new Date()
const at = (hour: number, minute = 0) => { const d = new Date(now); d.setHours(hour, minute, 0, 0); return d }
const iso = (hour: number, minute = 0) => at(hour, minute).toISOString()
const session = (id: string, project: string, harness: string, title: string, from: [number, number], to: [number, number], latestMessage: string, extra = {}) => ({
  id, source: 'sample', path: `${id}.jsonl`, session: id, parentSession: null, harness, kind: 'main', title, titleOrigin: 'title',
  project, started: iso(...from), lastActive: iso(...to), description: '', latestMessage, openingEvidence: null, latestEvidence: null,
  passages: 12, active: false, newSinceLastLook: false, fingerprint: id, ...extra,
})
const home = '/home/you/code'
const sessions = [
  session('s1', `${home}/trailmap`, 'Claude Code', 'Offline tile cache', [8, 5], [9, 40], 'Done: the cache survives restarts and the tests pass. The PR is up for review.', { active: true, newSinceLastLook: true }),
  session('s2', `${home}/trailmap`, 'Codex', 'Review the tile cache PR', [9, 45], [10, 10], 'Two findings: evict by size, not count, and close the file handle on error.', { newSinceLastLook: true }),
  session('s3', `${home}/inkwell`, 'Codex', 'Fix Windows path tests', [7, 10], [7, 55], 'The parser works; two tests still fail on backslash paths.'),
  session('s4', `${home}/ledger-lite`, 'Pi', 'CSV import', [6, 30], [7, 5], 'Import handles quoted commas now. Next: dates in other locales.'),
]
const groups = [
  { key: 'trailmap', name: 'trailmap', path: `${home}/trailmap`, lastActive: at(10, 10).getTime(), sessions: [sessions[0], sessions[1]], workers: 1, approvals: 0 },
  { key: 'inkwell', name: 'inkwell', path: `${home}/inkwell`, lastActive: at(7, 55).getTime(), sessions: [sessions[2]], workers: 0, approvals: 0 },
  { key: 'ledger-lite', name: 'ledger-lite', path: `${home}/ledger-lite`, lastActive: at(7, 5).getTime(), sessions: [sessions[3]], workers: 0, approvals: 0 },
]
const project = (name: string) => ({ name: `you/${name}`, url: `https://github.com/you/${name}`, description: '', private: false, archived: false, fork: false, pushedAt: iso(9), decision: 'tracked', decided: 1, missing: false })
const report = `# Portfolio report

## Decisions needed

- **you/ledger-lite** has stalled for 3 weeks. Recommended: move it to maintain.

## What moved

### you/trailmap

- Opened #41 Offline tile cache

### you/inkwell

- Pushed 3 commits

## Blocked

- you/inkwell: #18 Windows paths has failing checks

## Next

1. **you/inkwell**: Fix the failing checks on #18 Windows paths (Codex)
2. **you/trailmap**: Review and merge #41 Offline tile cache (Claude Code, start with a review)
`
const status = (name: string, checks: string, recent: number) => ({
  name: `you/${name}`, url: '', description: '', pushedAt: iso(9), fetched: now.getTime(), error: null,
  remote: { pulls: checks ? [{ number: 18, title: 'Windows paths', url: '', draft: false, author: 'you', updated: iso(8), checks, review: '', mergeable: 'MERGEABLE' }] : [], issues: [], commits: [], documents: [] },
  sessions: { recent, harnesses: [['Codex', recent]], lastActive: iso(9), latest: [], folders: [`${home}/${name}`] },
})

const passage = (id: string, project: string, hour: number, role: string, text: string) => ({ id, source: 'claude', path: `${id}.jsonl`, offset: 0, length: 1, line: 4, digest: '', session: id, project: `${home}/${project}`, timestamp: iso(hour), role, text })
const signal = (id: string, kind: string, project: string, hour: number, role: string, quote: string) => ({ kind, quote, project, hit: passage(id, project, hour, role, quote) })
const lessons = [
  { topic: 'handoffs', title: 'Agents hand blocked steps back to you', about: 'An agent stops and asks you to approve, type, paste or run something it could not do itself.', count: 14, sessions: 9, projects: ['inkwell', 'ledger-lite', 'trailmap'], days: 8, waits: 11, cost: 41, kinds: {}, state: { state: 'open', since: 0, fix: '', note: '', history: [] }, verdict: null, before: 0, after: 0, suggestedFix: 'session', prompt: 'I want to fix a recurring problem at its root, not one incident at a time.',
    signals: [signal('h1', 'handoff', 'inkwell', 9, 'assistant', "You'll need to approve the permission prompt in the release chat, then type allow."), signal('h2', 'stall', 'inkwell', 9, 'user', 'Are you still waiting on me?'), signal('h3', 'handoff', 'trailmap', 8, 'assistant', 'Please run this one-liner in PowerShell to grant access to the folder.')] },
  { topic: 'scope', title: 'Work drifts outside what you asked', about: 'An agent adds, changes or removes things you did not ask for.', count: 6, sessions: 4, projects: ['trailmap'], days: 4, waits: 0, cost: 10, kinds: {}, state: { state: 'watching', since: Math.floor(now.getTime() / 1000) - 18 * 86400, fix: 'rule', note: 'Scope rule in AGENTS.md', history: [] }, verdict: 'working', before: 5, after: 1, suggestedFix: 'rule', prompt: '',
    signals: [signal('s1', 'pushback', 'trailmap', 7, 'user', "No, I didn't ask for a new settings page. Only fix the parser.")] },
]

const hrs = (h: number) => Math.floor(now.getTime() / 1000) + h * 3600
const board = {
  missions: [
    { repo: 'you/trailmap', repoKey: 'trailmap', tier: 'focus', goal: 'Maps that work with no signal', milestone: 'Offline beta', needsOwner: true, openDecisions: ['Merge #41 before the size-based eviction fix?'],
      sessionCountsByHarness: { 'Claude Code': 6, Codex: 3, Pi: 0, Antigravity: 0 }, latestSessionId: 's2', latestHarness: 'Codex', latestSessionAt: at(10, 10).getTime(), openPrs: 1, failingChecks: 0,
      topAction: { task: 'Review and merge #41 Offline tile cache', reason: 'The PR is ready and a review found two small fixes.', harness: 'Claude Code', harnessReasons: ['Claude Code has the most headroom'] }, switchRecommendation: null, catchUp: null },
    { repo: 'you/inkwell', repoKey: 'inkwell', tier: 'active', goal: 'A note parser that behaves the same on every OS', milestone: '1.0', needsOwner: false, openDecisions: [],
      sessionCountsByHarness: { 'Claude Code': 1, Codex: 4, Pi: 0, Antigravity: 0 }, latestSessionId: 's3', latestHarness: 'Codex', latestSessionAt: at(7, 55).getTime(), openPrs: 1, failingChecks: 1,
      topAction: { task: 'Fix the failing checks on #18 Windows paths', reason: 'Two tests fail on backslash paths.', harness: 'Codex', harnessReasons: ['Codex wrote the parser'] }, switchRecommendation: null, catchUp: null },
    { repo: 'you/ledger-lite', repoKey: 'ledger-lite', tier: 'maintain', goal: 'Import bank CSVs without fuss', milestone: 'Locale dates', needsOwner: false, openDecisions: [],
      sessionCountsByHarness: { 'Claude Code': 0, Codex: 0, Pi: 2, Antigravity: 0 }, latestSessionId: 's4', latestHarness: 'Pi', latestSessionAt: at(7, 5).getTime() - 3 * 86_400_000, openPrs: 0, failingChecks: 0,
      topAction: { task: 'Parse dates in other locales', reason: 'The next step from the last chat.', harness: 'Pi', harnessReasons: [] }, switchRecommendation: null,
      catchUp: { staleHours: 75, lastHarness: 'Pi', sessionId: 's4', lastSummary: 'Import handles quoted commas now.', openDecisionsCount: 0, nextStep: 'Dates in other locales.' } },
  ],
  portfolioDecisions: ['ledger-lite has stalled for 3 weeks. Move it to maintain?'],
  headroom: [
    { harness: 'Claude Code', remainingPercent: 64, window: '5h', resetsAt: hrs(2), observedAt: Math.floor(now.getTime() / 1000), stale: false },
    { harness: 'Codex', remainingPercent: 22, window: 'week', resetsAt: hrs(40), observedAt: Math.floor(now.getTime() / 1000), stale: false },
  ],
  accountPace: [], headroomAlerts: [], calibration: [], notices: [],
  morningBriefMarkdown: report, recentHandoffs: [],
  triageItems: [{ id: 't1', kind: 'failing_pr', repo: 'you/inkwell', repoKey: 'inkwell', askId: null, summary: '#18 Windows paths has failing checks', detail: '2 of 214 tests fail on Windows.', sourceSessionId: 's3', sourceHarness: 'Codex', teleportDestination: null }],
  placementAdvisor: [
    { profile: 'review', label: 'Reviews', recommendedHarness: 'Claude Code', recommendedTarget: null, fallbackHarness: 'Codex', remainingPercent: 64, paceStatus: 'comfortable', rationale: 'Most headroom left this window.', launchCommand: 'claude' },
    { profile: 'build', label: 'Long builds', recommendedHarness: 'Codex', recommendedTarget: null, fallbackHarness: 'Claude Code', remainingPercent: 22, paceStatus: 'watch', rationale: 'Cheaper per task, but watch the weekly limit.', launchCommand: 'codex' },
  ],
  runwaySchedule: [
    { harness: 'Claude Code', remainingPercent: 64, status: 'comfortable', windowLabel: '5-hour window', resetsAt: hrs(2), resetsInLabel: 'in 2 h', paceLabel: 'On pace', guidance: 'Fine for a long session.', dailyRequests7d: 140, dailyTokens7d: 2_100_000, dailyCostUsd7d: 0 },
    { harness: 'Codex', remainingPercent: 22, status: 'watch', windowLabel: 'Weekly', resetsAt: hrs(40), resetsInLabel: 'in 1 day 16 h', paceLabel: 'Ahead of pace', guidance: 'Save it for reviews until it resets.', dailyRequests7d: 90, dailyTokens7d: 1_400_000, dailyCostUsd7d: 0 },
  ],
  portfolioVelocity: { stalledCount: 1, coolingCount: 0, activeCount: 2, idleCount: 0, totalTracked: 3, repos: [
    { repo: 'you/trailmap', tier: 'focus', status: 'active', daysSinceLastSession: 0, sessions7d: 9, sessions30d: 31, openPrs: 1, pendingWorkOrders: 1, stallReason: null, recommendedAction: 'Merge #41', latestSessionId: 's2', latestHarness: 'Codex' },
    { repo: 'you/inkwell', tier: 'active', status: 'active', daysSinceLastSession: 0, sessions7d: 5, sessions30d: 12, openPrs: 1, pendingWorkOrders: 0, stallReason: null, recommendedAction: 'Fix #18', latestSessionId: 's3', latestHarness: 'Codex' },
    { repo: 'you/ledger-lite', tier: 'maintain', status: 'stalled', daysSinceLastSession: 21, sessions7d: 0, sessions30d: 2, openPrs: 0, pendingWorkOrders: 0, stallReason: 'No sessions for 3 weeks', recommendedAction: 'Move to maintain', latestSessionId: 's4', latestHarness: 'Pi' },
  ] },
}
// Open the preview with ?first-run to see the welcome screen with no session folders enabled.
const firstRun = typeof location !== 'undefined' && location.search.includes('first-run')
export function answer(command: string, args?: Record<string, unknown>): unknown {
  switch (command) {
    case 'session_sources': return firstRun ? [] : [{ id: 'claude', root: '~/.claude/projects', harness: 'Claude Code', enabled: true }]
    case 'found_session_sources': return firstRun ? [{ harness: 'claude', root: '~/.claude/projects' }, { harness: 'codex', root: '~/.codex/sessions' }] : []
    case 'last_session_scan': return null
    case 'session_catalog': return { sessions: firstRun ? [] : sessions, warnings: [] }
    case 'today_view': return { heading: now.toLocaleDateString(undefined, { weekday: 'long', month: 'long', day: 'numeric', year: 'numeric' }).replace(/^/, 'Today, '), start: at(0).getTime(), end: at(23, 59).getTime(), groups: firstRun ? [] : groups }
    case 'activity_totals': return (args?.ids as string[]).map((id, i) => ({ id, tokens: [182_000, 64_000, 95_000][i] ?? null, toolCalls: [46, 12, 31][i] ?? 0 }))
    case 'session_summaries': return [{ catalogId: 's3', resultId: 'r1', title: '', summary: 'The parser works; two checks still fail on Windows paths.', sections: [], state: 'approved', runner: 'Codex', model: '', created: iso(8), through: iso(7, 55) }]
    case 'project_portfolio': return { tracked: ['trailmap', 'inkwell', 'ledger-lite'].map(project), new: [], ignored: [], lastScan: null, lastSuccess: now.getTime() }
    case 'portfolio_report': return firstRun ? null : { id: 1, created: at(6).getTime(), since: at(6).getTime() - 86_400_000, markdown: report }
    case 'project_status': return [status('trailmap', '', 6), status('inkwell', 'failing', 3), status('ledger-lite', '', 1)]
    case 'project_charters': return null
    case 'recent_vaults': return []
    case 'refresh_sessions': case 'scan_sessions': return { indexed: 48_210, skipped: 0, unsupported: 0, malformed: 0, partial: 0, bytes: 0, cancelled: false, diagnostics: [], lastScan: now.toISOString() }
    case 'review_handoffs': case 'review_insights': return []
    case 'lesson_patterns': return lessons
    case 'mission_board': return board
    case 'project_suggestions': return { notices: [], preferences: '', headroom: board.headroom, suggestions: [
      { project: 'you/trailmap', work: { task: 'Review and merge #41 Offline tile cache', reason: 'Ready for review', url: null, kind: 'pull', priority: 1 }, alternatives: [], harness: 'Claude Code', harnessReasons: ['Most headroom left'], reviewFirst: true, prompt: '' },
      { project: 'you/inkwell', work: { task: 'Fix the failing checks on #18 Windows paths', reason: 'Checks failing', url: null, kind: 'pull', priority: 1 }, alternatives: [], harness: 'Codex', harnessReasons: ['Codex wrote the parser'], reviewFirst: false, prompt: '' },
    ] }
    case 'dispatch_status': return { paused: false, enabled: [], runs: [], waiting: [] }
    case 'list_session_handoffs': return []
    default: return []
  }
}
