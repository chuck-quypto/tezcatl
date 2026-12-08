import { useEffect, useRef, useState, type FormEvent } from 'react'
import { invoke } from '@tauri-apps/api/core'
import type { Suggestions } from './projectData'
import type { TeleportSource } from './TeleportModal'
import { teleportTarget } from './sessionCatalog'
import { fullTime, when } from './plain'
import { errorMessage } from './vault'

const sessionHarnesses = ['Claude Code', 'Codex', 'Pi', 'Antigravity'] as const
const allowanceHarnesses = ['Claude Code', 'Codex', 'Antigravity'] as const
const runwayStatuses = { comfortable: 'Comfortable', watch: 'Watch', hot: 'Hot', exhausted: 'Exhausted', stale: 'Stale' }
const spendTrends = { accelerating: 'Accelerating', steady: 'Steady', cooling: 'Cooling', unknown: 'Unknown' }
const velocityFilters = { all: 'All', stalled: 'Stalled', cooling: 'Cooling', active: 'Active', idle: 'Idle' }
type VelocityFilter = keyof typeof velocityFilters
const carryoverFilters = { all: 'All', pending: 'Pending', likely_addressed: 'Addressed' }
type CarryoverFilter = keyof typeof carryoverFilters
type Headroom = Suggestions['headroom'][number] & { paceHint?: string }
type Calibration = { harness: string; ratedCount: number; agreementPercent: number; skew: ('too-low' | 'too-high')[] }
type SwitchRecommendation = {
  recommendedHarness: typeof allowanceHarnesses[number]; shouldSwitch: boolean
  reason: string; headroomSummary: string; sourceSessionId: string | null
  teleportDestination: NonNullable<TeleportSource['target']> | null; effortHint: string | null
}
type HeadroomAlert = { harness: string; switchRecommendation: SwitchRecommendation | null }
type AccountPace = {
  provider: string; remainingPercent: number | null; stale: boolean; paceLabel: string | null
  requests7d: number | null; tokens7d: number | null; costMicros7d: number | null
  requests30d: number | null; tokens30d: number | null; costMicros30d: number | null
  snapshotTokens: boolean; historyLimited: boolean
}
type SpendEfficiencySummary = {
  totalCostUsd7d: number; totalCostUsd30d: number; totalTokens7d: number; totalRequests7d: number
  weekShareOf30dPct: number | null
  accounts: {
    provider: string; costUsd7d: number; costUsd30d: number; tokens7d: number; requests7d: number
    tokensPerRequest7d: number | null; costPerMillionTokens7d: number | null; trend: keyof typeof spendTrends; note: string
  }[]
}
type PortfolioVelocitySummary = {
  stalledCount: number; coolingCount: number; activeCount: number; idleCount: number; totalTracked: number
  repos: {
    repo: string; tier: string | null; status: Exclude<VelocityFilter, 'all'>; daysSinceLastSession: number | null
    sessions7d: number; sessions30d: number; openPrs: number; pendingWorkOrders: number
    stallReason: string | null; recommendedAction: string; latestSessionId: string | null; latestHarness: string | null
  }[]
}
type HandoffCarryoverSummary = {
  totalProjectsWithHandoffs: number; pendingCount: number; addressedCount: number
  items: {
    project: string; section: string; text: string; status: Exclude<CarryoverFilter, 'all'>
    handoffTimestamp: number; ageDays: number; sessionsSinceHandoff: number
    latestSessionId: string | null; latestHarness: string | null
  }[]
}
type RunwayItem = {
  harness: string; remainingPercent: number | null; status: keyof typeof runwayStatuses
  windowLabel: string; resetsAt: number | null; resetsInLabel: string; paceLabel: string | null; guidance: string
  dailyRequests7d: number | null; dailyTokens7d: number | null; dailyCostUsd7d: number | null
}
type PlacementRecommendation = {
  profile: string; label: string; recommendedHarness: string; recommendedTarget: TeleportSource['target'] | null
  fallbackHarness: string | null; remainingPercent: number | null; paceStatus: string | null
  rationale: string; launchCommand: string
}
type RouteProfile = 'deep_plan' | 'heavy_build' | 'quick_triage' | 'research'
type RoutePreviewReport = {
  profile: RouteProfile; estimatedTokens: number; accountsEvaluated: number; recommendedProvider: string | null
  candidates: {
    provider: string; score: number; fitLabel: 'best_fit' | 'viable' | 'constrained'
    estimatedCostUsd: number | null; runwayNote: string; tradeoffNote: string
  }[]
  markdown: string
}
type CatchUpDigest = {
  staleHours: number; lastHarness: string; sessionId: string
  lastSummary: string; openDecisionsCount: number; nextStep: string
}
type Mission = {
  repo: string; repoKey: string; tier: string; goal: string; milestone: string
  needsOwner: boolean; openDecisions: string[]
  sessionCountsByHarness: Record<typeof sessionHarnesses[number], number>
  latestSessionId: string | null; latestHarness: string | null; latestSessionAt?: number
  openPrs: number | null; failingChecks: number | null
  topAction: { task: string; reason: string; harness: string; harnessReasons: string[] } | null
  switchRecommendation: SwitchRecommendation | null
  catchUp: CatchUpDigest | null
}
type TriageItem = {
  id: string; kind: 'decision' | 'failing_pr'; repo: string; repoKey: string | null; askId: string | null
  summary: string; detail: string; answerOptions?: string[]
  sourceSessionId: string | null; sourceHarness: string | null; teleportDestination: TeleportSource['target'] | null
}
type Board = {
  missions: Mission[]; portfolioDecisions: string[]; headroom: Headroom[]; accountPace: AccountPace[]
  headroomAlerts: HeadroomAlert[]; calibration: Calibration[]; notices: string[]
  morningBriefMarkdown: string; recentHandoffs: HandoffHistoryEntry[] | null
  triageItems?: TriageItem[]
  placementAdvisor?: PlacementRecommendation[]
  runwaySchedule?: RunwayItem[]
  spendEfficiency?: SpendEfficiencySummary
  portfolioVelocity?: PortfolioVelocitySummary
  handoffCarryover?: HandoffCarryoverSummary
}
type Teleport = (session: TeleportSource) => void
const memoryKinds = { sessions: 'Session', handoffs: 'Handoff', lessons: 'Lesson' } as const
type MemoryKind = keyof typeof memoryKinds
type MemorySearch = {
  totalMatches: number; returned: number; countsByKind: Record<MemoryKind, number>; markdown: string
  hits: { id: string; kind: MemoryKind; title: string; project: string; harness: string; timestamp: string; snippet: string; sessionId: string | null }[]
}
type HandoffHistoryEntry = {
  id: string; recordedAt: number; missionRepo: string | null; sourceSessionId: string; sourceHarness: string
  destinationHarness: string; destinationTarget: NonNullable<TeleportSource['target']>; summaryPreview: string
}
type WeeklyReviewMetrics = {
  sessionsInWindow: number; activeProjects: number; backgroundRuns: number; cachedTokensInWindow: number | null
  trackedRepos: number; stalledRepos: number; activeRepos: number
  pendingCarryover: number; addressedCarryover: number; recentHandoffs: number
  spendUsd7d: number | null; spendUsd30d: number | null; spendTokens7d: number | null
  runwayAccounts: number; constrainedRunwayAccounts: number
}
type WeeklyReviewPacket = {
  windowDays: number; generatedLabel: string; sectionsIncluded: string[]
  summaryMetrics: WeeklyReviewMetrics; markdown: string; html: string
}

