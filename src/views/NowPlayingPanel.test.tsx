// @vitest-environment jsdom
/**
 * Now Playing render tests. The active-source model and the playback
 * context are mocked; the bridge is mocked (browser mode). The central
 * regression here: switching the active source between audio and a video
 * (YouTube dock or own clip) must not change the component's hook count —
 * the video block used to early-return BEFORE the audio branch's
 * useMemo/useState/useEffect, so React threw "Rendered fewer/more hooks
 * than during the previous render" on every audio<->video switch.
 */
import { act, cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { NowPlayingPanel } from './NowPlayingPanel';
import { branding } from '../../config/branding';
import type { ActiveSourceState } from '../playback/ActiveSource';

const mocks = vi.hoisted(() => ({
  useActiveSource: vi.fn(),
  libraryTrackDetails: vi.fn(),
}));

vi.mock('../playback/ActiveSource', () => ({
  useActiveSource: mocks.useActiveSource,
}));
vi.mock('../playback/PlaybackProvider', () => ({
  usePlayback: () => ({
    status: { state: 'Idle', position_ms: 0, duration_ms: 0, volume: 1, track: null, error: null },
    queue: { items: [], repeat: 'off', shuffle: false, position_ms: 0, version: 0, truncated: false },
    loading: false,
    actionError: null,
    pendingSeek: null,
    pendingVolume: null,
    actions: {
      togglePlay: () => undefined,
      seek: () => undefined,
      next: () => undefined,
      previous: () => undefined,
      setShuffle: () => undefined,
      cycleRepeat: () => undefined,
      setVolume: () => undefined,
      chooseAndLoad: () => undefined,
      recoverOutput: () => undefined,
    },
  }),
}));
vi.mock('./LyricsPanel', () => ({ LyricsPanel: () => null }));
vi.mock('../bridge', () => ({
  isTauri: () => false,
  libraryTrackDetails: mocks.libraryTrackDetails,
}));
// The video block reads the dock context for Next's disabled state; the
// isolated render supplies a minimal stand-in.
vi.mock('./VideoDock', () => ({
  useVideoDock: () => ({
    loop: { kind: 'off' },
    queue: [],
    queueIndex: -1,
    shuffle: false,
  }),
}));

afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});

function activeSource(overrides: Partial<ActiveSourceState>): ActiveSourceState {
  return {
    kind: 'audio',
    title: 'Song',
    playing: false,
    positionMs: 0,
    durationMs: 0,
    loop: { label: 'Repeat off', cycle: () => undefined },
    actions: {
      togglePlay: () => undefined,
      seek: () => undefined,
      next: () => undefined,
      previous: () => undefined,
    },
    ...overrides,
  };
}

function renderPanel(): ReturnType<typeof render> {
  return render(<NowPlayingPanel />);
}

describe('NowPlayingPanel (active-source switch must not break hook order)', () => {
  it('switches audio -> youtube without a hooks error', () => {
    mocks.useActiveSource.mockReturnValue(activeSource({ kind: 'audio' }));
    const view = renderPanel();
    expect(screen.getByTestId('now-playing')).toBeTruthy();

    mocks.useActiveSource.mockReturnValue(
      activeSource({
        kind: 'youtube',
        title: 'Video title',
        playing: true,
        positionMs: 2000,
        durationMs: 120_000,
        loop: { label: 'Loop: off', cycle: () => undefined },
      }),
    );
    let thrown: unknown = null;
    try {
      act(() => {
        view.rerender(<NowPlayingPanel />);
      });
    } catch (err) {
      thrown = err;
    }
    expect(thrown).toBeNull();
    expect(screen.getByTestId('now-playing-video')).toBeTruthy();
    expect(screen.getByTestId('now-playing-video-title').textContent).toBe('Video title');
  });

  it('switches youtube -> audio without a hooks error', () => {
    mocks.useActiveSource.mockReturnValue(
      activeSource({
        kind: 'youtube',
        title: 'Video title',
        playing: true,
        positionMs: 2000,
        durationMs: 120_000,
        loop: { label: 'Loop: off', cycle: () => undefined },
      }),
    );
    const view = renderPanel();
    expect(screen.getByTestId('now-playing-video')).toBeTruthy();

    mocks.useActiveSource.mockReturnValue(activeSource({ kind: 'audio' }));
    let thrown: unknown = null;
    try {
      act(() => {
        view.rerender(<NowPlayingPanel />);
      });
    } catch (err) {
      thrown = err;
    }
    expect(thrown).toBeNull();
    expect(screen.getByTestId('now-playing')).toBeTruthy();
  });

  it('switches audio -> own-video without a hooks error', () => {
    mocks.useActiveSource.mockReturnValue(activeSource({ kind: 'audio' }));
    const view = renderPanel();
    mocks.useActiveSource.mockReturnValue(
      activeSource({
        kind: 'own-video',
        title: 'clip',
        playing: true,
        positionMs: 5000,
        durationMs: 61_000,
        loop: { label: 'Loop: on', cycle: () => undefined },
        actions: { togglePlay: () => undefined, seek: () => undefined, next: null, previous: null },
      }),
    );
    let thrown: unknown = null;
    try {
      act(() => {
        view.rerender(<NowPlayingPanel />);
      });
    } catch (err) {
      thrown = err;
    }
    expect(thrown).toBeNull();
    expect(screen.getByTestId('now-playing-video')).toBeTruthy();
    // Full transport: Next always renders. A mocked active source with a
    // null handler (own-clip shape) is DISABLED, not hidden.
    expect(screen.getByRole('button', { name: 'Next track' })).toBeTruthy();
    const next = screen.getByRole('button', { name: 'Next track' }) as HTMLButtonElement;
    expect(next.disabled).toBe(true);
    expect(screen.getByRole('button', { name: 'Back 10 seconds' })).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Forward 10 seconds' })).toBeTruthy();
  });
});

// P1.6: nothing playing / no artwork shows the Waveroost logo, not the
// generic note glyph.
describe('P1.6 brand fallback', () => {
  it('shows the Waveroost logo in the nothing-playing empty state', () => {
    mocks.useActiveSource.mockReturnValue(activeSource({ kind: 'audio' }));
    renderPanel();
    const empty = document.querySelector('.now-playing-empty');
    const img = empty?.querySelector('img') as HTMLImageElement | null;
    expect(img).not.toBeNull();
    expect(img!.getAttribute('src')).toBe(branding.logo);
  });
});
