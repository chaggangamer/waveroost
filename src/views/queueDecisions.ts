/**
 * Pure decision core for the dock queue: every skip/previous/ended
 * decision passes through here so the rules are fuzz-tested independently
 * of React, timers and the YouTube widget.
 *
 * Monotonic clock: callers pass `nowMs` and `lastLoadMs` from a single
 * monotonic source (performance.now()), so wall-clock jumps cannot break
 * the guards.
 *
 * Rules:
 * - ENDED: loop off advances to the next entry until the last, then
 *   stops (a single video stops); loop one restarts; loop list advances
 *   with wrap. With shuffle on, every advance jumps to a random
 *   different entry.
 * - NEXT: a press within RAPID_PRESS_MS of the last load is ignored —
 *   events from the previous video are stale; shuffle picks a different
 *   entry when possible; wraps at the end.
 * - PREVIOUS: more than RESTART_THRESHOLD_SEC into the video restarts
 *   the same entry; otherwise it pops the visited-entries history and
 *   falls back to the previous entry (wrapping).
 */

export type LoopMode = 'off' | 'one' | 'list';

export const RAPID_PRESS_MS = 600;
export const RESTART_THRESHOLD_SEC = 3;

export type QueueEffect =
  | { kind: 'load'; index: number; history?: number[] }
  | { kind: 'restart' }
  | { kind: 'stop' }
  | { kind: 'ignore' };

/** The repeat system (P1): off; this video N more times (total N+1 plays)
 *  or forever; whole list forever. `one` (this video forever) is the
 *  legacy 'one' value renamed — the stored strings stay compatible. */
export type RepeatSetting =
  | { kind: 'off' }
  | { kind: 'list' }
  | { kind: 'video'; count: number | 'forever' };

/** The counted values the menu offers (This video x1/x2/x3/x5). */
export const REPEAT_MENU_COUNTS = [1, 2, 3, 5] as const;

/** Read a stored `video.loop` string. The legacy `one` maps to this-video
 *  forever so old settings keep their meaning; anything unknown is off. */
export function parseRepeat(stored: string): RepeatSetting | null {
  if (stored === 'off') return { kind: 'off' };
  if (stored === 'list') return { kind: 'list' };
  if (stored === 'one') return { kind: 'video', count: 'forever' };
  if (stored.startsWith('video:')) {
    const rest = stored.slice('video:'.length);
    if (rest === 'forever') return { kind: 'video', count: 'forever' };
    // Only the menu-offered counts are valid stored values.
    if (rest === '1' || rest === '2' || rest === '3' || rest === '5') {
      return { kind: 'video', count: Number(rest) };
    }
  }
  return null;
}

/** Stored form for the `video.loop` setting. Never emits the legacy
 *  `one`/`list` ambiguity: `list` means the WHOLE LIST forever. */
export function serializeRepeat(repeat: RepeatSetting): string {
  if (repeat.kind === 'off') return 'off';
  if (repeat.kind === 'list') return 'list';
  return repeat.count === 'forever' ? 'video:forever' : `video:${repeat.count}`;
}

/** Button/menu label. With replays remaining, shows how many are left
 *  (the ongoing play is not counted as one of them). */
export function repeatStatusLabel(repeat: RepeatSetting, repeatsUsed: number): string {
  if (repeat.kind === 'off') return 'Loop: off';
  if (repeat.kind === 'list') return 'Repeat: whole list';
  if (repeat.count === 'forever') return 'Repeat: this video';
  const left = repeat.count - repeatsUsed;
  return left > 0 ? `Repeat x${repeat.count} (${left} left)` : `Repeat x${repeat.count}`;
}

/** Outcome of an ENDED event under the repeat setting: the effect to
 *  apply plus the updated repeatsUsed counter (0 when not counting). */
export interface RepeatEnded {
  effect: QueueEffect;
  repeatsUsed: number;
}

/** ENDED under the counted repeat. While this-video replays remain, the
 *  same entry restarts; once exhausted the decision falls through to the
 *  plain Off semantics (advance or stop). The counter rides along on
 *  auto-advance so a list-wide pass does not reset it; manual loads and
 *  next/previous reset it in the CALLER (a UI action, not an ended). */
export function endedWithRepeat(
  repeat: RepeatSetting,
  repeatsUsed: number,
  queueLen: number,
  index: number,
  msSinceLastLoad: number,
  shuffle: boolean = false,
  random: () => number = Math.random,
): RepeatEnded {
  if (repeat.kind === 'video') {
    const remaining =
      repeat.count === 'forever' ? Number.POSITIVE_INFINITY : repeat.count - repeatsUsed;
    if (remaining > 0 && msSinceLastLoad >= RAPID_PRESS_MS) {
      // Forever never exhausts, so it never counts.
      return {
        effect: { kind: 'restart' },
        repeatsUsed: repeat.count === 'forever' ? 0 : repeatsUsed + 1,
      };
    }
  }
  return {
    effect: endedDecision(
      repeat.kind === 'video' ? 'off' : repeat.kind,
      queueLen,
      index,
      msSinceLastLoad,
      shuffle,
      random,
    ),
    repeatsUsed,
  };
}

/** A random index in [0, queueLen) that is never `current` when the list
 *  has more than one entry. Math.floor can return queueLen for
 *  random() === 1 — clamped. */
