import { Channel, invoke } from '@tauri-apps/api/core';
import type {
  AppInfo,
  BrowseOptions,
  CatalogDownloadEvent,
  CatalogPage,
  DbStatus,
  LibraryGroupKind,
  LibraryGroupPage,
  LibraryLocation,
  LibraryPage,
  Link,
  LyricsDto,
  OutputOptions,
  PlayerEvent,
  PlayerStatus,
  Playlist,
  PlaylistTrackRow,
  QueueSnapshotDto,
  ScanEvent,
  ScanStatus,
  RemovedTrack,
  TrackDetails,
  VideoPlaylist,
  LinkBulkAddResult,
  VideoFileRow,
  VideoPlayEventRow,
} from './types';

export type {
  AppInfo,
  BrowseOptions,
  CatalogDownloadEvent,
  CatalogEntry,
  CatalogPage,
  DbStatus,
  LibraryGroup,
  LibraryGroupKind,
  LibraryGroupPage,
  LibraryOrder,
  LibraryLocation,
  LibraryPage,
  Link,
  LyricsDto,
  OutputOptions,
  PlayerEvent,
  PlayerStatus,
  Playlist,
  PlaylistTrackRow,
  QueueItemDto,
  QueueSnapshotDto,
  RemovedTrack,
  ScanEvent,
  ScanStatus,
  Track,
  TrackDetails,
  VideoPlaylist,
  LinkBulkAddResult,
  VideoFileRow,
  VideoPlayEventRow,
} from './types';

export { LINK_TITLE_FALLBACK_PREFIX } from './types';

/**
 * THE runtime-bridge boundary (V1 plan §3/§15).
 *
 * This is the only module in the frontend allowed to import from
 * `@tauri-apps/api`. Components never call `invoke()` directly — they call
 * typed functions here. Rust-side sanitization/validation owns every
 * payload; this layer adds no logic of its own.
 */

/** True only inside a Tauri webview (false in plain-browser test mode). */
export function isTauri(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

export class BridgeUnavailableError extends Error {
  constructor() {
    super('bridge unavailable: not running inside the Tauri webview');
    this.name = 'BridgeUnavailableError';
  }
}

function ensureTauri(): void {
  if (!isTauri()) {
    throw new BridgeUnavailableError();
  }
}

async function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  ensureTauri();
  return invoke<T>(command, args);
}

/** First command: verifies the typed IPC path end-to-end (scaffold slice). */
export function getAppInfo(): Promise<AppInfo> {
  return call<AppInfo>('app_info');
}

/** ER-4 status of the database. */
export function getDbStatus(): Promise<DbStatus> {
  return call<DbStatus>('get_db_status');
}

export function getSetting(key: string): Promise<string | null> {
  return call<string | null>('get_setting', { key });
}

export function setSetting(key: string, value: string): Promise<void> {
  return call<void>('set_setting', { key, value });
}

/** Opens the native folder dialog — Rust-side only; never a webview capability. */
export function chooseLibraryFolder(): Promise<string | null> {
  return call<string | null>('choose_library_folder');
}

export function addLibraryLocation(path: string): Promise<LibraryLocation> {
  return call<LibraryLocation>('add_library_location', { path });
}

export function listLibraryLocations(): Promise<LibraryLocation[]> {
  return call<LibraryLocation[]>('list_library_locations');
}

// ---- Player (spike transport) — all calls pass through this boundary. ----

export function playerLoad(path: string): Promise<void> {
  return call<void>('player_load', { path });
}

export function playerChooseAudioFile(): Promise<string | null> {
  return call<string | null>('player_choose_audio_file');
}

export function playerPlay(): Promise<void> {
  return call<void>('player_play');
}

export function playerPause(): Promise<void> {
  return call<void>('player_pause');
}

export function playerSeek(positionMs: number): Promise<void> {
  return call<void>('player_seek', { positionMs });
}

export function playerSetVolume(volume: number): Promise<void> {
  return call<void>('player_set_volume', { volume });
}

