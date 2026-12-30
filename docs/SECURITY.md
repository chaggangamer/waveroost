# SECURITY — Posture & Practices

Status: Phase 0, **post-security-review** (2026-10-31 review resolved;
findings + resolution map:
[research/notes/2026-10-31__security-review.md](research/notes/2026-10-31__security-review.md)).
Companion to [LEGAL_BOUNDARIES.md](LEGAL_BOUNDARIES.md) (what we must never
do to *other* systems) — this document is about protecting *our* users.

---

## 1. Threat model for V1 (local-first)

**Assets:** the user's music library (files + SQLite database), the user's
filesystem, application settings, log files.

**Untrusted inputs** (each activates with the phase shown):

1. **Audio files** (Phase 2+) — the big one. Metadata parsers process
   attacker-shaped data (downloaded music, shares, USB drives). Malformed
   tags, oversized artwork frames, pathological encodings must never crash
   or corrupt the database.
2. **Filesystem** (Phase 2+) — unexpected symlinks **and Windows junctions**,
   permission errors, non-UTF8 names, MAX_PATH/long-path issues, network
   shares that vanish mid-scan.
3. **Crafted playlists** (Phase 6) — a playlist file's entries are
   attacker-controlled paths; they resolve **only inside declared library
   roots** (privacy: no filename disclosure via errors; safety: no playback
   of arbitrary files outside roots).
4. **The database file itself** (all phases) — a restored, hand-edited, or
   corrupted DB is parsed by the bundled **C SQLite**, the largest
   non-memory-safe parser in the process — the explicit
   trusted-computing-base exception to the "parsers in memory-safe code"
   rule. Mitigation: recent SQLite via rusqlite `bundled`, RustSec/SQLite
   advisories tracked, migrations never auto-wipe (ER-4).
5. **UI-rendered tag text** (Phase 1+) — track/artist names may contain
   U+202E RTL overrides, zero-width, and control characters: rendered text
   is escaped; the search path treats them as data (see V1 plan §8
   sanitization).
6. **File associations / argv / single-instance handoff** (Phase 12
   packaging) — crafted paths arriving from "open with"; same path
   validation as the folder picker.
7. **Dropped files** — only if drag-drop is ever enabled; then routed
   through the same validation.
8. **User-typed URLs** (Phase 9, links collection, ADR 002) — validated
   server-side against a strict host/shape allow-list before storage
   (`canonicalize_youtube_url`), and re-canonicalized at the
   external-open boundary (defense in depth). Storage-only: no fetch,
   no embed, no network I/O.
9. **Dropped/selected file paths** (Phase 9, manual import, FR-L12) —
   the shell validates every path before the scan pipeline sees it
   (`validate_import_paths`: link refusal, canonicalize, regular-file
   check, app-data-dir overlap refusal); the op-library layer re-checks
   (defense in depth). **PENDING owner ratification:** manual imports
   deliberately do NOT require a registered library location
   (user-declared content) — recorded as an explicit decision in
   the product requirement FR-L12 / ADR 002, not an assumed policy.
10. **Catalog responses and downloads** (Phase 3E, ADR 003, 2026-12-05) —
   the first network input class. All HTTP is Rust-side
   (`src-tauri/src/catalog.rs`): HTTPS-only client, hosts restricted to
   `archive.org` and `iaNNN.us.archive.org` (digits only), every redirect
   hop re-validated against the same allow-list, branded User-Agent,
   connect/total timeouts, 2 MiB JSON and 100 MiB audio response caps
   (content-length checked where present, enforced again while streaming),
   ~1 r/s request pacing, cancellation checked between chunks. Search and
   metadata JSON is parsed with size-bounded serde and a strict per-item
   license gate (explicit CC0/CC-BY/CC-BY-SA/PD URLs on
   creativecommons.org only; unknown/missing/NC licenses refused and
   counted). A downloaded file is just another untrusted local file: it is
   published only after its size + provider SHA-1 match the metadata
   (temp file then hard link, sanitized `<id>-<name>` destination), then
   imported through the ordinary scan pipeline (same hostile-tag guards,
   extension allow-list, artwork caps). The download folder comes from the
   native picker and is refused when it is a link path or overlaps the
   app-data dir; catalog metadata (source/license/attribution) is stored
   in the migration 0007 columns and only rendered as text. No keys, no
   account, no telemetry. See
   [research/notes/2026-12-05__phase3e-live-check.md](research/notes/2026-12-05__phase3e-live-check.md)
   for the one LIVE API-contract check and its finding (top-downloaded
   netlabels items are NC/unlicensed and are hidden by design).

