import { useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { Details } from './Details'
import { interviewPrompt, openLink, tiers, type Entry, type Project, type ProjectData } from './projectData'
import { friendlyError, fullTime, label, repoLabel, when } from './plain'

function Flags({ project }: { project: Project }) {
  const flags = [project.private && 'private', project.archived && 'archived', project.fork && 'fork', project.missing && 'not found in the last GitHub check'].filter(Boolean)
  return flags.length ? <small className="project-flags">{flags.join(' · ')}</small> : null
}

function Name({ project }: { project: Project }) {
  return <><button className="link-button" title={project.name} onClick={() => openLink(project.url)}>{repoLabel(project.name)}</button><Flags project={project} />{project.description && <p className="muted">{project.description}</p>}</>
}

// Drafted plans the owner confirms one row at a time, adjusting tier and goal first.
function Triage({ drafts, busy, confirm }: { drafts: Entry[]; busy: boolean; confirm: (rows: { repo: string; tier: string; goal: string }[]) => void }) {
  const [rows, setRows] = useState<Record<string, { tier: string; goal: string }>>({})
  const row = (entry: Entry) => rows[entry.repo] ?? { tier: entry.charter.tier, goal: entry.charter.goal }
  const edit = (repo: string, value: { tier: string; goal: string }) => setRows(current => ({ ...current, [repo]: value }))
  return <section className="charter-triage" aria-label="Confirm drafts">
    <h4>Say what you want from each project ({drafts.length} without a plan)</h4>
    <p className="muted">Tezcatl drafted these from GitHub and your sessions. Adjust the tier and goal, then confirm; nothing is saved until you do.</p>
    <ul className="project-list">{drafts.map(entry => <li key={entry.repo}>
      <strong title={entry.repo}>{repoLabel(entry.repo)}</strong>
      <label className="charter-inline">Tier <select aria-label={`Tier for ${entry.repo}`} value={row(entry).tier} disabled={busy} onChange={event => edit(entry.repo, { ...row(entry), tier: event.target.value })}>{tiers.map(tier => <option key={tier} value={tier}>{label(tier)}</option>)}</select></label>
      <button className="project-action" disabled={busy} onClick={() => confirm([{ repo: entry.repo, ...row(entry) }])}>Confirm</button>
      <input className="charter-goal" aria-label={`Goal for ${entry.repo}`} value={row(entry).goal} placeholder="The end goal, in a sentence" disabled={busy} onChange={event => edit(entry.repo, { ...row(entry), goal: event.target.value })} />
      {entry.questions[0]?.why && <p className="muted">Suggested {entry.charter.tier}: {entry.questions[0].why}.</p>}
    </li>)}</ul>
    <button className="handoff-primary" disabled={busy} onClick={() => confirm(drafts.map(entry => ({ repo: entry.repo, ...row(entry) })))}>Confirm all {drafts.length}</button>
  </section>
}

// Everything about which projects Tezcatl follows and how: GitHub checks, tracking, plans
// sync, the interview prompt and harness routing.
export function ManageProjects({ data, onBack }: { data: ProjectData; onBack: () => void }) {
  const { portfolio, overview, suggestions, busy, act, scan, setNote } = data
  const [checked, setChecked] = useState<Set<string>>(new Set())
  const [adding, setAdding] = useState('')
  const pending = portfolio?.new ?? []
  const firstRun = !!portfolio && !portfolio.tracked.length && !portfolio.ignored.length
  const keep = pending.filter(p => checked.has(p.name)).map(p => p.name)
  const aside = pending.filter(p => !checked.has(p.name)).map(p => p.name)
  const decide = (names: string[], track: boolean) => invoke('decide_projects', { names, track })
  const save = () => act(async () => {
    if (keep.length) await decide(keep, true)
    if (aside.length) await decide(aside, false)
    setChecked(new Set())
  })
  const scanned = portfolio?.lastScan
  const sync = overview?.sync
  const drafts = (overview?.entries ?? []).filter(entry => entry.draft)
  const focus = (overview?.entries ?? []).filter(entry => !entry.draft && entry.charter.tier === 'focus').length
  const copyPrompt = async () => {
    try { await navigator.clipboard.writeText(interviewPrompt); setNote('Interview prompt copied. Paste it into Claude Code, Codex, Antigravity or Pi.') } catch { setNote('Copy failed.') }
  }

  return <section className="manage-projects" aria-label="Manage projects">
    <div className="page-heading"><h2>Manage projects</h2><button onClick={onBack}>Back to projects</button></div>

    <section aria-label="GitHub">
      <h3 className="section-label">GitHub</h3>
      <p role="status">{busy ? 'Working…' : !scanned ? 'GitHub has not been checked yet.' : scanned.error ? `Couldn't reach GitHub ${when(scanned.at)}: ${friendlyError(scanned.error)}` : <span title={fullTime(scanned.at)}>Checked GitHub {when(scanned.at)} · {scanned.found} repositories</span>}</p>
      <button disabled={busy} onClick={() => void scan()}>Check GitHub now</button>
    </section>

    {pending.length > 0 && <section className="project-choices" aria-label={firstRun ? 'Choose projects to track' : 'New on GitHub'}>
      <h3 className="section-label">{firstRun ? 'Choose the projects to track' : 'New on GitHub'}</h3>
      <p className="muted">{firstRun ? 'Check the repositories Tezcatl should follow. The rest are set aside; you can track any of them later.' : 'These appeared since you last chose. Check the ones to track; the rest are set aside.'}</p>
      <div className="today-actions"><button disabled={busy} onClick={() => setChecked(new Set(pending.map(p => p.name)))}>Check all</button><button disabled={busy} onClick={() => setChecked(new Set())}>Clear</button></div>
      <ul className="project-list">{pending.map(project => <li key={project.name}><label><input type="checkbox" disabled={busy} checked={checked.has(project.name)} onChange={event => setChecked(current => { const next = new Set(current); if (event.target.checked) next.add(project.name); else next.delete(project.name); return next })} /> {repoLabel(project.name)}</label><Flags project={project} />{project.description && <p className="muted">{project.description}</p>}</li>)}</ul>
      <button className="handoff-primary" disabled={busy} onClick={() => void save()}>{`Track ${keep.length}, set aside ${aside.length}`}</button>
    </section>}

    {overview && <section aria-label="Plans">
      <h3 className="section-label">Plans</h3>
      <p className="muted">{!sync ? 'Plans have not been synced yet.' : sync.repo ? `Kept in ${sync.repo}${sync.pending ? ` · ${sync.pending} ${sync.pending === 1 ? 'change' : 'changes'} not on GitHub yet` : ''}${sync.error ? ` · last sync failed: ${friendlyError(sync.error)}` : ''}` : 'Kept on this computer only. To back them up to a private GitHub repository, set portfolio_repo in the routing file.'} · Focus {focus} of {overview.focusLimit}</p>
      {overview.notices.map(notice => <p key={notice} className="muted">{notice}</p>)}
      <span className="today-actions">{sync?.repo !== '' && <button disabled={busy} onClick={() => void act(() => invoke('project_charters', { sync: true }), 'Plans synced.')}>Sync plans</button>}<button className="quiet-button" disabled={busy} onClick={() => void copyPrompt()}>Copy interview prompt</button></span>
      {drafts.length > 0 && <Triage drafts={drafts} busy={busy} confirm={rows => void act(async () => {
        const notice = await invoke<string | null>('set_charters', { changes: rows.map(row => [row.repo, { tier: row.tier, ...(row.goal.trim() ? { goal: row.goal } : {}) }]) })
        return notice ?? `Confirmed ${rows.length === 1 ? repoLabel(rows[0].repo) : `${rows.length} projects`}.`
      })} />}
    </section>}

    <section aria-label="Tracked projects">
      <h3 className="section-label">Tracked ({portfolio?.tracked.length ?? 0})</h3>
      {portfolio && !portfolio.tracked.length && <p className="muted">None yet.</p>}
      <ul className="project-list">{portfolio?.tracked.map(project => <li key={project.name}><Name project={project} /><button className="project-action quiet-button" disabled={busy} onClick={() => void act(() => decide([project.name], false))}>Stop tracking</button></li>)}</ul>
      <form className="project-add" onSubmit={event => { event.preventDefault(); const name = adding.trim(); if (name) void act(async () => { await invoke('add_project', { name }); setAdding('') }) }}>
        <label>Track another repository <input value={adding} placeholder="owner/name" disabled={busy} onChange={event => setAdding(event.target.value)} /></label><button disabled={busy || !adding.trim()}>Add</button>
      </form>
    </section>

    {!!portfolio?.ignored.length && <details className="project-aside"><summary className="section-label">Set aside ({portfolio.ignored.length})</summary>
      <ul className="project-list">{portfolio.ignored.map(project => <li key={project.name}><Name project={project} /><button className="project-action quiet-button" disabled={busy} onClick={() => void act(() => decide([project.name], true))}>Track</button></li>)}</ul>
    </details>}

    {suggestions && <section aria-label="Harness choices">
      <h3 className="section-label">Harness choices</h3>
      {suggestions.headroom.length > 0 && <p className="muted">Allowance left: {suggestions.headroom.map(room => `${room.harness} ${Math.round(room.remainingPercent)}%${room.stale ? ' (old reading)' : ''}`).join(' · ')}</p>}
      {suggestions.notices.map(notice => <p key={notice} className="muted">{notice}</p>)}
      <p className="muted">Tezcatl picks a harness for each task from your default, what each has left of its allowance, and how you have been rotating them.</p>
      <button className="quiet-button" onClick={() => void invoke('open_routing_file').catch(reason => setNote(friendlyError(reason)))}>Open routing file</button>
      <Details>{suggestions.preferences}</Details>
    </section>}
  </section>
}
