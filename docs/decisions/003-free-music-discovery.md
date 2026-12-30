# ADR-003 — Free music discovery (Phase 2 candidate feature)

Status: **PROPOSED — awaiting owner approval** (documents only; no
feature code). Fills the "ADR-0xx" slot in the session brief (numbering
follows the repo convention: `docs/decisions/001…`, `002…`).
Complies with LEGAL_BOUNDARIES §1/§3/§6: lawful catalogs only, public
CC/PD content, no extraction, no scraping of private data, no DRM.

## 1. Goal

Let the user legally discover and download free (CC/public-domain) music
into their local library, with license + attribution metadata preserved
per track — without violating the project's absolute prohibitions
(LEGAL_BOUNDARIES §2), without widening the webview's network surface,
and without any telemetry or committed keys.

## 2. Candidate catalogs (terms retrieved 2026-11-28 from official/primary
sources; anything not confirmed is marked UNCONFIRMED)

### 2.1 Internet Archive (audio) — RECOMMENDED FIRST

- **Access model:** no API key, no account. `advancedsearch.php`
  (JSON output, paged, capped at the 10,000th sorted result) and the
  cursor-based **scrape API** for full-collection walks; per-item
  metadata at `https://archive.org/metadata/{identifier}`; downloads via
  `https://archive.org/download/{id}/{file}`.
  Sources: [About Search](https://archive.org/help/aboutsearch.htm),
  [developer docs](https://archive.org/developers/),
  [metadata API post](https://blog.archive.org/2013/07/04/metadata-api).
- **Rate limits:** help-center guidance — flat ~**5 requests/second**
  ceiling for API credit consumption; metadata reads historically ~500
  r/s but polite throttling advised. UNCONFIRMED whether the 5 r/s
  figure is contractual or advisory — treat as a hard client-side cap.
  Source: [Understanding API Rate Limits](https://help.archive.com/en/articles/16300543-understanding-api-rate-limits).
- **License metadata:** per-item `licenseurl`, `rights`, `creator`,
  `collection`, `mediatype` fields requestable via `fl[]`.
  **Suitable subsets:** `netlabels` (CC-licensed netlabel releases) and
  public-domain collections (e.g. 78rpm). **Excluded:** `etree`/Live
  Music Archive items are Trade-Friendly (non-commercial trading only),
  not CC — out of scope for download-into-library.
- **Attribution:** per-item; CC items carry `licenseurl` → the UI
  renders artist + title + license URL. IA requests no forced format.
- **Terms:** [archive.org terms](https://archive.org/about/terms.php)
  (no automated bypass, respect robots/rate limits). UNCONFIRMED whether
  bulk download patterns beyond the rate guidance need written consent —
  the slice keeps volumes trivially small (user-initiated).

### 2.2 Jamendo

- **Access model:** every call needs a `client_id` (developer account);
  OAuth2 only for user-specific endpoints.
  [API auth docs](https://developer.jamendo.com/v3.0/authentication),
  [tracks method](https://developer.jamendo.com/v3.0/tracks) (license
  details retrievable per track via `include=`).
- **Rate limits:** ~35,000 requests/month for non-commercial apps is
  reported by third-party integration notes
  ([cc-catalog issue #345](https://github.com/cc-archive/cccatalog/issues/345))
  — **UNCONFIRMED against official docs**; the
  [API Terms of Use](https://devportal.jamendo.com/api_terms_of_use)
  governs.
- **License metadata:** CC license indicated per track; commercial use
  goes through Jamendo Pro/licensing
  ([help center](https://support-licensing.jamendo.com/individual-licenses)).
- **Attribution:** CC-BY tracks require artist credit — stored and
  displayed (§7).
- **Note:** requires a client_id → key handling per §8 (never committed;
  embedding a project key in the repo is forbidden).

### 2.3 Free Music Archive

- **Status:** shut down 2018-11-16, catalog preserved by the Internet
  Archive, relaunched 2019 under **Tribe of Noise BV** as a
  royalty-free/licensing site
  ([Wikipedia](https://en.wikipedia.org/wiki/Free_Music_Archive),
  [terms of use](https://freemusicarchive.org/terms_of_use)).
- **API:** none publicly documented for the relaunched site —
  **UNCONFIRMED** whether stable programmatic access exists; the
  preserved historical catalog is reachable only as ordinary
  archive.org items (covered by §2.1). **Verdict: not a first-catalog
  candidate; revisit only if Tribe of Noise documents an API.**

### 2.4 ccMixter

- **Access model:** [Query API 2.0 (beta)](https://ccmixter.org/query-api)
  — HTTP query interface for uploads by tag/user/license/remix/date.
  No key documented. BETA status = unstable-contract risk.
- **License metadata:** per-upload CC license; the site's non-music
  content (docs, site text) is CC BY-NC 4.0
  ([terms](https://ccmixter.org/terms)); the music carries individual CC
  licenses owned by contributors ([about](https://ccmixter.org/about)).
- **Attribution:** CC-BY uploads require credit — displayed (§7).
- **Rate limits:** none documented — **UNCONFIRMED**; client-side
  throttle (≤1 r/s) until stated otherwise.

## 3. CSP impact — NONE (deliberate)

All catalog HTTP traffic runs **Rust-side** (reqwest inside the shell),
never in the webview. Therefore:

- `connect-src` **unchanged** (`'self' ipc: http://ipc.localhost`) — no
  catalog origin is reachable from JS, which is both the privacy posture
  (SECURITY §3) and the boundary that keeps the strict CSP intact.
- Downloaded cover art is stored **content-addressed** in the app-owned
  artwork cache (`art-cache`, hash-named exactly like scan-extracted
  art) and served through the existing read-only `opart://` protocol →
  `img-src` **unchanged** (`'self' http://opart.localhost opart:`).
- No new capability entries; the dialog plugin already covers the
  download-folder picker.

**Exact CSP delta: zero.** This is the primary architectural decision:
if a future phase ever wants webview-side fetching, this ADR must be
reopened (SECURITY §5 review).

## 4. Request execution (Rust-side only)

- New private module in the shell (or a new `op-catalog` crate if it
  grows): reqwest with a **bounded client** (connect+total timeouts,
  redirect limit, response-size cap mirroring the ID3v2/artwork caps),
  User-Agent `Waveroost/<version> (<repository>)`.
- Result parsing is bounded (same defensive posture as tags.rs); an
  item whose metadata fails validation is skipped with a recorded
  warning, never a panic.
- Downloaded audio runs the SAME scan pipeline as manual import
  (`scan_file_list`): hostile-tag guards, extension allow-list, artwork
  caps — a catalog file is just another untrusted local file.

## 5. Download folder

User choice per download batch (native folder picker, dialog plugin) or
a remembered default stored in `settings` (bounded by the existing 1 MiB
value cap). Downloads land as ordinary files; the user then scans or
imports them exactly like any other folder — no special ingest path, no
auto-scan of the download location unless the user registers it.

## 6. Source/license fields — migration 0007 (plan only)

Append (never edit 1–6):

```sql
ALTER TABLE tracks ADD COLUMN source TEXT;          -- 'file' | '<catalog id>'
ALTER TABLE tracks ADD COLUMN source_url TEXT;      -- canonical item page
ALTER TABLE tracks ADD COLUMN license TEXT;         -- CC license id or 'PD'
ALTER TABLE tracks ADD COLUMN attribution TEXT;     -- rendered credit line
```

Existing rows are NULL (`source` treated as `'file'`); NULLs never
render attribution UI. No unique constraints (a user may own two copies
of one track); the catalog item id is NOT stored as identity — the file
path remains the identity, matching the existing model.

## 7. Attribution display

- Track-row tooltip and the Now Playing view show a compact
  `artist — title (CC BY 3.0, example.org/item)` line when `attribution`
  is non-NULL.
- An "Attribution" detail section carries the full credit + `source_url`
  link (opens in the system browser through the same validated
  external-open seam as YouTube links).
- Copy-to-clipboard button for the credit line (the CC-BY practical
  requirement).

## 8. Offline/failure behavior and privacy

- **Offline:** the Discover view degrades to an explicit "offline —
  catalog unavailable" empty state (like the audio banner); no silent
  empty grid. Search results are not cached to disk beyond the session.
- **Failures:** per-request bounded retries (2, backoff); catalog-level
  error banner; a failed download deletes its partial temp file (the
  write_atomic discipline artwork uses).
- **Privacy:** no telemetry; no analytics; requests carry only the query
  string the user typed; no keys committed to the repo — Jamendo's
  `client_id` would be user-supplied at runtime or kept in the OS
  credential store (SECURITY §5), never in the SQLite DB in plaintext,
  never in logs.
- **Rate safety:** client-side token bucket (IA ≤5 r/s, ccMixter ≤1 r/s
  until documented) + user-initiated pagination only; no background
  harvesting.

## 9. Rejected alternatives

- **YouTube stream extraction / any YouTube audio download** — violates
  LEGAL_BOUNDARIES §2 (1)/(6) and ADR 002 Option A. Permanent reject.
- **Spotify/DRM-service extraction** — §2 (1)/(3)/(6). Permanent reject.
- **Generic scraping of "free music" sites** — §2 (8)/(9); only
  documented APIs of curated catalogs are eligible.
- **Webview-side fetch (JS `fetch`)** — rejected: would widen
  `connect-src`, break the zero-network-I/O claim (SECURITY §3), and
  move untrusted response parsing into the webview. Rust-side only.
- **Torrent/IPFS distribution** — unbounded legal/operational surface;
  no candidate catalog requires it.

## 10. Risks

| Risk | Mitigation |
|---|---|
| Catalog ToU/API changes (ccMixter API is BETA; Jamendo limits unconfirmed) | Adapter trait per catalog; contract tests pinned to recorded response shapes; kill-switch setting per catalog |
| License-field variance (IA `licenseurl` vs explicit CC id) | Normalize to a small enum; unknown licenses render verbatim and are EXCLUDED from download until mapped |
| Rate-limit breach | Token bucket + user-paced pagination; per-catalog caps in config |
| Hostile catalog content (same class as any downloaded file) | Full scan-pipeline guards; no special trust for catalog files |
| Cloud-placeholder hydration stalls bulk downloads | The default-download prompt warns away from cloud placeholder folders; note in FIRST_LAUNCH |
| Key leakage (Jamendo client_id) | Runtime-supplied or OS credential store; never committed; never logged |

## 11. Go/no-go checklist (owner gate before any code)

1. ☐ Owner approves the ADR and the recommended first catalog (§12).
2. ☐ Owner confirms the CSP "no delta" posture (§3) satisfies SECURITY §5.
3. ☐ Migration 0007 field list approved (§6).
4. ☐ (Jamendo only) decision on client_id sourcing; else start with IA.
5. ☐ Attribution rendering approved (§7).
6. ☐ Download-folder policy approved (§5) incl. the cloud-placeholder warning.
7. ☐ Legal re-read of the chosen catalog's terms in the merge week
   (terms can change; cite the retrieval date in the code comment).

## 12. Recommended first catalog + minimal vertical slice

**First catalog: Internet Archive `netlabels` collection** — no key, no
account, documented JSON APIs, per-item license URL, bounded rate
guidance, and content that is genuinely CC/PD.

**Vertical slice (one PR):**

1. `op-catalog` module (shell-private): IA search
   (`advancedsearch.php?q=collection:netlabels AND format:(WAV|MP3)&output=json&fl[...]`,
   bounded fields) → item list DTO.
2. Rust-side detail + download of ONE chosen audio file into a
   user-picked folder through the existing `scan_file_list` pipeline.
3. Migration 0007 fields + attribution line in the track row.
4. Discover view: search box + results list + download button +
   offline/error states. No result playlists, no recommendations, no
   multi-catalog UI.

Slice success criteria: a downloaded CC track appears in the Library
with correct license/attribution metadata, the CSP diff is empty,
`cargo deny`/`npm audit` stay green, and the smoke runbook gains a step.

## Sources (retrieved 2026-11-28)

- [Jamendo API authentication](https://developer.jamendo.com/v3.0/authentication) ·
  [Jamendo API Terms of Use](https://devportal.jamendo.com/api_terms_of_use) ·
  [Jamendo tracks method](https://developer.jamendo.com/v3.0/tracks) ·
  [Jamendo licensing help](https://support-licensing.jamendo.com/individual-licenses) ·
  [rate-limit figure (third-party, UNCONFIRMED)](https://github.com/cc-archive/cccatalog/issues/345)
- [Internet Archive About Search](https://archive.org/help/aboutsearch.htm) ·
  [IA developer portal](https://archive.org/developers/) ·
  [IA metadata API](https://blog.archive.org/2013/07/04/metadata-api) ·
  [IA rate limits help](https://help.archive.com/en/articles/16300543-understanding-api-rate-limits) ·
  [IA terms](https://archive.org/about/terms.php)
- [ccMixter Query API](https://ccmixter.org/query-api) ·
  [ccMixter terms](https://ccmixter.org/terms) ·
  [ccMixter about](https://ccmixter.org/about)
- [Free Music Archive history](https://en.wikipedia.org/wiki/Free_Music_Archive) ·
  [FMA terms of use](https://freemusicarchive.org/terms_of_use)