11. **The YouTube player frame and its script** (ADR 004, 2026-12-12) —
   the only third-party code and content the webview loads. The frame is
   a cross-origin document with no access to the app's IPC (the
   capability file is scoped to the local main window) and it can only
   come from `https://www.youtube-nocookie.com`; its script can only come
   from `https://www.youtube.com`. The frame's `src` is built from an
   11-character video id that Rust re-validated on the stored row
   (`link_video_id`); `link_list` blanks a malformed id; the frontend
   validates the shape again. The player is handed event handlers only
   and is destroyed when the Video panel closes. What YouTube renders
   inside its own frame (ads, overlays, links) is outside this app's
   control.

**Re-open trigger:** a **new input class** (playlists, argv, watch-mode
   events, any network source) — not only new credentials — re-opens this
   section.

**Non-threats (explicitly):** other users on the machine are out of scope
for V1 (single-user assumption, stated honestly rather than pretended).

## 2. Runtime hardening principles

Whichever runtime is chosen (ADR `docs/decisions/001-desktop-runtime.md`):

- **Remote content is limited to one exception.** The UI loads only
  local, bundled assets, with a single recorded exception (ADR 004,
  2026-12-12): YouTube's official IFrame Player on the Video panel. It
  adds one remote script (`https://www.youtube.com`, `script-src`) and
  one remote frame (`https://www.youtube-nocookie.com`, `frame-src`) to
  the CSP and nothing else — no other iframes or remote scripts, and no
  change to `connect-src` or `img-src`. The frame is cross-origin and has
  no access to the app's IPC.
- **Content Security Policy:** strict, no `unsafe-inline`/`unsafe-eval`;
  deviations need a written justification.
- **Minimal IPC surface.** Every bridge command is an explicit, typed,
  allow-listed function. No generic "execute arbitrary string" channels.
  Filesystem access is scoped: the app may read/write only the library
  locations the user chose, the database, cache, and log directories.
- **Path handling:** scan results and file opens resolve canonical paths;
  symlinks and junctions out of allowed roots are skipped. **No path is
  ever built from tag values — cache filenames are hex(sha256) only.**
- **Parsers in memory-safe code** (Rust) wherever the ecosystem offers it;
  the bundled C SQLite parser is the recorded TCB exception (§1.4); parsers
  that must be unsafe get fuzzed (`cargo-fuzz`) before library scan ships.

### Capability policy (pre-code) — binding for the Phase 1 scaffold

(a) One Tauri capability file scoped to the single main window; `core:default`
plus nothing else until a need is written down. (b) **No `fs`, `shell`,
`http`, or `opener` plugins in V1** — the Rust core does filesystem access
via std; the whole plugin surface stays uninstalled. (c) Strict CSP
(`default-src 'self'; script-src 'self'; img-src 'self' <artwork-scheme>;
connect-src 'self' <ipc:origin>`) committed with the scaffold; dev/prod CSP
parity checked. (d) **No remote capability entries, ever** (Tauri v2's
remote-domain IPC mechanism stays absent). (e) All webview→Rust traffic via
typed `invoke` commands only — **no generic event-listener command channel**
(Tauri events accept arbitrary payloads and would recreate the channel §2
bans). (f) Drag-drop disabled, or routed through the same path validation as
the folder picker. Capability/CSP review is a **Phase 1 exit criterion**
(§7).

