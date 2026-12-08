# Obsidian mirror artwork

The Tezcatl identity: a polished obsidian disc holding a drift of pale mist. This folder holds the
chosen masters from the November 2026 artwork set. Builds and pages use derivatives of them.
The public repository carries only what its build scripts need: `masters/01` and `06` and `vector/`.

| Folder | Contents | Used for |
|---|---|---|
| `masters/` | The Drift mirror (transparent, 1254 px), splashes on dark and light (1672 × 941) and square app-icon masters. `02-mirror-strata-alternate.png` is the alternate direction, kept for reference. | `scripts/make-icon.mjs` cuts the app icon from `06-appicon-drift-on-light.png`. |
| `vector/` | The simplified mark and icon, favicons and page backgrounds as native SVG. See `VECTOR-NOTES.md`. | The 16–48 px app icon frames, and web pages. |
| `animation/` | The detailed mist animation (8 s loop) for dark and light pages, with still posters. It switches to a still image when the viewer prefers reduced motion. | The project web page. |
| `web/` | WebP exports of the splashes. | README hero and web pages. |

"On dark" and "on light" describe the surrounding page; the mirror stays black in both. The
element inside the mirror is called mist.
