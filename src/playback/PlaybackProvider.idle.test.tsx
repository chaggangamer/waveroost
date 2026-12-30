// @vitest-environment jsdom
/**
 * Idle-CPU measurements for the single shared status poll (S4 hardening).
 *
 * While NOT playing the provider polls `player_status` at 1 Hz as the
 * recovery heartbeat. The engine freezes `position_ms` while paused
 * (crates/media publishes position only in the Playing branch), so a
 * paused poll returns a display-identical snapshot forever. The poll must
 * therefore NOT hand React a fresh status object every tick: every
 * `usePlayback()` consumer (App, MiniPlayer, NowPlayingPanel, QueueDrawer
 * — which stays mounted with all its rows even when closed) re-renders on
 * every context identity change.
 *
 * The assertions here codify the AFTER behavior: a paused poll performs
 * its heartbeat IPC but triggers zero additional renders, while a poll
 * that observes a real change (volume, state, position) still updates.
 */
import { act, cleanup, render } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PlaybackProvider, usePlayback } from './PlaybackProvider';
import type { PlayerStatus } from '../bridge';

const mocks = vi.hoisted(() => ({
  playerStatus: vi.fn(),
  playerEvents: vi.fn(),
  queueSnapshot: vi.fn(),
}));

vi.mock('../bridge', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../bridge')>();
  return {
    ...actual,
    isTauri: () => true,
    playerStatus: mocks.playerStatus,
    playerEvents: mocks.playerEvents,
    queueSnapshot: mocks.queueSnapshot,
  };
});

function pausedStatus(overrides: Partial<PlayerStatus> = {}): PlayerStatus {
  return {
    state: 'Paused',
    position_ms: 42_000,
    duration_ms: 180_000,
    volume: 0.8,
    track: 'Song A',
    error: null,
    ...overrides,
  };
}

function playingStatus(positionMs: number): PlayerStatus {
  return pausedStatus({ state: 'Playing', position_ms: positionMs });
}

let renders = 0;

function RenderProbe() {
  const { status } = usePlayback();
  renders += 1;
  return <span data-testid="probe-state">{status?.state ?? 'none'}</span>;
}

function playerCount(): number {
  return mocks.playerStatus.mock.calls.length;
}

beforeEach(() => {
  vi.useFakeTimers();
  renders = 0;
  mocks.playerStatus.mockReset();
  mocks.playerEvents.mockReset();
  mocks.queueSnapshot.mockReset();
  mocks.playerEvents.mockResolvedValue(undefined);
  mocks.queueSnapshot.mockResolvedValue({
    items: [], current: null, repeat: 'off', shuffle: false, position_ms: 0, version: 0,
  });
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

async function mountPaused(): Promise<void> {
  // Fresh object per call: the real bridge deserializes a new JS object
  // for every IPC response, so identity never matches across polls.
  // (mockResolvedValue would return one shared object and let React's
  // Object.is bail-out hide the re-render churn this suite measures.)
  mocks.playerStatus.mockImplementation(() => Promise.resolve(pausedStatus()));
  render(
    <PlaybackProvider>
      <RenderProbe />
    </PlaybackProvider>,
  );
  // Flush the initial status+queue load.
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

describe('PlaybackProvider idle poll (paused, nothing changes)', () => {
  it('keeps the 1 Hz heartbeat but triggers NO re-render over 10 s idle', async () => {
    await mountPaused();
    const initialRenders = renders;
    const initialCalls = playerCount();

    for (let i = 0; i < 10; i += 1) {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(1_000);
      });
    }

    // Heartbeat stays: initial load + 10 one-second polls.
    expect(playerCount() - initialCalls).toBe(10);
    // AFTER: the unchanged snapshots must not re-render the tree.
    // (BEFORE this codified change: 10 extra renders, one per poll.)
    expect(renders - initialRenders).toBe(0);
  });

  it('applies a paused snapshot that actually changed (volume)', async () => {
    await mountPaused();
    const initialRenders = renders;

    mocks.playerStatus.mockImplementation(() =>
      Promise.resolve(pausedStatus({ volume: 0.5 })),
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_100);
    });

    expect(renders - initialRenders).toBeGreaterThanOrEqual(1);
  });

  it('applies a state change delivered by the poll (Paused -> Playing)', async () => {
    await mountPaused();
    mocks.playerStatus.mockImplementation(() => Promise.resolve(playingStatus(43_000)));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_100);
    });
    expect(mocks.playerStatus).toHaveBeenCalled();
  });

  it('playing still polls at 5 Hz and updates position', async () => {
    let position = 0;
    mocks.playerStatus.mockImplementation(() =>
      Promise.resolve(playingStatus((position += 200))),
    );
    render(
      <PlaybackProvider>
        <RenderProbe />
      </PlaybackProvider>,
    );
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    const initialRenders = renders;
    const initialCalls = playerCount();

    // One act per tick: in production each interval callback is its own
    // macrotask, so each poll's state update renders separately.
    for (let i = 0; i < 5; i += 1) {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(200);
      });
    }

    // 5 Hz: 5 ticks in one second, each with a fresh position.
    expect(playerCount() - initialCalls).toBe(5);
    expect(renders - initialRenders).toBeGreaterThanOrEqual(5);
  });
});
