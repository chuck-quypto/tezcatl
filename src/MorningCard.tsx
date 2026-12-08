import { useEffect, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import Markdown, { type Components } from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { morningDigest, reportForApp } from './morning'
import { friendlyError, fullTime, when } from './plain'
import { openLink, rememberPortfolio, type Portfolio } from './projectData'
import type { Report } from './projectData'

// The report quotes PR titles and plans as written, so a link in it must never navigate this
// window: web links open in the browser and anything else is shown as plain text.
const links: Components = {
  a: ({ href, children }) => href && /^https?:\/\//i.test(href)
    ? <a href={href} onClick={event => { event.preventDefault(); openLink(href) }} onAuxClick={event => { event.preventDefault(); if (event.button === 1) openLink(href) }}>{children}</a>
    : <span>{children}</span>,
}

const listed = (items: string[], limit = 3) => items.slice(0, limit).join(', ') + (items.length > limit ? ` and ${items.length - limit} more` : '')

// This morning's portfolio report as a short card: decisions waiting, what is blocked, what
// to do next and what moved, with the full report one click away.
export function MorningCard({ onProjects }: { onProjects?: () => void }) {
  const [report, setReport] = useState<Report | null>(null)
  const [hidden, setHidden] = useState(false)
  const [working, setWorking] = useState(false)
  const [full, setFull] = useState(false)
  const [note, setNote] = useState('')
  useEffect(() => {
    let live = true
    void invoke<Portfolio | null>('project_portfolio')
      .then(portfolio => { rememberPortfolio(portfolio); return portfolio?.tracked?.length ? invoke<Report>('portfolio_report', { new: false }) : null })
      .then(value => { if (!live) return; if (value?.markdown) setReport(value); else setHidden(true) })
      .catch(reason => { if (live) setNote(`This morning's report could not be made: ${friendlyError(reason)}`) })
    return () => { live = false }
  }, [])
  if (hidden) return null
  const fresh = async () => {
    setWorking(true); setNote('')
    try { setReport(await invoke<Report>('portfolio_report', { new: true })) } catch (reason) { setNote(friendlyError(reason)) } finally { setWorking(false) }
  }
  const copy = async () => {
    try { await navigator.clipboard.writeText(report!.markdown); setNote('Report copied as Markdown.') } catch { setNote('Copy failed.') }
  }
  const digest = report ? morningDigest(report.markdown) : null
  return <section className="morning-card" aria-label="This morning">
    <header><h3>This morning</h3>{report && <small className="muted" title={fullTime(report.created)}>Report from {when(report.created)}</small>}</header>
    {!report ? <p className="muted">{note || "Preparing this morning's report…"}</p> : <>
      <ul className="morning-lines">
        {digest!.dispatched && <li>{onProjects
          ? <button className="link-button" onClick={onProjects}>Dispatched PRs</button>
          : <strong>Dispatched PRs</strong>} · {digest!.dispatched}</li>}
        {digest!.decisions.length > 0 && <li className="morning-decide"><strong>Decide:</strong> {digest!.decisions[0]}{digest!.decisions.length + digest!.moreDecisions > 1 && ` And ${digest!.decisions.length + digest!.moreDecisions - 1} more.`} {onProjects && <button className="link-button" onClick={onProjects}>Open Projects</button>}</li>}
        <li><strong>Blocked:</strong> {digest!.blocked.length ? digest!.blocked[0] + (digest!.blocked.length > 1 ? `. And ${digest!.blocked.length - 1} more.` : '') : 'nothing.'}</li>
        <li><strong>Next:</strong> {digest!.next.length ? digest!.next[0] : 'nothing to suggest.'}</li>
        <li><strong>Moved:</strong> {digest!.moved.length ? listed(digest!.moved, 4) : 'nothing since the last report.'}</li>
      </ul>
      <div className="today-actions"><button aria-expanded={full} onClick={() => setFull(open => !open)}>{full ? 'Hide full report' : 'Open full report'}</button><button className="quiet-button" onClick={() => void copy()}>Copy as Markdown</button><button className="quiet-button" disabled={working} onClick={() => void fresh()}>{working ? 'Making report…' : 'New report'}</button></div>
      {note && <p role="status" className="muted">{note}</p>}
      {full && <div className="morning-report"><Markdown remarkPlugins={[remarkGfm]} skipHtml components={links}>{reportForApp(report.markdown)}</Markdown></div>}
    </>}
  </section>
}
