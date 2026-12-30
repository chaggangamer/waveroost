# Third-party licenses and thanks

Waveroost builds on the work of many projects and archives. Everything
below is used under its own open license; nothing here implies endorsement.

## Bundled font

**Space Grotesk** (Florian Karsten) — headings, weights 400 and 700.
License: SIL Open Font License 1.1 (full text in
`src/styles/fonts/LICENSE.txt`). Files:
`space-grotesk-latin-400-normal.woff2`
(SHA-256 `7e743892abc0e91731cdf942c89e62ed86ca7ac4da2dd3f367734abdc099eb1f`),
`space-grotesk-latin-700-normal.woff2`
(SHA-256 `8640d7dcce31a093ed62b99472bf25c5159eb7d74f9f112f9b566dbe096a1222`).

## Major dependencies (Rust)

- **Tauri** 2.x (Apache-2.0 OR MIT) — app shell, desktop packaging.
- **symphonia** (MIT) — audio decoding.
- **rodio** (Apache-2.0 OR MIT) — playback engine.
- **rusqlite** with bundled SQLite (MIT) — library database.
- **reqwest** (Apache-2.0 OR MIT) — catalog and streaming network access.
- **image** (Apache-2.0 OR MIT) — artwork decode.

The full Rust dependency graph is MIT/Apache-2.0/BSD/ISC/MPL-2.0-family;
`cargo deny check` enforces the allow-list on every change.

## Major dependencies (npm)

- **React** 19 (MIT) — UI.
- **Vite** / **vitest** (MIT) — build and test tooling.
- **TypeScript** (Apache-2.0) — language.
- **@playwright/test** (Apache-2.0) — browser end-to-end tests.

`npm audit` runs on every verification chain.

## Content sources (used at runtime, with thanks)

- **Internet Archive** (archive.org) — netlabel audio, openly licensed.
- **Openverse** (api.openverse.org) — open-license audio search.
- **Wikimedia Commons** (commons.wikimedia.org) — freely licensed audio
  and video.
- **Jamendo** (jamendo.com) — optional, only when the user supplies their
  own client id.

Each result shows its own license and attribution; Waveroost only searches
these catalogs and never extracts from streaming services.