// Kept despite zero UI callers: the IPC contract test requires every
// Rust command to have a bridge caller, and player_stop is part of the
// engine's command surface.
export function playerStop(): Promise<void> {
  return call<void>('player_stop');
}

export function playerStatus(): Promise<PlayerStatus> {
  return call<PlayerStatus>('player_status');
}

/** Subscribe to typed player events: fires on state/track
 * transitions; the current snapshot arrives immediately. */
export function playerEvents(onEvent: (event: PlayerEvent) => void): Promise<void> {
  const channel = new Channel<PlayerEvent>();
  channel.onmessage = onEvent;
  return call<void>('player_events', { onEvent: channel });
}

/** Device-loss recovery: rebuild the audio engine when the
 * snapshot error indicates an output failure. `force` bypasses the
 * decision. */
export function playerRecoverOutput(force: boolean): Promise<string> {
  return call<string>('player_recover_output', { force });
}

export function playerOutputOptions(): Promise<OutputOptions> {
  return call<OutputOptions>('player_output_options');
}

export function playerSelectOutput(device: string | null): Promise<void> {
  return call<void>('player_select_output', { device });
}

// ---- Library — scan / status / windowed queries. ----

/** Starts a background scan; typed lifecycle events arrive on the channel. */
export function libraryScan(onEvent?: (event: ScanEvent) => void): Promise<void> {
  // The channel is REQUIRED by the command (Channel is a CommandArg, not
  // Deserialize — Option<Channel> is not expressible). Without a callback
  // the channel simply has no handler; events are bounded stage emissions.
  const channel = new Channel<ScanEvent>();
  if (onEvent !== undefined) {
    channel.onmessage = onEvent;
  }
  return call<void>('library_scan', { path: null, onEvent: channel });
}

/** Polls scan progress/completion. */
export function libraryScanStatus(): Promise<ScanStatus> {
  return call<ScanStatus>('library_scan_status');
}

/** Requests graceful scan cancellation. */
export function libraryScanCancel(): Promise<void> {
  return call<void>('library_scan_cancel');
}

// Both kept despite zero UI callers (the Library panel drives everything
// through libraryBrowse): the IPC contract test requires every Rust
// command to have a bridge caller.
/** One keyset page of tracks (`afterId = 0` = first page). */
export function libraryTracksPage(afterId: number, limit: number): Promise<LibraryPage> {
  return call<LibraryPage>('library_tracks_page', { afterId, limit });
}

/** FTS5 search; the Rust side treats the query as data. */
export function librarySearch(
  query: string,
  afterId: number,
  limit: number,
): Promise<LibraryPage> {
  return call<LibraryPage>('library_search', { query, afterId, limit });
}

export function libraryBrowse(options: BrowseOptions, afterId: number, limit: number): Promise<LibraryPage> {
  return call<LibraryPage>('library_browse', { options, afterId, limit });
}

export function libraryGroups(kind: LibraryGroupKind, afterId: number, limit: number): Promise<LibraryGroupPage> {
  return call<LibraryGroupPage>('library_groups', { kind, afterId, limit });
}

export function libraryTrackDetails(trackId: number): Promise<TrackDetails> {
  return call<TrackDetails>('library_track_details', { trackId });
}

/** Total track count (windowed-UI progress + restart-persistence check). */
export function libraryCount(): Promise<number> {
  return call<number>('library_count');
}

// Kept despite zero UI callers (the panel removes via
// libraryRemoveTrack): the IPC contract test requires every Rust command
// to have a bridge caller, and library_remove_missing_track is a
// deliberate audit-item command.
/** Removes ONE missing-flagged track row (audit item 7). Rust-side
 *  validation: refused unless `missing_since` is set; the audio file on
 *  disk is never touched; playlist entries cascade. */
export function libraryRemoveMissingTrack(trackId: number): Promise<void> {
  return call<void>('library_remove_missing_track', { trackId });
}

/** Removes ONE track (present or missing-flagged) from the library. The
 *  database row is deleted — the audio file on disk is never touched —
 *  and the path is guarded in `removed_tracks` so the next scan skips it. */
