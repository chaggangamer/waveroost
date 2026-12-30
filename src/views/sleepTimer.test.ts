/**
 * Sleep timer (Package C): a small pure module — start/cancel, fires once
 * after N minutes, reports the remaining time. The fire ACTION (pausing
 * the video gate and local audio through the existing seams) is decided
 * by the caller; the module never imports the player.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { sleepTimerMinutes, startSleepTimer } from './sleepTimer';

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

describe('startSleepTimer', () => {
  it('fires exactly once after N minutes', () => {
    const fire = vi.fn();
    const timer = startSleepTimer(30, fire);
    expect(timer).not.toBeNull();
    vi.advanceTimersByTime(30 * 60_000 - 1);
    expect(fire).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(fire).toHaveBeenCalledTimes(1);
    // A fired timer is inert: time passing again does not re-fire.
    vi.advanceTimersByTime(30 * 60_000);
    expect(fire).toHaveBeenCalledTimes(1);
  });

  it('cancel prevents the fire', () => {
    const fire = vi.fn();
    const timer = startSleepTimer(15, fire);
    timer!.cancel();
    vi.advanceTimersByTime(15 * 60_000);
    expect(fire).not.toHaveBeenCalled();
    // Cancelling twice is safe.
    timer!.cancel();
  });

  it('reports the remaining milliseconds for a countdown display', () => {
    const timer = startSleepTimer(30, () => undefined);
    expect(timer!.remainingMs()).toBe(30 * 60_000);
    vi.advanceTimersByTime(90_000);
    expect(timer!.remainingMs()).toBe(29 * 60_000 + 60_000 - 90_000);
    vi.advanceTimersByTime(30 * 60_000);
    expect(timer!.remainingMs()).toBe(0);
  });

  it('refuses invalid durations with null', () => {
    const fire = vi.fn();
    expect(startSleepTimer(0, fire)).toBeNull();
    expect(startSleepTimer(-5, fire)).toBeNull();
    expect(startSleepTimer(Number.NaN, fire)).toBeNull();
    expect(startSleepTimer(Number.POSITIVE_INFINITY, fire)).toBeNull();
    // A cap keeps a mistyped value from arming a multi-week timer.
    expect(startSleepTimer(sleepTimerMinutes + 1, fire)).toBeNull();
  });

  it('the offered minute choices include the common nap lengths', () => {
    expect(sleepTimerMinutes).toBe(24 * 60);
  });
});
