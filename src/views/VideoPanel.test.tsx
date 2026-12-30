// @vitest-environment jsdom
/**
 * Component tests for the Video panel. The bridge, the playback context
 * and the YouTube controller are mocked: the controller has its own suite,
 * and the real IFrame API is never loaded here.
 */
import { act, cleanup, fireEvent, render as rtlRender, screen, waitFor } from '@testing-library/react';
import { useEffect, useRef } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { VideoDockProvider, useVideoDock, type VideoDockApi } from './VideoDock';
import { VideoPanel, type VideoSelection } from './VideoPanel';
import { videoSessionPrefs } from './videoControls';
import { videoTabStore } from './videoTabs';
import { youtubeErrorMessage } from './youtubeHelpers';

const mocks = vi.hoisted(() => ({
  linkVideoId: vi.fn(),
  linkOpenExternal: vi.fn(),
  videoPlayEvent: vi.fn(() => Promise.resolve()),
  pauseLocal: vi.fn(),
  loadIframeApi: vi.fn(),
  attachYouTubePlayer: vi.fn(),
  createRealPlayer: vi.fn(),
  videoGate: { register: vi.fn(), clear: vi.fn(), pauseActive: vi.fn() },
  linkList: vi.fn(),
  videoPlaylistList: vi.fn(),
  videoPlaylistCreate: vi.fn(),
  videoPlaylistDelete: vi.fn(),
  videoPlaylistAddLink: vi.fn(),
  videoPlaylistMoveEntry: vi.fn(),
  videoPlaylistRemoveEntry: vi.fn(),
  videoRecentlyPlayed: vi.fn(() => Promise.resolve([])),
  linksAddBulk: vi.fn(),
  videoChooseFile: vi.fn(),
  videoAdd: vi.fn(),
  videoList: vi.fn(),
  videoOpenExternal: vi.fn(),
  openYoutubePlaylist: vi.fn(),
}));

vi.mock('../bridge', () => mocks);
vi.mock('../playback/PlaybackProvider', () => ({
  usePlayback: () => ({ actions: { pause: mocks.pauseLocal } }),
}));
vi.mock('./youtubeController', () => ({
  attachYouTubePlayer: mocks.attachYouTubePlayer,
  createRealPlayer: mocks.createRealPlayer,
  loadIframeApi: mocks.loadIframeApi,
  videoGate: mocks.videoGate,
}));

const SEL = { linkId: 42, title: 'Test video' };

/** What the panel hands to attachYouTubePlayer, for firing its callbacks. */
interface AttachCapture {
  onReady?: () => void;
  onStateChange?: (state: number) => void;
  onError?: (code: number) => void;
}

function fakePlayer() {
  return {
    playVideo: vi.fn(),
    pauseVideo: vi.fn(),
    destroy: vi.fn(),
    getDuration: vi.fn((): number => 0),
    getCurrentTime: vi.fn((): number => 0),
    setVolume: vi.fn(),
    mute: vi.fn(),
    unMute: vi.fn(),
    isMuted: vi.fn((): boolean => false),
    seekTo: vi.fn(),
    setPlaybackRate: vi.fn(),
    getAvailablePlaybackRates: vi.fn((): number[] => [1]),
    loadVideoById: vi.fn(),
    getPlayerState: vi.fn((): number => 1),
    getVideoData: vi.fn((): { video_id: string } => ({ video_id: '' })),
  };
}

/** Let the effects' promise chains settle inside act(). */
async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
}

let attachOptions: AttachCapture[];

/** Every render wraps the panel in the persistent dock provider. */
/** Simulates App's onPlayHere: the FIRST selection is handed to the dock
 *  (the panel itself no longer replays it on remount — Bug-1 fix). */
function PanelHarness({
  selection,
  children,
}: {
  selection: VideoSelection | null;
  children?: React.ReactNode;
}) {
  const dock = useVideoDock();
  const played = useRef(false);
  useEffect(() => {
    if (selection !== null && !played.current) {
      played.current = true;
      dock.play(selection);
    }
  }, [selection, dock]);
  return <>{children}</>;
}

