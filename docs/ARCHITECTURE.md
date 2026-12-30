# ARCHITECTURE — Waveroost

Status: Phase 0, **runtime accepted** (ADR
`docs/decisions/001-desktop-runtime.md`: Tauri 2 + React/TS; Rust core).
Revised 2026-10-31 after the architecture review — all findings resolved;
[research/notes/2026-10-31__architecture-review.md](research/notes/2026-10-31__architecture-review.md).

---

## 0. Current component map (Phase 3E, 2026-12-05)

The sections below are the accepted Phase 0 design; this section is the
as-built map as of the Phase 3E slice.

```mermaid
flowchart LR
    subgraph webview["WebView (React/TypeScript)"]
        V["views/<br/>NowPlaying · Library · Playlists · Discover · Links<br/>QueueDrawer · Lyrics · MiniPlayer"]
        BP["playback/PlaybackProvider"]
        BR["bridge/ (the ONLY @tauri-apps importer)<br/>typed commands + events + DTOs"]
        V --> BP --> BR
    end

    subgraph shell["src-tauri (Rust shell)"]
        IPC["typed IPC commands<br/>(invoke_handler allow-list)"]
        AS["AppState<br/>db + queue + player + scan workers"]
        CAT["catalog client<br/>(netlabels search/download)"]
        OPART["opart:// protocol<br/>(read-only artwork)"]
    end

    subgraph crates["Workspace crates"]
        DB["op-db<br/>SQLite + FTS5 + migrations"]
        LIB["op-library<br/>scan · ingest · query · artwork<br/>playlists · links · tags"]
        MEDIA["op-media<br/>symphonia decode · rodio output<br/>streaming engine"]
        PC["op-player-core<br/>queue state machine"]
    end

    FS["User folders<br/>(registered library roots)"]
    IACAT["archive.org<br/>advancedsearch · metadata · download"]

    BR -- "IPC (typed, allow-listed)" --> IPC
    IPC --> AS
    AS --> DB
    AS --> LIB
    AS --> MEDIA
    AS --> PC
    AS --> CAT
    LIB --> DB
    LIB -- "reads audio/tags/art" --> FS
    MEDIA -- "opens files" --> FS
    CAT -- "HTTPS, Rust-side only" --> IACAT
    OPART -- "img (hash-named cache)" --> V
    AS -- "art-cache writes" --> CACHE["app-data/art-cache"]
    CACHE --> OPART
```

Catalog download flow (ADR-003):

```mermaid
sequenceDiagram
    participant U as Discover view
    participant B as bridge
    participant S as shell (catalog.rs)
    participant IA as archive.org

    U->>B: catalogSearch(query, page)
    B->>S: catalog_search
    S->>IA: GET advancedsearch.php (allow-listed params)
    IA-->>S: JSON (bounded 2 MiB)
    S-->>B: license-verified entries (+ skipped count)
    B-->>U: results with license labels

    U->>B: catalogDownload(id, expectedLicense, onEvent)
    B->>S: catalog_download (one active download)
    S->>U: native folder picker (refuses app-data overlap + link paths)
    S->>IA: GET /metadata/{id} (re-checks license + file checksum/size)
    S->>IA: GET /download/{id}/{file} (90 s timeout, ≤100 MiB)
    loop streaming to temp file
        S-->>B: Progress{received,total} events (200 ms cadence)
    end
    Note over S: SHA-1 + size must match metadata;<br/>partial file removed on cancel/error
    S->>S: publish via hard link (sanitized name)
    S->>S: scan_file_list import + attribution UPDATE
    S-->>B: track id (or null if picker dismissed)
```

Rules the map encodes: the webview imports `@tauri-apps/api` only in
`src/bridge`; all catalog HTTP traffic is Rust-side (CSP `connect-src` has
no delta, ADR-003); artwork leaves the app only through the strict-matched
read-only `opart://` protocol from the content-addressed cache; scans,
imports, and catalog downloads share reservation/lease state so one
library-mutation pipeline runs at a time; the license gate accepts only
explicit CC0 / CC BY / CC BY-SA / Public Domain Mark URLs on
creativecommons.org and re-checks the license at download time.


## 1. Layer model (charter §21)

```
┌──────────────────────────────────────────────┐
│ DESKTOP UI  (renders state, issues commands) │
├──────────────────────────────────────────────┤
│ APPLICATION CORE                             │
│  - app state, settings, navigation           │
├──────────────────────────────────────────────┤
│ PLAYER ENGINE            LIBRARY / SEARCH /  │
│  - authoritative         PLAYLISTS           │
│    playback state         - domain logic     │
├──────────────────────────┴────────────────────┤
│ PROVIDER INTERFACE                           │
│  └── Local Files (V1)  [future: others]      │
├──────────────────────────────────────────────┤
│ LOCAL DATABASE (SQLite)                      │
├──────────────────────────────────────────────┤
│ FILESYSTEM                                   │
└──────────────────────────────────────────────┘
```

