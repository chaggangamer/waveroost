/** Payloads for the onboarding slice's bridge commands. */

/** Payload of the `app_info` command — the scaffold's bridge smoke test. */
export interface AppInfo {
  /** Product name as configured on the Rust side (tauri.conf.json). */
  name: string;
  /** Backend package version. */
  version: string;
}

/** ER-4 status of the database (PRODUCT_SPEC §6). */
export interface DbStatus {
  /** True when normal (non-safe) operation is possible. */
  ready: boolean;
  /** ER-4: database could not be opened or migrated. */
  safe_mode: boolean;
  /** User-presentable reason when in safe mode. */
  message: string | null;
  /** Audio output could not be opened (playback degraded, library fine).
   *  A SEPARATE axis from `safe_mode` — a missing device is not a database
   *  problem (audit 2026-11-25 item 1). */
  audio_output_error: string | null;
}

/** One user-chosen music folder. */
export interface LibraryLocation {
  id: number;
  path: string;
}

/** Authoritative playback state from the engine (spike transport). */
export interface PlayerStatus {
  state: string;
  position_ms: number;
  duration_ms: number;
  volume: number;
  track: string | null;
  error: string | null;
}

export interface OutputOptions {
  selected: string | null;
  devices: { id: string; name: string }[];
}

/** One library track (typed mirror of op_library::query::TrackRow). */
export interface Track {
  id: number;
  path: string;
  title: string;
  artists: string[];
  album: string | null;
  album_artist: string | null;
  track_no: number | null;
  disc_no: number | null;
  duration_sec: number | null;
  date_added: number;
  /** Cache-relative thumbnail path served read-only via opart://. */
  album_art: string | null;
  /** FR-L11: the file was missing at the last scan of its root. The row is
   *  kept; the UI greys it out and refuses to queue it silently. */
  missing: boolean;
}

/** One windowed page plus the keyset cursor (op_library::LibraryPage). */
export interface LibraryPage {
  items: Track[];
  next_after: number | null;
}

export type LibraryOrder = 'library' | 'artist' | 'album' | 'year' | 'recently_added' | 'recently_played';
export type LibraryGroupKind = 'artist' | 'album';

export interface BrowseOptions {
  query: string;
  order: LibraryOrder;
  artist_id: number | null;
  album_id: number | null;
  year: number | null;
  unplayed_only: boolean;
}

export interface LibraryGroup {
  id: number;
  name: string;
  track_count: number;
}

export interface LibraryGroupPage {
  items: LibraryGroup[];
  next_after: number | null;
}

/** One removed-track guard row (migration 0012, op_library::RemovedTrack):
 *  the canonical path the user removed from the library and when. */
export interface RemovedTrack {
  path: string;
  removed_at: number;
}

export interface TrackDetails {
  year: number | null;
  genre: string | null;
  sample_rate: number | null;
  play_count: number;
  last_played_at: number | null;
  source_url: string | null;
  license: string | null;
  license_url: string | null;
  attribution: string | null;
}

/** Poll payload for library_scan_status (ScanStatusDto). */
export interface ScanStatus {
  running: boolean;
  files_seen: number;
  ingested: number;
  failed: number;
  skipped_unsupported: number;
  unchanged: number;
  cancelled: boolean;
  elapsed_ms: number | null;
  root: string | null;
  error: string | null;
  /** FR-L11 reconciliation results (latest completed root). */
  missing_flagged: number;
  relinked: number;
  /** Roots skipped before the scan (invalid/offline); empty when every
   *  configured root scanned. */
  root_warnings: string[];
}

/** Typed scan lifecycle events (mirror of the Rust ScanEvent union). */
export type ScanEvent =
  | { type: 'started'; root: string; root_warnings?: string[] }
  | { type: 'progress'; files_seen: number; ingested: number; failed: number; unchanged: number }
  | {
      type: 'completed';
      cancelled: boolean;
      elapsed_ms: number;
      ingested: number;
      missing_flagged: number;
      relinked: number;
      reconcile_ambiguous: number;
      failed_count: number;
    }
  | { type: 'failed'; message: string };

/** One saved link (mirror of op_library::links::LinkRow). Storage-only:
 *  the canonical YouTube watch URL + parsed video id + user-typed title.
 *  No media is ever fetched or stored (LEGAL_BOUNDARIES §YouTube). */