**Recorded deviations (Phase 9, links + manual import — ADR 002,
owner-approved 2026-11-17):** (4) `link_open_external` spawns `explorer`
(Windows) / `xdg-open` (Linux) as a deliberate Rust-core process-spawn
capability (no `shell`/`opener` **plugin** is installed — the §2(b)
plugin ban holds). The spawn argument is exclusively the
server-canonicalized `https://www.youtube.com/watch?v=<11-char>` URL,
re-validated from the DB row at the boundary (`canonical_url_for_link`)
and passed as a SINGLE argv element (no shell interpretation). A macOS
`open` branch is a recorded future need. (5) The links feature ships
WITHOUT any iframe/embed (owner decision): the CSP gains no `frame-src`,
preserving §1's "no iframes to third-party pages"; future embedded
playback is a separately gated Option B. **Superseded on 2026-12-12
(ADR 004):** the owner approved YouTube's official IFrame Player. The
CSP gains exactly two origins — `script-src https://www.youtube.com`
(the `iframe_api` script and the widget script it loads) and
`frame-src https://www.youtube-nocookie.com` (the player frame). No
other directive changed. (6) The `img-src` CSP edit
removing `asset:` / `http://asset.localhost` is a narrowing — the Tauri
asset protocol was never used by the app; `img-src` remains
`'self' http://opart.localhost`.

**Recorded deviations (Phase 1, security/config review):** (1) the
dev-only CSP adds `style-src 'unsafe-inline'` because Vite's dev server
injects styles as `<style>` tags — production CSS is extracted to files and
the prod CSP keeps `style-src 'self'` (verified); the `ws://localhost:1420`
dev entry is Vite HMR. (2) `tauri-plugin-dialog` is a deliberate Rust-side
dependency for the native folder picker — it is registered in the shell and
reachable ONLY through the typed `choose_library_folder` bridge command; the
webview is granted no dialog permission. (3) its transitive
`tauri-plugin-fs` (and target-gated `sqlite-wasm-rs`/`rsqlite-vfs`) exist in
the lockfile but are never registered and grant no webview permissions —
re-checked whenever the dialog plugin changes.

**Artwork delivery protocol (Phase 5):** a custom `opart://` URI scheme is
registered in the shell (`register_uri_scheme_protocol("opart")`) — the
`<artwork-scheme>` CSP slot anticipated in the Phase 1 capability policy.
Properties: (a) GET-only; (b) the request path is strict-matched by
`op_library::is_valid_art_path` to exactly
`/art/<2hex>/<64hex>[_thumb].(png|jpg)` — percent-encoded bytes are rejected
(cache names are pure hex), traversal and extra segments are inexpressible,
and the join under the cache root cannot escape it; (c) the cache root is
`<app_data_dir>/art-cache` — the app-owned directory, never a scanned
library folder and never anything derived from tag text; (d) responses carry
`Cache-Control: public, max-age=31536000, immutable` (content-addressed:
one hash is one content, forever); (e) CSP `img-src` gains only
`http://opart.localhost` (the Windows http-form of the custom scheme) in
BOTH prod and dev CSPs — no script/style/connect widening; (f) the handler
is the sole reader of the cache (UI has no fs access, so this does not
grant any file-system capability to the webview beyond hash-named image
bytes under the cache root); (g) response construction is infallible
(SA-005, 2026-11-06): the builder `.unwrap()` panic path was removed —
responses are constructed directly (a header/status parse failure would
drop a header, never panic), with all prior statuses, headers, strict
path validation and cache-root resolution preserved verbatim (independent
review diffed old vs new branch-by-branch).

**SA-001 mitigation (2026-11-06, supersedes the deferred Phase 5 F1
residual):** upstream symphonia 0.6.1 materializes EVERY ID3v2 frame body
with no size limit before the pipeline's 8 MiB extraction cap applies
(pinned-source verified: `Id3v2Reader::try_new` never reads
`MetadataOptions` — `limit_visual_bytes` is dead code; the frame readers
carry `// TODO: Apply a limit.`; `MediaSourceStream::read_boxed_slice_exact`
grows progressively to the full claimed size when bytes exist, and the APIC
reader copies the remainder again — ~2× transient, syncsafe ceiling ≈
256 MiB). **Mitigation now implemented** in `op-library::id3v2_guard`
(smallest correct fix, no new dependencies): the 10-byte leading ID3v2
header is inspected before probing; a tag claiming more than 32 MiB
(`MAX_ID3V2_TAG_BYTES` = 4× the artwork byte cap) is skipped — the probe
starts at the container, tags of that pathological file are dropped
(deterministic fallbacks apply), audio facts/duration are unaffected. The
skip offset is exactly symphonia's own post-tag position (equivalence
verified by independent review). Worst-case transient for tags over small
tags is unchanged; for tags under the ceiling the worst transient is
≤ ~2× the ceiling, matching the 64 MiB bounded-decode budget.
Hostile coverage: 8 guard unit tests + 3 integration tests (truncated
claim → controlled failure; full hostile tag → skipped + audio parses;
legitimate embedded cover → still extracts).

