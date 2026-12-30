import type { Track } from '../bridge';

/**
 * Pure policy helpers for the library row actions (audit 2026-11-25 items
 * 2, 7, 9). Kept free of React and of the bridge so the rules are unit-
 * testable without a webview — the panels only render what these return.
 */

/** Backend bound on `queue_play_in_context` / `queue_append_batch`
 *  (src-tauri: `1..=1000`). A longer context must be sliced client-side or
 *  the whole "play" action fails. */
export const MAX_CONTEXT_TRACKS = 1000;

/**
 * Playability gate: a missing-flagged row (FR-L11) must never be queued or
 * played silently — the engine would fail later with ER-3. The UI offers
 * "locate/remove" instead.
 */
export function isPlayableTrack(track: Track): boolean {
  return !track.missing;
}

/**
 * Build the play context for a clicked row (FR-Q1: the visible list is the
 * context). Missing rows are dropped, the clicked track always starts it,
 * and the result is capped to the backend limit with the start track kept
 * inside the window.
 *
 * Returns `null` when the clicked track itself is missing or the list is
 * empty — the caller shows the ER-3 style message instead of calling the
 * bridge.
 */
export function buildPlayContext(
  tracks: Track[],
  startId: number,
  limit: number = MAX_CONTEXT_TRACKS,
): { ids: number[]; startId: number } | null {
  const start = tracks.find((t) => t.id === startId);
  if (start === undefined || !isPlayableTrack(start)) {
    return null;
  }
  const playable = tracks.filter(isPlayableTrack).map((t) => t.id);
  if (playable.length === 0) {
    return null;
  }
  if (playable.length <= limit) {
    return { ids: playable, startId };
  }
  // Over the cap: keep a window that CONTAINS the start track so playback
  // begins where the user clicked and continues forward from there.
  const startIndex = playable.indexOf(startId);
  const begin = Math.max(0, Math.min(startIndex, playable.length - limit));
  return { ids: playable.slice(begin, begin + limit), startId };
}

/** How a missing row should be presented. */
export type MissingRowState = 'present' | 'missing';

export function missingRowState(track: Track): MissingRowState {
  return track.missing ? 'missing' : 'present';
}

/** Human-readable reason shown when a missing row is clicked. */
export function missingTrackMessage(track: Track): string {
  return `"${track.title}" is missing from disk — use Locate to re-point it or Remove to drop the entry.`;
}

// ---------------------------------------------------------------------------
// Playlist picker (audit item 2) — the row menu offers existing playlists
// plus a create-new entry.
// ---------------------------------------------------------------------------

export interface PlaylistChoice {
  id: number;
  name: string;
}

/** Sentinel id for the "create a new playlist" entry in the picker. */
export const NEW_PLAYLIST_ID = -1;

/** Build the picker options: existing playlists, then create-new. */
export function playlistPickerOptions(playlists: PlaylistChoice[]): PlaylistChoice[] {
  return [...playlists, { id: NEW_PLAYLIST_ID, name: 'New playlist…' }];
}

/** Validate a new playlist name the same way the shell does (trimmed,
 *  non-empty, bounded). Returns the trimmed name or null when invalid. */
export function normalizePlaylistName(raw: string): string | null {
  const name = raw.trim();
  if (name.length === 0 || name.length > 120) return null;
  return name;
}

// ---------------------------------------------------------------------------
// Missing-track removal (audit item 7 follow-up) — two-step confirmation,
// the same arm-then-confirm pattern as the playlist delete button.
// ---------------------------------------------------------------------------

/** What a click on the row's Remove button should do. */
export type RemoveStep =
  | { kind: 'arm' }
  | { kind: 'execute' }
  | { kind: 'disarm' };

/**
 * Pure state machine for the two-step confirm: the first click ARMS the
 * row (no removal happens), the second click on the SAME row executes,
 * and a click on a DIFFERENT row disarms the previous one.
 */
export function removeConfirmStep(
  armedFor: number | null,
  clickedTrackId: number,
): RemoveStep {
  if (armedFor === clickedTrackId) return { kind: 'execute' };
  if (armedFor !== null) return { kind: 'disarm' };
  return { kind: 'arm' };
}

/**
 * The two-step removal confirm copy (owner spec): the SAME dialog text
 * serves single-row, multi-select, and folder removal — only the subject
 * line changes. `Remove` confirms, `Cancel` aborts; both are plain strings
 * so the panel renders one inline confirm component.
 */
export function removalConfirmMessage(subject: string): string {
  return `Remove ${subject} from the library? The file stays on your computer.`;
}

/**
 * Selection toggling for the multi-select checkboxes (request 4). Pure so
 * the checkbox rules are testable without the panel: a click on a row's
 * checkbox adds or removes that track id from the selection.
 */
export function toggleTrackSelection(
  selected: ReadonlySet<number>,
  trackId: number,
): Set<number> {
  const next = new Set(selected);
  if (next.has(trackId)) {
    next.delete(trackId);
  } else {
    next.add(trackId);
  }
  return next;
}

/**
 * Display-time fallback for untagged files (request 7). DOCUMENTED FINDING:
 * the scanner ALREADY stores the deterministic fallbacks — `normalize`
 * (crates/library/src/ingest.rs) writes the file stem as the title and
 * 'Unknown Album' as the album when tags are missing, so the file-name
 * title requirement is met by existing ingest behavior and NO display-time
 * substitution is needed for titles. The only remaining gap is the album:
 * `displayAlbum` swaps the 'Unknown Album' placeholder for the parent
 * folder name at DISPLAY time only. Neither helper ever writes the DB.
 */

/** Parent folder name of a path, or null when there is none. */
function parentFolderName(path: string): string | null {
  const norm = path.replace(/\\/g, '/');
  const trimmed = norm.replace(/\/+$/, '');
  const idx = trimmed.lastIndexOf('/');
  if (idx <= 0) return null;
  const folder = trimmed.slice(0, idx).split('/').pop();
  return folder && folder.length > 0 ? folder : null;
}

/**
 * Whether the album shown for a track should fall back to the parent
 * folder name: only when the stored album is the scanner's 'Unknown
 * Album' placeholder AND a parent folder exists. Pure; the panel passes
 * the fallback as display text only (never a write).
 */
export function displayAlbum(album: string | null, path: string): string | null {
  if (album === null || album !== 'Unknown Album') return album;
  return parentFolderName(path) ?? album;
}

// ---------------------------------------------------------------------------
// Playlist playback gate: "Play playlist" previously started at
// entries[0] unconditionally, so a playlist whose FIRST entry is
// missing-flagged failed with ER-3 and nothing played. The start id must be
// the first PLAYABLE entry; with none playable, the buttons disable instead
// of surfacing a raw backend error. Same shape as PlaylistTrackRow rows.
// ---------------------------------------------------------------------------

export function firstPlayableTrackId(
  entries: { track_id: number; missing: boolean }[],
): number | null {
  return entries.find((entry) => !entry.missing)?.track_id ?? null;
}

// ---------------------------------------------------------------------------
// The first root supplies the complete warning list, including an empty list.
// ---------------------------------------------------------------------------

export function mergeRootWarnings(
  existing: string[] | undefined,
  incoming: string[] | undefined,
): string[] {
  return [...(incoming ?? existing ?? [])];
}
