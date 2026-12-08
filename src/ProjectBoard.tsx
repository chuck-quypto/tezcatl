import { health, key, tiers, type BoardRow, type Entry } from './projectData'
import { daysAgo, fullTime, label, repoLabel } from './plain'
import { localDay } from './sessionCatalog'

export type Filter = 'focus' | 'active' | 'maintain' | 'all'
type OpenCard = (repo: string, trigger: HTMLButtonElement) => void
// "Active today · 6 sessions", otherwise when anything last changed.
function lastMove(row: BoardRow): { text: string; title?: string } {
  const sessions = row.status?.sessions
  const lastActive = sessions?.lastActive
  if (lastActive && localDay(lastActive) === localDay(new Date())) return { text: `Active today · ${sessions!.recent} ${sessions!.recent === 1 ? 'session' : 'sessions'} this week`, title: fullTime(lastActive) }
  const moved = row.entry?.briefing?.lastMoved ?? lastActive ?? row.project.pushedAt
  return moved ? { text: `Last change ${daysAgo(moved)}`, title: fullTime(moved) } : { text: 'No changes found' }
}

function Progress({ entry }: { entry?: Entry }) {
  const items = entry?.briefing?.items ?? []
  const milestone = entry?.charter.milestone.name
  if (!milestone) return <p className="card-milestone muted">{entry?.draft ? 'No plan yet' : 'Set a milestone to track progress'}</p>
  const done = items.filter(item => item.evidence).length
  return <div className="card-milestone"><p>{milestone}</p>{items.length > 0 && <><div className="progress" role="progressbar" aria-label={`${milestone}: ${done} of ${items.length} done`} aria-valuemin={0} aria-valuemax={items.length} aria-valuenow={done}><span style={{ width: `${(done / items.length) * 100}%` }} /></div><small>{done} of {items.length} done</small></>}</div>
}

export function ProjectCard({ row, onOpen, selected }: { row: BoardRow; onOpen: OpenCard; selected: boolean }) {
  const state = health(row.entry, row.status)
  const move = lastMove(row)
  return <li className={`project-card${selected ? ' selected' : ''}`}>
    <button className="card-open" aria-label={`Open ${repoLabel(row.project.name)}`} aria-pressed={selected} onClick={event => onOpen(row.project.name, event.currentTarget)}>
      <span className="card-head"><strong title={row.project.name}>{repoLabel(row.project.name)}</strong><span className={`health health-${state.tone}`}><span className="health-dot" aria-hidden="true" />{state.word}</span></span>
      <Progress entry={row.entry} />
      {row.suggestion && <span className="card-next">Next: {row.suggestion.work.task} · {row.suggestion.harness}{row.order && <span className={`tag tag-${row.order.state}`}>{label(row.order.state)}</span>}</span>}
      <small className="muted" title={move.title}>{move.text}</small>
    </button>
  </li>
}

// One line per project for the tiers that mostly sit still.
function ProjectLine({ row, onOpen, selected }: { row: BoardRow; onOpen: OpenCard; selected: boolean }) {
  const state = health(row.entry, row.status)
  const move = lastMove(row)
  return <li><button className={`project-line${selected ? ' selected' : ''}`} aria-pressed={selected} onClick={event => onOpen(row.project.name, event.currentTarget)}>
    <strong title={row.project.name}>{repoLabel(row.project.name)}</strong><span className={`health health-${state.tone}`}><span className="health-dot" aria-hidden="true" />{state.word}</span><small className="muted" title={move.title}>{move.text}</small>
  </button></li>
}

const tierNames: Record<string, string> = { focus: 'Focus', active: 'Active', maintain: 'Maintain', parked: 'Parked', done: 'Done', none: 'No plan yet' }

// Focus projects as full cards, active ones as smaller cards, and the rest one line each,
// collapsed until opened.
export function ProjectBoard({ rows, filter, selected, onOpen }: { rows: BoardRow[]; filter: Filter; selected: string; onOpen: OpenCard }) {
  const tierOf = (row: BoardRow) => row.entry && !row.entry.draft ? row.entry.charter.tier : 'none'
  const shown = [...tiers, 'none'].filter(tier => filter === 'all' || tier === filter)
  // With nothing else on the board (no plans yet), the one group starts open so the board is never blank.
  const alone = shown.filter(tier => rows.some(row => tierOf(row) === tier)).length === 1
  return <div className="project-board">{shown.map(tier => {
    const list = rows.filter(row => tierOf(row) === tier)
    if (!list.length) return null
    const isSelected = (row: BoardRow) => key(row.project.name) === key(selected)
    if (tier === 'focus' || tier === 'active') return <section key={tier} aria-label={tierNames[tier]} className={`board-tier tier-${tier}`}>
      <h3 className="section-label">{tierNames[tier]} ({list.length})</h3>
      <ul className="card-grid">{list.map(row => <ProjectCard key={row.project.name} row={row} selected={isSelected(row)} onOpen={onOpen} />)}</ul>
    </section>
    return <details key={tier} className="board-tier" aria-label={tierNames[tier]} open={alone || filter === tier || list.some(isSelected)}>
      <summary className="section-label">{tierNames[tier]} ({list.length})</summary>
      <ul className="line-list">{list.map(row => <ProjectLine key={row.project.name} row={row} selected={isSelected(row)} onOpen={onOpen} />)}</ul>
    </details>
  })}</div>
}