Rules that make the layers real:

- **The UI is never authoritative playback state** (charter §23). The player
  engine owns: current track, position, play/pause state, queue, volume,
  shuffle/repeat. The UI subscribes and renders. Every UI control issues a
  command to the engine.
- **The player core never knows provider details** (charter §21). Tracks are
  an abstract `Track` (id, title, duration, availability); resolution to a
  file path or stream URL is the provider's job.
- **Domain logic does not talk to the UI thread.** Scanning and metadata
  parsing run off the UI thread; results are committed transactionally and
  the UI observes completion/progress events (charter §24).
- **One direction of dependency:** UI → Core → Domain → Provider/DB. Nothing
  lower ever imports from a higher layer.
- **The Links collection (saved YouTube references, Phase 9 / ADR 002) is
  a separate storage-only collection served by its own commands — it is
  NOT a provider** (no playback, no resolution, no network) and never
  enters the library data model, the queue, or playback state.

## 2. Player abstraction (charter §23)

Stable surface, aligned to the frozen queue op set (behavior spec v1.1):

```
load(track)  play()  pause()  seek(position)
next()  previous()  setVolume(v)
setShuffle(enabled)  setRepeat(mode)  getState()
playInContext(tracks, start)  playNext(track)  append(track)
remove(id)  move(id, pos)  clearManual()
```

(Charter §23's `setQueue(queue)` maps to `playInContext` + the segment ops
above — recorded as the accepted refinement.)

Non-functional expectations on this surface: format support
(MP3/FLAC/AAC-M4A/OGG/Opus/WAV), device-change recovery (FR-A8), media-key
integration (FR-A7), and the Phase 8 extensions (gapless, crossfade,
ReplayGain — FR-A9). The engine must be replaceable per-platform if needed;
the surface above is the seam.

## 3. Queue model (Phase 7; behavior spec precedes implementation)

Conceptual state machine (to be finalized in a clean-room behavior spec,
clean-room behavior notes):

- **Queue** = ordered manual segment + automatic continuation (the "context"
  the user played from).
- Operations: play-in-context, play-next, append, reorder, remove — current
  track never displaced by reordering (FR-Q3).
- Shuffle/repeat as orthogonal, persisted state; deterministic interaction
  with the queue (FR-Q5), fully unit-tested (charter §31).

## 4. Data model (charter §25 — refined by the 2026-10-30 SQLite recon)