export function libraryRemoveTrack(trackId: number): Promise<void> {
  return call<void>('library_remove_track', { trackId });
}

/** Removes a registered library location and every track row under it.
 *  Files on disk are untouched; each removed path is guarded. */
export function libraryRemoveLocation(locationId: number): Promise<void> {
  return call<void>('library_remove_location', { locationId });
}

/** All removed-track guard rows (the Restore control's data). */
export function libraryRemovedTracks(): Promise<RemovedTrack[]> {
  return call<RemovedTrack[]>('library_removed_tracks');
}

/** Clears removed-track guard rows (`trackPath = null` restores ALL) so
 *  the next scan re-ingests the paths. Returns the number cleared. */
export function libraryRestoreRemovedTracks(trackPath: string | null): Promise<number> {
  return call<number>('library_restore_removed_tracks', { trackPath });
}

/** Toggle one favorite (favorites table, migration 0006); returns the NEW
 *  state (true = now a favorite). Server-side transaction — rapid toggles
 *  never lose updates. */
export function favoriteToggle(trackId: number): Promise<boolean> {
  return call<boolean>('favorite_toggle', { trackId });
}

/** All favorite track ids, newest first. */
export function favoriteList(): Promise<number[]> {
  return call<number[]>('favorite_list');
}

// ---- Playlists (FR-P1..P3) ----

export function playlistCreate(name: string): Promise<Playlist> {
  return call<Playlist>('playlist_create', { name });
}

export function playlistDuplicate(id: number): Promise<Playlist> {
  return call<Playlist>('playlist_duplicate', { id });
}

/** One-line import summary the UI shows verbatim. */
export interface M3uImportSummary {
  playlist: Playlist;
  added: number;
  notFound: number;
  skipped: number;
  duplicates: number;
  /** "N added, M not found, K skipped (reason)" — rendered as-is. */
  message: string;
}

/** One-line export summary the UI shows verbatim. */
export interface M3uExportSummary {
  written: number;
  skipped: number;
  /** Counts plus the relative-paths privacy note — rendered as-is. */
  message: string;
}

export function playlistImportM3u(): Promise<M3uImportSummary | null> {
  return call<M3uImportSummary | null>('playlist_import_m3u');
}

export function playlistExportM3u(id: number): Promise<M3uExportSummary | null> {
  return call<M3uExportSummary | null>('playlist_export_m3u', { id });
}

export function queueSaveAsPlaylist(name: string): Promise<Playlist> {
  return call<Playlist>('queue_save_as_playlist', { name });
}

export function playlistRename(id: number, name: string): Promise<void> {
  return call<void>('playlist_rename', { id, name });
}

export function playlistDelete(id: number): Promise<void> {
  return call<void>('playlist_delete', { id });
}

export function playlistList(): Promise<Playlist[]> {
  return call<Playlist[]>('playlist_list');
}

export function playlistTracks(id: number): Promise<PlaylistTrackRow[]> {
  return call<PlaylistTrackRow[]>('playlist_tracks_cmd', { id });
}

export function playlistAddTracks(id: number, trackIds: number[]): Promise<void> {
  return call<void>('playlist_add_tracks', { id, trackIds });
}

export function playlistRemoveTrack(id: number, position: number): Promise<void> {
  return call<void>('playlist_remove_track', { id, position });
}

export function playlistMoveTrack(id: number, from: number, to: number): Promise<void> {
  return call<void>('playlist_move_track', { id, from, to });
}

// ---- Queue (FR-Q1..Q6; spec v1.1) ----

export function queueSnapshot(): Promise<QueueSnapshotDto> {
  return call<QueueSnapshotDto>('queue_snapshot');
}

export function queuePlayInContext(trackIds: number[], startTrackId: number): Promise<void> {
  return call<void>('queue_play_in_context', { trackIds, startTrackId });
}

export function queuePlayNext(trackId: number): Promise<void> {
  return call<void>('queue_play_next', { trackId });
}

/** "Play later": append to the tail of the MANUAL segment. */
export function queuePlayLater(trackId: number): Promise<void> {
  return call<void>('queue_play_later', { trackId });
}