function render(
  ui: React.ReactElement,
  selection: VideoSelection | null = null,
): ReturnType<typeof rtlRender> {
  return rtlRender(
    <VideoDockProvider>
      <PanelHarness selection={selection}>{ui}</PanelHarness>
    </VideoDockProvider>,
  );
}

beforeEach(() => {
  vi.resetAllMocks();
  attachOptions = [];
  mocks.linkVideoId.mockResolvedValue('oAVhUAaVCVQ');
  mocks.loadIframeApi.mockResolvedValue(undefined);
  mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
    attachOptions.push(options);
    return fakePlayer();
  });
  // The panel embeds the playlist manager and the own-videos block; both
  // fetch on mount.
  mocks.videoPlaylistList.mockResolvedValue([]);
  mocks.videoPlaylistCreate.mockResolvedValue({ id: 9, name: 'x', date_added: 1, entries: [] });
  mocks.videoPlaylistDelete.mockResolvedValue(undefined);
  mocks.videoPlaylistAddLink.mockResolvedValue(undefined);
  mocks.videoPlaylistMoveEntry.mockResolvedValue(undefined);
  mocks.videoPlaylistRemoveEntry.mockResolvedValue(undefined);
  mocks.linkList.mockResolvedValue([]);
  mocks.videoList.mockResolvedValue([]);
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe('VideoPanel loading watchdog', () => {
  it('gives up on a silent player after 20 s instead of loading forever', async () => {
    vi.useFakeTimers();
    render(<VideoPanel selection={SEL} onClose={() => {}} />, SEL);
    await flush();
    expect(screen.getByText('Loading the YouTube player…')).toBeTruthy();
    // The owner-pinned limit: 20 s, deliberately not a tunable.
    act(() => {
      vi.advanceTimersByTime(20_000);
    });
    expect(screen.queryByText('Loading the YouTube player…')).toBeNull();
    expect(screen.getByText(/did not respond/)).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Open on YouTube' })).toBeTruthy();
  });

  it('stops the watchdog when the player signals ready in time', async () => {
    vi.useFakeTimers();
    render(<VideoPanel selection={SEL} onClose={() => {}} />, SEL);
    await flush();
    act(() => {
      vi.advanceTimersByTime(19_000);
    });
    act(() => {
      attachOptions[0]!.onReady?.();
    });
    act(() => {
      vi.advanceTimersByTime(5_000);
    });
    expect(screen.queryByText(/did not respond/)).toBeNull();
    expect(screen.getByRole('button', { name: 'Play' })).toBeTruthy();
  });
});

