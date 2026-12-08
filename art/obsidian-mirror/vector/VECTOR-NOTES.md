# Scalable artwork

All files are self-contained native SVG: editable paths, gradients and, for the atmospheric backgrounds, Gaussian blur filters. There are no embedded bitmaps, external fonts, scripts or linked resources.

## Files

| File | Intrinsic coordinate system | Use |
|---|---|---|
| `mirror-mark-on-dark.svg` | 512 × 512 | Clear circular mark on dark surfaces, transparent outside the disk |
| `mirror-mark-on-light.svg` | 512 × 512 | Clear circular mark on light surfaces, transparent outside the disk |
| `mirror-icon-on-dark.svg` | 512 × 512 | Richer icon with subtle glass reflection and mist glow |
| `mirror-icon-on-light.svg` | 512 × 512 | Richer icon for light surfaces |
| `mirror-mark-monochrome.svg` | 512 × 512 | Single-color mark using `currentColor`; defaults to dark ink |
| `favicon.svg` | 32 × 32 | Automatic browser light/dark preference, simplified drawing |
| `favicon-dark.svg` | 32 × 32 | Fixed palette for a dark surrounding surface |
| `favicon-light.svg` | 32 × 32 | Fixed palette for a light surrounding surface |
| `mirror-background-dark.svg` | 2400 × 1350 | Partly transparent atmospheric background for a dark page |
| `mirror-background-light.svg` | 2400 × 1350 | Partly transparent atmospheric background for a light page |

## Design and integration

The disk remains black in both color themes. The names describe the surrounding surface, not the color of the obsidian. Three diagonal mist ribbons carry a quiet repeated S gesture. The favicon is redrawn on a 32-unit coordinate system, with fewer narrow contours and stronger contrast; it is not merely a reduced copy of the detailed icon.

The wide background places its circle on the right and leaves the left 48% of the canvas clear. There is no full-canvas rectangle. Opacity is already built into the face, bevel and mist; use at opacity 1 initially, then reduce further if needed. Scaling does not reduce geometric resolution. SVG blur rendering can vary subtly by renderer; standard browsers should be preferred for final web appearance. A reduced or static decorative background has no animation.

For backgrounds, use an empty alternative (`alt=""`) and mark the containing element `aria-hidden="true"` when the same information is already presented in text. For a functional linked logo, provide the project name as the accessible label in the surrounding UI.

`currentColor` is easiest to control when the monochrome SVG is inlined. A separately loaded SVG image does not inherit its parent element's CSS `color`; use a mask or inline SVG for recoloring.

These assets deliberately contain no wordmark, glyphs or religious iconography. They are contemporary concept artwork, not an archaeological reconstruction.