/** "Add to queue": append to the CONTEXT tail. */
export function queueAppend(trackId: number): Promise<void> {
  return call<void>('queue_append', { trackId });
}

/** Bulk context append ("Add all to queue"); bounded 1..=1000. */
export function queueAppendBatch(trackIds: number[]): Promise<void> {
  return call<void>('queue_append_batch', { trackIds });
}

export function queueRemove(id: number): Promise<void> {
  return call<void>('queue_remove', { id });
}

export function queueMove(id: number, toPosition: number): Promise<void> {
  return call<void>('queue_move', { id, toPosition });
}

export function queueClearManual(): Promise<void> {
  return call<void>('queue_clear_manual');
}

export function queueClearAll(): Promise<void> {
  return call<void>('queue_clear_all');
}

export function queueSetRepeat(mode: 'off' | 'all' | 'one'): Promise<void> {
  return call<void>('queue_set_repeat', { mode });
}

export function queueSetShuffle(on: boolean): Promise<void> {
  return call<void>('queue_set_shuffle', { on });
}

export function queueNext(): Promise<void> {
  return call<void>('queue_next');
}

export function queuePrevious(): Promise<void> {
  return call<void>('queue_previous');
}

/** Auto-advance on engine EOF (UI invokes once per Ended transition). */
export function queueAutoAdvance(): Promise<void> {
  return call<void>('queue_auto_advance');
}

// ---- Manual file import (FR-L12) — same scan pipeline as folder scans. ----

/** Native multi-file audio picker; null = the user cancelled the dialog. */
export function chooseAudioFiles(): Promise<string[] | null> {
  return call<string[] | null>('choose_audio_files');
}

/** Imports explicit files WITHOUT registering a library location; the
 *  typed scan lifecycle events arrive on the channel (same statuses the
 *  folder scan uses, so progress UI is shared). */
export function libraryImportFiles(
  paths: string[],
  onEvent?: (event: ScanEvent) => void,
): Promise<void> {
  const channel = new Channel<ScanEvent>();
  if (onEvent !== undefined) {
    channel.onmessage = onEvent;
  }
  return call<void>('library_import_files', { paths, onEvent: channel });
}

// ---- Links collection (FR-K1..K4) — storage-only YouTube references. ----

/** Validates + canonicalizes the URL server-side; saves (idempotently). */
export function linkAdd(url: string, title: string): Promise<Link> {
  return call<Link>('link_add', { url, title });
}

/** All saved links, newest first. */
export function linkList(): Promise<Link[]> {
  return call<Link[]>('link_list');
}

/** Removes one saved link. */
export function linkDelete(id: number): Promise<void> {
  return call<void>('link_delete', { id });
}

/** Opens the canonical URL in the system browser — the fallback when the
 *  in-app official player cannot play the link (ADR 004). */
export function linkOpenExternal(id: number): Promise<void> {
  return call<void>('link_open_external', { id });
}

/** The validated 11-character video id of a saved link — the only value the
 *  Video panel may embed. Rust re-checks the stored row, so a malformed id
 *  never reaches the webview through this command (ADR 004). */
export function linkVideoId(linkId: number): Promise<string> {
  // The Rust command's parameter is `id` (like link_delete), so the key
  // must be `id` — enforced by the IPC contract test.
  return call<string>('link_video_id', { id: linkId });
}

/** Raw `.lrc` sidecar content for a library track, or null when the track
 *  has no sidecar. Sidecar-only by policy — no web source is ever
 *  consulted. */
export function lyricsForTrack(trackId: number): Promise<LyricsDto | null> {
  return call<LyricsDto | null>('lyrics_for_track', { trackId });
}

// ---- Bulk add (V3) — one canonicalized link per pasted line, per-line
// results; auto-named links get a best-effort Rust-side oEmbed title. ----

export function linksAddBulk(urlsText: string): Promise<LinkBulkAddResult[]> {
  return call<LinkBulkAddResult[]>('links_add_bulk', { urlsText });
}

// ---- Link titles (F6) — rename + one-shot oEmbed retry. ----