describe('VideoPanel render states', () => {
  it('explains itself when nothing is selected, but the tabs always render', () => {
    render(<VideoPanel selection={null} onClose={() => {}} />);
    expect(screen.getByTestId('video-empty')).toBeTruthy();
    // The tabs are ALWAYS present — a playlist can be created
    // before any link is chosen.
    expect(screen.getByRole('tab', { name: 'Player' })).toBeTruthy();
    expect(screen.getByRole('tab', { name: 'Playlists' })).toBeTruthy();
    expect(screen.getByRole('tab', { name: 'Own videos' })).toBeTruthy();
  });

  it('Playlists tab works with no selection', async () => {
    render(<VideoPanel selection={null} onClose={() => {}} />, null);
    fireEvent.click(screen.getByRole('tab', { name: 'Playlists' }));
    // The manager renders its creation form without any chosen link.
    await screen.findByLabelText('New playlist name');
    fireEvent.change(screen.getByLabelText('New playlist name'), {
      target: { value: 'No-selection list' },
    });
    fireEvent.click(screen.getByText('Create list'));
    await waitFor(() =>
      expect(mocks.videoPlaylistCreate).toHaveBeenCalledWith('No-selection list'),
    );
  });

  it('shows the loading state while the player pipeline is pending', async () => {
    mocks.loadIframeApi.mockReturnValue(new Promise(() => {}));
    render(<VideoPanel selection={SEL} onClose={() => {}} />, SEL);
    expect(await screen.findByText('Loading the YouTube player…')).toBeTruthy();
    // The control stays in place but does nothing until the player is ready.
    expect(screen.getByRole('button', { name: 'Play' })).toHaveProperty('disabled', true);
  });

  it('translates a reported YouTube error and offers the fallback', async () => {
    render(<VideoPanel selection={SEL} onClose={() => {}} />, SEL);
    await flush();
    act(() => {
      attachOptions[0]!.onError?.(101);
    });
    expect(screen.getByText(youtubeErrorMessage(101))).toBeTruthy();
    expect(screen.getByText('YouTube reported 101.')).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Open on YouTube' })).toBeTruthy();
    // A reported error keeps the custom control out of the way.
    expect(screen.getByRole('button', { name: 'Play' })).toHaveProperty('disabled', true);
  });

  it('opens the video on YouTube from the fallback button', async () => {
    mocks.linkOpenExternal.mockResolvedValue(undefined);
    render(<VideoPanel selection={SEL} onClose={() => {}} />, SEL);
    await flush();
    act(() => {
      attachOptions[0]!.onError?.(101);
    });
    fireEvent.click(screen.getByRole('button', { name: 'Open on YouTube' }));
    expect(mocks.linkOpenExternal).toHaveBeenCalledWith(42);
  });

  it('keeps the player alive when the Video view unmounts; closing destroys it', async () => {
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    let dock: VideoDockApi | null = null;
    function Harness({ show }: { show: boolean }) {
      function Probe() {
        dock = useVideoDock();
        return null;
      }
      // Simulates App's onPlayHere: play fired ONCE when the view first
      // appeared; the later show/hide is pure navigation (no replay).
      const played = useRef(false);
      useEffect(() => {
        if (show && !played.current) {
          played.current = true;
          dock?.play(SEL);
        }
      }, [show]);
      return (
        <VideoDockProvider>
          <Probe />
          {show ? <VideoPanel selection={SEL} onClose={() => {}} /> : null}
        </VideoDockProvider>
      );
    }
    const view = rtlRender(<Harness show />);
    await flush();
    await flush();
    expect(mocks.videoGate.register).toHaveBeenCalledTimes(1);
    // Navigating away (the Video view unmounts) docks the player — it
    // keeps running; nothing is destroyed or released.
    view.rerender(<Harness show={false} />);
    expect(player.destroy).not.toHaveBeenCalled();
    expect(mocks.videoGate.clear).not.toHaveBeenCalled();
    expect((dock as VideoDockApi | null)?.isMini).toBe(true);
    // Closing — here or on the dock itself — stops playback for good.
    act(() => {
      dock?.close();
    });
    await flush();
    expect(player.destroy).toHaveBeenCalledTimes(1);
    expect(mocks.videoGate.clear).toHaveBeenCalledTimes(1);
  });
});

