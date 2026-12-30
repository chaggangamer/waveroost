# ADR-006: One playlist system for YouTube links and own videos

Status: Proposed (P2). Depends on migrations 0008 (video playlists),
0009 (video_files).

## Goal

Own video files can live in the same playlists as saved YouTube links,
without breaking or losing old playlists.

## Decision

1. `video_playlist_entries` is rebuilt (migration 0011) with:
   - `kind TEXT NOT NULL CHECK (kind IN ('youtube','local'))` — the row's
     reference type;
   - `link_id` nullable, `video_file_id` nullable;
   - `CHECK ((kind='youtube' AND link_id IS NOT NULL AND video_file_id IS NULL)
     OR (kind='local' AND video_file_id IS NOT NULL AND link_id IS NULL))`
     — exactly one reference per row;
   - backfill: every existing row becomes `kind='youtube'` (all old rows
     reference `links`);
   - rebuild is a table-recreate inside the migration transaction; the
     caller's pre-migration backup (ER-4 WAL backup set) is the rollback.
2. Commands (Rust-validated): `video_playlist_add_local` (one),
   `video_playlist_add_many` (batch, own videos only), reorder and remove
   extended to both kinds. Reorder uses the existing position semantics.
3. Playback: one queue of mixed entries; the existing mutual-exclusion
   gate stays — switching kind pauses and releases the other player.
   YouTube rules (ADR-004) are untouched: links still play only through
   the official player.
4. UI: "Add to playlist" on every own-video row (existing lists + new
   playlist), multi-select "Add selected to playlist"; playlist rows show
   a type icon; a missing local file shows "missing" with Locate/Remove —
   never silently skipped.
5. Old screens keep working: `link_id`-based reads become kind-aware;
   rows of the other kind are simply never returned to old consumers
   that filter by kind.

## Phase 2 (ADR only, NOT built now)

One Playlists page that also holds music-track playlists (tables
`playlists`/`playlist_tracks`). It would unify naming and reorder UI but
needs its own id-space decision; deferred.

## Consequences

- Migration 0011 is append-only and one-way (rebuild); proven on an
  in-memory DB and on a copy of a real-style DB before merge.
- A dangling `video_file_id` is impossible via FK, but a deleted FILE on
  disk is not — hence the explicit "missing" UI state (Locate/Remove).