**Recorded residual risks of the SA-001 mitigation (independent review
2026-11-06, PASS WITH OPEN RISKS — all Medium, scan-thread-only, not
webview-reachable, no persistence/escalation):**

1. **Flag-bit bypass:** a hostile oversized tag that ALSO sets the
   unsynchronisation (0x80) or extended-header (0x40) flag fails open and
   takes the unbounded upstream path (one-byte bypass of the skip; the
   span math for unsync tags is version-sensitive and fail-open is the
   conservative choice). Same ~0.5 GiB-class transient as pre-mitigation
   for that shape. Future hardening: an unsync-aware skip (per spec the
   stored v2.3/v2.4 tag sizes still describe the physical span) — needs
   its own proof first.
2. **Trailing metadata unguarded:** APE/ID3v1/ID3v2-footer trailing tags
   go through the same unbounded upstream allocation (probe_trailing
   anchors). Leading-tag shape is the recorded attack; trailing is rarer.
3. **Playback path unchanged:** `op-media::decode_file`/`probe_meta` probe
   with default options — a user-initiated playback of a hostile file
   retains the upstream transient. Routing op-media through the shared
   guard needs either a workspace path dep edge or duplication — an
   owner-approved follow-up (no manifest change made).
4. Oversized-but-corrupt size claims now fail the parse where the
   pre-guard garbage parse sometimes recovered (pathological inputs only).

## 3. Data protection & privacy

- All user data (DB, artwork cache, logs, settings) stays in the
  OS-standard per-user application data directory. Nothing syncs anywhere.
  Library roots containing the data dir are refused at scan time.
- **Network I/O (updated 2026-12-12):** two things reach the network.
  Both are started by the user and neither is used for telemetry.
  1. The free-music catalog (ADR 003): Rust-side HTTPS to the
     allow-listed Internet Archive hosts, carrying only the typed query
     and a branded User-Agent.
  2. The YouTube player (ADR 004), only while the Video panel is open:
     the webview loads YouTube's player script and frame. YouTube
     therefore receives the user's IP address, the requested video and
     the app's origin, and runs its own cookies and advertising inside
     the frame. The privacy-enhanced host limits cookie tracking; it
     does not make the request anonymous.
  3. The public oEmbed endpoint (V3, 2026-12-13): Rust-side HTTPS to
     `https://www.youtube.com/oembed` for an already-stored canonical
     URL — no API key, 6 s timeout, 64 KiB response cap, no redirects,
     no cookies sent, branding-free User-Agent. Best-effort titles only;
     a failure keeps the stored title and sends nothing further. The
     webview CSP is unchanged by this (no new origin, no new dependency).
  4. Own video files (V4, 2026-12-13): the `opvid://` custom protocol
     serves ONLY rows of the `video_files` table — the webview can never
     name an arbitrary path. Every request re-canonicalizes the stored
     path and refuses symlinks; responses are chunk-capped 2 MiB Range
     slices (206 + Content-Range, 416 on bad ranges, 403 on non-/v
     paths, 405 on non-GET) with `X-Content-Type-Options: nosniff`. The
     CSP gains exactly `media-src 'self' http://opvid.localhost opvid:`
     (the Windows http-form of the scheme, mirroring opart's img-src
     pattern); the capability file is unchanged, so the served media has
     no IPC access. Files enter ONLY through the native picker whose
     result is re-validated server-side (extension allow-list mp4/webm/
     m4v — WebView2 plays no mkv/avi — symlink refusal, 8 GiB cap).
  No catalog origin is reachable from JavaScript (`connect-src` is
  unchanged). There is no analytics, no key and no background harvesting.
  When the updater lands, its check behavior will be a documented,
  user-visible setting, stated in the release docs.
- **Remote image/artwork URLs are prohibited** without the §5 network
  review and explicit opt-in (the Kodi `art.url` lesson from the recon).
  V1 artwork sources are local files only.
- No telemetry, analytics, or crash reporting in V1. The no-telemetry claim
  covers **app code** — the OS webview (WebView2/WebKitGTK) is outside the
  app's control and is acknowledged as such.
