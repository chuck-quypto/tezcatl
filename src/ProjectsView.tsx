import { useLayoutEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { ManageProjects } from './ManageProjects'
import { NeedsYou } from './NeedsYou'
import { ProjectBoard, type Filter } from './ProjectBoard'
import { ProjectDetail } from './ProjectDetail'
import { boardRows, decisionRow, useProjectData, type DetailTab, type DispatchStatus, type ProjectData } from './projectData'

// Whether Tezcatl runs approved tasks on its own, a way to pause it, and why any approved
// task is still waiting.
function DispatchStrip({ data }: { data: ProjectData }) {
  const { dispatch, busy, act, setDispatch } = data
  // Nothing can run until a project allows it, so there is nothing to show or pause yet.
  if (!dispatch || (!dispatch.enabled?.length && !dispatch.runs.length && !dispatch.pulls?.length)) return null
  const today = dispatch.runs.length
  const waiting = dispatch.waiting.length
  return <div className={`dispatch-strip${dispatch.paused ? ' paused' : ''}`} role="group" aria-label="Running approved tasks">
    <span className="health-dot" aria-hidden="true" />
    <span>Running approved tasks: {dispatch.paused ? 'paused' : 'on'}{today ? ` · ${today} recent ${today === 1 ? 'run' : 'runs'}` : ''}{waiting ? ` · ${waiting} approved ${waiting === 1 ? 'task waits' : 'tasks wait'}` : ''}</span>
    <button className="quiet-button" disabled={busy} onClick={() => void act(async () => {
      const next = await invoke<DispatchStatus>('set_dispatch_paused', { paused: !dispatch.paused })
      setDispatch(next)
      return next.paused ? 'Paused: Tezcatl starts no new runs.' : 'Tezcatl runs approved tasks again.'
    })}>{dispatch.paused ? 'Resume' : 'Pause'}</button>
    {dispatch.rollup && <span><strong>Dispatched PRs</strong> · {dispatch.rollup.readyForReview} ready for review · {dispatch.rollup.inFlightFixes} in-flight fixes · {dispatch.rollup.waitingOnChecks} waiting on checks · {dispatch.rollup.merged} merged{dispatch.rollup.needsDecision > 0 && ` · ${dispatch.rollup.needsDecision} stalled`}{dispatch.rollup.awaitingPr > 0 && ` · ${dispatch.rollup.awaitingPr} awaiting PR`}</span>}
    {waiting > 0 && <ul className="dispatch-waiting">{dispatch.waiting.map(w => <li key={w.order}>{w.task}: {w.why}</li>)}</ul>}
  </div>
}

const filters: [Filter, string][] = [['focus', 'Focus'], ['active', 'Active'], ['maintain', 'Maintain'], ['all', 'All']]

// What needs the owner, then one card per project; a card opens the project's detail beside the
// board on wide screens and in its place on narrow ones. Tracking, sync and routing live in Manage.
export function ProjectsView({ visible }: { visible: boolean }) {
  const data = useProjectData(visible)
  const [filter, setFilter] = useState<Filter>('all')
  const [selected, setSelected] = useState('')
  const [tab, setTab] = useState<DetailTab>('overview')
  const [manage, setManage] = useState(false)
  const { portfolio, note, error, busy, checking, refreshStatus } = data
  const board = useRef<HTMLDivElement>(null)
  const returnFocus = useRef<HTMLElement>(null)
  function open(repo: string, trigger: HTMLButtonElement, next: DetailTab = 'overview') {
    returnFocus.current = trigger
    setSelected(repo)
    setTab(next)
  }
  function showManage() {
    returnFocus.current = null
    setSelected('')
    setManage(true)
  }
  function close() {
    // Resolving a Needs you item can remove the button that opened the detail (including while pending).
    if (!returnFocus.current?.isConnected || busy) {
      returnFocus.current = board.current?.querySelector<HTMLElement>('.project-board button[aria-pressed=true]') ?? board.current?.querySelector('h2') ?? null
    }
    setSelected('')
  }
  useLayoutEffect(() => {
    const target = returnFocus.current
    if (selected || !target) return
    const tier = target.closest('details')
    if (tier) tier.open = true
    target.focus()
    returnFocus.current = null
  }, [selected])
  const rows = boardRows(data)
  return <section className={`projects-view${selected ? ' with-detail' : ''}`} aria-label="Projects">
    <div className="project-feedback" role={error ? 'alert' : 'status'} tabIndex={(error || note) ? 0 : undefined}>
      {error && <p className="error-banner">{error}</p>}
      {note && <p className="muted">{note}</p>}
    </div>
    {manage ? <ManageProjects data={data} onBack={() => setManage(false)} /> : <div className="projects-main" ref={board}>
      <div className="page-heading">
        <h2 tabIndex={-1}>Projects</h2>
        <div role="group" aria-label="Show" className="chips">{filters.map(([value, name]) => <button key={value} className="chip-button" aria-pressed={filter === value} onClick={() => setFilter(value)}>{name}</button>)}</div>
        <span className="heading-actions"><button className="quiet-button" disabled={checking || !portfolio?.tracked.length} onClick={() => void refreshStatus()}>{checking ? 'Checking…' : 'Refresh'}</button><button onClick={showManage}>⚙ Manage projects</button></span>
      </div>
      <DispatchStrip data={data} />
      {portfolio && !portfolio.tracked.length ? <div className="catalog-empty"><h3>Choose the projects Tezcatl follows</h3><p>Tezcatl lists your GitHub repositories so you can pick the ones to track.</p><button className="handoff-primary" onClick={showManage}>Choose projects</button></div> : <>
        <NeedsYou data={data} onOpen={open} onManage={showManage} />
        <ProjectBoard rows={rows} filter={filter} selected={selected} onOpen={(repo, trigger) => selected.toLowerCase() === repo.toLowerCase() ? close() : open(repo, trigger)} />
      </>}
    </div>}
    {selected && <ProjectDetail repo={selected} tab={tab} data={data} onTab={setTab} onClose={close} onDecision={run => {
      returnFocus.current = document.getElementById(decisionRow(run))
      setSelected('')
    }} />}
  </section>
}
