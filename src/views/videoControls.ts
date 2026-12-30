/**
 * Pure helpers and the loop state machine for the Video panel's own
 * controls (V1). Everything here is plain data in, plain data out, so the
 * rules are tested directly; the panel only wires them to the official
 * IFrame API methods (setVolume, mute/unMute, seekTo, setPlaybackRate).
 *
 * Compliance note (ADR 004): these controls live BELOW the player and
 * never cover it; the player itself stays visible while it plays.
 *
 * Persistence (Package C): the prefs store hydrates from the `video.*`
 * settings on first use and writes them back on change (best-effort —
 * outside the Tauri webview the session store still works, the writes are
 * silently skipped). The exact key names and value formats here MUST stay
 * in sync with the shell's ALLOWED_SETTING_KEYS validation (lib.rs): the
 * shell rejects anything else.
 */

import { getSetting, setSetting } from '../bridge';
import {
  parseRepeat,
  repeatStatusLabel,
  serializeRepeat,
  type RepeatSetting,
} from './queueDecisions';

/** The video repeat setting (P1). The name LoopMode stays for the many
 *  call sites; the shape is the counted repeat now. */
export type LoopMode = RepeatSetting;

/** Cycle order for the single button/keyboard shortcut: off, the menu's
 *  counted values, forever, whole list, back to off. */
const REPEAT_CYCLE_ORDER: RepeatSetting[] = [
  { kind: 'off' },
  { kind: 'video', count: 1 },
  { kind: 'video', count: 2 },
  { kind: 'video', count: 3 },
  { kind: 'video', count: 5 },
  { kind: 'video', count: 'forever' },
  { kind: 'list' },
];

function sameRepeat(a: RepeatSetting, b: RepeatSetting): boolean {
  return serializeRepeat(a) === serializeRepeat(b);
}

export function nextLoopMode(mode: LoopMode): LoopMode {
  const index = REPEAT_CYCLE_ORDER.findIndex((m) => sameRepeat(m, mode));
  return REPEAT_CYCLE_ORDER[(index + 1) % REPEAT_CYCLE_ORDER.length] ?? { kind: 'off' };
}

/** Button text that names the state, so keyboard users hear it too. */
export function loopLabel(mode: LoopMode, repeatsUsed: number = 0): string {
  return repeatStatusLabel(mode, repeatsUsed);
}

/** What to do when the player reports the ENDED state. Only the own-video
 *  player (no queue object yet) uses this simplified form; the dock uses
 *  the counted core (endedWithRepeat) directly. */
export type EndedAction = 'restart' | 'advance' | 'stop';

export function onEndedAction(loop: LoopMode, listLength: number): EndedAction {
  if (loop.kind === 'off') return 'stop';
  if (loop.kind === 'video') return 'restart';
  return listLength > 1 ? 'advance' : 'restart';
}

/** Seconds → `m:ss`, or `h:mm:ss` at an hour and above. Anything missing,
 *  negative or non-finite reads as 0:00 rather than `NaN:NaN`. */
export function formatTime(totalSeconds: number): string {
  if (!Number.isFinite(totalSeconds) || totalSeconds <= 0) {
    return '0:00';
  }
  const whole = Math.floor(totalSeconds);
  const seconds = String(whole % 60).padStart(2, '0');
  const minutes = Math.floor(whole / 60) % 60;
  const hours = Math.floor(whole / 3600);
  if (hours === 0) {
    return `${minutes}:${seconds}`;
  }
  return `${hours}:${String(minutes).padStart(2, '0')}:${seconds}`;
}

/** Volume is 0..100 in whole steps; anything else clamps. */
export function clampVolume(volume: number): number {
  if (!Number.isFinite(volume)) {
    return volume > 0 ? 100 : 0;
  }
  return Math.min(100, Math.max(0, Math.round(volume)));
}

/** The speed selector offers only what the player reports, restricted to
 *  the 0.5x–2x range, sorted ascending, without duplicates. */
export function rateChoices(available: number[]): number[] {
  const usable = available.filter(
    (rate) => Number.isFinite(rate) && rate >= 0.5 && rate <= 2,
  );
  return [...new Set(usable)].sort((a, b) => a - b);
}

/** New position after a seek of `delta` seconds, clamped to the video;
 *  an unknown duration (0) means there is nothing to seek to. */
export function seekTarget(position: number, delta: number, duration: number): number {
  if (!Number.isFinite(duration) || duration <= 0) {
    return 0;
  }
  if (!Number.isFinite(position) || position < 0) {
    position = 0;
  }
  return Math.min(duration, Math.max(0, position + delta));
}

/** Values the panel remembers for the app session AND across restarts
 *  (module state hydrated from the `video.*` settings; remounting the
 *  panel keeps the user's volume across navigation). `shuffle` is optional
 *  — the dock's save calls only carry it once wired, and an absent field
 *  never rewrites the stored key. Mute stays session-only: no allowlisted
 *  key exists for it. */