SQLite (rusqlite, bundled), foreign keys ON, WAL, single writer + read pool,
all multi-step mutations in transactions, indexes beyond the listed keys
added only after measuring real query patterns (charter §25, §29). Evidence:
[research/notes/2026-10-30__sqlite-fts-queue.md](research/notes/2026-10-30__sqlite-fts-queue.md)
(beets/Kodi/Navidrome/Strawberry/gonic schemas read at source level; the
shape below is the recon's "middle path" recommendation).

Core tables:

| Table | Purpose / key columns |
|---|---|
| `tracks` | path UNIQUE **COLLATE NOCASE** (canonical-normalized; case policy per platform), album_id FK→albums ON DELETE CASCADE, title, sort_title, track_no, disc_no, duration_sec, sample_rate/bitrate/replaygain, mb_recording_id nullable, genre (plain text, single-genre v1), mtime+size (incremental scan), date_added, **search_title/search_artists/search_album/search_albumartist (denormalized searchable text — see search_idx)** |
| `artists` | name, sort_name, mb_artist_id UNIQUE-nullable — real artist entities (beets's no-entity design explicitly rejected) |
| `albums` | title, sort_title, album_artist_id FK→artists, album_artist_text (denormalized for cheap display/search — Navidrome trade), mb_album_id UNIQUE-nullable, year, compilation, path, artpath; **identity: expression unique index `COALESCE(mb_album_id, 'k:'\|\|album_artist_id\|\|':'\|\|lower(title)\|\|':'\|\|year)`** (rescans cannot duplicate albums) |
| `track_artists` | (track_id, artist_id, role TEXT, ord) PK — Kodi's song_artist shape; role ∈ {main, featured} in v1 (dedupe guaranteed by the PK; composer/roles deferred) |
| `track_stats` | track_id PK, play_count, skip_count, last_played_at, last_skip_at — indexed on play_count/last_played; **aggregates maintained in the SAME transaction as the `play_events` insert (authoritative log = play_events; a "play" = completion per the 0.85 rule; documented repair = re-derive aggregates from the log)** |
| `annotations` | (item_type, item_id) PK over {track, album, artist}, starred, starred_at, rating, rated_at — favorites/ratings for ALL item types (FR-L8; Navidrome/gonic pattern) |
| `play_events` | append-only: track_id, started_at, played_ms, duration_ms, completed — authoritative play log; skip = played_ms/duration_ms < ~0.85 (mpdstats default, tunable) |
| `playlists`, `playlist_tracks` | ordered (position column), transactional edits (FR-P2/P3) |
| `library_locations` | user-chosen folders + scan state |
| `settings` | key/value app settings + persisted queue state (behavior spec) |
| `providers` | registered providers (V1: local files only) |
| `search_idx` | FTS5 **external-content over `tracks` ONLY**, columns = the `search_*` denormalized fields, `tokenize='unicode61 remove_diacritics 2'`, synced by AFTER INSERT/DELETE/UPDATE triggers **on `tracks` in the same transaction** as library writes. **Rationale (arch review #1):** external content can only see one table — joined text would go stale on artist/album renames. Artist/album renames propagate to `tracks.search_*` via the reconcile path (same transaction). FTS table + triggers + initial `rebuild` land in the migration that creates the library tables; maintenance = automerge/incremental merges (full `optimize` only as an explicit maintenance command — crisis-merge risk) |

Deferred until justified: `track_genres` junction with `inherited` flag
(v1 Genres facet = the plain text genre column, single-genre semantics —
the adopted IA's facet works on it; junction lands only when multi-genre
browsing is actually needed), polymorphic `art` table (artwork paths live on
albums/artists; remote URLs banned per SECURITY §3), flex-attribute tables.

**Move/duplicate semantics (arch review #6):** a vanished path is first
matched against newly-appeared paths by (size, duration, title, artist)
within the scan's grace window — a match **re-links** the existing row
(preserving track_stats/annotations/play_events) instead of delete+insert;
no match → ER-3 flow. Overlapping library roots are reconciled before scan.

**Scan cost estimate (arch review #18):** probe+tags+art ≈ 1–10 ms/file ⇒
100k tracks ≈ 2–15 min with rayon parallelism; VBR MP3 duration may require
deeper container walking — fallback: duration from header/tags, exact on
demand. Measured against the corpora before Phase 3 exits.

Scaling evidence recorded: the recurring failures in real projects are
scan/startup work, network/synced-volume I/O, and blocked UI threads — not
SQL query speed (Strawberry #264, beets #1976/#2388, Kodi forum, jellyfin
#15362). Hence: incremental background scans, data dir off synced folders,
DB writes batched and transactional.

## 5. Threading & performance model

- Scan pipeline: enumerate → stat (mtime/size) → parse changed files only →
  batch transactional upsert → notify UI. Parallel parsing bounded by CPU
  count; enumeration and DB writes serialized to keep ordering sane.
  Estimated 1–10 ms/file (see §4).
- **Album grouping heuristics (FR-L5, arch review #5):** group by
  (album tag, albumartist tag); treat as compilation when the compilation
  flag is set or albumartist is a "various artists" sentinel; compilations
  group by album title across track artists; multi-disc albums key on
  (album identity, disc_no) with disc subtitles preserved.
- **Artwork cache bookkeeping (arch review #17):** eviction = LRU size cap
  (~500 MB default) **plus orphan GC** — cache files whose content hash no
  longer matches any DB row are deleted after scan; per-file sha256 cost is
  included in the scan estimate.
- Artwork lazily decoded and cached (NFR-6).
- Performance budgets are specified and benchmarked
  (charter §32), including the 1k/10k/50k/100k ladder (charter §24).

## 6. Error taxonomy

Errors are typed at layer boundaries and mapped to the user-facing matrix in
The product's engineering requirements (ER-1…ER-6). Each layer answers three
questions internally (what happened / what can the user do / recoverable?);
only the composed answer crosses into the UI.

## 7. Testing strategy (charter §31)

- **Unit:** queue transitions, shuffle/repeat semantics, DB mutations,
  metadata parsing (fixture files incl. malformed), search ranking.
- **Integration:** library scan/reconcile, migrations, audio state machine,
  provider adapter contract tests.
- **E2E:** the charter §40 slice, automated (first launch → … → restart →
  play again).

## 8. Open questions (all resolved in Phase 0)

1. ~~Desktop runtime~~ → **ACCEPTED:** Tauri 2 + React/TS; Rust core
   (`docs/decisions/001-desktop-runtime.md`).
2. ~~Audio architecture~~ → **ACCEPTED:** Rust-side decode (Symphonia) +
   output (rodio/cpal); webview never plays audio (same ADR).
3. ~~Search engine v1~~ → **ACCEPTED:** FTS5 external-content over
   denormalized `search_*` columns on `tracks` (see §4; Tantivy = documented
   v2 graduation path).
4. ~~Schema normalization level~~ → **ACCEPTED:** middle path (§4);
   `annotations` generalized for favorites; album identity via expression
   unique index.
5. ~~Queue semantics~~ → **FROZEN:** behavior spec v1.1
   (clean-room behavior spec).

No open architecture questions remain for Phase 1 entry.

> Historical process notes referenced by older revisions live outside this repository.
