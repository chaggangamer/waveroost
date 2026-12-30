// @vitest-environment jsdom
/**
 * ActiveSource model tests. The playback and video
 * dock contexts are mocked; the real player/bridge are never touched.
 */
import { act, cleanup, render } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ActiveSourceProvider, useActiveSource, useOwnVideoRegistration, type OwnVideoSource } from './ActiveSource';

const mocks = vi.hoisted(() => ({
  usePlayback: vi.fn(),
  useVideoDock: vi.fn(),
}));

vi.mock('./PlaybackProvider', () => ({
  usePlayback: mocks.usePlayback,
}));
vi.mock('../views/VideoDock', () => ({
  useVideoDock: mocks.useVideoDock,
}));

afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});

const audioOnly = {
  status: { state: 'Playing', position_ms: 0, track: 'Song' },
  queue: { items: [{ is_current: true, title: 'Song' }] },
  pendingSeek: null,
  actions: { togglePlay: () => undefined, seek: () => undefined },
};

const dockDefaults = {
  playing: false,
  selection: null,
  queue: [],
  position: 0,
  duration: 0,
  loop: 'off' as const,
  cycleLoop: () => undefined,
  togglePlay: () => undefined,
  seekToPosition: () => undefined,
  queueNext: () => undefined,
  queuePrevious: () => undefined,
};

function Probe({ read }: { read: (kind: string) => void }) {
  const state = useActiveSource();
  read(state.kind);
  return null;
}

describe('ActiveSource (lastStarted must be state)', () => {
  it('switches to youtube PROMPTLY when the video starts over audio', () => {
    mocks.usePlayback.mockReturnValue(audioOnly);
    mocks.useVideoDock.mockReturnValue({ ...dockDefaults });
    const seen: string[] = [];
    const view = render(
      <ActiveSourceProvider>
        <Probe read={(kind) => seen.push(kind)} />
      </ActiveSourceProvider>,
    );
    expect(seen[seen.length - 1]).toBe('audio');
    // The YouTube dock starts playing while the audio was active.
    mocks.useVideoDock.mockReturnValue({
      ...dockDefaults,
      playing: true,
      selection: { linkId: 42, title: 'Video' },
    });
    act(() => {
      view.rerender(
        <ActiveSourceProvider>
          <Probe read={(kind) => seen.push(kind)} />
        </ActiveSourceProvider>,
      );
    });
    // With the ref implementation the kind only updated on a LATER
    // unrelated render; as state it must be visible right now.
    expect(seen[seen.length - 1]).toBe('youtube');
  });

  it('keeps showing the paused video after it stops', () => {
    mocks.usePlayback.mockReturnValue({ ...audioOnly, status: null, queue: { items: [] } });
    mocks.useVideoDock.mockReturnValue({
      ...dockDefaults,
      playing: true,
      selection: { linkId: 42, title: 'Video' },
    });
    const seen: string[] = [];
    const view = render(
      <ActiveSourceProvider>
        <Probe read={(kind) => seen.push(kind)} />
      </ActiveSourceProvider>,
    );
    act(() => {
      view.rerender(
        <ActiveSourceProvider>
          <Probe read={(kind) => seen.push(kind)} />
        </ActiveSourceProvider>,
      );
    });
    expect(seen[seen.length - 1]).toBe('youtube');
    // Paused: the source STAYS selected (visible, paused).
    mocks.useVideoDock.mockReturnValue({
      ...dockDefaults,
      selection: { linkId: 42, title: 'Video' },
    });
    act(() => {
      view.rerender(
        <ActiveSourceProvider>
          <Probe read={(kind) => seen.push(kind)} />
        </ActiveSourceProvider>,
      );
    });
    expect(seen[seen.length - 1]).toBe('youtube');
  });

  it('returns to audio when audio starts after the video', () => {
    mocks.usePlayback.mockReturnValue({ ...audioOnly, status: null, queue: { items: [] } });
    mocks.useVideoDock.mockReturnValue({
      ...dockDefaults,
      playing: true,
      selection: { linkId: 42, title: 'Video' },
    });
    const seen: string[] = [];
    const view = render(
      <ActiveSourceProvider>
        <Probe read={(kind) => seen.push(kind)} />
      </ActiveSourceProvider>,
    );
    expect(seen[seen.length - 1]).toBe('youtube');
    mocks.usePlayback.mockReturnValue(audioOnly);
    act(() => {
      view.rerender(
        <ActiveSourceProvider>
          <Probe read={(kind) => seen.push(kind)} />
        </ActiveSourceProvider>,
      );
    });
    expect(seen[seen.length - 1]).toBe('audio');
  });

  it('unregisters the own-video source when its registering component unmounts', () => {
    // Stopped audio so 'audio' is the resting kind.
    mocks.usePlayback.mockReturnValue({
      ...audioOnly,
      status: { state: 'Stopped', position_ms: 0, track: 'Song' },
    });
    mocks.useVideoDock.mockReturnValue({ ...dockDefaults });

    const ownSource: OwnVideoSource = {
      title: 'My Clip',
      playing: true,
      positionSec: 0,
      durationSec: 60,
      loop: { kind: 'off' },
      togglePlay: () => undefined,
      seek: () => undefined,
      cycleLoop: () => undefined,
    };

    function Registrar() {
      useOwnVideoRegistration(ownSource);
      return null;
    }

    const seen: string[] = [];
    const view = render(
      <ActiveSourceProvider>
        <Probe read={(kind) => seen.push(kind)} />
        <Registrar />
      </ActiveSourceProvider>,
    );
    // The playing clip took over as the active source.
    expect(seen[seen.length - 1]).toBe('own-video');

    // The VideoFiles surface unmounts (view switch): the stale clip must
    // NOT keep owning the shared surfaces with dead controls. The context
    // falls back to the still-live audio source (the final memo branch
    // maps a vanished active source to audio when a track exists; with no
    // audio at all it would be 'none').
    act(() => {
      view.rerender(
        <ActiveSourceProvider>
          <Probe read={(kind) => seen.push(kind)} />
        </ActiveSourceProvider>,
      );
    });
    expect(seen[seen.length - 1]).toBe('audio');
  });
});