export function linkRename(id: number, title: string): Promise<string> {
  return call<string>('link_rename', { id, title });
}

export function linkRefreshTitle(id: number): Promise<string> {
  return call<string>('link_refresh_title', { id });
}

// ---- Video playlists (V3) — ordered saved-link lists (migration 0008). ----

export function videoPlaylistCreate(name: string): Promise<VideoPlaylist> {
  return call<VideoPlaylist>('video_playlist_create', { name });
}

export function videoPlaylistRename(id: number, name: string): Promise<void> {
  return call<void>('video_playlist_rename', { id, name });
}

export function videoPlaylistDelete(id: number): Promise<void> {
  return call<void>('video_playlist_delete', { id });
}

export function videoPlaylistList(): Promise<VideoPlaylist[]> {
  return call<VideoPlaylist[]>('video_playlist_list');
}

// Kept despite zero UI callers: the IPC contract test requires every
// Rust command to have a bridge caller.
/** Per-row file-existence flags for the own-video rows (missing state). */
export function videoFilesMissing(): Promise<boolean[]> {
  return call<boolean[]>('video_files_missing');
}

export function videoPlaylistAddLink(playlistId: number, linkId: number): Promise<void> {
  return call<void>('video_playlist_add_link', { playlistId, linkId });
}

/** Add one of the user's OWN video files to a video playlist (P2). */
export function videoPlaylistAddLocal(playlistId: number, videoFileId: number): Promise<void> {
  return call<void>('video_playlist_add_local', { playlistId, videoFileId });
}

/** Add several own-video files in order; ALL OR NOTHING (one unknown id
 *  rolls the whole batch back). Returns the number appended. */
export function videoPlaylistAddManyLocals(
  playlistId: number,
  videoFileIds: number[],
): Promise<number> {
  return call<number>('video_playlist_add_many_locals', { playlistId, videoFileIds });
}

export function videoPlaylistRemoveEntry(playlistId: number, position: number): Promise<void> {
  return call<void>('video_playlist_remove_entry', { playlistId, position });
}

export function videoPlaylistMoveEntry(
  playlistId: number,
  from: number,
  to: number,
): Promise<void> {
  return call<void>('video_playlist_move_entry', { playlistId, from, to });
}

// ---- Own video files (V4) — picker-bound adds served by opvid://. ----

export function videoChooseFile(): Promise<string | null> {
  return call<string | null>('video_choose_file');
}

export function videoAdd(path: string): Promise<VideoFileRow> {
  return call<VideoFileRow>('video_add', { path });
}

export function videoList(): Promise<VideoFileRow[]> {
  return call<VideoFileRow[]>('video_list');
}

export function videoOpenExternal(id: number): Promise<void> {
  return call<void>('video_open_external', { id });
}

// ---- Recently played videos (Package C, migration 0010) — storage-only
// play events for SAVED-LINK videos, mirroring the music play history. ----

/** Records one play of a saved-link video (its re-validated row). */
export function videoPlayEvent(linkId: number): Promise<void> {
  return call<void>('video_play_event', { linkId });
}

/** The most recent play events, newest first, joined with each link's
 *  re-validated row fields; `limit` is bounded Rust-side. */
export function videoRecentlyPlayed(limit: number): Promise<VideoPlayEventRow[]> {
  return call<VideoPlayEventRow[]>('video_recently_played', { limit });
}

// ---- Native drag-and-drop file delivery (FR-L12). ----

export type FileDropEvent =
  | { type: 'enter' | 'drop'; paths: string[] }
  | { type: 'over' }
  | { type: 'leave' };

/** Subscribes to native file drag-and-drop (paths delivered by the
 *  shell, never read from DOM File objects). Returns the unlisten fn.
 *  Browser/test mode rejects like every other bridge call. */
export async function onFileDrop(
  handler: (event: FileDropEvent) => void,
): Promise<() => void> {
  ensureTauri();
  const { getCurrentWebview } = await import('@tauri-apps/api/webview');
  return getCurrentWebview().onDragDropEvent((event) => {
    switch (event.payload.type) {
      case 'enter':
      case 'drop':
        handler({ type: event.payload.type, paths: event.payload.paths });
        break;
      case 'over':
      case 'leave':
        handler({ type: event.payload.type });
        break;
    }
  });
}

