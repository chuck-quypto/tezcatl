// Masking is best effort, so the preview asks the owner to check what remains.
export function MaskedNotice({ notice }: { notice?: string | null }) {
  if (!notice) return null
  return <p role="note">{notice} Masks appear as [REDACTED:kind] in the text below; check that nothing else sensitive remains.</p>
}
