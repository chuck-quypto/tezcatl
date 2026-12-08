import { FileTree } from './FileTree'
import mark from './assets/tezcatl-mark.png'
import type { Vault } from './vault'
import type { SessionView } from './sessionCatalog'

export function Sidebar({ vault, recent, selected, busy, sessionView, onNotes, onChoose, onReopen, onOpen, onRefresh, onSearch, onSessions, onCreate, onRemoved, statusRef }: {
  statusRef?: (element: HTMLDivElement | null) => void
  vault: Vault | null; recent: string[]; selected?: string; busy: boolean
  onChoose: () => void; onReopen: (index: number) => void; onOpen: (path: string) => void; onRefresh: () => void
  onSearch: () => void
  sessionView: SessionView | null
  onNotes: () => void
  onSessions: (view: SessionView) => void
  onCreate: (folder: boolean) => void
  onRemoved: () => void
}) {
  // Search passages belongs to Sessions. Handoffs, work packages, lessons, insights and summaries
  // open from several places, so no tab claims them.
  const place = sessionView === 'evidence' ? 'browse' : sessionView
  return <>
    <header className="app-header"><h1><img src={mark} alt="" />Tezcatl</h1>
    <nav className="workspace-navigation" aria-label="Workspaces">{([['today', 'Today'], ['missions', 'Missions'], ['projects', 'Projects'], ['browse', 'Sessions']] as const).map(([view, name]) => <button key={view} aria-current={place === view ? 'page' : undefined} onClick={() => onSessions(view)}>{name}</button>)}<button aria-current={sessionView === null ? 'page' : undefined} onClick={onNotes}>Notes</button></nav>
    <div ref={statusRef} className="header-status" />
    <button className="settings-button" aria-label="Settings" title="Settings" aria-current={place === 'sources' ? 'page' : undefined} onClick={() => onSessions('sources')}>⚙</button>
    </header>
    <aside className="sidebar" aria-label="Notes vault" hidden={sessionView !== null}>
    <details key={vault?.root ?? 'no-vault'} className="vault-switch" open={vault ? undefined : true}>
      <summary title={vault?.root}>{vault ? `Vault: ${vault.root.split(/[\\/]/).pop()}` : 'Choose a vault'}</summary>
      <div className="vault-choices"><button onClick={onChoose} disabled={busy}>Open vault…</button>
      {recent.length > 0 && <><h2>Recent vaults</h2><ul>{recent.map((path, index) => <li key={path}><button title={path} disabled={busy} onClick={() => onReopen(index)}>{path.replace(/^\\\\\?\\/, '')}</button></li>)}</ul></>}
      </div>
    </details>
    {vault && <>
    <div className="vault-quick-actions"><button onClick={onSearch}>Search notes</button><button disabled={busy} onClick={() => onCreate(false)}>New note…</button><button disabled={busy} onClick={onRefresh} aria-label="Refresh vault">↻ Refresh</button></div>
    <div className="vault-tree"><nav aria-label="Vault notes"><FileTree key={vault.root} entries={vault.tree} selected={selected} busy={busy} onOpen={onOpen} /></nav>{vault.tree.length === 0 && <p className="muted px-5">No Markdown notes in this vault.</p>}
      {vault.drafts.length > 0 && <section className="recovery-list" aria-label="Recovery drafts"><h2>Recovery drafts</h2>{vault.drafts.map(path => <button disabled={busy} key={path} onClick={() => onOpen(path)}>{path}</button>)}</section>}</div></>}
    <details className="vault-tools"><summary>Vault tools</summary><div>
      {vault && <><button disabled={busy} onClick={() => onCreate(true)}>New folder…</button><button disabled={busy} onClick={onRemoved}>Removed notes…</button></>}
    </div></details>
    <footer>Ctrl+O open · Ctrl+S save<br />Ctrl+R refresh · Tab to navigate</footer>
  </aside>
  </>
}