/** Internet Archive "netlabels" search (ADR 003): license-verified results
 *  only. The shell allow-lists CC0/CC-BY/CC-BY-SA/PD license URLs and
 *  returns `skipped` for hidden entries; no key, no account, no telemetry. */
export function catalogSearch(query: string, page: number): Promise<CatalogPage> {
  return call<CatalogPage>('catalog_search', { query, page });
}

/** Cancels the active catalog download (Rust-side flag checked between
 *  chunks; the partial temp file is removed by the shell). */
export function catalogCancel(): Promise<void> {
  return call<void>('catalog_cancel');
}

/** Downloads one catalog audio file into a folder the user picks natively,
 *  verifies size + provider SHA-1, then imports through the normal scan
 *  pipeline with source/license/attribution recorded. Resolves to the new
 *  track id, or null when the folder picker was dismissed. Events stream
 *  progress/importing through a typed channel. */
export function catalogDownload(
  id: string,
  expectedLicense: string,
  onEvent: (event: CatalogDownloadEvent) => void,
): Promise<number | null> {
  // Refuse BEFORE constructing the Channel: the Tauri Channel touches
  // `window` at construction, so outside the webview the boundary error
  // must come from the guard, not a ReferenceError.
  ensureTauri();
  const channel = new Channel<CatalogDownloadEvent>();
  channel.onmessage = onEvent;
  return call<number | null>('catalog_download', { id, expectedLicense, onEvent: channel });
}

/** Open a catalog item's provider page in the system browser. The URL
 *  is built Rust-side from the validated id — the webview never passes a
 *  URL (same posture as linkOpenExternal). */
export function openCatalogPage(provider: string, id: string): Promise<void> {
  return call<void>('open_catalog_page', { provider, id });
}

/** Stream ("Listen" v2): starts playback while the file streams
 *  Rust-side; the webview never fetches audio. Errors carry the stable
 *  no-range wording so the UI can fall back to download-first. */
export function catalogStream(id: string, expectedLicense: string): Promise<void> {
  return call<void>('catalog_stream', { id, expectedLicense });
}

/** Preview ("Listen"): downloads into the preview cache, verifies size +
 *  sha1, imports with license + attribution, returns the new track id.
 *  The webview never fetches audio itself (LEGAL_BOUNDARIES §8). */
export function catalogPreview(
  id: string,
  expectedLicense: string,
  onEvent: (event: CatalogDownloadEvent) => void,
): Promise<number | null> {
  ensureTauri();
  const channel = new Channel<CatalogDownloadEvent>();
  channel.onmessage = onEvent;
  return call<number | null>('catalog_preview', { id, expectedLicense, onEvent: channel });
}

/** P1.2: tray menu commands from the native shell. The tray lives in the
 *  Rust shell; Play/Pause and Next route to the frontend playback context
 *  over this event, because queue semantics (what "next" means) live
 *  here. Only the two known commands pass through — anything else is
 *  ignored. Returns the unlisten fn. Browser/test mode rejects like every
 *  other bridge call. */
export type TrayCommand = 'play_pause' | 'next';

export async function onTrayCommand(
  handler: (command: TrayCommand) => void,
): Promise<() => void> {
  ensureTauri();
  const { listen } = await import('@tauri-apps/api/event');
  return listen<TrayCommand>('tray://command', (event) => {
    if (event.payload === 'play_pause' || event.payload === 'next') {
      handler(event.payload);
    }
  });
}

/** B4: open the CURRENT video queue as a temporary YouTube playlist
 *  (watch_videos). The webview passes the ids; the URL is built
 *  Rust-side from Rust-validated ids only (same posture as
 *  openCatalogPage). */
export function openYoutubePlaylist(videoIds: string[]): Promise<void> {
  return call<void>('open_youtube_playlist', { videoIds });
}
