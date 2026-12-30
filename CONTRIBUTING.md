# Contributing to Waveroost

Thank you for wanting to help. Waveroost is an original, local-first
desktop music player with hard legal boundaries — please read
[docs/LEGAL_BOUNDARIES.md](docs/LEGAL_BOUNDARIES.md) before writing any
code; PRs that violate it (DRM circumvention, stream extraction,
credential collection, scraping behind logins, ad removal) are rejected
regardless of code quality.

## Ground rules

- **Test first.** Every bug fix ships with a test that failed before the
  fix (red → green → kept). Features need component or unit tests; the
  verification chain is `cargo fmt --check`, `cargo clippy --workspace
  -j 2 --offline -- -D warnings`, `cargo test --workspace`, `npm run
  typecheck`, `npm test`, `npm run build`.
- **Smallest correct diff.** No speculative features, no new
  dependencies without a written justification (licenses and
  maintenance are reviewed per `docs/SECURITY.md` §4), no formatting
  churn in unrelated files.
- **Security boundaries are load-bearing.** The Tauri IPC surface is the
  authorization boundary: every new command validates its inputs
  Rust-side. CSP origins are added only with a written justification.
  Never touch `src-tauri/capabilities/default.json` casually.
- **Local data stays local.** No telemetry, no network calls outside the
  two reviewed integrations (the official YouTube embedded player and the
  Internet Archive catalog), no secrets in code, logs, or fixtures.
- **Never commit personal paths** (usernames, home directories) — tests
  use temp dirs; the debug build's `WAVEROOST_APP_DATA_DIR` redirects the
  app-data dir for development.

## Workflow

1. Open an issue or pick one; state the approach in a sentence.
2. Fork/branch; keep the diff focused.
3. Run the verification chain; paste real output (commands + exit codes +
   counts) into the PR — unverified claims are treated as failures.
4. PRs are reviewed for correctness, security, and scope before merge.

## Reporting security issues

See [SECURITY.md](SECURITY.md). Please do not open public issues for
security problems.

## Release builds without leaking your paths

Rust binaries embed source paths in panic messages. Waveroost remaps them
at build time, but the mapping contains your own folders — so the mapping
itself must never be committed. Keep it local:

1. Create `.cargo/config.toml` (it is git-ignored) with entries like
   `'--remap-path-prefix=%CD%=/app'` — substitute `%CD%` with your checkout
   folder and repeat for your Cargo and rustup homes.
2. Build with `npm run tauri -- build`.
3. Verify before publishing: scan the produced `.exe`/installers for your
   user name and folder names. The scan must find zero hits.

Never commit absolute paths in any file.