- Logs may contain file paths and track names (needed for diagnosis); logs
  never contain credentials — V1 has none; any future provider adds
  secret-handling rules (see §5).
- Database integrity: WAL mode or equivalent, foreign keys on, transactions
  for multi-step mutations (charter §25); a migration failure degrades to
  ER-4 safe mode, never auto-deletion.

## 4. Supply chain

- **Direct dependencies** (npm/cargo): human review per crate — license,
  maintenance activity, what it actually does — recorded like the
  license-verification note. No dependencies "because they exist".
- **Transitive dependencies:** automated, not manual — `cargo deny`
  (licenses + RustSec advisories + source bans; committed `deny.toml`
  allow-list **before the first `Cargo.toml`**) + `cargo audit` +
  `npm audit`/`osv-scanner`, run **on every PR** (fail on new
  advisories/license violations) and at releases. Cargo.lock diffs visible
  in PR review.
- No `postinstall` scripts tolerated without written justification.
- Lockfiles committed.
- **CI security rules (from the first workflow in Phase 1):** default
  `GITHUB_TOKEN` read-only (`permissions: contents: read`; per-job
  elevation only for the release job); third-party actions pinned to
  full-length commit SHAs; no `pull_request_target` on untrusted checkouts;
  PR-built caches never feed release builds (release builds run from the
  tag checkout; cargo cache keyed on the lockfile); `npm ci` only; release
  artifact attestations generated.
- Skills/MCPs used during development follow charter §12/§38: review
  repository, publisher, license, scripts, permissions, network access;
  minimum privileges; never expose keys/tokens to them.

## 5. If/when network or credentials appear (Phase 10+)

- **Phase 3E note (2026-12-05):** the catalog slice brought the first
  network code in ahead of this section's original Phase 10+ framing. It
  was built to the ADR-003 review conditions (no keys, allow-listed hosts,
  Rust-side only, bounded responses, no telemetry) and received a takeover
  review pass during completion (origin/redirect allow-listing, license
  gate, response caps, path sanitization, cancellation, folder
  validation). A formal dedicated security re-review of the catalog module
  runs as part of the Phase 4 hygiene pass, per the "first anything-network
  release" gate below.
- Auth secrets live in the OS credential store (never in the SQLite DB in
  plaintext, never in logs, never in prompts).
- All provider network code passes a dedicated security review before merge.
- Telemetry, if ever introduced, is opt-in and documented in plain language.

## 6. Update & signing security (Phase 12)

- **Updater signing-key lifecycle** (the updater key is remote-code-execution
  for every installed user):
  - `tauri signer generate` runs **offline on a trusted machine, never in
    CI**; the passphrase never enters logs or shell history.
  - **Passphrase stored separately from the key file** (two compromises
    required to sign).
  - **Sealed offline backup + recovery runbook** — there is no rotation
    path for already-shipped public keys without an app update, so loss of
    the key means loss of the update channel for existing installs.
  - The signing secret is readable **only by the tag-triggered release
    workflow in a protected GitHub Environment with required reviewers** —
    never by PR workflows (a compromised dependency that modifies a PR
    workflow cannot sign updates).
  - Rotation/revocation runbook documented before first release;
    sign-then-publish ordering: `latest.json` is generated from the signed
    artifacts in the same workflow.
- Installers/packages are code-signed per platform when certificates exist;
  unsigned builds are labeled as dev builds and ship SHA-256 checksums.
- Auto-update verifies signatures before applying; update endpoints are
  HTTPS with pinned expectations documented.
- `SECURITY.md` plus a user-facing reporting channel ship with the public
  release.

## 7. Review gates

- **Capability/CSP policy review — Phase 1 exit criterion** (before the
  scaffold is considered done).
- **Fuzz-triage ownership:** a named triage policy (who reads nightly
  `cargo fuzz` results, with what response time) exists **before nightly
  fuzzing starts** — an unowned fuzzer that finds nothing is
  indistinguishable from one nobody reads.
- **Dependency-policy CI gate — active from the first `Cargo.toml`** (not
  first release).
- Security review before: first library-scan release, first anything-network
  release, first packaging release.
- **Release-artifact feature audit** at the packaging gate: release binaries
  verified to exclude the test-only WebDriver plugin (V1 plan §12).
- Findings are recorded and resolved in the document set — never silently
  patched.