describe('full transport handlers (supersedes the P3 dead-button rule)', () => {
  function readActions(): { next: unknown; previous: unknown; kind: string } {
    let captured: { next: unknown; previous: unknown; kind: string } | null = null;
    function ActionsProbe(): null {
      const state = useActiveSource();
      captured = { next: state.actions.next, previous: state.actions.previous, kind: state.kind };
      return null;
    }
    render(
      <ActiveSourceProvider>
        <ActionsProbe />
      </ActiveSourceProvider>,
    );
    if (captured === null) throw new Error('probe did not run');
    return captured;
  }

  const dockWith = (overrides: Record<string, unknown>) => ({
    ...dockDefaults,
    playing: true,
    selection: { linkId: 42, title: 'Video' },
    ...overrides,
  });

  it('keeps next/previous LIVE for every queue size (0, 1, many)', () => {
    mocks.usePlayback.mockReturnValue(audioOnly);
    for (const len of [0, 1, 3]) {
      mocks.useVideoDock.mockReturnValue(
        dockWith({ queue: Array.from({ length: len }, (_, i) => ({ linkId: i + 1, videoId: 'x', title: 't' })) }),
      );
      const actions = readActions();
      expect(actions.kind).toBe('youtube');
      // The dock's handlers always exist: Previous restarts when there is
      // no usable queue, Next at the end is a guarded no-op the UI greys
      // out — a vanished button cannot say any of that.
      expect(actions.next).not.toBeNull();
      expect(actions.previous).not.toBeNull();
    }
  });
});
