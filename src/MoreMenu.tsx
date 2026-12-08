import { useEffect, useRef, useState, type ReactNode } from 'react'

// A "⋯" button that shows a short list of actions. It closes after a choice, on Escape and on a
// click anywhere else, so only one is ever open.
export function MoreMenu({ label, children }: { label: string; children: ReactNode }) {
  const [open, setOpen] = useState(false)
  const root = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (!open) return
    const outside = (event: MouseEvent) => { if (!root.current?.contains(event.target as Node)) setOpen(false) }
    const escape = (event: KeyboardEvent) => { if (event.key === 'Escape') { setOpen(false); root.current?.querySelector('button')?.focus() } }
    document.addEventListener('mousedown', outside)
    document.addEventListener('keydown', escape)
    return () => { document.removeEventListener('mousedown', outside); document.removeEventListener('keydown', escape) }
  }, [open])
  return <div className="more-menu" ref={root}>
    <button className="more-toggle" aria-label={label} title="More actions" aria-expanded={open} onClick={() => setOpen(value => !value)}>⋯</button>
    {open && <div role="group" aria-label={label} onClick={event => { if ((event.target as Element).closest('button')) setOpen(false) }}>{children}</div>}
  </div>
}
