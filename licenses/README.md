# Licenses and notice generation

Application code and documentation use the root [Apache 2.0 license](../LICENSE)
and [NOTICE](../NOTICE). The bundled fonts keep their SIL Open Font Licenses in
`src/fonts/`; their texts are also included in the generated notices.

After `npm ci` and `cargo fetch --manifest-path src-tauri/Cargo.toml --locked`, run:

```sh
node scripts/generate-notices.mjs x86_64-pc-windows-msvc
node scripts/generate-notices.mjs aarch64-apple-darwin
node scripts/generate-notices.mjs x86_64-unknown-linux-gnu
```

The first writes [THIRD-PARTY-NOTICES.txt](../THIRD-PARTY-NOTICES.txt) and
`licenses/inventory.json`; the others write the same under `licenses/macos/` and
`licenses/linux/`.
They cover the locked Rust dependency graph for that target (build dependencies
included, conservatively), every production npm package the frontend bundles,
the fonts, and supplemental notices for NSIS, WebView2 and the Rust standard
library. Output is the same on any host, and release builds regenerate it and
fail if anything changed.

`supplemental.json` (and `macos/supplemental.json`, `linux/supplemental.json`) add license texts that a
published package leaves out. Keep upstream wording and whitespace unchanged, and
review the inputs when the toolchain or a dependency changes.

Inventories record source URLs, versions, lockfile hashes and notice hashes. Each
crate's source URL supplies the exact published crate without charge. Releases
include the unmodified `.crate` archives of MPL-2.0 components with a source and
hash manifest.

Installers must include LICENSE, NOTICE and the matching THIRD-PARTY-NOTICES.txt.