describe('VideoPanel own controls (V1)', () => {
  const BASE = { volume: 100, muted: false, loop: { kind: 'off' } as const, rate: 1 };

  /** A player stub with the ready-time reads a test cares about. */
  function readyPlayer(overrides: { duration?: number; rates?: number[] } = {}) {
    const player = fakePlayer();
    player.getDuration.mockReturnValue(overrides.duration ?? 0);
    player.getAvailablePlaybackRates.mockReturnValue(overrides.rates ?? [1]);
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    return player;
  }

  /** Render, resolve the id, attach, and fire onReady. */
  async function renderReady(overrides: { duration?: number; rates?: number[] } = {}) {
    const player = readyPlayer(overrides);
    render(<VideoPanel selection={SEL} onClose={() => {}} />, SEL);
    await flush();
    act(() => {
      attachOptions[0]!.onReady?.();
    });
    await flush();
    return player;
  }

  beforeEach(() => {
    videoSessionPrefs.save(BASE);
  });

  it('applies remembered volume, mute, loop and speed when ready', async () => {
    videoSessionPrefs.save({ volume: 40, muted: true, loop: { kind: 'video', count: 'forever' }, rate: 1.5 });
    const player = await renderReady({ rates: [0.5, 1, 1.5, 2] });
    expect(player.setVolume).toHaveBeenCalledWith(40);
    expect(player.mute).toHaveBeenCalled();
    expect(player.setPlaybackRate).toHaveBeenCalledWith(1.5);
    expect(screen.getByRole('combobox', { name: 'Repeat: this video' })).toBeTruthy();
    expect((screen.getByLabelText('Playback speed') as HTMLSelectElement).value).toBe('1.5');
  });

  it('changes the volume through the player and remembers it', async () => {
    const player = await renderReady();
    fireEvent.change(screen.getByLabelText('Video volume'), { target: { value: '42' } });
    expect(player.setVolume).toHaveBeenLastCalledWith(42);
    expect(videoSessionPrefs.load()?.volume).toBe(42);
    expect(screen.getByLabelText('Video volume')).toHaveProperty('value', '42');
  });

  it('mutes and unmutes through the player and remembers it', async () => {
    const player = await renderReady();
    fireEvent.click(screen.getByRole('button', { name: 'Mute video' }));
    expect(player.mute).toHaveBeenCalled();
    expect(videoSessionPrefs.load()?.muted).toBe(true);
    fireEvent.click(screen.getByRole('button', { name: 'Unmute video' }));
    expect(player.unMute).toHaveBeenCalled();
    expect(videoSessionPrefs.load()?.muted).toBe(false);
  });

  it('shows elapsed/total and seeks with the position bar', async () => {
    const player = await renderReady({ duration: 246 });
    expect(screen.getByTestId('video-time').textContent).toBe('0:00 / 4:06');
    fireEvent.change(screen.getByLabelText('Video position'), { target: { value: '30' } });
    expect(player.seekTo).toHaveBeenCalledWith(30, true);
    expect(screen.getByTestId('video-time').textContent).toBe('0:30 / 4:06');
  });

  it('cycles loop modes and restarts the video on ended while looping', async () => {
    const player = await renderReady({ duration: 246 });
    // The control is now a menu whose accessible name is the current
    // state; clicking it cycles (off → x1 → x2 → ... → off).
    const loopControl = () => screen.getByRole('combobox', { name: /^(Loop|Repeat)/ });
    expect(loopControl()).toBeTruthy();
    expect((screen.getByRole('option', { name: 'Repeat: off' }) as HTMLOptionElement).selected).toBe(true);
    fireEvent.change(loopControl(), { target: { value: 'video:1' } }); // off → x1
    expect((screen.getByRole('option', { name: /This video x1/ }) as HTMLOptionElement).selected).toBe(true);
    act(() => {
      attachOptions[0]!.onStateChange?.(0); // ENDED
    });
    expect(player.seekTo).toHaveBeenCalledWith(0, true);
    expect(player.playVideo).toHaveBeenCalled();
    fireEvent.change(loopControl(), { target: { value: 'video:2' } }); // x1 → x2
    expect((screen.getByRole('option', { name: /This video x2/ }) as HTMLOptionElement).selected).toBe(true);
    act(() => {
      attachOptions[0]!.onStateChange?.(0); // still restarts
    });
    expect(player.seekTo).toHaveBeenCalledTimes(2);
    // Cycle the remaining five steps back to off (x2 → x3 → x5 → forever
    // → whole list → off).
    for (const value of ['video:3', 'video:5', 'video:forever', 'list', 'off']) {
      fireEvent.change(loopControl(), { target: { value } });
    }
    expect((screen.getByRole('option', { name: 'Repeat: off' }) as HTMLOptionElement).selected).toBe(true);
    const before = player.seekTo.mock.calls.length;
    act(() => {
      attachOptions[0]!.onStateChange?.(0);
    });
    expect(player.seekTo.mock.calls.length).toBe(before);
  });

  it('offers only the player’s reported rates inside 0.5x–2x', async () => {
    const player = await renderReady({ rates: [0.25, 0.5, 0.75, 1, 1.5, 2, 4] });
    const speed = screen.getByLabelText('Playback speed') as HTMLSelectElement;
    expect([...speed.options].map((option) => option.value)).toEqual([
      '0.5',
      '0.75',
      '1',
      '1.5',
      '2',
    ]);
    fireEvent.change(speed, { target: { value: '1.5' } });
    expect(player.setPlaybackRate).toHaveBeenLastCalledWith(1.5);
  });
});