function QuickFindMemory({ onTeleport }: { onTeleport?: Teleport }) {
  const [words, setWords] = useState('')
  const [result, setResult] = useState<MemorySearch>()
  const [searching, setSearching] = useState(false)
  const [error, setError] = useState('')
  const [copy, setCopy] = useState<{ result: MemorySearch; phase: 'copying' | 'copied' | 'unavailable' }>()
  const copyPhase = copy?.result === result ? copy?.phase : undefined

  async function search(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const query = words.trim()
    if (!query || searching) return
    const fields = new FormData(event.currentTarget)
    setSearching(true)
    setError('')
    setResult(undefined)
    setCopy(undefined)
    try {
      setResult(await invoke<MemorySearch>('search_cross_repo_memory', {
        query: {
          query, project: fields.get('project')?.toString().trim() || null, harness: fields.get('harness') || null,
          kind: fields.get('kind'), sinceDays: Number(fields.get('since')) || null,
        },
      }))
    } catch (reason) {
      setError(errorMessage(reason))
    } finally {
      setSearching(false)
    }
  }

  async function copyDigest() {
    if (!result || copyPhase === 'copying') return
    setCopy({ result, phase: 'copying' })
    let phase: 'copied' | 'unavailable' = 'copied'
    try {
      await navigator.clipboard.writeText(result.markdown)
    } catch {
      phase = 'unavailable'
    }
    setCopy(current => current?.result === result ? { result, phase } : current)
  }

  return <section className="mission-accounts mission-memory" aria-labelledby="mission-memory-title">
    <div className="mission-account-heading"><h3 id="mission-memory-title">Search past work</h3></div>
    <form className="mission-memory-search" onSubmit={event => void search(event)}>
      <label>Words to find<input type="search" value={words} onChange={event => setWords(event.target.value)} /></label>
      <label>Project<input name="project" /></label>
      <label>Harness<select aria-label="Memory harness" name="harness">
        <option value="">All harnesses</option>
        {sessionHarnesses.map(name => <option key={name}>{name}</option>)}
      </select></label>
      <label>Kind<select name="kind">
        <option value="all">All</option><option value="sessions">Sessions</option>
        <option value="handoffs">Handoffs</option><option value="lessons">Lessons</option>
      </select></label>
      <label>Since<select name="since">
        <option value="">All time</option><option value="1">Last 24 hours</option>
        <option value="7">Last 7 days</option><option value="30">Last 30 days</option>
        <option value="90">Last 90 days</option>
      </select></label>
      <button type="submit" disabled={searching || !words.trim()}>Search</button>
    </form>
    <div className="mission-memory-actions">
      <p className="muted" role="status">{searching ? 'Searching sessions, handoffs and lessons…' : result && (
        result.totalMatches > 0 ? `Showing ${result.returned} of ${result.totalMatches} ${result.totalMatches === 1 ? 'match' : 'matches'}` : 'Nothing matches those words.'
      )}</p>
      {!!result?.totalMatches && <>
        <span className="muted">{result.countsByKind.sessions} sessions · {result.countsByKind.handoffs} handoffs · {result.countsByKind.lessons} lessons</span>
        <button className="quiet-button" disabled={copyPhase === 'copying'} onClick={() => void copyDigest()}>Copy as Markdown</button>
        <span role="status">{copyPhase === 'copied' ? 'Markdown digest copied.' : copyPhase === 'unavailable' ? 'Clipboard unavailable.' : ''}</span>
      </>}
    </div>
    {error && <p role="alert" className="error-banner">{error}</p>}
    {!!result?.hits.length && <ul className="mission-memory-hits" aria-label="Memory matches">
      {result.hits.map(({ id, title, kind, project, harness, timestamp, snippet, sessionId }) => <li key={`${kind}:${id}`}>
        <div>
          <strong id={`memory-${kind}-${id}`}>{title}</strong>
          <div className="chips">
            <span className="chip">{memoryKinds[kind]}</span>
            <span className="chip">{project}</span><span className="chip">{harness}</span>
            {timestamp && <time className="muted" dateTime={timestamp}>{fullTime(timestamp)}</time>}
          </div>
          <p>{snippet}</p>
        </div>
        {kind === 'sessions' && sessionId && onTeleport && <button className="quiet-button" aria-describedby={`memory-${kind}-${id}`}
          onClick={() => onTeleport({ id: sessionId, harness, previewOnly: true })}>Teleport</button>}
      </li>)}
    </ul>}
  </section>
}

function resetTime(reset: number | null, now: number) {
  if (reset === null) return 'Reset time unavailable'
  if (reset <= now) return 'Reset time passed'
  const minutes = Math.ceil((reset - now) / 60)
  const hours = Math.floor(minutes / 60)
  if (hours >= 24) return `Resets in ${Math.floor(hours / 24)}d ${hours % 24}h`
  if (hours) return `Resets in ${hours}h ${minutes % 60}m`
  return `Resets in ${minutes}m`
}

function SwitchGuidance({ recommendation, harness, missionRepo, onTeleport }: {
  recommendation: SwitchRecommendation; harness: string | null; missionRepo?: string; onTeleport?: Teleport
}) {
  const { recommendedHarness, reason, headroomSummary, effortHint, sourceSessionId, teleportDestination, shouldSwitch } = recommendation
  return <div className="mission-switch">
    <p>{reason}</p>
    {effortHint && <p className="mission-rationale">{effortHint}</p>}
    {sourceSessionId && teleportDestination && harness && onTeleport && <button className="quiet-button" title={headroomSummary}
      onClick={() => onTeleport({ id: sourceSessionId, harness, target: teleportDestination, missionRepo })}>
      {shouldSwitch ? `Switch to ${recommendedHarness}` : `Continue in ${recommendedHarness}`}
    </button>}
  </div>
}

