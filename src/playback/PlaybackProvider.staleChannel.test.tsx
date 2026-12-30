// @vitest-environment jsdom
/**
 * Stale-channel leak test. The typed player-event channel resolves void —
 * the bridge exposes no unlisten — so a superseded registration (StrictMode
 * remount, provider remount) must turn ITSELF inert. Before the active-ref
 * handshake, a stale handler kept delivering: it re-fetched the queue and
 * could double-drive auto-advance after its provider was gone.
 *
 * The bridge and the video gate are mocked; the real player/IPC are never
 * touched.
 */
import { act, cleanup, render } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PlaybackProvider, usePlayback } from './PlaybackProvider';
import type { PlayerStatus, QueueSnapshotDto } from '../bridge';

const mocks = vi.hoisted(() => ({
  playerStatus: vi.fn(),
  queueSnapshot: vi.fn(),
  playerEvents: vi.fn(),
  playerPlay: vi.fn(),
  playerPause: vi.fn(),
  playerSeek: vi.fn(),
  playerSetVolume: vi.fn(),
  playerLoad: vi.fn(),
  playerChooseAudioFile: vi.fn(),
  playerRecoverOutput: vi.fn(),
  queueAutoAdvance: vi.fn(),
  queueClearAll: vi.fn(),
  queueClearManual: vi.fn(),
  queueMove: vi.fn(),
  queueNext: vi.fn(),
  queuePrevious: vi.fn(),
  queueRemove: vi.fn(),
  queueSetRepeat: vi.fn(),
  queueSetShuffle: vi.fn(),
  isTauri: vi.fn(() => true),
}));

vi.mock('../bridge', () => mocks);
vi.mock('../views/youtubeController', () => ({
  videoGate: { pauseActive: vi.fn() },
}));

const EMPTY_QUEUE: QueueSnapshotDto = {
  items: [],
  repeat: 'off',
  shuffle: false,
  position_ms: 0,
  version: 1,
  truncated: false,
};

function stoppedAt(positionMs: number): PlayerStatus {
  return {
    state: 'Stopped',
    position_ms: positionMs,
    duration_ms: 100000,
    volume: 1,
    track: null,
    error: null,
  };
}

function Probe(): React.JSX.Element | null {
  usePlayback();
  return null;
}

beforeEach(() => {
  vi.clearAllMocks();
  mocks.queueSnapshot.mockResolvedValue(EMPTY_QUEUE);
  mocks.queueAutoAdvance.mockResolvedValue(undefined);
  mocks.playerStatus.mockResolvedValue(stoppedAt(0));
});

afterEach(() => {
  cleanup();
});

describe('stale player-event channels turn inert', () => {
  it('a handler from an unmounted provider never drives the queue again', async () => {
    const handlers: Array<(event: {
      type: 'state_changed';
      state: string;
      track: string | null;
      position_ms: number;
      duration_ms: number;
      volume: number;
    }) => void> = [];
    mocks.playerEvents.mockImplementation((handler: (typeof handlers)[number]) => {
      handlers.push(handler);
      return Promise.resolve();
    });

    // Mount 1: a live registration, then the provider goes away.
    const first = render(
      <PlaybackProvider>
        <Probe />
      </PlaybackProvider>,
    );
    await act(async () => {});
    first.unmount();

    // Mount 2: a fresh provider — the Rust side still holds mount 1's
    // channel, so the stale handler must not act on any further event.
    render(
      <PlaybackProvider>
        <Probe />
      </PlaybackProvider>,
    );
    await act(async () => {});
    expect(handlers.length).toBe(2);

    const snapshotCallsBefore = mocks.queueSnapshot.mock.calls.length;
    await act(async () => {
      handlers[0]?.({
        type: 'state_changed',
        state: 'Playing',
        track: 'stale',
        position_ms: 0,
        duration_ms: 100000,
        volume: 1,
      });
      await Promise.resolve();
    });
    expect(mocks.queueSnapshot.mock.calls.length).toBe(snapshotCallsBefore);
  });

  it('the active registration still refreshes and auto-advances', async () => {
    const handlers: Array<(event: {
      type: 'state_changed';
      state: string;
      track: string | null;
      position_ms: number;
      duration_ms: number;
      volume: number;
    }) => void> = [];
    mocks.playerEvents.mockImplementation((handler: (typeof handlers)[number]) => {
      handlers.push(handler);
      return Promise.resolve();
    });

    render(
      <PlaybackProvider>
        <Probe />
      </PlaybackProvider>,
    );
    await act(async () => {});
    const active = handlers[handlers.length - 1];
    expect(active).toBeDefined();

    await act(async () => {
      active?.({
        type: 'state_changed',
        state: 'Playing',
        track: 'song',
        position_ms: 0,
        duration_ms: 100000,
        volume: 1,
      });
      await Promise.resolve();
    });
    expect(mocks.queueSnapshot).toHaveBeenCalled();

    await act(async () => {
      active?.({
        type: 'state_changed',
        state: 'Ended',
        track: 'song',
        position_ms: 100000,
        duration_ms: 100000,
        volume: 1,
      });
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(mocks.queueAutoAdvance).toHaveBeenCalledTimes(1);
  });
});