export interface Link {
  id: number;
  url: string;
  video_id: string;
  title: string;
  date_added: number;
}

/** One playlist listing row (mirror of op_library::playlists::Playlist). */
export interface Playlist {
  id: number;
  name: string;
  track_count: number;
  date_added: number;
}

/** One playlist entry (mirror of op_library::playlists::PlaylistTrackRow). */
export interface PlaylistTrackRow {
  position: number;
  track_id: number;
  title: string;
  artists: string;
  album: string | null;
  duration_sec: number | null;
  album_art: string | null;
  missing: boolean;
}

/** One queue row (mirror of the shell's QueueItemDto). */
export interface QueueItemDto {
  id: number;
  track_id: number;
  /** "manual" | "context" (FR-Q2 visual distinction). */
  source: string;
  title: string;
  artists: string;
  album: string | null;
  duration_sec: number | null;
  album_art: string | null;
  missing: boolean;
  is_current: boolean;
}

/** Queue snapshot (mirror of the shell's QueueSnapshotDto). */
export interface QueueSnapshotDto {
  items: QueueItemDto[];
  repeat: string;
  shuffle: boolean;
  position_ms: number;
  version: number;
  truncated: boolean;
}

/** Raw `.lrc` sidecar content (mirror of the shell's LyricsDto). Parsing
 *  happens on the frontend; the shell only resolves and reads the file. */
export interface LyricsDto {
  text: string;
}

/** Typed engine lifecycle event (mirror of the Rust PlayerEvent). */
export type PlayerEvent =
  | {
      type: 'state_changed';
      state: string;
      track: string | null;
      position_ms: number;
      duration_ms: number;
      volume: number;
    };

/** One license-verified Internet Archive "netlabels" catalog entry
 *  (ADR 003; mirror of the shell's CatalogEntry). The shell refuses any
 *  item whose license URL is not on the explicit CC0/CC-BY/CC-BY-SA/PD
 *  allow-list, so everything surfaced here carries an open license. */
export interface CatalogEntry {
  id: string;
  title: string;
  creator: string;
  license: string;
  license_url: string;
  source_url: string;
}

/** One catalog result page (mirror of the shell's CatalogPage).
 *  `skipped` counts entries hidden for missing/unknown licenses. */
export interface CatalogPage {
  items: CatalogEntry[];
  page: number;
  more: boolean;
  skipped: number;
}

/** Download lifecycle event (mirror of CatalogDownloadEvent).
 *  `progress.received/total` are bytes; `importing` means the verified
 *  file is entering the normal library scan pipeline. */
export type CatalogDownloadEvent =
  | { type: 'progress'; received: number; total: number }
  | { type: 'importing' };

/** One entry of a video playlist (mirror of
 *  op_library::video_playlists::VideoPlaylistEntry): the referenced link's
 *  own row fields, plus the list position and when it was added. */
type VideoEntryKind = 'youtube' | 'local';

interface VideoPlaylistEntry {
  kind: VideoEntryKind;
  link_id: number | null;
  video_file_id: number | null;
  position: number;
  date_added: number;
  url: string;
  video_id: string;
  title: string;
}

/** A video playlist (mirror of op_library::video_playlists::VideoPlaylist)
 *  with its entries in position order. */
export interface VideoPlaylist {
  id: number;
  name: string;
  date_added: number;
  entries: VideoPlaylistEntry[];
}

/** One per-line result of the bulk add: ok lines carry the link row id,
 *  failed lines carry the reason. */
export interface LinkBulkAddResult {
  url: string;
  ok: boolean;
  link_id?: number;
  error?: string;
}

/** One user-owned video file (mirror of op_library::video_files::VideoFileRow). */
export interface VideoFileRow {
  id: number;
  path: string;
  title: string;
  duration_ms: number | null;
  size_bytes: number;
  date_added: number;
}

/** One recently-played saved-link video (Package C, migration 0010): the
 *  link's re-validated row fields plus when it was played (unix seconds).
 *  Repeat plays are separate events; consumers read the newest first. */
export interface VideoPlayEventRow {
  link_id: number;
  video_id: string;
  title: string;
  played_at: number;
}

/** The link title fallback that means "no real title yet". */
export const LINK_TITLE_FALLBACK_PREFIX = 'YouTube video ';