function AccountStrip({ board, now, onTeleport }: { board: Board; now: number; onTeleport?: Teleport }) {
  return <section className="mission-accounts" aria-labelledby="mission-accounts-title">
    <div className="mission-account-heading">
      <h3 id="mission-accounts-title">Account headroom and calibration</h3><span className="muted">m-dash</span>
    </div>
    <ul className="mission-quota-grid">
      {allowanceHarnesses.map(harness => {
        const room = board.headroom.find(reading => reading.harness === harness)
        const label = harness === 'Antigravity' ? 'Antigravity / Gemini' : harness
        const stale = room && (room.stale || now - room.observedAt > 30 * 60 || (room.resetsAt !== null && room.resetsAt <= now))
        return <li key={harness} className="mission-quota">
          <div className="mission-quota-heading"><strong>{label}</strong>{stale && <span className="mission-stale">Stale reading</span>}</div>
          {room ? <>
            <p className="mission-quota-value">{Math.round(room.remainingPercent)}% remaining</p>
            <meter min={0} max={100} value={room.remainingPercent} aria-label={`${label} remaining allowance`} />
            <p className="mission-quota-reset"><span>{resetTime(room.resetsAt, now)}</span>{room.window && <span>{room.window}</span>}</p>
            {room.paceHint && !stale && <p className="mission-pace">{room.paceHint}</p>}
          </> : <p className="muted">No allowance reading</p>}
        </li>
      })}
    </ul>
    {board.headroomAlerts.length > 0 && <ul className="mission-headroom-alerts" aria-label="Low account headroom">
      {board.headroomAlerts.map(({ harness, switchRecommendation }) => <li key={harness}>
        <strong className="mission-stale">{harness} headroom is low</strong>
        {switchRecommendation && <SwitchGuidance recommendation={switchRecommendation} harness={harness} onTeleport={onTeleport} />}
      </li>)}
    </ul>}
    {board.calibration.length > 0 && <ul className="chips mission-calibration" aria-label="Model-effort feedback">
      {board.calibration.map(rating => <li className="chip" key={rating.harness}>
        {`${rating.harness} model-effort feedback · ${rating.agreementPercent}% rated right · ${rating.ratedCount} rated ${rating.ratedCount === 1 ? 'turn' : 'turns'}${rating.skew.map(direction => ` · net ${direction.replace('-', ' ')} skew`).join('')}`}
      </li>)}
    </ul>}
  </section>
}

const usd = new Intl.NumberFormat(undefined, { style: 'currency', currency: 'USD', maximumFractionDigits: 6 })

function observedUsage(requests: number | null, tokens: number | null, costMicros: number | null) {
  return [
    requests === null ? null : `${requests.toLocaleString()} ${requests === 1 ? 'request' : 'requests'}`,
    tokens === null ? null : `${tokens.toLocaleString()} ${tokens === 1 ? 'token' : 'tokens'}`,
    costMicros === null ? null : `${usd.format(costMicros / 1_000_000)} API price`,
  ].filter(Boolean).join(' · ')
}

function PaceStrip({ accounts }: { accounts: AccountPace[] }) {
  return <section className="mission-accounts" aria-labelledby="mission-pace-title">
    <div className="mission-account-heading">
      <h3 id="mission-pace-title">Account pace</h3><span className="muted">Observed in m-dash</span>
    </div>
    <ul className="mission-quota-grid mission-usage-grid">
      {accounts.map(account => {
        const week = observedUsage(account.requests7d, account.tokens7d, account.costMicros7d)
        const month = observedUsage(account.requests30d, account.tokens30d, account.costMicros30d)
        return <li key={account.provider} className="mission-quota">
          <div className="mission-quota-heading"><strong>{account.provider}</strong>{account.stale && <span className="mission-stale">Stale reading</span>}</div>
          <p>{account.remainingPercent === null ? 'No allowance reading' : `${Math.round(account.remainingPercent)}% remaining`}</p>
          {account.paceLabel && <p className="mission-pace">{account.paceLabel}</p>}
          {week && <p><span className="muted">7d · </span><span>{week}</span></p>}
          {month && <p><span className="muted">30d · </span><span>{month}</span></p>}
          {!(week || month) && <p className="muted">No observed usage</p>}
          {account.snapshotTokens && <p className="muted">Includes UTC daily snapshot tokens</p>}
        </li>
      })}
    </ul>
    {accounts.some(account => account.historyLimited) && <p className="muted mission-usage-limit">Usage history read limit reached.</p>}
  </section>
}

