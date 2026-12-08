import { useCallback, useEffect, useRef, useState } from 'react'
import { listen } from '@tauri-apps/api/event'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { Editor, type Jump } from './Editor'
import { MarkdownPreview } from './MarkdownPreview'
import { Sidebar } from './Sidebar'
import { SearchPanel } from './SearchPanel'
import { SessionPanel } from './SessionPanel'
import type { SessionView } from './sessionCatalog'
import { TeleportModal, type TeleportSource } from './TeleportModal'
import { OrganizePanel, type Operation } from './OrganizePanel'
import { rebaseLinks, useNoteLinks, type WikiLink } from './links'
import { LinkPanel } from './LinkPanel'
import { MoveReview } from './MoveReview'
import type { SourceRequest } from './InsightReview'
import { errorMessage, vaultApi, type Draft, type NativeError, type Note, type Vault, type RemovedNote, type ReviewedMove } from './vault'

let sessionEpoch = 0
type Session = { epoch: number; base: Note; text: string; dirty: boolean; status: string; conflict: Note | null; recovery: Draft | null }
const noteSession = (note: Note): Session => ({ epoch: ++sessionEpoch, base: note, text: note.text, dirty: false, status: note.readOnly ? 'Read only' : note.draft ? 'Recovery' : note.missing ? 'Conflict' : 'Saved', conflict: note.missing ? note : null, recovery: note.draft })
const storageSize = (bytes: number) => bytes >= 1024 * 1024 ? `${(bytes / (1024 * 1024)).toLocaleString(undefined, { maximumFractionDigits: 1 })} MiB` : `${bytes.toLocaleString()} bytes`