export interface VideoPrefs {
  volume: number;
  muted: boolean;
  loop: LoopMode;
  rate: number;
  shuffle?: boolean;
}

/** Defaults used when nothing valid is stored. */
export const DEFAULT_VIDEO_PREFS: VideoPrefs = {
  volume: 100,
  muted: false,
  loop: { kind: 'off' },
  rate: 1,
};

/** The fixed setting keys. These names are part of the shell contract
 *  (ALLOWED_SETTING_KEYS in lib.rs) — change both together or not at all. */
const VIDEO_SETTING_KEYS = {
  volume: 'video.volume',
  loop: 'video.loop',
  speed: 'video.speed',
  shuffle: 'video.shuffle',
  lastPlaylist: 'video.lastPlaylist',
} as const;

/** The speeds the shell accepts for `video.speed` (mirrors lib.rs). */
const SPEED_VALUES = [0.5, 0.75, 1, 1.25, 1.5, 1.75, 2];

// ---- Per-key serialization/validation (both sides checked; anything the
// shell would reject is never sent, and anything the shell would not have
// written is never trusted on read). ----

/** 0..100 whole steps → "0".."1" (two decimals at most). */
export function serializeVolume(volume: number): string | null {
  if (!Number.isFinite(volume)) return null;
  const whole = Math.round(volume);
  if (whole < 0 || whole > 100) return null;
  return String(whole / 100);
}

/** "0".."1" → 0..100; anything else (including >1) is invalid. */
export function parseVolume(value: string | null): number | null {
  if (value === null || !/^\d+(\.\d+)?$/.test(value)) return null;
  const fraction = Number(value);
  if (fraction < 0 || fraction > 1) return null;
  return Math.round(fraction * 100);
}

export function serializeLoop(loop: LoopMode): string {
  return serializeRepeat(loop);
}

export function parseLoop(value: string | null): LoopMode | null {
  return value === null ? null : parseRepeat(value);
}

/** Only the discrete rates the shell allows; anything else is invalid. */
export function serializeSpeed(rate: number): string | null {
  if (!SPEED_VALUES.includes(rate)) return null;
  return String(rate);
}

export function parseSpeed(value: string | null): number | null {
  if (value === null) return null;
  const rate = Number(value);
  return SPEED_VALUES.includes(rate) ? rate : null;
}

export function serializeShuffle(on: boolean): string {
  return on ? '1' : '0';
}

export function parseShuffle(value: string | null): boolean | null {
  if (value === '1') return true;
  if (value === '0') return false;
  return null;
}

/** Where a restarted app should cue: playlist id + entry index. */
export interface LastPlaylistCue {
  id: number;
  index: number;
}

/** `{"id":<number>,"index":<number>}`, 256 bytes at most (mirrors lib.rs). */
export function serializeLastPlaylist(cue: LastPlaylistCue): string | null {
  if (
    !Number.isSafeInteger(cue.id) ||
    !Number.isSafeInteger(cue.index) ||
    cue.id < 0 ||
    cue.index < 0
  ) {
    return null;
  }
  const json = JSON.stringify({ id: cue.id, index: cue.index });
  return json.length <= 256 ? json : null;
}

export function parseLastPlaylist(value: string | null): LastPlaylistCue | null {
  if (value === null || value.length > 256) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(value) as unknown;
  } catch {
    return null;
  }
  if (typeof parsed !== 'object' || parsed === null) return null;
  const record = parsed as Record<string, unknown>;
  if (
    typeof record['id'] !== 'number' ||
    typeof record['index'] !== 'number' ||
    !Number.isSafeInteger(record['id']) ||
    !Number.isSafeInteger(record['index']) ||
    record['id'] < 0 ||
    record['index'] < 0 ||
    Object.keys(record).length !== 2
  ) {
    return null;
  }
  return { id: record['id'], index: record['index'] };
}

/** The cue for a restart, resolved against the playlists as they exist
 *  NOW: the list must still exist and be non-empty, and an out-of-range
 *  index clamps to the last entry. */
export function resolveLastPlaylistCue(
  playlists: Array<{ id: number; entries: unknown[] }>,
  cue: LastPlaylistCue,
): { playlist: { id: number; entries: unknown[] }; index: number } | null {
  const playlist = playlists.find((list) => list.id === cue.id);
  if (playlist === undefined || playlist.entries.length === 0) return null;
  const index = Math.min(cue.index, playlist.entries.length - 1);
  return { playlist, index: Math.max(0, index) };
}

