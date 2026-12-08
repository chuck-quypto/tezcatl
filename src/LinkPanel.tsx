import type { LinkContext, WikiLink } from './links'

export function LinkPanel({ context, error, busy, onLink, onOpen }: {
  context: LinkContext | null; error: string; busy: boolean
  onLink: (link: WikiLink) => void; onOpen: (path: string, line: number) => void
}) {
  return <section className="link-panel" aria-label="Note links">
    {error ? <p className="metadata-warning">{error}</p> : !context ? <p>Loading links…</p> : <>
      <h3>Outgoing links ({context.outgoing.length})</h3>
      <ul>{context.outgoing.map(link => <li key={link.start}><button disabled={busy} onClick={() => onLink(link)}>{link.label} · {link.candidates.length === 0 ? 'missing' : link.candidates.length > 1 ? 'ambiguous' : link.candidates[0].headingMissing ? 'heading not found' : link.candidates[0].path}</button></li>)}</ul>
      <h3>Backlinks ({context.backlinks.length})</h3>
      <ul>{context.backlinks.map((link, i) => <li key={`${link.path}/${i}`}><button disabled={busy} aria-label={`Open ${link.path}:${link.line}`} onClick={() => onOpen(link.path, link.line)}>{link.path}:{link.line} · {link.label}</button></li>)}</ul>
      <h3>Ambiguous references ({context.ambiguousBacklinks.length})</h3>
      <p>These references could name this note; they are not confirmed backlinks.</p>
      <ul>{context.ambiguousBacklinks.map((link, i) => <li key={`${link.path}/${i}`}><button disabled={busy} onClick={() => onOpen(link.path, link.line)}>{link.path}:{link.line} · {link.label}</button></li>)}</ul>
      {context.diagnostics.map(message => <p key={message} className="metadata-warning">{message}</p>)}
    </>}
  </section>
}
