// @vitest-environment jsdom
/**
 * PlaybackProvider race tests. The bridge and the video gate are mocked;
 * the real player/IPC are never touched.
 *
 * Covered here:
 *  - rapid double press of play/pause (Space twice within the poll lag)
 *    must alternate play->pause, never command "play" twice;
 *  - out-of-order engine status responses must not roll the displayed
 *    position backwards (the newest poll wins).
 */
import { act, cleanup, fireEvent, render } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PlaybackProvider, usePlayback, type PlaybackContextValue } from './PlaybackProvider';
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

let captured: PlaybackContextValue | null = null;

function Probe(): React.JSX.Element {
  const value = usePlayback();
  captured = value;
  return (
    <button type="button" data-testid="toggle" onClick={value.actions.togglePlay}>
      toggle
    </button>
  );
}

beforeEach(() => {
  vi.clearAllMocks();
  captured = null;
  mocks.queueSnapshot.mockResolvedValue(EMPTY_QUEUE);
  mocks.playerEvents.mockResolvedValue(() => undefined);
  mocks.playerPlay.mockResolvedValue(undefined);
  mocks.playerPause.mockResolvedValue(undefined);
  mocks.playerSeek.mockResolvedValue(undefined);
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe('PlaybackProvider transport races', () => {
  it('a rapid double press alternates play and pause despite poll lag', async () => {
    mocks.playerStatus.mockResolvedValue(stoppedAt(0));
    const view = render(
      <PlaybackProvider>
        <Probe />
      </PlaybackProvider>,
    );
    // Initial snapshot loaded (loading flag relaxed).
    await act(async () => {});
    expect(captured?.loading).toBe(false);

    // Two Space presses in quick succession: the engine has not reported
    // "Playing" yet (poll lag), but the second press must still pause.
    fireEvent.click(view.getByTestId('toggle'));
    fireEvent.click(view.getByTestId('toggle'));
    await act(async () => {});

    expect(mocks.playerPlay).toHaveBeenCalledTimes(1);
    expect(mocks.playerPause).toHaveBeenCalledTimes(1);
  });

  it('a late older status response never rolls the position backwards', async () => {
    vi.useFakeTimers();
    const pending: Array<(status: PlayerStatus) => void> = [];
    mocks.playerStatus.mockImplementation(
      () => new Promise<PlayerStatus>((resolve) => pending.push(resolve)),
    );
    render(
      <PlaybackProvider>
        <Probe />
      </PlaybackProvider>,
    );
    // Call 1: initial load.
    const resolveInitial = pending[0];
    await act(async () => {
      resolveInitial?.(stoppedAt(0));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(captured?.status?.position_ms).toBe(0);

    // Call 2 (poll at t=1000) is slow; call 3 (poll at t=2000) is fast.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(2000);
    });
    expect(pending.length).toBeGreaterThanOrEqual(3);
    const resolveFast = pending[2];
    resolveFast?.(stoppedAt(2000));
    await act(async () => {});
    expect(captured?.status?.position_ms).toBe(2000);

    // Call 2 finally lands with an OLDER position: it must be dropped.
    const resolveSlow = pending[1];
    resolveSlow?.(stoppedAt(1000));
    await act(async () => {});
    expect(captured?.status?.position_ms).toBe(2000);
  });
});