describe('UpNext with duplicate links', () => {
  it('gives duplicates unique keys and jumps to the clicked index', async () => {
    const consoleErrors: string[] = [];
    const errorSpy = vi
      .spyOn(console, 'error')
      .mockImplementation((...args: unknown[]) => {
        consoleErrors.push(args.map(String).join(' '));
      });
    try {
      const player = fakePlayer();
      mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
        attachOptions.push(options);
        return player;
      });
      mocks.linkVideoId.mockImplementation((linkId: number) =>
        linkId === 42
          ? Promise.resolve('oAVhUAaVCVQ')
          : Promise.resolve('bXgP8z1KgQw'),
      );
      // Earlier tests in this file switch tabs (the session-scoped store
      // is read once at mount): back to the player tab, where Up next
      // lives, BEFORE the panel renders.
      videoTabStore.save('player');
      let dock: VideoDockApi | null = null;
      function Harness() {
        function Probe() {
          dock = useVideoDock();
          return null;
        }
        return (
          <VideoDockProvider>
            <Probe />
            <VideoPanel selection={SEL} onClose={() => {}} />
          </VideoDockProvider>
        );
      }
      const view = rtlRender(<Harness />);
      await flush();
      await flush();
      const dup = { linkId: 43, videoId: 'bXgP8z1KgQw', title: 'DUP' };
      act(() => {
        dock?.playList(
          [
            { linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'A' },
            dup,
            { ...dup },
          ],
          0,
        );
      });
      await flush();
      const rows = Array.from(
        view.container.querySelectorAll('[data-testid="up-next"] button'),
      );
      expect(rows.length).toBe(2); // the two DUP entries
      act(() => {
        (rows[1] as HTMLButtonElement).click();
      });
      await flush();
      // The SECOND duplicate was clicked: the queue must land on index 2,
      // not on the first match of indexOf().
      expect((dock as VideoDockApi | null)?.queueIndex).toBe(2);
      expect(consoleErrors.join('\n')).not.toContain('same key');
    } finally {
      errorSpy.mockRestore();
    }
  });
});

describe('VideoPanel plays the App selection prop (E2E-found regression)', () => {
  it('a rendered panel with a selection loads that video without outside help', async () => {
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    mocks.linkVideoId.mockResolvedValue('oAVhUAaVCVQ');
    videoTabStore.save('player');
    // NO PanelHarness: the panel itself must act on the prop.
    rtlRender(
      <VideoDockProvider>
        <VideoPanel selection={SEL} onClose={() => {}} />
      </VideoDockProvider>,
    );
    await flush();
    await flush();
    expect(mocks.linkVideoId).toHaveBeenCalledWith(SEL.linkId);
  });
});


// B4: the CURRENT queue opens as a temporary YouTube playlist.
describe('Open playlist on YouTube (B4)', () => {
  it('hands the ordered queue ids to the bridge', async () => {
    mocks.openYoutubePlaylist.mockResolvedValue(undefined);
    function QueueHarness({ children }: { children: React.ReactNode }) {
      const dock = useVideoDock();
      const queued = useRef(false);
      useEffect(() => {
        if (queued.current) return;
        queued.current = true;
        dock.playList(
          [
            { linkId: 41, videoId: 'oAVhUAaVCVQ', title: 'A' },
            { linkId: 42, videoId: 'bXgP8z1KgQw', title: 'B' },
          ],
          0,
        );
      }, [dock]);
      return <>{children}</>;
    }
    rtlRender(
      <VideoDockProvider>
        <QueueHarness>
          <VideoPanel selection={null} onClose={() => {}} />
        </QueueHarness>
      </VideoDockProvider>,
    );
    fireEvent.click(await screen.findByLabelText('Open playlist on YouTube'));
    await expect(mocks.openYoutubePlaylist).toHaveBeenCalledWith([
      'oAVhUAaVCVQ',
      'bXgP8z1KgQw',
    ]);
  });
});