function randomIndexDifferentFrom(
  current: number,
  queueLen: number,
  random: () => number,
): number {
  // Bounded re-roll: a degenerate random source (a constant that always
  // maps to the current entry) must not loop forever — fall through to
  // the next entry instead.
  let candidate = current;
  for (let attempt = 0; attempt < 16 && candidate === current; attempt += 1) {
    candidate = Math.min(Math.floor(random() * queueLen), queueLen - 1);
  }
  if (candidate === current) {
    candidate = (current + 1) % queueLen;
  }
  return candidate;
}

/** Decision for the ENDED event. Loop off advances to the next entry
 *  until the last, then stops (a single video stops); loop one restarts;
 *  loop list advances with wrap. With shuffle on (and more than one
 *  entry) every advance jumps to a random DIFFERENT entry instead of
 *  walking the list order. A stale ENDED right after a load is ignored. */
export function endedDecision(
  loop: LoopMode,
  queueLen: number,
  index: number,
  msSinceLastLoad: number,
  shuffle: boolean = false,
  random: () => number = Math.random,
): QueueEffect {
  if (msSinceLastLoad < RAPID_PRESS_MS) {
    return { kind: 'ignore' };
  }
  if (loop === 'one') {
    return { kind: 'restart' };
  }
  if (shuffle && queueLen > 1) {
    return {
      kind: 'load',
      index: randomIndexDifferentFrom(index, queueLen, random),
    };
  }
  if (loop === 'off') {
    // Single video: off stops. List: advance until the last, then stop.
    return queueLen > 1 && index + 1 < queueLen
      ? { kind: 'load', index: index + 1 }
      : { kind: 'stop' };
  }
  if (queueLen <= 1) {
    return { kind: 'restart' };
  }
  const next = index + 1;
  if (next < queueLen) {
    return { kind: 'load', index: next };
  }
  // At the last entry: loop list wraps.
  return { kind: 'load', index: 0 };
}

/** Decision for the NEXT button. Mid-list it advances; with shuffle on
 *  (and more than one entry) it jumps to a random different entry. At the
 *  last entry only whole-list repeat wraps — with any other repeat the
 *  press is IGNORED (the UI disables the button with "End of the list";
 *  media keys and N land here too, so the decision must agree). */
export function nextDecision(
  shuffle: boolean,
  queueLen: number,
  index: number,
  msSinceLastLoad: number,
  random: () => number,
  repeat: RepeatSetting = { kind: 'off' },
): QueueEffect {
  if (queueLen === 0 || msSinceLastLoad < RAPID_PRESS_MS) {
    return { kind: 'ignore' };
  }
  if (shuffle && queueLen > 1) {
    return {
      kind: 'load',
      index: randomIndexDifferentFrom(index, queueLen, random),
    };
  }
  const next = index + 1;
  if (next < queueLen) {
    return { kind: 'load', index: next };
  }
  // At the last entry: whole-list repeat wraps; single-entry lists and
  // every other repeat have nothing next.
  if (repeat.kind === 'list' && queueLen > 1) {
    return { kind: 'load', index: 0 };
  }
  return { kind: 'ignore' };
}

/** Whether the NEXT control is enabled right now (the dock and the shared
 *  surfaces grey it out from this). Must agree with nextDecision: enabled
 *  exactly when a press would load something. */
export function nextEnabled(
  repeat: RepeatSetting,
  queueLen: number,
  index: number,
  shuffle: boolean = false,
): boolean {
  if (queueLen <= 1) return false;
  if (shuffle) return true;
  if (index < queueLen - 1) return true;
  return repeat.kind === 'list';
}

/** Tooltip for a disabled NEXT control; '' when it is enabled. A single
 *  entry is already the end of its list; no queue at all points at
 *  starting from a list instead. */
export function nextDisabledReason(
  repeat: RepeatSetting,
  queueLen: number,
  index: number,
): string {
  if (queueLen === 0) return 'Nothing next. Start from a list to use Next';
  if (queueLen <= 1) return 'End of the list';
  if (index < queueLen - 1 || repeat.kind === 'list') return '';
  return 'End of the list';
}

/** Decision for the PREVIOUS button: restart when genuinely into the
 *  video; otherwise pop the visited-entries history (the caller keeps
 *  it) so Previous retraces shuffle jumps; with no history it falls
 *  back to the list's previous entry (wrapping). */
export function previousDecision(
  positionSec: number,
  queueLen: number,
  index: number,
  msSinceLastLoad: number,
  history: number[] = [],
): QueueEffect {
  if (queueLen === 0 || msSinceLastLoad < RAPID_PRESS_MS) {
    return { kind: 'ignore' };
  }
  if (positionSec > RESTART_THRESHOLD_SEC) {
    return { kind: 'restart' };
  }
  const top = history[history.length - 1];
  if (top !== undefined && top >= 0 && top < queueLen && top !== index) {
    return { kind: 'load', index: top, history: history.slice(0, -1) };
  }
  return {
    kind: 'load',
    index: (index - 1 + queueLen) % queueLen,
    history: history.slice(0, -1),
  };
}

/** Every load starts the new entry at position 0 — the seek bar and any
 *  pending seek from the previous video are dropped. */
export function positionOnLoad(): number {
  return 0;
}
