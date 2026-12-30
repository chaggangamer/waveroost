// @vitest-environment jsdom
/**
 * GlobalShortcuts tests. The playback context is mocked; no engine, no
 * real focus (jsdom cannot verify focus-ring rendering — the guard logic
 * itself is covered by shortcutGuard.test.ts).
 *
 * Covered here:
 *  - rapid arrow-key seeks ACCUMULATE through the provider's 180 ms seek
 *    debounce (each press builds on the pending target, not the stale
 *    polled position);
 *  - the mute toggle reads the optimistic pending volume, not the stale
 *    engine snapshot, so it flips while a slider drag is debouncing.
 */
import { cleanup, fireEvent, render } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { GlobalShortcuts } from './GlobalShortcuts';

const mocks = vi.hoisted(() => ({
  usePlayback: vi.fn(),
}));

vi.mock('../playback/PlaybackProvider', () => ({ usePlayback: mocks.usePlayback }));

const seek = vi.fn();
const setVolume = vi.fn();
const togglePlay = vi.fn();
const next = vi.fn();
const previous = vi.fn();
const pause = vi.fn();

beforeEach(() => {
  vi.clearAllMocks();
  mocks.usePlayback.mockReturnValue({
    status: { state: 'Playing', position_ms: 1000, duration_ms: 100000, volume: 0.5, track: null, error: null },
    queue: { repeat: 'off', shuffle: false },
    actions: { seek, setVolume, togglePlay, next, previous, pause },
    pendingSeek: null,
    pendingVolume: null,
  });
});

afterEach(() => {
  cleanup();
});

describe('GlobalShortcuts optimistic seek and mute', () => {
  it('rapid arrow-right presses accumulate while a seek is pending', () => {
    const view = render(<GlobalShortcuts />);
    fireEvent.keyDown(window, { key: 'ArrowRight' });
    expect(seek).toHaveBeenCalledWith(6000);

    // Second press before the debounce flushed: position still polls 1000,
    // but the pending target is 6000 — the press must add to THAT.
    mocks.usePlayback.mockReturnValue({
      status: { state: 'Playing', position_ms: 1000, duration_ms: 100000, volume: 0.5, track: null, error: null },
      queue: { repeat: 'off', shuffle: false },
      actions: { seek, setVolume, togglePlay, next, previous, pause },
      pendingSeek: 6000,
      pendingVolume: null,
    });
    view.rerender(<GlobalShortcuts />);
    fireEvent.keyDown(window, { key: 'ArrowRight' });
    expect(seek).toHaveBeenLastCalledWith(11000);
  });

  it('rapid arrow-left presses accumulate downward without going negative', () => {
    const view = render(<GlobalShortcuts />);
    fireEvent.keyDown(window, { key: 'ArrowLeft' });
    expect(seek).toHaveBeenCalledWith(0);

    mocks.usePlayback.mockReturnValue({
      status: { state: 'Playing', position_ms: 9000, duration_ms: 100000, volume: 0.5, track: null, error: null },
      queue: { repeat: 'off', shuffle: false },
      actions: { seek, setVolume, togglePlay, next, previous, pause },
      pendingSeek: 4000,
      pendingVolume: null,
    });
    view.rerender(<GlobalShortcuts />);
    fireEvent.keyDown(window, { key: 'ArrowLeft' });
    expect(seek).toHaveBeenLastCalledWith(0);
  });

  it('the mute toggle reads the optimistic pending volume', () => {
    const view = render(<GlobalShortcuts />);
    fireEvent.keyDown(window, { key: 'm' });
    expect(setVolume).toHaveBeenLastCalledWith(0);

    // A slider drag is debouncing at 0: mute must flip back to 1, not read
    // the stale engine volume 0.5 and mute again.
    mocks.usePlayback.mockReturnValue({
      status: { state: 'Playing', position_ms: 1000, duration_ms: 100000, volume: 0.5, track: null, error: null },
      queue: { repeat: 'off', shuffle: false },
      actions: { seek, setVolume, togglePlay, next, previous, pause },
      pendingSeek: null,
      pendingVolume: 0,
    });
    view.rerender(<GlobalShortcuts />);
    fireEvent.keyDown(window, { key: 'm' });
    expect(setVolume).toHaveBeenLastCalledWith(1);
  });

  it('N/P call the same next/previous as the media keys', () => {
    render(<GlobalShortcuts />);
    fireEvent.keyDown(window, { key: 'n' });
    expect(next).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(window, { key: 'p' });
    expect(previous).toHaveBeenCalledTimes(1);
    // Uppercase too, and the guard: a focused input keeps its keys.
    fireEvent.keyDown(window, { key: 'N' });
    expect(next).toHaveBeenCalledTimes(2);
    fireEvent.keyDown(window, { key: 'p' });
    expect(previous).toHaveBeenCalledTimes(2);
    const input = document.createElement('input');
    document.body.appendChild(input);
    input.focus();
    fireEvent.keyDown(input, { key: 'n' });
    expect(next).toHaveBeenCalledTimes(2);
    input.remove();
  });
});