function SpendCard({ summary }: { summary: SpendEfficiencySummary }) {
  const [copy, setCopy] = useState<'copying' | 'copied' | 'unavailable'>()
  const { weekShareOf30dPct } = summary
  const totals = [
    ['7d spend', usd.format(summary.totalCostUsd7d)],
    ['30d spend', usd.format(summary.totalCostUsd30d)],
    ['7d share of 30d', weekShareOf30dPct === null ? '—' : `${weekShareOf30dPct.toLocaleString(undefined, { maximumFractionDigits: 1 })}%`],
    ['7d tokens', summary.totalTokens7d.toLocaleString()],
  ]
  const rows = summary.accounts.map(account => {
    const spend = `${usd.format(account.costUsd7d)} 7d · ${usd.format(account.costUsd30d)} 30d`
    const tokensPerRequest = account.tokensPerRequest7d?.toLocaleString() ?? '—'
    const costPerMillion = account.costPerMillionTokens7d === null ? '—' : usd.format(account.costPerMillionTokens7d)
    return { ...account, spend, efficiency: `${tokensPerRequest} tokens/req · ${costPerMillion} / 1M tokens` }
  })

  async function copySummary() {
    setCopy('copying')
    const text = ['Spend this week', totals.map(([label, value]) => `${label} ${value}`).join(' · '),
      ...rows.map(row => [`${row.provider} · ${spendTrends[row.trend]}`, row.spend, row.efficiency, row.note].join('\n')),
    ].join('\n\n')
    try {
      await navigator.clipboard.writeText(text)
      setCopy('copied')
    } catch {
      setCopy('unavailable')
    }
  }

  return <section className="mission-accounts mission-spend" aria-labelledby="mission-spend-title">
    <div className="mission-account-heading">
      <h3 id="mission-spend-title">Spend this week</h3>
      <button type="button" className="quiet-button" disabled={copy === 'copying'} onClick={() => void copySummary()}>Copy spend summary</button>
    </div>
    <p className={`mission-brief-status ${copy === 'unavailable' ? 'mission-stale' : 'muted'}`} role="status">
      {copy === 'copied' ? 'Spend summary copied.' : copy === 'unavailable' ? 'Clipboard unavailable.' : ''}
    </p>
    <dl className="mission-spend-totals">
      {totals.map(([label, value]) => <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}
    </dl>
    <ul className="mission-quota-grid mission-usage-grid">
      {rows.map(row => <li className="mission-spend-row" key={row.provider}>
        <div className="mission-quota-heading"><strong>{row.provider}</strong><span className="chip" data-trend={row.trend}>{spendTrends[row.trend]}</span></div>
        <p>{row.spend}</p>
        <p>{row.efficiency}</p>
        <p className="muted">{row.note}</p>
      </li>)}
    </ul>
  </section>
}

function VelocityCard({ summary, onTeleport }: { summary: PortfolioVelocitySummary; onTeleport?: Teleport }) {
  const [filter, setFilter] = useState<VelocityFilter>('all')
  const [copy, setCopy] = useState<'copying' | 'copied' | 'unavailable'>()
  const totals = [
    ['Stalled', summary.stalledCount], ['Cooling', summary.coolingCount],
    ['Active', summary.activeCount], ['Idle', summary.idleCount],
  ] as const
  const rows = summary.repos.map((row, index) => {
    const days = row.daysSinceLastSession
    const age = days === null ? 'No recorded session' : days === 0 ? 'Last session today' : days === 1 ? 'Last session yesterday' : `Last session ${days} days ago`
    return { ...row, index, activity: `${age} · ${row.sessions7d} ${row.sessions7d === 1 ? 'session' : 'sessions'} this week · ${row.sessions30d} in 30 days` }
  })
  const visible = rows.filter(row => filter === 'all' || row.status === filter)

  async function copyDigest() {
    setCopy('copying')
    const digest = ['Project momentum',
      totals.map(([label, count]) => `${label} ${count}`).join(' · '),
      ...rows.map(row => [
        [row.repo, row.tier, velocityFilters[row.status]].filter(Boolean).join(' · '),
        row.activity, row.stallReason, row.recommendedAction,
      ].filter(Boolean).join('\n')),
    ].join('\n\n')
    try {
      await navigator.clipboard.writeText(digest)
      setCopy('copied')
    } catch {
      setCopy('unavailable')
    }
  }

  return <section className="mission-accounts mission-velocity" aria-labelledby="mission-velocity-title">
    <div className="mission-account-heading">
      <h3 id="mission-velocity-title">Project momentum</h3>
      <button type="button" className="quiet-button" disabled={copy === 'copying'} onClick={() => void copyDigest()}>Copy momentum summary</button>
    </div>
    <p className={`mission-brief-status ${copy === 'unavailable' ? 'mission-stale' : 'muted'}`} role="status">
      {copy === 'copied' ? 'Momentum summary copied.' : copy === 'unavailable' ? 'Clipboard unavailable.' : ''}
    </p>
    <dl className="mission-digest-totals" aria-label="Velocity totals">
      {totals.map(([label, count]) => <div key={label}><dt>{label}</dt><dd>{count}</dd></div>)}
    </dl>
    <div className="chips" role="group" aria-label="Velocity status">
      {(Object.keys(velocityFilters) as VelocityFilter[]).map(status => <button key={status} type="button" className="chip-button"
        aria-pressed={filter === status} onClick={() => setFilter(status)}>{velocityFilters[status]}</button>)}
    </div>
    {visible.length > 0 ? <ul className="mission-digest-rows">
      {visible.map(({ repo, index, tier, status, activity, stallReason, recommendedAction, latestSessionId, latestHarness }) =>
        <li key={`${repo}-${index}`}>
          <div>
            <div className="mission-digest-row-heading">
              <strong id={`velocity-repo-${index}`}>{repo}</strong>
              {tier && <span className="muted mission-tier">{tier}</span>}
              <span className="chip" data-status={status}>{velocityFilters[status]}</span>
            </div>
            <p className="muted">{activity}</p>
            {stallReason && <p><span>{stallReason}</span> · {recommendedAction}</p>}
          </div>
          {latestSessionId && onTeleport && <button type="button" className="quiet-button" aria-describedby={`velocity-repo-${index}`}
            onClick={() => onTeleport({ id: latestSessionId, harness: latestHarness ?? '', previewOnly: true })}>Resume / Teleport</button>}
        </li>)}
    </ul> : <p className="muted mission-empty">No repositories match this status.</p>}
  </section>
}

function CarryoverCard({ summary, onTeleport }: { summary: HandoffCarryoverSummary; onTeleport?: Teleport }) {
  const [filter, setFilter] = useState<CarryoverFilter>('all')
  const [copy, setCopy] = useState<'copying' | 'copied' | 'unavailable'>()
  const { pendingCount, addressedCount, items } = summary
  const rows = items.map((item, index) => ({ ...item, index,
    label: item.status === 'pending' ? 'Pending' : 'Likely addressed',
    age: item.ageDays === 0 ? 'Today' : `${item.ageDays}d old`,
  }))
  const visible = rows.filter(row => filter === 'all' || row.status === filter)
  const total = pendingCount + addressedCount
  const shown = items.length < total ? `Showing ${items.length} of ${total} items.` : ''

  async function copyDigest() {
    setCopy('copying')
    const digest = ['Carried-over next steps', `${pendingCount} pending · ${addressedCount} likely addressed`,
      ...rows.map(row => `${row.project} · ${row.section} · ${row.age} · ${row.label}\n${row.text}`), shown,
    ].filter(Boolean).join('\n\n')
    try {
      await navigator.clipboard.writeText(digest)
      setCopy('copied')
    } catch {
      setCopy('unavailable')
    }
  }

  return <section className="mission-accounts mission-carryover" aria-labelledby="mission-carryover-title">
    <div className="mission-account-heading">
      <h3 id="mission-carryover-title">Carried-over next steps</h3>
      <button type="button" className="quiet-button" disabled={copy === 'copying'} onClick={() => void copyDigest()}>Copy carried-over steps</button>
    </div>
    <p className={`mission-brief-status ${copy === 'unavailable' ? 'mission-stale' : 'muted'}`} role="status">
      {copy === 'copied' ? 'Carryover digest copied.' : copy === 'unavailable' ? 'Clipboard unavailable.' : ''}
    </p>
    <dl className="mission-digest-totals" aria-label="Carryover totals">
      <div><dt>Pending</dt><dd>{pendingCount}</dd></div>
      <div><dt>Likely addressed</dt><dd>{addressedCount}</dd></div>
    </dl>
    <div className="chips" role="group" aria-label="Carryover status">
      {(Object.keys(carryoverFilters) as CarryoverFilter[]).map(status => <button key={status} type="button" className="chip-button"
        aria-pressed={filter === status} onClick={() => setFilter(status)}>{carryoverFilters[status]}</button>)}
    </div>
    {visible.length > 0 ? <ul className="mission-digest-rows">
      {visible.map(({ project, section, text, index, status, label, age, latestSessionId, latestHarness }) =>
        <li key={`${project}-${section}-${index}`}>
          <div>
            <div className="mission-digest-row-heading">
              <strong className="chip">{project}</strong>
              <span className="chip">{section}</span>
              <span className="chip">{age}</span>
              <span className="chip" data-status={status}>{label}</span>
            </div>
            <p id={`carryover-item-${index}`}>{text}</p>
          </div>
          {latestSessionId && onTeleport && <button type="button" className="quiet-button" aria-describedby={`carryover-item-${index}`}
            onClick={() => onTeleport({ id: latestSessionId, harness: latestHarness ?? '', previewOnly: true })}>Resume / Teleport</button>}
        </li>)}
    </ul> : <p className="muted mission-empty">No carryover items match this status.</p>}
    {shown && <p className="muted mission-empty">{shown}</p>}
  </section>
}

function RunwayCard({ schedule }: { schedule: RunwayItem[] }) {
  const [copy, setCopy] = useState<'copying' | 'copied' | 'unavailable'>()
  const rows = schedule.map(item => {
    const { remainingPercent, dailyRequests7d, dailyTokens7d, dailyCostUsd7d } = item
    const allowance = remainingPercent === null ? 'No allowance reading' : `${Math.round(remainingPercent)}% remaining`
    const burn = [
      dailyRequests7d === null ? null : `${dailyRequests7d.toLocaleString(undefined, { maximumFractionDigits: 2 })} requests/day`,
      dailyTokens7d === null ? null : `${dailyTokens7d.toLocaleString()} tokens/day`,
      dailyCostUsd7d === null ? null : `${usd.format(dailyCostUsd7d)}/day`,
    ].filter(Boolean).join(' · ')
    return { ...item, allowance, burn }
  })

  async function copySummary() {
    setCopy('copying')
    const lines = rows.map(row => [
      [row.harness, runwayStatuses[row.status], row.allowance, row.resetsInLabel, row.windowLabel].filter(Boolean).join(' · '),
      row.burn && `7d average · ${row.burn}`, row.paceLabel, row.guidance,
    ].filter(Boolean).join('\n'))
    try {
      await navigator.clipboard.writeText(['Allowance and resets', ...lines].join('\n\n'))
      setCopy('copied')
    } catch {
      setCopy('unavailable')
    }
  }

  return <section className="mission-accounts mission-runway" aria-labelledby="mission-runway-title">
    <div className="mission-account-heading">
      <h3 id="mission-runway-title">Allowance and resets</h3>
      <button type="button" className="quiet-button" disabled={copy === 'copying'} onClick={() => void copySummary()}>Copy allowance summary</button>
    </div>
    <p className={`mission-brief-status ${copy === 'unavailable' ? 'mission-stale' : 'muted'}`} role="status">
      {copy === 'copied' ? 'Allowance summary copied.' : copy === 'unavailable' ? 'Clipboard unavailable.' : ''}
    </p>
    <ul className="mission-quota-grid mission-usage-grid">
      {rows.map(row => <li className="mission-runway-row" key={row.harness}>
        <div className="mission-quota-heading"><strong>{row.harness}</strong><span className="chip" data-status={row.status}>{runwayStatuses[row.status]}</span></div>
        <p>{row.allowance}</p>
        <p className="mission-quota-reset"><span>{row.resetsInLabel}</span>{row.windowLabel && <span>{row.windowLabel}</span>}</p>
        {row.burn && <p><span className="muted">Daily average this week · </span><span>{row.burn}</span></p>}
        {row.paceLabel && <p className="mission-pace">{row.paceLabel}</p>}
        <p>{row.guidance}</p>
      </li>)}
    </ul>
  </section>
}

function PlacementOption({ recommendation, onPreview }: { recommendation: PlacementRecommendation; onPreview?: () => void }) {
  const { profile, label, recommendedHarness, remainingPercent, paceStatus, rationale, fallbackHarness, launchCommand } = recommendation
  const [copy, setCopy] = useState<'copying' | 'copied' | 'unavailable'>()
  const labelId = `placement-${profile}`

  async function copyCommand() {
    setCopy('copying')
    try {
      await navigator.clipboard.writeText(launchCommand)
      setCopy('copied')
    } catch {
      setCopy('unavailable')
    }
  }

  return <li className="mission-placement-option">
    <h4 id={labelId}>{label}</h4>
    <strong>{recommendedHarness}</strong>
    <div className="chips">
      <span className={`chip${remainingPercent === null ? ' mission-stale' : ''}`}>
        {remainingPercent === null ? 'Live headroom unavailable' : `${Math.round(remainingPercent)}% remaining`}
      </span>
      {paceStatus && <span className="chip mission-pace">{runwayStatuses[paceStatus as keyof typeof runwayStatuses] ?? paceStatus}</span>}
    </div>
    <p className="mission-rationale">{rationale}</p>
    {fallbackHarness && <p className="muted">Otherwise {fallbackHarness}</p>}
    <div className="mission-placement-actions">
      <code>{launchCommand}</code>
      <button type="button" className="quiet-button" aria-describedby={labelId} disabled={copy === 'copying'}
        onClick={() => void copyCommand()}>Copy command</button>
      {onPreview && <button type="button" className="quiet-button" aria-describedby={labelId} onClick={onPreview}>Preview teleport</button>}
    </div>
    <p role="status" className={copy === 'unavailable' ? 'mission-stale' : 'muted'}>
      {copy === 'copied' ? 'Command copied.' : copy === 'unavailable' ? 'Clipboard unavailable. Select the command to copy it manually.' : ''}
    </p>
  </li>
}

function PlacementAdvisor({ board, onTeleport }: { board: Board; onTeleport?: Teleport }) {
  if (!board.placementAdvisor?.length) return null
  let latest: Mission | undefined
  for (const mission of board.missions) {
    if (!mission.latestSessionId?.trim() || !mission.latestHarness || !teleportTarget(mission.latestHarness)) continue
    if (!latest || (mission.latestSessionAt ?? -Infinity) > (latest.latestSessionAt ?? -Infinity)) latest = mission
  }
  const id = latest?.latestSessionId
  const harness = latest?.latestHarness
  return <section className="mission-accounts mission-placement" aria-labelledby="mission-placement-title">
    <div className="mission-account-heading"><h3 id="mission-placement-title">Where to run work</h3></div>
    <ul className="mission-placement-grid">
      {board.placementAdvisor.map(recommendation => {
        const { recommendedTarget: target, profile, launchCommand } = recommendation
        return <PlacementOption key={`${profile}:${launchCommand}`} recommendation={recommendation}
          onPreview={id && harness && target && onTeleport ? () => onTeleport({ id, harness, target, previewOnly: true }) : undefined} />
      })}
    </ul>
  </section>
}

function CatchUp({ digest, target, missionRepo, onTeleport }: { digest: CatchUpDigest; target?: TeleportSource['target']; missionRepo: string; onTeleport?: Teleport }) {
  const { staleHours, lastHarness, sessionId, lastSummary, openDecisionsCount, nextStep } = digest
  const days = Math.floor(staleHours / 24)
  const hours = staleHours % 24
  const age = [days && `${days}d`, hours && `${hours}h`].filter(Boolean).join(' ')
  return <section className="mission-catch-up" aria-label="Pick up where I left off">
    <div className="mission-next-heading"><h5>Pick up where I left off</h5><span>{age} ago · {lastHarness}</span></div>
    <p>{lastSummary}</p>
    <p><strong>Next</strong> {nextStep}</p>
    {openDecisionsCount > 0 && <p className="muted">{openDecisionsCount} open {openDecisionsCount === 1 ? 'decision' : 'decisions'}</p>}
    {onTeleport && <button className="quiet-button" onClick={() => onTeleport({ id: sessionId, harness: lastHarness, target, missionRepo })}>Preview teleport</button>}
  </section>
}

function MissionCard({ mission, onTeleport }: { mission: Mission; onTeleport?: Teleport }) {
  const { latestSessionId: id, latestHarness: harness, topAction: action, openPrs, failingChecks, switchRecommendation, catchUp } = mission
  const found = sessionHarnesses.filter(name => mission.sessionCountsByHarness[name] > 0)
  return <article className="mission-card" data-urgency={mission.needsOwner ? 'decision' : failingChecks ? 'checks' : undefined}>
    <header><span className="mission-repo">{mission.repo}</span><span className="chip mission-tier">{mission.tier === 'unplanned' ? 'Plan needed' : mission.tier}</span></header>
    <h4>{mission.goal || 'Set a mission goal'}</h4>
    {mission.milestone && <p className="mission-milestone"><span>Milestone</span> {mission.milestone}</p>}
    {mission.openDecisions.length > 0 && <ul className="mission-decisions" aria-label="Open decisions">
      {mission.openDecisions.map(decision => <li key={decision}>{decision}</li>)}
    </ul>}
    <div className="chips mission-signals" title="From the last GitHub check in Projects">
      {openPrs === null ? <span>GitHub status unavailable</span> : <span>{openPrs} open {openPrs === 1 ? 'PR' : 'PRs'}</span>}
      {!!failingChecks && <span className="chip chip-red">{failingChecks} {failingChecks === 1 ? 'PR' : 'PRs'} with failing checks</span>}
    </div>
    {action && <div className="mission-next">
      <div className="mission-next-heading"><span>Recommended next step</span><span className="project-harness">{action.harness}</span></div>
      <p className="mission-task">{action.task}</p><p className="muted">{action.reason}</p>
      {action.harnessReasons.length > 0 && <p className="mission-rationale">{action.harnessReasons.join(' · ')}</p>}
    </div>}
    {switchRecommendation && <SwitchGuidance recommendation={switchRecommendation} harness={harness} missionRepo={mission.repo} onTeleport={catchUp ? undefined : onTeleport} />}
    {catchUp && <CatchUp digest={catchUp} missionRepo={mission.repo} onTeleport={onTeleport} target={switchRecommendation?.teleportDestination
      ?? teleportTarget(action?.harness ?? catchUp.lastHarness)} />}
    <footer className="mission-card-footer">
      {found.length ? <ul className="chips" aria-label="Sessions in the last 7 days">
        {found.map(name => <li className="chip" key={name}>{name} {mission.sessionCountsByHarness[name]}</li>)}
      </ul> : <span className="muted">No sessions in the last 7 days</span>}
      {!catchUp && !(switchRecommendation?.sourceSessionId && switchRecommendation.teleportDestination) && id && harness && onTeleport
        && <button className="quiet-button" onClick={() => onTeleport({ id, harness, missionRepo: mission.repo })}>Teleport latest session…</button>}
    </footer>
  </article>
}

function RecentHandoffs({ entries, onTeleport }: { entries: HandoffHistoryEntry[]; onTeleport?: Teleport }) {
  if (entries.length === 0) return null
  return <details className="mission-accounts mission-handoffs">
    <summary>Recent handoffs</summary>
    <ul>
      {entries.map(entry => <li key={entry.id}>
        <div id={`handoff-${entry.id}`}>
          <div className="mission-handoff-meta">
            <strong>{entry.sourceHarness} → {entry.destinationHarness}</strong>
            {entry.missionRepo && <span className="mission-repo">{entry.missionRepo}</span>}
            <time className="muted" dateTime={new Date(entry.recordedAt).toISOString()} title={fullTime(entry.recordedAt)}>{when(entry.recordedAt)}</time>
          </div>
          <p>{entry.summaryPreview}</p>
        </div>
        {onTeleport && <button className="quiet-button" aria-describedby={`handoff-${entry.id}`}
          onClick={() => onTeleport({ id: entry.sourceSessionId, harness: entry.sourceHarness, target: entry.destinationTarget, missionRepo: entry.missionRepo })}>
          Reopen teleport
        </button>}
      </li>)}
    </ul>
  </details>
}

function TriageAnswer({ id, askId, options, onAnswered }: {
  id: string; askId: string; options: string[]; onAnswered: () => void
}) {
  const [open, setOpen] = useState(false)
  const [draft, setDraft] = useState('')
  const [submitting, setSubmitting] = useState(false)
  const [savedAskId, setSavedAskId] = useState('')
  const [error, setError] = useState('')
  const disabled = submitting || savedAskId === askId
  const editor = `triage-answer-${id}`

  async function submit() {
    const label = draft.trim()
    if (!label || disabled) return
    setSubmitting(true)
    setError('')
    try {
      await invoke('answer_ask', { reviewed: { revision: askId }, label })
      setSavedAskId(askId)
      onAnswered()
    } catch (reason) {
      setError(errorMessage(reason))
    } finally {
      setSubmitting(false)
    }
  }

  return <>
    <button type="button" className="quiet-button" aria-expanded={open} aria-controls={editor} aria-describedby={`triage-summary-${id}`}
      onClick={() => setOpen(value => !value)}>{open ? 'Hide answer' : 'Answer'}</button>
    <div className="mission-triage-answer" id={editor} hidden={!open}>
      <label>Your answer<input value={draft} disabled={disabled} aria-describedby={`${editor}-options`} onChange={event => setDraft(event.target.value)} /></label>
      <button type="button" className="handoff-primary" disabled={disabled || !draft.trim()} onClick={() => void submit()}>Submit answer</button>
      <p className="muted" id={`${editor}-options`}>Choose from {options.join(', ')}.</p>
      {error && <p className="error-banner" role="alert">{error}</p>}
      {savedAskId === askId && <p role="status">Answer saved on this computer.</p>}
    </div>
  </>
}

const routeProfiles: [RouteProfile, string][] = [
  ['deep_plan', 'Deep planning'], ['heavy_build', 'Heavy build'],
  ['quick_triage', 'Quick triage'], ['research', 'Research'],
]

function RouteSimulator() {
  const [profile, setProfile] = useState<RouteProfile>('deep_plan')
  const [tokens, setTokens] = useState('250000')
  const [report, setReport] = useState<RoutePreviewReport>()
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const [copy, setCopy] = useState<'copying' | 'copied' | 'unavailable'>()
  const run = useRef(0)
  const estimatedTokens = Number(tokens)
  const validTokens = Number.isSafeInteger(estimatedTokens) && estimatedTokens >= 1_000 && estimatedTokens <= 50_000_000

  async function simulate() {
    if (!validTokens || loading) return
    const current = ++run.current
    setLoading(true)
    setError('')
    setReport(undefined)
    setCopy(undefined)
    try {
      const next = await invoke<RoutePreviewReport>('preview_account_routing', {
        request: { profile, estimatedTokens },
      })
      if (run.current === current) setReport(next)
    } catch (reason) {
      if (run.current === current) setError(errorMessage(reason))
    } finally {
      if (run.current === current) setLoading(false)
    }
  }

  async function copyRecommendation() {
    if (!report || copy === 'copying') return
    const current = run.current
    setCopy('copying')
    try {
      await navigator.clipboard.writeText(report.markdown)
      if (run.current === current) setCopy('copied')
    } catch {
      if (run.current === current) setCopy('unavailable')
    }
  }

  return <section className="mission-accounts mission-route" aria-labelledby="mission-route-title">
    <div className="mission-account-heading">
      <h3 id="mission-route-title">Try a route</h3>
      {report && report.candidates.length > 0 && <button type="button" className="quiet-button" disabled={copy === 'copying'} onClick={() => void copyRecommendation()}>
        Copy Recommendation
      </button>}
    </div>
    <div className="mission-route-controls">
      <label>Workload profile<select value={profile} onChange={event => setProfile(event.target.value as RouteProfile)}>
        {routeProfiles.map(([value, label]) => <option value={value} key={value}>{label}</option>)}
      </select></label>
      <label>Estimated tokens<input type="number" min={1_000} max={50_000_000} step={1_000} value={tokens}
        aria-describedby="mission-route-token-help" onChange={event => setTokens(event.target.value)} /></label>
      <button type="button" disabled={!validTokens || loading} onClick={() => void simulate()}>
        {loading ? 'Simulating…' : 'Simulate route'}
      </button>
    </div>
    <p className="muted mission-route-help" id="mission-route-token-help">Enter 1,000 to 50,000,000 tokens.</p>
    {error && <p role="alert" className="error-banner">{error}</p>}
    {report && report.accountsEvaluated === 0 && <p role="status" className="muted">No local usage history is available to rank accounts.</p>}
    {report && report.candidates.length > 0 && <>
      <p className="mission-route-recommendation">
        {report.recommendedProvider ? <>Recommended: <strong>{report.recommendedProvider}</strong></> : 'All observed accounts are constrained.'}
        <span className="muted"> · {report.accountsEvaluated} {report.accountsEvaluated === 1 ? 'account' : 'accounts'} evaluated · {report.estimatedTokens.toLocaleString()} tokens</span>
      </p>
      <ol className="mission-route-candidates">
        {report.candidates.map((candidate, index) => <li key={`${candidate.provider}-${index}`}>
          <div className="mission-route-candidate-heading">
            <strong>{index + 1}. {candidate.provider}</strong>
            <span className="chip" data-fit={candidate.fitLabel}>{candidate.fitLabel.replace('_', ' ')}</span>
          </div>
          <p className="muted">Score {candidate.score}/100 · Estimated cost {candidate.estimatedCostUsd === null ? 'unavailable' : usd.format(candidate.estimatedCostUsd)}</p>
          <p>{candidate.runwayNote}</p>
          <p className="muted">{candidate.tradeoffNote}</p>
        </li>)}
      </ol>
    </>}
    <p className={`mission-route-status ${copy === 'unavailable' ? 'mission-stale' : 'muted'}`} role="status">
      {copy === 'copied' ? 'Recommendation copied.' : copy === 'unavailable' ? 'Clipboard unavailable.' : copy === 'copying' ? 'Copying recommendation…' : ''}
    </p>
  </section>
}

function WeeklyReviewCard() {
  const [days, setDays] = useState(7)
  const [packet, setPacket] = useState<WeeklyReviewPacket>()
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const [copy, setCopy] = useState<{ format: 'markdown' | 'html'; phase: 'copying' | 'copied' | 'unavailable' }>()
  const run = useRef(0)

  function selectWindow(nextDays: number) {
    run.current += 1
    setDays(nextDays)
    setLoading(false)
    setError('')
    setCopy(undefined)
  }

  async function buildPacket() {
    if (loading) return
    const current = ++run.current
    setLoading(true)
    setError('')
    setPacket(undefined)
    setCopy(undefined)
    try {
      const next = await invoke<WeeklyReviewPacket>('export_weekly_review_packet', {
        request: { days, format: 'markdown' },
      })
      if (run.current === current) setPacket(next)
    } catch (reason) {
      if (run.current === current) setError(errorMessage(reason))
    } finally {
      if (run.current === current) setLoading(false)
    }
  }

  async function copyFormat(format: 'markdown' | 'html') {
    if (!packet || copy?.phase === 'copying') return
    const current = run.current
    const text = format === 'markdown' ? packet.markdown : packet.html
    setCopy({ format, phase: 'copying' })
    try {
      await navigator.clipboard.writeText(text)
      if (run.current === current) setCopy({ format, phase: 'copied' })
    } catch {
      if (run.current === current) setCopy({ format, phase: 'unavailable' })
    }
  }

  const metrics = packet?.summaryMetrics
  const summaryRows = metrics ? [
    ['Sessions', metrics.sessionsInWindow.toLocaleString()],
    ['Active projects', metrics.activeProjects.toLocaleString()],
    ['Stalled / Tracked', `${metrics.stalledRepos} / ${metrics.trackedRepos}`],
    ['Pending carryover', metrics.pendingCarryover.toLocaleString()],
    ['7d spend', metrics.spendUsd7d === null ? '—' : usd.format(metrics.spendUsd7d)],
    ['Constrained runway', `${metrics.constrainedRunwayAccounts} / ${metrics.runwayAccounts}`],
  ] : []

  return <section className="mission-accounts mission-weekly-review" aria-labelledby="mission-weekly-review-title">
    <div className="mission-account-heading">
      <h3 id="mission-weekly-review-title">Weekly review</h3>
      {packet && <div className="mission-weekly-review-copy">
        <button type="button" className="quiet-button" disabled={copy?.phase === 'copying'} onClick={() => void copyFormat('markdown')}>
          Copy Markdown
        </button>
        <button type="button" className="quiet-button" disabled={copy?.phase === 'copying'} onClick={() => void copyFormat('html')}>
          Copy HTML
        </button>
      </div>}
    </div>
    <div className="mission-weekly-review-controls">
      <label>Review window<select value={days} onChange={event => selectWindow(Number(event.target.value))}>
        <option value={7}>7d</option>
        <option value={14}>14d</option>
        <option value={30}>30d</option>
      </select></label>
      <button type="button" disabled={loading} onClick={() => void buildPacket()}>
        {loading ? 'Building…' : 'Build weekly review'}
      </button>
    </div>
    {error && <p role="alert" className="error-banner">{error}</p>}
    {packet && <>
      <p className="muted mission-weekly-review-label">{packet.generatedLabel}</p>
      {packet.sectionsIncluded.length > 0 ? <ul className="chips" aria-label="Sections included">
        {packet.sectionsIncluded.map(section => <li className="chip" key={section}>{section}</li>)}
      </ul> : <p className="muted mission-empty">No local AI operations data recorded for this window.</p>}
      <dl className="mission-digest-totals" aria-label="Weekly packet metrics">
        {summaryRows.map(([label, value]) => <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}
      </dl>
    </>}
    <p className={`mission-route-status ${copy?.phase === 'unavailable' ? 'mission-stale' : 'muted'}`} role="status">
      {copy?.phase === 'copied'
        ? (copy.format === 'markdown' ? 'Markdown packet copied.' : 'HTML packet copied.')
        : copy?.phase === 'unavailable' ? 'Clipboard unavailable.'
          : copy?.phase === 'copying' ? 'Copying packet…' : ''}
    </p>
  </section>
}

export function MissionsView({ onTeleport, onProjects, handoffRevision }: { onTeleport?: Teleport; onProjects: () => void; handoffRevision?: number }) {
  const [revision, setRevision] = useState(0)
  const [result, setResult] = useState<{ revision: number; board: Board | null; error: string; at: number }>()
  const [history, setHistory] = useState<HandoffHistoryEntry[] | null>([])
  const [focus, setFocus] = useState<'all' | 'owner' | 'stale'>('all')
  const [harness, setHarness] = useState('')
  const allFilter = useRef<HTMLButtonElement>(null)
  const [briefOpen, setBriefOpen] = useState(false)
  const [copy, setCopy] = useState<{ markdown: string; phase: 'copying' | 'copied' | 'unavailable' }>()
  const board = result?.board
  const loading = result?.revision !== revision
  const brief = result?.error ? '' : board?.morningBriefMarkdown ?? ''
  const copyPhase = copy?.markdown === brief ? copy.phase : undefined
  const missions = board?.missions ?? []
  const filtered = focus !== 'all' || harness !== ''
  const visible = missions.filter(mission => (
    (focus === 'all' || (focus === 'owner' ? mission.needsOwner : !!mission.catchUp))
    && (!harness || mission.latestHarness === harness || mission.switchRecommendation?.recommendedHarness === harness)
  ))
  const visibleRepos = new Set(visible.map(mission => mission.repoKey))
  const triage = (board?.triageItems ?? []).filter(item =>
    (focus !== 'owner' || item.kind === 'decision')
    && (!filtered || (item.repoKey === null ? focus !== 'stale' : visibleRepos.has(item.repoKey))))

  useEffect(() => {
    let active = true
    let reading = false
    function read() {
      if (reading) return
      reading = true
      void invoke<Board>('mission_board').then(board => {
        if (!active) return
        setResult({ revision, board, error: '', at: Math.floor(Date.now() / 1000) })
        setHistory(board.recentHandoffs)
      }).catch(async reason => {
        if (!active) return
        setResult(previous => ({ revision, board: previous?.board ?? null, error: errorMessage(reason), at: Math.floor(Date.now() / 1000) }))
        const entries = await invoke<HandoffHistoryEntry[]>('list_session_handoffs').catch(() => null)
        if (active) setHistory(entries)
      }).finally(() => { reading = false })
    }
    read()
    const interval = window.setInterval(read, 60_000)
    return () => { active = false; window.clearInterval(interval) }
  }, [revision, handoffRevision])

  async function copyBrief() {
    if (!brief || copy?.phase === 'copying') return
    setCopy({ markdown: brief, phase: 'copying' })
    try {
      await navigator.clipboard.writeText(brief)
      setCopy({ markdown: brief, phase: 'copied' })
    } catch {
      setCopy({ markdown: brief, phase: 'unavailable' })
      setBriefOpen(true)
    }
  }

  return <section className="missions-view" aria-label="Missions">
    <header className="page-heading"><h2>Missions</h2><div className="heading-actions">
      <button disabled={!brief || copy?.phase === 'copying'} onClick={() => void copyBrief()}>Copy morning brief</button>
      <button className="quiet-button" disabled={!brief} aria-expanded={briefOpen && !!brief} aria-controls="morning-brief-preview"
        onClick={() => setBriefOpen(open => !open)}>{briefOpen && brief ? 'Hide brief' : 'Preview brief'}</button>
      <button className="quiet-button" disabled={loading} onClick={() => setRevision(value => value + 1)}>{loading ? 'Refreshing…' : 'Refresh'}</button>
      <button onClick={onProjects}>Open Projects</button>
    </div></header>
    <p className="mission-brief-status muted" role="status">{brief && (copyPhase === 'copied' ? 'Copied'
      : copy?.phase === 'unavailable' ? 'Clipboard unavailable. Select the preview to copy it manually.' : '')}</p>
    <div id="morning-brief-preview" hidden={!briefOpen || !brief}>
      <textarea className="mission-brief" aria-label="Morning brief Markdown" readOnly spellCheck={false} rows={12} value={brief} />
    </div>
    {result?.error && <p role="alert" className="error-banner">{result.error}</p>}
    {loading && !board && <p role="status" className="muted">Reading mission goals and account headroom…</p>}
    {board && <>
      <div className="mission-filters">
        <div className="chips" role="group" aria-label="Mission status">
          <button ref={allFilter} className="chip-button" aria-pressed={focus === 'all'} onClick={() => setFocus('all')}>All</button>
          <button className="chip-button" aria-pressed={focus === 'owner'} onClick={() => setFocus('owner')}>
            Needs you ({missions.filter(mission => mission.needsOwner).length})
          </button>
          <button className="chip-button" aria-pressed={focus === 'stale'} onClick={() => setFocus('stale')}>
            Quiet over a day ({missions.filter(mission => mission.catchUp).length})
          </button>
        </div>
        <label>Harness<select value={harness} onChange={event => setHarness(event.target.value)}>
          <option value="">All harnesses</option>
          {sessionHarnesses.map(name => <option key={name}>{name}</option>)}
        </select></label>
      </div>
      {triage.length > 0 && <section className="mission-accounts mission-triage" aria-labelledby="mission-triage-title">
        <div className="mission-account-heading"><h3 id="mission-triage-title">Needs attention ({triage.length})</h3></div>
        <ul>{triage.map(({ id, kind, repo, askId, summary, detail, answerOptions, sourceSessionId, sourceHarness, teleportDestination }) =>
          <li key={id} data-kind={kind}>
            <div className="mission-triage-summary">
              <span className="chip mission-repo">{repo || 'Portfolio'}</span>
              <p id={`triage-summary-${id}`}><strong>{summary}</strong></p>
              <p className="muted">{detail}</p>
            </div>
            {kind === 'decision' && askId && <TriageAnswer id={id} askId={askId} options={answerOptions ?? []}
              onAnswered={() => setRevision(value => value + 1)} />}
            {kind === 'failing_pr' && sourceSessionId && sourceHarness && onTeleport && <button type="button" className="quiet-button"
              aria-describedby={`triage-summary-${id}`}
              onClick={() => onTeleport({ id: sourceSessionId, harness: sourceHarness, target: teleportDestination ?? undefined, missionRepo: repo })}>
              Teleport to fix
            </button>}
          </li>)}</ul>
      </section>}
      {filtered && visible.length === 0 && <div className="mission-filter-empty">
        <p role="status" className="muted mission-empty">No missions match the current filter</p>
        <button className="quiet-button" onClick={() => { setFocus('all'); setHarness(''); allFilter.current?.focus() }}>Reset filters</button>
      </div>}
      {([['Needs your decision', true], ['Active missions', false]] as const).map(([title, needsOwner]) => {
        const cards = visible.filter(mission => mission.needsOwner === needsOwner)
        const decisions = needsOwner ? board.portfolioDecisions : []
        if (filtered && cards.length === 0 && decisions.length === 0) return null
        const titleId = needsOwner ? 'missions-decisions-title' : 'missions-active-title'
        return <section className="mission-group" key={title} aria-labelledby={titleId}>
          <h3 className="section-label" id={titleId}>{title}</h3>
          {decisions.length > 0 && <ul className="mission-decisions mission-portfolio-decisions" aria-label="Portfolio decisions">
            {decisions.map(question => <li key={question}>{question}</li>)}
          </ul>}
          {cards.length ? <div className="mission-grid">{cards.map(mission => <MissionCard key={mission.repo} mission={mission} onTeleport={onTeleport} />)}</div>
            : !decisions.length && <p className="muted mission-empty">{needsOwner ? 'No open owner decisions.' : 'No active missions. Manage tracked projects in Projects.'}</p>}
        </section>
      })}
      {board.handoffCarryover && <CarryoverCard summary={board.handoffCarryover} onTeleport={onTeleport} />}
      {board.portfolioVelocity && <VelocityCard summary={board.portfolioVelocity} onTeleport={onTeleport} />}
      <h3 className="section-label">Accounts and where to run work</h3>
      {!result.error && <PlacementAdvisor board={board} onTeleport={onTeleport} />}
      <RouteSimulator />
      {board.spendEfficiency && <SpendCard summary={board.spendEfficiency} />}
      {board.runwaySchedule?.length ? <RunwayCard schedule={board.runwaySchedule} /> : null}
      {board.accountPace?.length > 0 && <PaceStrip accounts={board.accountPace} />}
      <AccountStrip board={board} now={result.at} onTeleport={onTeleport} />
      {board.notices.map(notice => <p className="muted" key={notice}>{notice}</p>)}
    </>}
    <WeeklyReviewCard />
    <QuickFindMemory onTeleport={onTeleport} />
    <RecentHandoffs entries={history ?? []} onTeleport={onTeleport} />
    {history === null && <p role="status" className="muted">Recent handoffs are unavailable.</p>}
  </section>
}