export interface VideoPrefsStore {
  load(): VideoPrefs | null;
  save(prefs: VideoPrefs): void;
  /** Reads the `video.*` settings once (first use) and fills missing
   *  fields; a later hydrate returns the session values unchanged. */
  hydrate(): Promise<VideoPrefs>;
  /** Stores the restart cue under `video.lastPlaylist` (best-effort). */
  saveLastPlaylist(cue: LastPlaylistCue): void;
  /** Reads the stored restart cue; null when absent/invalid/unavailable. */
  loadLastPlaylist(): Promise<LastPlaylistCue | null>;
}

/** Fire-and-forget persistence: outside the Tauri webview (or with a mock
 *  that returns nothing) the write is skipped and the session keeps
 *  working; a real bridge failure never breaks the UI. */
function persistKey(key: string, value: string | null): void {
  if (value === null) return;
  try {
    void Promise.resolve(setSetting(key, value)).catch(() => undefined);
  } catch {
    // Persistence unavailable — session-only fallback.
  }
}

export function createVideoPrefsStore(): VideoPrefsStore {
  let saved: VideoPrefs | null = null;
  let hydrated = false;
  // The last value actually written per key, so unchanged values are never
  // rewritten (a volume slider would otherwise spam the settings table).
  const lastWritten = new Map<string, string>();

  function writeIfChanged(key: string, value: string | null): void {
    if (value === null) return;
    if (lastWritten.get(key) === value) return;
    lastWritten.set(key, value);
    persistKey(key, value);
  }

  return {
    load() {
      return saved === null ? null : { ...saved };
    },
    save(prefs) {
      saved = { ...prefs };
      writeIfChanged(VIDEO_SETTING_KEYS.volume, serializeVolume(prefs.volume));
      writeIfChanged(VIDEO_SETTING_KEYS.loop, serializeLoop(prefs.loop));
      writeIfChanged(VIDEO_SETTING_KEYS.speed, serializeSpeed(prefs.rate));
      if (prefs.shuffle !== undefined) {
        writeIfChanged(VIDEO_SETTING_KEYS.shuffle, serializeShuffle(prefs.shuffle));
      }
    },
    async hydrate() {
      const current = saved;
      if (hydrated) {
        return current === null ? { ...DEFAULT_VIDEO_PREFS } : { ...current };
      }
      hydrated = true;
      // Memory wins: hydrate only fills a store that has nothing yet (the
      // first-use case); a later call cannot clobber this session's saves.
      if (current !== null) {
        return { ...current };
      }
      try {
        const [volumeRaw, loopRaw, speedRaw, shuffleRaw] = await Promise.all([
          getSetting(VIDEO_SETTING_KEYS.volume),
          getSetting(VIDEO_SETTING_KEYS.loop),
          getSetting(VIDEO_SETTING_KEYS.speed),
          getSetting(VIDEO_SETTING_KEYS.shuffle),
        ]);
        // Seed lastWritten so an identical save never rewrites a key.
        if (volumeRaw !== null) lastWritten.set(VIDEO_SETTING_KEYS.volume, volumeRaw);
        if (loopRaw !== null) lastWritten.set(VIDEO_SETTING_KEYS.loop, loopRaw);
        if (speedRaw !== null) lastWritten.set(VIDEO_SETTING_KEYS.speed, speedRaw);
        if (shuffleRaw !== null) lastWritten.set(VIDEO_SETTING_KEYS.shuffle, shuffleRaw);
        const volume = parseVolume(volumeRaw);
        const loop = parseLoop(loopRaw);
        const speed = parseSpeed(speedRaw);
        const shuffle = parseShuffle(shuffleRaw);
        const hydratedPrefs: VideoPrefs = {
          ...DEFAULT_VIDEO_PREFS,
          ...(volume !== null ? { volume } : {}),
          ...(loop !== null ? { loop } : {}),
          ...(speed !== null ? { rate: speed } : {}),
          ...(shuffle !== null ? { shuffle } : {}),
        };
        saved = hydratedPrefs;
        return { ...hydratedPrefs };
      } catch {
        return { ...DEFAULT_VIDEO_PREFS };
      }
    },
    saveLastPlaylist(cue) {
      writeIfChanged(VIDEO_SETTING_KEYS.lastPlaylist, serializeLastPlaylist(cue));
    },
    async loadLastPlaylist() {
      try {
        const raw = await getSetting(VIDEO_SETTING_KEYS.lastPlaylist);
        return parseLastPlaylist(raw);
      } catch {
        return null;
      }
    },
  };
}

/** The app-wide session store shared by every Video panel mount. */
export const videoSessionPrefs = createVideoPrefsStore();

// First use = module load: kick off the one-shot hydration so the dock's
// synchronous load() at player-ready sees the stored values (the read is
// best-effort; outside the webview it settles on the defaults). The read
// usually completes long before the player attaches; the shell wiring can
// also hydrate explicitly for a deterministic guarantee.
void videoSessionPrefs.hydrate();