export function App() {
  const [vault, setVault] = useState<Vault | null>(null)
  const [recent, setRecent] = useState<string[]>([])
  const [session, setSession] = useState<Session | null>(null)
  const readOnly = !!(session?.conflict ?? session?.base)?.readOnly
  const recoveryStorage = session?.base.recoveryStorage
  const current = useRef<Session | null>(null)
  const root = useRef<string | null>(null)
  const queue = useRef<Promise<void>>(Promise.resolve())
  const draftTimer = useRef<ReturnType<typeof setTimeout>>(undefined)
  const [working, setBusy] = useState(false)
  const [pendingOpens, setPendingOpens] = useState(0)
  const busy = working || pendingOpens > 0
  const [error, setError] = useState('')
  // When the vault has gone (a removed drive, a renamed folder) unsaved edits can't be kept, so
  // closing or switching vaults would otherwise fail forever. The owner may go on without them.
  const [stuck, setStuck] = useState<{ label: string, go: () => Promise<unknown> } | null>(null)
  const [searchOpen, setSearchOpen] = useState(false)
  // Tezcatl always opens on Today; the last note and conversation are still restored behind it.
  const [sessionsOpen, setSessionsOpen] = useState(true)
  const [teleport, setTeleport] = useState<TeleportSource | null>(null)
  const [handoffRevision, setHandoffRevision] = useState(0)
  const [sessionView, setSessionView] = useState<SessionView>('today')
  // Where Sessions puts its "Up to date" indicator in the top bar.
  const [statusSlot, setStatusSlot] = useState<HTMLElement | null>(null)
  const [view,setView]=useState<'Edit'|'Split'|'Preview'>('Edit')
  const [operation, setOperation] = useState<Operation | null>(null)
  const [operationPath, setOperationPath] = useState('')
  const [operationHint, setOperationHint] = useState('')
  const [moveReview, setMoveReview] = useState<ReviewedMove | null>(null)
  const operationTrigger = useRef<HTMLElement | null>(null)
  const [removed, setRemoved] = useState<RemovedNote[]>([])
  const [restoring, setRestoring] = useState<RemovedNote | null>(null)
  const [jump, setJump] = useState<Jump | null>(null)
  const [linksOpen, setLinksOpen] = useState(false)
  const links = useNoteLinks(vault?.root ?? null, session?.base.path, session?.text, linksOpen || view !== 'Edit')
  const [wikiChoice, setWikiChoice] = useState<{ key: string; link: WikiLink } | null>(null)
  const wikiTrigger = useRef<HTMLElement | null>(null)
  const [sourceRequest, setSourceRequest] = useState<SourceRequest | null>(null)
  const closeTools=useCallback(()=>{
    setSearchOpen(false);setSessionsOpen(false);setLinksOpen(false);setOperation(null);setMoveReview(null)
  },[])
  const update = useCallback((next: Session | null) => {
    current.current = next; setSession(next)
    if (next && root.current) localStorage.setItem('tezcatl.lastNote', JSON.stringify({ root: root.current, path: next.base.path }))
  }, [])
  // ponytail: one active note; keep a single queue until background indexing needs a separate lane.
  const run = useCallback((action: () => Promise<unknown>) => {
    queue.current = queue.current.then(async () => { await action() }).catch(e => {
      setError(errorMessage(e))
      if (current.current) update({ ...current.current, status: current.current.conflict ? 'Conflict' : 'Error' })
    })
    return queue.current
  }, [update])
  const preserve = useCallback(async () => {
    const active = current.current
    if (active?.dirty) await vaultApi.draft(active.base.path, active.text, active.base)
  }, [])
  useEffect(() => () => clearTimeout(draftTimer.current), [])
  useEffect(() => {
    let mounted = true
    void run(async () => {
      let paths: string[]
      try { paths = await vaultApi.recent() }
      catch (e) { if (mounted) setError(`Could not read recent vaults: ${errorMessage(e)} Open a vault to continue.`); return }
      if (!mounted) return
      setRecent(paths)
      if (!paths.length) return
      let next: Vault
      try { next = await vaultApi.reopen(0) }
      catch (e) { if (mounted) setError(`Last vault is unavailable: ${errorMessage(e)} Open another vault to continue.`); return }
      if (!mounted) return
      root.current = next.root; setVault(next)
      let saved: { root?: unknown; path?: unknown } | null = null
      try { saved = JSON.parse(localStorage.getItem('tezcatl.lastNote') ?? 'null') }
      catch { /* Ignore a damaged preference; vault data is untouched. */ }
      if (saved?.root !== next.root || typeof saved.path !== 'string') return
      try {
        const note = await vaultApi.open(saved.path)
        if (!mounted) return
        if (note.missing && !note.draft) { setError(`Last note ${saved.path} is unavailable. Choose another note from the sidebar.`); return }
        update(noteSession(note))
      } catch (e) { if (mounted) setError(`Last note ${saved.path} is unavailable: ${errorMessage(e)} Choose another note from the sidebar.`) }
    })
    return () => { mounted = false }
  }, [run, update])
  const choose = useCallback((index?: number) => {
    setBusy(true)
    return run(async () => {
      try {
        const switchVault = async () => {
          const next = await (index === undefined ? vaultApi.choose() : vaultApi.reopen(index))
          if (next) { root.current = next.root; setVault(next); update(null); setOperation(null); setError(''); setRecent(await vaultApi.recent()) }
        }
        try { await preserve() } catch (e) {
          setStuck({ label: 'Switch vault without keeping these edits', go: async () => { update(null); await switchVault() } })
          throw e
        }
        await switchVault()
      } finally { setBusy(false) }
    })
  }, [preserve, run, update])
  const open = useCallback((path: string, line?: number, expectedRoot?: string) => {
    setPendingOpens(count => count + 1)
    return run(async () => {
      try {
        if (expectedRoot && root.current !== expectedRoot) { setError('The adopted note is in the previous vault. Reopen that vault to navigate there.'); return }
        await preserve()
        if (expectedRoot) setVault(await vaultApi.refresh())
        setOperation(null)
        // Keep the current view; the editor and preview each move to the target line when visible.
        if (line !== undefined) setJump(value => ({ line, request: (value?.request ?? 0) + 1 }))
        else setJump(null)
        if (!expectedRoot && current.current?.base.path === path && !current.current.base.missing) return
        const next = await vaultApi.open(path)
        update(noteSession(next))
        setError('')
      } finally { setPendingOpens(count => count - 1) }
    })
  }, [preserve, run, update])
  const saveCurrent = useCallback(async () => {
    const active = current.current
    if (!active || active.conflict || active.recovery || active.base.readOnly) return false
    if (!active.dirty) return true
    update({ ...active, status: 'Saving' })
    try {
      const saved = await vaultApi.save(active.base.path, active.text, active.base.revision)
      const latest = current.current!
      const dirty = latest.text !== active.text
      update({ ...latest, base: saved, dirty, status: dirty ? 'Dirty' : 'Saved', conflict: null, recovery: null })
      return !dirty
    } catch (e) {
      if ((e as NativeError).kind === 'conflict' || (e as NativeError).kind === 'read_only') {
        const disk = await vaultApi.open(active.base.path)
        update({ ...current.current!, status: 'Conflict', conflict: disk })
      } else {
        const storage = (e as NativeError).kind === 'recovery_full'
          ? (await vaultApi.open(active.base.path).catch(() => null))?.recoveryStorage
          : undefined
        const latest = current.current!
        update({ ...latest, base: { ...latest.base, recoveryStorage: storage ?? latest.base.recoveryStorage }, status: 'Error' })
      }
      setError(errorMessage(e))
      return false
    }
  }, [update])
  const refresh = useCallback(() => run(async () => {
    if (!root.current) return
    setVault(await vaultApi.refresh())
    const path = current.current?.base.path
    if (!path) return
    const disk = await vaultApi.open(path)
    const active = current.current!
    if (active.recovery) {
      if (disk.revision !== active.base.revision || disk.readOnly !== active.base.readOnly || disk.draft?.fingerprint !== active.recovery.fingerprint) {
        update(disk.missing && !disk.draft ? null : noteSession(disk))
      }
      return
    }
    if (active.conflict?.readOnly && active.conflict.revision === active.base.revision && disk.revision === active.base.revision && !disk.readOnly) {
      update({ ...active, base: disk, conflict: null, status: active.dirty ? 'Dirty' : 'Saved' })
      return
    }
    if (disk.revision === active.base.revision && disk.readOnly === active.base.readOnly) {
      if (disk.recoveryStorage?.bytes !== active.base.recoveryStorage?.bytes || disk.recoveryStorage?.revisions !== active.base.recoveryStorage?.revisions) {
        update({ ...active, base: { ...active.base, recoveryStorage: disk.recoveryStorage } })
      }
      return
    }
    if (disk.revision === active.base.revision && !active.dirty) {
      update({ ...active, base: disk, text: disk.text, dirty: false, status: disk.readOnly ? 'Read only' : disk.draft ? 'Recovery' : disk.missing ? 'Conflict' : 'Saved', conflict: disk.missing ? disk : null, recovery: disk.draft })
      return
    }
    if (active.dirty || disk.missing) {
      if (!active.dirty) await vaultApi.draft(active.base.path, active.text, active.base)
      update({ ...current.current!, dirty: current.current!.dirty || disk.missing, status: 'Conflict', conflict: disk })
    } else update(noteSession(disk))
  }), [run, update])
  useEffect(() => {
    if (!session?.dirty || session.conflict || session.recovery || session.status !== 'Dirty') return
    const timer = setTimeout(() => void run(saveCurrent), 900)
    return () => clearTimeout(timer)
  }, [session, run, saveCurrent])
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout>
    const subscriptions = [
      listen('vault-changed', () => { clearTimeout(timer); timer = setTimeout(() => void refresh(), 180) }),
      listen<string>('watcher-error', event => setError(`File watcher: ${event.payload}. Use Refresh to check disk changes.`)),
    ]
    return () => { clearTimeout(timer); subscriptions.forEach(subscription => void subscription.then(unlisten => unlisten())) }
  }, [refresh])
  useEffect(() => {
    function keyboard(event: KeyboardEvent) {
      if (busy) return
      if (!(event.ctrlKey || event.metaKey)) return
      if (event.key.toLowerCase() === 's') { event.preventDefault(); setError(''); void run(saveCurrent) }
      if (event.key.toLowerCase() === 'o') { event.preventDefault(); void choose() }
      if (event.key.toLowerCase() === 'r') { event.preventDefault(); void refresh() }
      if (event.shiftKey && event.key.toLowerCase() === 'f') { event.preventDefault(); closeTools();setSearchOpen(true) }
    }
    window.addEventListener('keydown', keyboard)
    return () => window.removeEventListener('keydown', keyboard)
  }, [busy, choose, refresh, run, saveCurrent, closeTools])
  useEffect(() => {
    const appWindow = getCurrentWindow()
    const subscription = appWindow.onCloseRequested(event => {
      event.preventDefault()
      setBusy(true)
      // Save clean edits so the next launch does not reopen them as a recovery draft; a failed save still leaves one.
      void run(async () => {
        try {
          await saveCurrent().catch(() => false)
          try { await preserve() } catch (e) { setStuck({ label: 'Close without keeping these edits', go: () => appWindow.destroy() }); throw e }
          await appWindow.destroy()
        } finally { setBusy(false) }
      })
    })
    return () => { void subscription.then(unlisten => unlisten()) }
  }, [preserve, run, saveCurrent])
  function edit(text: string) {
    const active = current.current
    if (!active || (active.conflict ?? active.base).readOnly) return
    update({ ...active, text, dirty: true, status: active.conflict ? 'Conflict' : active.recovery ? 'Recovery' : 'Dirty' })
    // Navigation, vault switches and closing preserve drafts immediately; typing writes one after a pause.
    clearTimeout(draftTimer.current)
    draftTimer.current = setTimeout(() => void run(preserve), 400)
  }
  function recover() {
    const active = current.current!
    if (active.base.readOnly) return
    const draft = active.recovery!
    update({ ...active, base: { ...active.base, revision: draft.revision, crlf: draft.crlf, bom: draft.bom }, text: draft.text, dirty: true, recovery: null, conflict: active.base.revision !== draft.revision ? active.base : null, status: active.base.revision !== draft.revision ? 'Conflict' : 'Dirty' })
    void run(preserve)
  }
  function discardRevisions() {
    if (!vault || !session || busy) return
    const { root: selectedRoot } = vault
    const path = session.base.path
    setBusy(true)
    void run(async () => {
      try {
        if (root.current !== selectedRoot || current.current?.base.path !== path) return
        const storage = await vaultApi.discardRevisions(selectedRoot, path)
        const active = current.current!
        update({ ...active, base: { ...active.base, recoveryStorage: storage } })
        setError('')
      } finally { setBusy(false) }
    })
  }
  function useDisk() {
    if (busy || !vault || !session) return
    const displayedRoot = vault.root
    const displayed = session
    // The displayed session includes the note revision and the draft or conflict being reviewed.
    const stillDisplayed = () => root.current === displayedRoot && current.current === displayed
    setBusy(true)
    void run(async () => {
      try {
        if (!stillDisplayed()) return
        const reviewed = displayed.recovery ? displayed.base : displayed.conflict ?? displayed.base
        const checked = await vaultApi.open(displayed.base.path)
        if (!stillDisplayed()) return
        const draft = checked.draft
        const fingerprint = draft?.fingerprint ?? null
        const reviewedFingerprint = (displayed.recovery ?? reviewed.draft)?.fingerprint ?? null
        // The draft writer may have persisted the exact buffer already shown in a conflict.
        const matchesBuffer = !displayed.recovery && draft && draft.text === displayed.text && draft.revision === displayed.base.revision && draft.crlf === displayed.base.crlf && draft.bom === displayed.base.bom
        if (checked.revision !== reviewed.revision || (fingerprint !== reviewedFingerprint && !matchesBuffer)) {
          throw new Error('The note or recovery draft changed. Refresh and review it again before discarding.')
        }
        const disk = await vaultApi.discard(displayedRoot, displayed.base.path, reviewed.revision, fingerprint)
        if (!stillDisplayed()) return
        update(disk.missing ? null : noteSession(disk))
        setError(''); setVault(await vaultApi.refresh())
      } finally { setBusy(false) }
    })
  }
  function replaceDisk() {
    if (busy || !vault || !session?.conflict) return
    const active = session
    const reviewed = session.conflict
    const stillDisplayed = () => root.current === vault.root && current.current === active
    const reviewAgain = 'The disk changed again. Review its latest version before replacing it.'
    setBusy(true)
    void run(async () => {
      try {
        if (!stillDisplayed()) { setError(reviewAgain); return }
        const disk = await vaultApi.open(active.base.path)
        if (!stillDisplayed()) { setError(reviewAgain); return }
        if (disk.readOnly || disk.revision !== reviewed.revision) { update({ ...active, conflict: disk }); setError(reviewAgain); return }
        setError('')
        if (disk.missing) {
          await preserve()
          if (!stillDisplayed()) { setError(reviewAgain); return }
          const restored = await vaultApi.restore(active.base.path, active.text)
          const latest = current.current!
          update({ ...latest, base: restored, dirty: latest.text !== active.text, status: latest.text !== active.text ? 'Dirty' : 'Saved', conflict: null, recovery: null })
        } else {
          update({ ...active, base: disk, conflict: null, recovery: null })
          await saveCurrent()
        }
        setVault(await vaultApi.refresh())
      } finally { setBusy(false) }
    })
  }
  function beginOperation(next: Operation) {
    closeTools()
    operationTrigger.current = document.activeElement as HTMLElement
    setError('')
    setOperationHint('')
    setMoveReview(null)
    setOperationPath(next === 'New note' || next === 'New folder' ? '' : current.current?.base.path ?? '')
    setOperation(next)
    if (next === 'Removed notes') {
      setRemoved([])
      setBusy(true)
      void run(async () => { try { setRemoved(await vaultApi.removed()) } finally { setBusy(false) } })
    }
  }
  function closeOperation() {
    setOperation(null)
    setMoveReview(null)
    requestAnimationFrame(() => operationTrigger.current?.focus())
  }
  function organize(path: string) {
    setBusy(true)
    void run(async () => {
      try {
        await preserve()
        if (operation === 'Rename or move' || operation === 'Remove note') {
          if (current.current?.conflict || current.current?.recovery) { setError('Resolve the conflict/recovery before moving or removing this note.'); return }
          if (!await saveCurrent()) return
          const active = current.current!
          try {
            if (operation === 'Remove note') { await vaultApi.remove(active.base.path, active.base.revision); update(null) }
            else {
              setOperationPath(path)
              setMoveReview(await vaultApi.previewMove(active.base.path, path, active.base.revision))
              setError('')
              return
            }
          } catch (e) {
            if ((e as NativeError).kind === 'conflict') {
              update({ ...active, status: 'Conflict', conflict: await vaultApi.open(active.base.path) })
            }
            throw e
          }
        } else if (operation === 'Restore note') {
          const note = await vaultApi.restoreRemoved(restoring!.id, path)
          update(noteSession(note))
        } else if (operation === 'New note') {
          const note = await vaultApi.createNote(path)
          update(noteSession(note))
        } else await vaultApi.createFolder(path)
        setVault(await vaultApi.refresh())
        setError('')
        closeOperation()
      } finally { setBusy(false) }
    })
  }
  function applyMove() {
    const review = moveReview!
    setBusy(true)
    void run(async () => {
      try {
        await preserve()
        // Editing or navigating after review requires a new preview.
        if (current.current?.base.path !== review.plan.source || current.current.dirty || current.current.conflict || current.current.recovery) { setError('The open note changed. Preview the move again.'); setMoveReview(null); return }
        const result = await vaultApi.applyMove(review.id)
        const note = result.note
        update({ ...noteSession(note), status: note.draft ? 'Recovery' : 'Saved', conflict: null, recovery: note.draft })
        setVault(await vaultApi.refresh())
        closeOperation()
        setError(result.error ? `Moved to ${note.path}; ${result.updated} reference notes updated. Unfinished edits have recovery drafts: ${result.remaining.join(', ')}. ${result.error}` : '')
      } catch (e) {
        setMoveReview(null)
        setError(errorMessage(e))
      } finally { setBusy(false) }
    })
  }
  function followWiki(link: WikiLink) {
    if (link.candidates.length === 1) void open(link.candidates[0].path, link.candidates[0].line ?? 1)
    else if (link.candidates.length > 1) {
      wikiTrigger.current = document.activeElement as HTMLElement
      setWikiChoice({ key: links.key, link })
    } else {
      beginOperation('New note')
      setOperationHint(`Missing target: ${link.target}. Review the destination before creating. Following the link has not created a file.`)
      const target = link.target.replace(/^\/+/, '')
      setOperationPath(/\.md$/i.test(target) ? target : `${target}.md`)
    }
  }
  function closeWikiChoice() {
    setWikiChoice(null)
    requestAnimationFrame(() => wikiTrigger.current?.focus())
  }
  return <div className={`workspace${sessionsOpen ? ' sessions-open' : ''}`}>
    <Sidebar vault={vault} recent={recent} selected={session?.base.path} busy={busy} onChoose={() => void choose()} onReopen={index => void choose(index)} onOpen={path => void open(path)} onRefresh={() => void refresh()} onSearch={() => { closeTools();setSearchOpen(true) }} sessionView={sessionsOpen ? sessionView : null} onNotes={closeTools} onSessions={next => { closeTools();setSessionView(next);setSessionsOpen(true) }} onCreate={folder => beginOperation(folder ? 'New folder' : 'New note')} onRemoved={() => beginOperation('Removed notes')} statusRef={setStatusSlot} />
    <main className="note-pane">
      {error && <p role="alert" className="error-banner">{error} {stuck && <button onClick={() => { const next = stuck; setStuck(null); setError(''); void run(next.go) }}>{stuck.label}</button>} {sessionsOpen && (!vault ? <button onClick={() => void choose()}>Open vault…</button> : <button onClick={() => setSessionsOpen(false)}>Go to Notes</button>)}</p>}
      {sessionsOpen && (session?.conflict || session?.recovery) && <p role="alert" className="recovery-banner">Your note needs recovery or conflict review. <button onClick={() => setSessionsOpen(false)}>Review note recovery</button></p>}
      {teleport && <TeleportModal key={`${teleport.id}:${teleport.target ?? ''}`} session={teleport} onClose={() => setTeleport(null)} onHandoffRecorded={() => setHandoffRevision(value => value + 1)} />}
      <SessionPanel onTeleport={setTeleport} handoffRevision={handoffRevision} statusSlot={statusSlot} onChooseVault={() => void choose()} visible={sessionsOpen} view={sessionView} onView={setSessionView} root={vault?.root ?? null} buffer={session ? { path: session.base.path, text: session.text } : null} busy={busy} sourceRequest={sourceRequest} onClose={() => setSessionsOpen(false)} onNote={(path, expectedRoot) => { void open(path, undefined, expectedRoot).then(() => setSessionsOpen(false)) }} />
      <div hidden={sessionsOpen} className="notes-workspace">
      {vault && <SearchPanel key={vault.root} root={vault.root} visible={searchOpen} busy={busy} buffer={session ? { path: session.base.path, text: session.text } : null} onClose={() => setSearchOpen(false)} onOpen={path => { void open(path).then(() => { setSearchOpen(false); requestAnimationFrame(() => document.querySelector<HTMLElement>('[role="textbox"][aria-label="Markdown editor"]')?.focus()) }) }} />}
      {wikiChoice?.key === links.key && <section className="organize-panel" aria-label="Ambiguous wiki-link" onKeyDown={event => { if (event.key === 'Escape' && !busy) { event.preventDefault(); closeWikiChoice() } }}><h2>Choose a note for {wikiChoice.link.label}</h2><p>Several notes share this name. Choose the intended target.</p>{wikiChoice.link.candidates.map((candidate, index) => <button key={candidate.path} autoFocus={index === 0} disabled={busy} onClick={() => { setWikiChoice(null); void open(candidate.path, candidate.line ?? 1) }}>{candidate.path}</button>)} <button disabled={busy} onClick={closeWikiChoice}>Cancel link navigation</button></section>}
      {operation === 'Rename or move' && moveReview ? <MoveReview review={moveReview} busy={busy} onApply={applyMove} onBack={() => setMoveReview(null)} onClose={closeOperation} /> : operation && <OrganizePanel key={`${operation}/${operationPath}/${restoring?.id}`} operation={operation} initialPath={operation === 'Restore note' ? restoring!.path : operationPath} hint={operationHint} removed={removed} busy={busy} onSubmit={organize} onRestore={note => { setRestoring(note); setError(''); setOperation('Restore note') }} onClose={closeOperation} />}
      {session ? <>
        <header className="note-toolbar">
          <h2>{session.base.path}</h2>
          <div className="note-view-modes" role="group" aria-label="Note view">
            {(['Edit', 'Split', 'Preview'] as const).map(mode => <button key={mode} aria-pressed={view === mode} onClick={() => { setView(mode); setJump(null) }}>{mode}</button>)}
          </div>
          <button aria-expanded={linksOpen} onClick={() => { closeTools();setLinksOpen(!linksOpen) }}>Links &amp; backlinks</button>
          <button disabled={busy || !!session.recovery || !!session.conflict} onClick={() => beginOperation('Rename or move')}>Rename or move…</button>
          <button disabled={busy || !!session.recovery || !!session.conflict} onClick={() => beginOperation('Remove note')}>Remove note…</button>
          <span role="status" aria-live="polite">{session.status}</span>
          <button onClick={() => { setError(''); void run(saveCurrent) }} disabled={readOnly || !session.dirty || !!session.conflict || !!session.recovery || session.status === 'Saving'}>Save</button>
        </header>
        {!!recoveryStorage?.revisions && <details className="recovery-banner">
          <summary>Folder recovery storage</summary>
          <p>{storageSize(recoveryStorage.bytes)} used of {storageSize(recoveryStorage.limitBytes)}. {recoveryStorage.revisions} of {recoveryStorage.limitRevisions} revision slots used.</p>
          {recoveryStorage.canDiscard && <>
            <p>Discarding permanently removes unchanged recovery copies that no application has open.</p>
            <button disabled={busy} onClick={discardRevisions}>Discard unchanged recovery revisions</button>
          </>}
        </details>}
        {readOnly && <p className="recovery-banner">This Windows-encrypted note is read-only. Saving edits or recovery drafts requires storage that preserves its encryption.</p>}
        {session.recovery && <section className="recovery-banner" aria-label="Interrupted edit recovery"><p>A local recovery draft exists. Review it before saving.</p><button disabled={busy || readOnly} onClick={recover}>Restore draft</button><button disabled={busy} onClick={useDisk}>Discard draft and use disk</button></section>}
        {linksOpen && <LinkPanel context={links.value} error={links.error} busy={busy} onLink={followWiki} onOpen={(path, line) => void open(path, line)} />}
        {session.conflict && !session.recovery && <section className="recovery-banner" aria-label="Disk conflict"><p>{session.conflict.missing ? 'This note was deleted on disk. Your buffer is retained.' : 'This note changed on disk. Your buffer is retained.'}</p><details><summary>Review disk version</summary><pre>{session.conflict.missing ? '(File missing)' : session.conflict.text}</pre></details><button disabled={busy || readOnly} onClick={replaceDisk}>{session.conflict.missing ? 'Restore deleted note' : 'Replace disk with my edits'}</button><button disabled={busy} onClick={useDisk}>Discard edits and use disk</button></section>}
        <div className="note-content"><div className="editor-pane" hidden={view==='Preview'}><Editor key={`${vault?.root}/${session.base.path}/${session.epoch}`} value={session.text} readOnly={busy || readOnly || !!session.recovery} onChange={edit} jump={jump} /></div>{view!=='Edit'&&<MarkdownPreview key={`${vault?.root}/${session.base.path}`} root={vault!.root} path={session.base.path} text={session.text} jump={jump} links={links.value ? rebaseLinks(links.value.outgoing, links.text, session.text) : undefined} onWiki={followWiki} onSource={(id, index) => { closeTools();setSessionView('insights');setSessionsOpen(true); setSourceRequest(previous => ({ id, index, request: (previous?.request ?? 0) + 1 })) }}/>}</div>
      </> : <div className="empty"><h2>Room for your thoughts.</h2><p>{vault ? 'Choose a Markdown note from the sidebar.' : 'Open a folder to start writing in your Markdown files.'}</p></div>}
      </div>
    </main>
  </div>
}
