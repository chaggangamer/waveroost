/**
 * Sleep timer (Package C): a small pure module — start/cancel, fires once
 * after N minutes, reports the remaining time for a countdown display.
 *
 * The fire ACTION is decided entirely by the caller: in production the
 * wiring pauses the video gate (`videoGate.pauseActive()` from
 * youtubeController) and local audio (the playback provider's pause) —
 * the same two seams the own-video player already uses to keep sources
 * from playing over each other. This module never imports the player, so
 * it stays testable without any player fake.
 */

/** Upper bound on an armed timer (24 hours) — a mistyped value can never
 *  silently arm a multi-week timeout. */
export const sleepTimerMinutes = 24 * 60;

export interface SleepTimer {
  /** Milliseconds left, clamped at 0 once fired. */
  remainingMs(): number;
  /** Idempotent: a cancelled or already-fired timer stays inert. */
  cancel(): void;
}

export function startSleepTimer(minutes: number, fire: () => void): SleepTimer | null {
  if (!Number.isFinite(minutes) || minutes <= 0 || minutes > sleepTimerMinutes) {
    return null;
  }
  const durationMs = minutes * 60_000;
  const startedAt = Date.now();
  let fired = false;
  const handle = setTimeout(() => {
    fired = true;
    fire();
  }, durationMs);

  return {
    remainingMs() {
      if (fired) return 0;
      return Math.max(0, durationMs - (Date.now() - startedAt));
    },
    cancel() {
      if (!fired) {
        clearTimeout(handle);
      }
      fired = true;
    },
  };
}
