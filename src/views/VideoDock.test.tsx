// @vitest-environment jsdom
/**
 * Component tests for the docked video player (V2). The bridge, the
 * playback context and the YouTube controller are mocked; the real IFrame
 * API is never loaded here.
 */
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { StrictMode, useEffect } from 'react';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { VideoDockProvider, useVideoDock, type VideoDockApi, type VideoSelection } from './VideoDock';
import { videoSessionPrefs } from './videoControls';
import { localVideoResumeGet } from './videoDockHelpers';

const mocks = vi.hoisted(() => ({
  linkVideoId: vi.fn(),
  videoPlayEvent: vi.fn(() => Promise.resolve()),
  linkOpenExternal: vi.fn(),
  pauseLocal: vi.fn(),
  loadIframeApi: vi.fn(),
  attachYouTubePlayer: vi.fn(),
  createRealPlayer: vi.fn(),
  videoGate: { register: vi.fn(), clear: vi.fn(), pauseActive: vi.fn() },
}));

vi.mock('../bridge', () => ({
  linkVideoId: mocks.linkVideoId,
  linkOpenExternal: mocks.linkOpenExternal,
  videoPlayEvent: mocks.videoPlayEvent,
}));
vi.mock('../playback/PlaybackProvider', () => ({
  usePlayback: () => ({ actions: { pause: mocks.pauseLocal } }),
}));
vi.mock('./youtubeController', () => ({
  attachYouTubePlayer: mocks.attachYouTubePlayer,
  createRealPlayer: mocks.createRealPlayer,
  loadIframeApi: mocks.loadIframeApi,
  videoGate: mocks.videoGate,
}));

const SEL: VideoSelection = { linkId: 42, title: 'Test video' };
const SEL2: VideoSelection = { linkId: 43, title: 'Second video' };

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
    cueVideoById: vi.fn(),
    loadVideoById: vi.fn(),
    getPlayerState: vi.fn((): number => 1),
    getVideoData: vi.fn((): { video_id: string } => ({ video_id: '' })),
  };
}

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
}

let attachOptions: AttachCapture[];

beforeEach(() => {
  vi.resetAllMocks();
  attachOptions = [];
  // The session-prefs store is module-global: reset it so a previous
  // test's loop mode cannot leak into the next provider's ready effect.
  videoSessionPrefs.save({ volume: 100, muted: false, loop: { kind: 'off' }, rate: 1 });
  mocks.linkVideoId.mockResolvedValue('oAVhUAaVCVQ');
  mocks.loadIframeApi.mockResolvedValue(undefined);
  mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
    attachOptions.push(options);
    return fakePlayer();
  });
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

/** Renders the provider with a probe that hands the dock API to the test. */
function renderDock(): { dock: VideoDockApi } {
  let captured: VideoDockApi | null = null;
  function Probe() {
    captured = useVideoDock();
    return null;
  }
  render(<VideoDockProvider><Probe /></VideoDockProvider>);
  return {
    get dock(): VideoDockApi {
      if (captured === null) throw new Error('the probe did not render');
      return captured;
    },
  };
}

async function playAndReady(
  dock: VideoDockApi,
  selection: VideoSelection,
  player: ReturnType<typeof fakePlayer>,
): Promise<void> {
  act(() => {
    dock.play(selection);
  });
  await flush();
  await flush();
  act(() => {
    attachOptions[attachOptions.length - 1]!.onReady?.();
  });
  await flush();
  void player;
}

describe('VideoDock player lifecycle (V2)', () => {
  it('cues a second video into the same player instead of recreating it', async () => {
    mocks.linkVideoId
      .mockResolvedValueOnce('oAVhUAaVCVQ')
      .mockResolvedValue('bXgP8z1KgQw');
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.play(SEL2);
    });
    await flush();
    await flush();
    expect(mocks.attachYouTubePlayer).toHaveBeenCalledTimes(1);
    expect(player.destroy).not.toHaveBeenCalled();
    expect(player.cueVideoById).toHaveBeenCalledWith('bXgP8z1KgQw');
  });

  it('dock and undock never destroy or re-attach the player', async () => {
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.setMode('mini');
    });
    act(() => {
      view.dock.setMode('full');
    });
    expect(mocks.attachYouTubePlayer).toHaveBeenCalledTimes(1);
    expect(player.destroy).not.toHaveBeenCalled();
  });

  it('closing destroys the player, releases the gate and clears state', async () => {
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    expect(mocks.videoGate.register).toHaveBeenCalledTimes(1);
    act(() => {
      view.dock.close();
    });
    await flush();
    expect(player.destroy).toHaveBeenCalledTimes(1);
    expect(mocks.videoGate.clear).toHaveBeenCalledTimes(1);
    expect(view.dock.ready).toBe(false);
    expect(view.dock.selection).toBeNull();
    // Playing again creates a fresh player through the full pipeline.
    await playAndReady(view.dock, SEL, player);
    expect(mocks.attachYouTubePlayer).toHaveBeenCalledTimes(2);
  });

  it('replaying the same video neither destroys nor re-cues the player', async () => {
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.play({ ...SEL });
    });
    await flush();
    expect(mocks.attachYouTubePlayer).toHaveBeenCalledTimes(1);
    expect(player.cueVideoById).not.toHaveBeenCalled();
    expect(view.dock.ready).toBe(true);
  });

  it('replaying the same link keeps the queued list intact (remount regression)', async () => {
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.playList(
        [
          { linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'A' },
          { linkId: 43, videoId: 'bXgP8z1KgQw', title: 'B' },
        ],
        0,
      );
    });
    await flush();
    expect(view.dock.queue.length).toBe(2);
    // The VideoPanel remount effect calls play(selection) with the SAME
    // link — the queue and index must survive it.
    act(() => {
      view.dock.play(SEL);
    });
    await flush();
    expect(view.dock.queue.length).toBe(2);
    expect(view.dock.queueIndex).toBe(0);
    expect(view.dock.selection).toEqual({ linkId: 42, title: 'A' });
    expect(player.cueVideoById).not.toHaveBeenCalled();
    expect(player.loadVideoById).not.toHaveBeenCalled();
  });

  it('docks automatically when the Video view unmounts its slot', () => {
    const view = renderDock();
    const node = document.createElement('div');
    act(() => {
      view.dock.registerSlot(node);
    });
    expect(view.dock.isMini).toBe(false);
    act(() => {
      view.dock.registerSlot(null);
    });
    expect(view.dock.isMini).toBe(true);
  });

  it('keeps loop behaviour working after the Video view unmounts', async () => {
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.cycleLoop(); // off → this-video x1 (restart on ended)
    });
    const node = document.createElement('div');
    act(() => {
      view.dock.registerSlot(node);
    });
    act(() => {
      view.dock.registerSlot(null); // the user navigated away
    });
    act(() => {
      attachOptions[attachOptions.length - 1]!.onStateChange?.(0); // ENDED
    });
    expect(player.seekTo).toHaveBeenCalledWith(0, true);
    expect(player.playVideo).toHaveBeenCalled();
  });

  it('loop off advances mid-list and stops at the last entry', async () => {
    // The monotonic load token reads performance.now() — fake it so the
    // rapid-press window can be crossed with advanceTimersByTime.
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.playList(
        [
          { linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'A' },
          { linkId: 43, videoId: 'bXgP8z1KgQw', title: 'B' },
        ],
        0,
      );
    });
    await flush();
    // Loop OFF, first entry: ended → advance to B.
    act(() => {
      attachOptions[attachOptions.length - 1]!.onStateChange?.(0); // ENDED
    });
    expect(player.loadVideoById).toHaveBeenCalledWith('bXgP8z1KgQw');
    expect(view.dock.queueIndex).toBe(1);
    // Past the rapid-press window, then loop LIST: ended at the last
    // entry → wrap to A.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(700);
    });
    for (let i = 0; i < 6; i += 1) {
      act(() => {
        view.dock.cycleLoop(); // off → x1 → x2 → x3 → x5 → forever → whole list
      });
    }
    act(() => {
      attachOptions[attachOptions.length - 1]!.onStateChange?.(0); // ENDED
    });
    expect(player.loadVideoById).toHaveBeenCalledWith('oAVhUAaVCVQ');
    expect(view.dock.queueIndex).toBe(0);
  });

  it('loop-one restart survives the end-screen state', async () => {
    vi.useFakeTimers();
    const player = fakePlayer();
    // Stuck on the end screen: getPlayerState stays 0 after the first
    // restart attempt, so the safety net must retry once.
    player.getPlayerState.mockReturnValue(0);
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    act(() => {
      view.dock.play(SEL);
    });
    await flush();
    await flush();
    act(() => {
      view.dock.cycleLoop(); // off → this-video x1 (restart on ended)
    });
    const attemptsBefore = player.playVideo.mock.calls.length;
    act(() => {
      attachOptions[attachOptions.length - 1]!.onStateChange?.(0); // ENDED
    });
    expect(player.seekTo).toHaveBeenCalledWith(0, true);
    expect(player.playVideo.mock.calls.length).toBe(attemptsBefore + 1);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(2_000);
    });
    expect(player.playVideo.mock.calls.length).toBe(attemptsBefore + 2);
    vi.useRealTimers();
  });

  it('loop-list wraps back to the first entry', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    for (let i = 0; i < 6; i += 1) {
      act(() => {
        view.dock.cycleLoop(); // off → x1 → x2 → x3 → x5 → forever → whole list
      });
    }
    act(() => {
      view.dock.playList(
        [
          { linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'A' },
          { linkId: 43, videoId: 'bXgP8z1KgQw', title: 'B' },
        ],
        1,
      );
    });
    await flush();
    await pastGuard(); // the fresh load tags itself; a stale ENDED is ignored
    act(() => {
      attachOptions[attachOptions.length - 1]!.onStateChange?.(0); // ENDED
    });
    expect(player.loadVideoById).toHaveBeenCalledWith('oAVhUAaVCVQ');
    expect(view.dock.queueIndex).toBe(0);
  });

  it('next and previous move through the list; rapid presses are guarded', async () => {
    vi.useFakeTimers();
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.playList(
        [
          { linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'A' },
          { linkId: 43, videoId: 'bXgP8z1KgQw', title: 'B' },
        ],
        0,
      );
    });
    await flush();
    act(() => {
      view.dock.queueNext();
    });
    expect(player.loadVideoById).toHaveBeenCalledWith('bXgP8z1KgQw');
    expect(view.dock.queueIndex).toBe(1);
    // A previous pressed within the rapid-press window is ignored —
    // the B entry keeps playing.
    act(() => {
      view.dock.queuePrevious();
    });
    expect(player.loadVideoById).toHaveBeenLastCalledWith('bXgP8z1KgQw');
    expect(view.dock.queueIndex).toBe(1);
    // Past the window, previous goes back to entry A (position 0 → no
    // restart; direct load).
    await act(async () => {
      await vi.advanceTimersByTimeAsync(700);
    });
    act(() => {
      view.dock.queuePrevious();
    });
    expect(player.loadVideoById).toHaveBeenLastCalledWith('oAVhUAaVCVQ');
    expect(view.dock.queueIndex).toBe(0);
    vi.useRealTimers();
  });

  it('shuffle picks a different entry when the list is longer than one', async () => {
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    // Shuffle reshapes the order under loop-list (loop off stops on ended).
    act(() => {
      view.dock.setShuffle(true);
    });
    for (let i = 0; i < 6; i += 1) {
      act(() => {
        view.dock.cycleLoop(); // off → x1 → x2 → x3 → x5 → forever → whole list
      });
    }
    act(() => {
      view.dock.playList(
        [
          { linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'A' },
          { linkId: 43, videoId: 'bXgP8z1KgQw', title: 'B' },
        ],
        0,
      );
    });
    await flush();
    act(() => {
      attachOptions[attachOptions.length - 1]!.onStateChange?.(0); // ENDED
    });
    // Two entries: shuffle must land on the only other one.
    expect(player.loadVideoById).toHaveBeenCalledWith('bXgP8z1KgQw');
    expect(view.dock.queueIndex).toBe(1);
  });

  it('ignores stale ticks after a load until the video data matches', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    // Faithful bridge model: every link resolves to ITS OWN validated id
    // (the shared default mock returns the first link's id for all links,
    // which would make the post-skip selection effect load the old video).
    mocks.linkVideoId.mockImplementation((linkId: number) =>
      linkId === 42
        ? Promise.resolve('oAVhUAaVCVQ')
        : Promise.resolve('bXgP8z1KgQw'),
    );
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.playList(
        [
          { linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'A' },
          { linkId: 43, videoId: 'bXgP8z1KgQw', title: 'B' },
        ],
        0,
      );
    });
    await flush();
    // Let the rapid-press guard window (600 ms) pass so the skip loads.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(700);
    });
    // Skip to B: right after the load the fake player still reports the
    // OLD video's identity, time and duration (real widget behaviour for
    // a few hundred ms).
    act(() => {
      view.dock.queueNext();
    });
    player.getVideoData.mockReturnValue({ video_id: 'oAVhUAaVCVQ' });
    player.getCurrentTime.mockReturnValue(18);
    player.getDuration.mockReturnValue(20);
    // The 500 ms poller ticks twice inside the stale window.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
    expect(view.dock.position).toBe(0);
    expect(view.dock.duration).toBe(0);
    // A seek during the stale window is ignored.
    act(() => {
      view.dock.seekToPosition(12);
    });
    expect(player.seekTo).not.toHaveBeenCalled();
    // Once the fake reports the NEW video's data, ticks flow again. A full
    // 2 s advance guarantees a tick lands past the 1.5 s stale window no
    // matter how the 500 ms poller is phased against the load.
    player.getVideoData.mockReturnValue({ video_id: 'bXgP8z1KgQw' });
    player.getCurrentTime.mockReturnValue(2);
    player.getDuration.mockReturnValue(15);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(2_000);
    });
    expect(view.dock.position).toBe(2);
    expect(view.dock.duration).toBe(15);
  });

  it('a directly chosen link drops the queue', async () => {
    mocks.linkVideoId
      .mockResolvedValueOnce('oAVhUAaVCVQ')
      .mockResolvedValue('bXgP8z1KgQw');
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.playList(
        [
          { linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'A' },
          { linkId: 43, videoId: 'bXgP8z1KgQw', title: 'B' },
        ],
        0,
      );
    });
    await flush();
    expect(view.dock.queue.length).toBe(2);
    act(() => {
      view.dock.play(SEL2);
    });
    await flush();
    expect(view.dock.queue.length).toBe(0);
    expect(view.dock.queueIndex).toBe(-1);
  });

  it('play() with a context queues the visible list starting at the clicked item', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    // "Play here" on the second visible row: the WHOLE visible list in its
    // current order becomes the queue, starting at the clicked item. A
    // live player loads AND plays the entry immediately.
    act(() => {
      view.dock.play(
        { linkId: 43, title: 'B' },
        {
          entries: [
            { linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'A' },
            { linkId: 43, videoId: 'bXgP8z1KgQw', title: 'B' },
            { linkId: 44, videoId: 'cXhP8z1KgQx', title: 'C' },
          ],
          startIndex: 1,
        },
      );
    });
    await flush();
    expect(view.dock.queue.length).toBe(3);
    expect(view.dock.queueIndex).toBe(1);
    expect(player.loadVideoById).toHaveBeenLastCalledWith('bXgP8z1KgQw');
    // Next walks the captured order (B -> C), never a re-sorted list.
    await pastGuard();
    act(() => {
      view.dock.queueNext();
    });
    await flush();
    expect(view.dock.queueIndex).toBe(2);
    // Blank entries never enter the captured context.
    act(() => {
      view.dock.play(
        { linkId: 42, title: 'A' },
        {
          entries: [
            { linkId: 42, videoId: '', title: 'blank' },
            { linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'A' },
          ],
          startIndex: 0,
        },
      );
    });
    await flush();
    expect(view.dock.queue.length).toBe(1);
  });

  it('close() clears the queue, queue index and position/duration', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.playList(
        [
          { linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'A' },
          { linkId: 43, videoId: 'bXgP8z1KgQw', title: 'B' },
        ],
        1,
      );
    });
    await flush();
    player.getDuration.mockReturnValue(20);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(600);
    });
    expect(view.dock.queue.length).toBe(2);
    expect(view.dock.queueIndex).toBe(1);
    // Close everything.
    act(() => {
      view.dock.close();
    });
    await flush();
    expect(view.dock.queue.length).toBe(0);
    expect(view.dock.queueIndex).toBe(-1);
    expect(view.dock.position).toBe(0);
    expect(view.dock.duration).toBe(0);
  });

  it('mini dock shifts left of an open queue drawer', async () => {
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    let captured: VideoDockApi | null = null;
    function Probe() {
      captured = useVideoDock();
      return null;
    }
    render(
      <VideoDockProvider queueDrawerOpen>
        <Probe />
      </VideoDockProvider>,
    );
    const view = {
      get dock(): VideoDockApi {
        if (captured === null) throw new Error('the probe did not render');
        return captured;
      },
    };
    await playAndReady(view.dock, SEL, player);
    const host = document.querySelector(
      '[data-testid="video-dock"]',
    ) as HTMLElement | null;
    expect(host).not.toBeNull();
    // The drawer is min(360px, 90vw) = 360 px at jsdom's 1024 px width;
    // the dock's right margin grows by that so it never covers the drawer.
    expect(host?.style.right).toBe(`${16 + 360}px`);
  });

  // --- Item 7: dock regressions with the real provider + faithful fake ---

  const LIST3 = [
    { linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'A' },
    { linkId: 43, videoId: 'bXgP8z1KgQw', title: 'B' },
    { linkId: 44, videoId: 'cXhP8z1KgQx', title: 'C' },
  ];

  function item7Mocks(): ReturnType<typeof fakePlayer> {
    mocks.linkVideoId.mockImplementation((linkId: number) =>
      linkId === 42
        ? Promise.resolve('oAVhUAaVCVQ')
        : linkId === 43
          ? Promise.resolve('bXgP8z1KgQw')
          : Promise.resolve('cXhP8z1KgQx'),
    );
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    return player;
  }

  async function pastGuard(): Promise<void> {
    await act(async () => {
      await vi.advanceTimersByTimeAsync(700);
    });
  }

  function fireEnded(): void {
    act(() => {
      attachOptions[attachOptions.length - 1]!.onStateChange?.(0);
    });
  }

  it('navigating away and back mid-playlist keeps the queue and the entry', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    const player = item7Mocks();
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.playList(LIST3, 0);
    });
    await flush();
    await pastGuard();
    act(() => {
      view.dock.queueNext(); // onto B
    });
    expect(view.dock.queueIndex).toBe(1);
    // Navigate into the Video view (slot registers), then away again.
    const node = document.createElement('div');
    act(() => {
      view.dock.registerSlot(node);
    });
    expect(view.dock.isMini).toBe(false);
    act(() => {
      view.dock.registerSlot(null);
    });
    expect(view.dock.isMini).toBe(true);
    // The queue and the playing entry survive both directions.
    expect(view.dock.queue.length).toBe(3);
    expect(view.dock.queueIndex).toBe(1);
    expect(view.dock.selection?.title).toBe('B');
  });

  it('five rapid Next presses load only the first skip', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    const player = item7Mocks();
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.playList(LIST3, 0);
    });
    await flush();
    await pastGuard();
    act(() => {
      view.dock.queueNext();
      view.dock.queueNext();
      view.dock.queueNext();
      view.dock.queueNext();
      view.dock.queueNext();
    });
    // The first press loads B; the other four land inside the rapid-press
    // window of that load and are ignored.
    expect(view.dock.queueIndex).toBe(1);
    expect(player.loadVideoById).toHaveBeenCalledTimes(1);
    expect(player.loadVideoById).toHaveBeenCalledWith('bXgP8z1KgQw');
  });

  it('loop off advances through a 3-entry list and stops at the end', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    const player = item7Mocks();
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.playList(LIST3, 0);
    });
    await flush();
    await pastGuard();
    player.getDuration.mockReturnValue(300);
    fireEnded(); // A ends -> B
    expect(view.dock.queueIndex).toBe(1);
    await pastGuard();
    fireEnded(); // B ends -> C
    expect(view.dock.queueIndex).toBe(2);
    await pastGuard();
    fireEnded(); // C ends -> stop
    expect(view.dock.playing).toBe(false);
    expect(view.dock.queueIndex).toBe(2);
    expect(player.loadVideoById).toHaveBeenCalledTimes(2);
  });

  it('loop one restarts the same entry in a 3-entry list', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    const player = item7Mocks();
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.playList(LIST3, 0);
    });
    await flush();
    act(() => {
      view.dock.cycleLoop(); // off -> one
    });
    await pastGuard();
    fireEnded(); // restart, never load
    expect(view.dock.queueIndex).toBe(0);
    expect(player.loadVideoById).not.toHaveBeenCalled();
    expect(player.seekTo).toHaveBeenCalledWith(0, true);
  });

  it('loop list wraps a 3-entry list back to the first entry', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    const player = item7Mocks();
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.playList(LIST3, 0);
    });
    await flush();
    for (let i = 0; i < 6; i += 1) {
      act(() => {
        view.dock.cycleLoop(); // off -> x1 -> x2 -> x3 -> x5 -> forever -> whole list
      });
    }
    await pastGuard();
    fireEnded(); // A -> B
    expect(view.dock.queueIndex).toBe(1);
    await pastGuard();
    fireEnded(); // B -> C
    expect(view.dock.queueIndex).toBe(2);
    await pastGuard();
    fireEnded(); // C -> A (wrap)
    expect(view.dock.queueIndex).toBe(0);
  });

  it('auto-advance with shuffle jumps instead of walking the list', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    const player = item7Mocks();
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.playList(LIST3, 0);
    });
    await flush();
    act(() => {
      view.dock.setShuffle(true);
    });
    const spy = vi.spyOn(Math, 'random').mockReturnValue(0.99);
    await pastGuard();
    fireEnded(); // A ends: shuffle + random 0.99 -> entry 2 (not 1)
    spy.mockRestore();
    expect(view.dock.queueIndex).toBe(2);
    expect(player.loadVideoById).toHaveBeenCalledWith('cXhP8z1KgQx');
  });

  it('seeking then pressing Next resets the position on the new entry', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    const player = item7Mocks();
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.playList(LIST3, 0);
    });
    await flush();
    player.getDuration.mockReturnValue(300);
    await pastGuard();
    act(() => {
      view.dock.seekToPosition(120);
    });
    expect(view.dock.position).toBe(120);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(700); // past the rapid-press guard
    });
    act(() => {
      view.dock.queueNext();
    });
    expect(view.dock.queueIndex).toBe(1);
    expect(view.dock.position).toBe(0);
    expect(player.loadVideoById).toHaveBeenCalledWith('bXgP8z1KgQw');
  });
});

describe('mini-dock drag and drawer reserve ', () => {
  async function miniDockWithDrawer(queueDrawerOpen: boolean) {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    mocks.linkVideoId.mockImplementation((linkId: number) =>
      linkId === 42 ? Promise.resolve('oAVhUAaVCVQ') : Promise.resolve('bXgP8z1KgQw'),
    );
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    let captured: VideoDockApi | null = null;
    function Probe() {
      captured = useVideoDock();
      return null;
    }
    const view = render(
      <VideoDockProvider queueDrawerOpen={queueDrawerOpen}>
        <Probe />
      </VideoDockProvider>,
    );
    const api = {
      get dock(): VideoDockApi {
        if (captured === null) throw new Error('the probe did not render');
        return captured;
      },
      rerender(open: boolean) {
        view.rerender(
          <VideoDockProvider queueDrawerOpen={open}>
            <Probe />
          </VideoDockProvider>,
        );
      },
    };
    await playAndReady(api.dock, SEL, player);
    return api;
  }

  function dragFarRight(): void {
    const host = document.querySelector(
      '[data-testid="video-dock-host"]',
    ) as HTMLElement;
    host.setPointerCapture = () => undefined;
    host.releasePointerCapture = () => undefined;
    fireEvent.pointerDown(host, { clientX: 900, clientY: 500, pointerId: 1, button: 0 });
    fireEvent.pointerMove(host, { clientX: 2900, clientY: 600, pointerId: 1 });
  }

  it('a drag after the drawer opened clamps left of the drawer (stale closure)', async () => {
    const api = await miniDockWithDrawer(false);
    act(() => {
      api.rerender(true); // the drawer opens while the dock is idle
    });
    dragFarRight();
    const host = document.querySelector(
      '[data-testid="video-dock"]',
    ) as HTMLElement;
    // maxX with reserve: 1024 - 360 - 16 - 320 = 328. A stale reserve of
    // 0 would allow left up to 864 - over the drawer.
    expect(host.style.left).toBe('328px');
  });

  it('shrinking the window shrinks the reserved right margin reactively', async () => {
    await miniDockWithDrawer(true);
    const before = document.querySelector('[data-testid="video-dock"]') as HTMLElement;
    expect(before.style.right).toBe('376px'); // 16 + min(360, 0.9*1024)
    Object.defineProperty(window, 'innerWidth', { value: 380, configurable: true, writable: true });
    act(() => {
      window.dispatchEvent(new Event('resize'));
    });
    const after = document.querySelector('[data-testid="video-dock"]') as HTMLElement;
    // Below 400 px width the 90vw term takes over the 360 cap:
    // 16 + floor(0.9*380) = 16 + 342 = 358.
    expect(after.style.right).toBe('358px');
    Object.defineProperty(window, 'innerWidth', { value: 1024, configurable: true, writable: true });
  });
});

describe('ready watchdog survives videoId changes ', () => {
  it('still reports "did not respond" when the id changes before ready', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    mocks.linkVideoId.mockImplementation((linkId: number) =>
      linkId === 42 ? Promise.resolve('oAVhUAaVCVQ') : Promise.resolve('bXgP8z1KgQw'),
    );
    // The fake player NEVER signals ready.
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    act(() => {
      view.dock.play(SEL);
    });
    await flush();
    // The attach resolved (player exists, cued) but onReady never fired.
    expect(view.dock.ready).toBe(false);
    // Change the video BEFORE the 20 s watchdog elapses.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    act(() => {
      view.dock.play(SEL2);
    });
    await flush();
    // The cue path must re-arm the watchdog: after 20 s of silence from
    // the NEW video the panel must leave "Loading" with the error.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(20_000);
    });
    expect(view.dock.loadFailed).toContain('did not respond');
  });

  it('a never-attached player still reports "did not respond" after an id change', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    mocks.linkVideoId.mockImplementation((linkId: number) =>
      linkId === 42 ? Promise.resolve('oAVhUAaVCVQ') : Promise.resolve('bXgP8z1KgQw'),
    );
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    act(() => {
      view.dock.play(SEL);
    });
    await flush();
    // Change the id while the FIRST attach is still pending (flush only
    // runs microtasks; the attach chain here resolves immediately, so the
    // second play re-cues) — either way the panel must not be stuck.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    act(() => {
      view.dock.play(SEL2);
    });
    await flush();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(20_000);
    });
    expect(view.dock.loadFailed).toContain('did not respond');
  });
});

describe('queue-driven selections skip link re-resolution ', () => {
  it('a slow mismatching resolver cannot clobber the freshly loaded entry', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    // Link 43 resolves LATE to a valid but WRONG id (the queue entry
    // carries the id from the scan snapshot).
    mocks.linkVideoId.mockImplementation((linkId: number) =>
      linkId === 42
        ? Promise.resolve('oAVhUAaVCVQ')
        : new Promise((resolve) => setTimeout(() => resolve('cXhP8z1KgQx'), 1_000)),
    );
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.playList(
        [
          { linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'A' },
          { linkId: 43, videoId: 'bXgP8z1KgQw', title: 'B' },
        ],
        0,
      );
    });
    await flush();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(700);
    });
    act(() => {
      view.dock.queueNext(); // the queue advance loads B directly
    });
    expect(player.loadVideoById).toHaveBeenCalledWith('bXgP8z1KgQw');
    await act(async () => {
      await vi.advanceTimersByTimeAsync(2_000);
    });
    // The late resolver result must NOT be applied over the queue load.
    expect(player.cueVideoById).not.toHaveBeenCalledWith('cXhP8z1KgQx');
    expect(player.loadVideoById).not.toHaveBeenCalledWith('cXhP8z1KgQx');
    expect(view.dock.loadFailed).toBeNull();
  });
});

describe('playing a list with no prior selection (owner live check)', () => {
  it('mounts and plays the first entry without any link resolver round-trip', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    mocks.linkVideoId.mockResolvedValue('oAVhUAaVCVQ');
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    act(() => {
      view.dock.playList(
        [
          { linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'A' },
          { linkId: 43, videoId: 'bXgP8z1KgQw', title: 'B' },
        ],
        0,
      );
    });
    await flush();
    act(() => {
      attachOptions[attachOptions.length - 1]!.onReady?.();
    });
    await flush();
    expect(view.dock.ready).toBe(true);
    expect(view.dock.selection?.title).toBe('A');
    // The queue entry already carries the validated id: the resolver must
    // not be consulted at all.
    expect(mocks.linkVideoId).not.toHaveBeenCalled();
    const frame = document.querySelector('iframe') as HTMLIFrameElement | null;
    expect(frame?.src).toContain('oAVhUAaVCVQ');
  });
});

describe('slot rect sync ', () => {
  it('observes the slot instead of polling every 250 ms', async () => {
    const observed: Element[] = [];
    class FakeResizeObserver {
      observe(el: Element): void {
        observed.push(el);
      }
      disconnect(): void {
        observed.length = 0;
      }
      unobserve(): void {
        /* not used here */
      }
    }
    vi.stubGlobal('ResizeObserver', FakeResizeObserver);
    const intervals: number[] = [];
    const originalSetInterval = window.setInterval.bind(window);
    const spy = vi
      .spyOn(window, 'setInterval')
      .mockImplementation(((cb: TimerHandler, ms?: number) => {
        intervals.push(ms ?? 0);
        return originalSetInterval(cb, 1_000_000);
      }) as typeof window.setInterval);
    try {
      const node = document.createElement('div');
      const view = renderDock();
      act(() => {
        view.dock.registerSlot(node);
      });
      act(() => {
        view.dock.play(SEL);
      });
      await flush();
      // The slot is observed; the 250 ms poll is gone (the 500 ms
      // position poller is the only interval left).
      expect(observed).toContain(node);
      expect(intervals).not.toContain(250);
    } finally {
      spy.mockRestore();
      vi.unstubAllGlobals();
    }
  });
});

describe('playList on a cold dock starts playback after ready', () => {
  it('plays the first entry once the player is ready (Play list = explicit play)', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    mocks.linkVideoId.mockResolvedValue('oAVhUAaVCVQ');
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    // No prior selection: the dock is cold (no live player yet).
    act(() => {
      view.dock.playList(
        [
          { linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'A' },
          { linkId: 43, videoId: 'bXgP8z1KgQw', title: 'B' },
        ],
        0,
      );
    });
    await flush();
    act(() => {
      attachOptions[attachOptions.length - 1]!.onReady?.();
    });
    await flush();
    // "Play list" is an explicit play request: after ready the cued entry
    // must actually start.
    expect(player.playVideo).toHaveBeenCalled();
    // The (mocked) widget reports the resulting state change.
    act(() => {
      attachOptions[attachOptions.length - 1]!.onStateChange?.(1);
    });
    await flush();
    expect(view.dock.playing).toBe(true);
  });
});

describe('failed attach is recoverable (F1: no dead-end error screen)', () => {
  it('Try again re-attaches after a failed load', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    mocks.linkVideoId.mockResolvedValue('oAVhUAaVCVQ');
    const working = fakePlayer();
    let calls = 0;
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      calls += 1;
      return calls === 1 ? null : working;
    });
    const view = renderDock();
    act(() => {
      view.dock.play(SEL);
    });
    await flush();
    // The first attach failed: the panel shows the load-failed state.
    expect(view.dock.loadFailed).toContain('did not load');
    act(() => {
      view.dock.reloadPlayer();
    });
    await flush();
    act(() => {
      attachOptions[attachOptions.length - 1]!.onReady?.();
    });
    await flush();
    expect(view.dock.loadFailed).toBeNull();
    expect(view.dock.ready).toBe(true);
  });
});

describe('attach race: a superseded attempt must not steal the frame element', () => {
  /** Faithful attach mock: the real widget's constructor needs an element
   *  with the given id (a missing element makes it throw, which
   *  attachYouTubePlayer maps to null), and the real destroy() removes the
   *  iframe it adopted (observed live per ADR-004: frame count 2 -> 1). */
  function faithfulAttach(): void {
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      const frame = document.getElementById('youtube-player-frame');
      if (frame === null) return null;
      const player = fakePlayer();
      attachOptions.push(options);
      player.destroy.mockImplementation(() => {
        frame.remove();
      });
      return player;
    });
  }

  it('a videoId change while the attach is in flight still reaches ready', async () => {
    mocks.linkVideoId
      .mockResolvedValueOnce('oAVhUAaVCVQ')
      .mockResolvedValueOnce('bXgP8z1KgQw');
    faithfulAttach();
    // The API script load is held in flight until the test releases it.
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    mocks.loadIframeApi.mockReturnValue(gate);

    const view = renderDock();
    act(() => {
      view.dock.play(SEL);
    });
    await flush();
    // First attach attempt in flight: the frame element exists.
    expect(document.getElementById('youtube-player-frame')).not.toBeNull();

    // The user picks another link before the API finished loading: the
    // lifecycle effect re-runs and re-mounts the frame.
    act(() => {
      view.dock.play(SEL2);
    });
    await flush();
    expect(document.getElementById('youtube-player-frame')).not.toBeNull();

    // The shared script load resolves: both chains run.
    await act(async () => {
      release();
    });
    await flush();
    await flush();

    expect(view.dock.loadFailed).toBeNull();
    // Exactly ONE player construction — the fresh attempt's.
    expect(mocks.attachYouTubePlayer).toHaveBeenCalledTimes(1);
    expect(view.dock.getPlayer()).not.toBeNull();
    // The frame element the live player adopted must still be in the
    // document — the stale attempt's teardown removed it (black frame).
    expect(document.getElementById('youtube-player-frame')).not.toBeNull();

    // The surviving player reaches ready.
    act(() => {
      attachOptions[attachOptions.length - 1]!.onReady?.();
    });
    await flush();
    expect(view.dock.ready).toBe(true);
  });

  it('StrictMode dev double-mount still attaches exactly once', async () => {
    mocks.linkVideoId.mockResolvedValue('oAVhUAaVCVQ');
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    let captured: VideoDockApi | null = null;
    function Probe() {
      captured = useVideoDock();
      return null;
    }
    render(
      <StrictMode>
        <VideoDockProvider>
          <Probe />
        </VideoDockProvider>
      </StrictMode>,
    );
    const view = {
      get dock(): VideoDockApi {
        if (captured === null) throw new Error('the probe did not render');
        return captured;
      },
    };
    act(() => {
      view.dock.play(SEL);
    });
    await flush();
    act(() => {
      attachOptions[attachOptions.length - 1]!.onReady?.();
    });
    await flush();
    expect(view.dock.ready).toBe(true);
    expect(view.dock.loadFailed).toBeNull();
    expect(mocks.attachYouTubePlayer).toHaveBeenCalledTimes(1);
  });
});

describe('retry after a silent (never-ready) player', () => {
  // Regression (D1): a player that constructs but never signals ready lands
  // on PLAYER_NEVER_READY after the watchdog. "Try again" used to be a
  // no-op there — the cue path skips a same-video, live player, so the
  // panel fell back to an eternal "Loading" with no watchdog left. The
  // retry must tear the dead player down and re-attach from scratch.
  it('Try again after PLAYER_NEVER_READY destroys and re-attaches the player', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    mocks.linkVideoId.mockResolvedValue('oAVhUAaVCVQ');
    const dead = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return dead;
    });
    const view = renderDock();
    act(() => {
      view.dock.play(SEL);
    });
    await flush();
    // The player exists but onReady is never fired: after the 20 s
    // watchdog the panel must show the never-ready failure, not Loading.
    expect(view.dock.getPlayer()).not.toBeNull();
    act(() => {
      vi.advanceTimersByTime(20_000);
    });
    await flush();
    expect(view.dock.loadFailed).toContain('did not respond');

    act(() => {
      view.dock.reloadPlayer();
    });
    await flush();
    await flush();

    // The dead player was destroyed and a fresh attach attempt ran.
    expect(dead.destroy).toHaveBeenCalled();
    expect(mocks.attachYouTubePlayer).toHaveBeenCalledTimes(2);
    // The second attempt can reach ready and clears the failure.
    act(() => {
      attachOptions[attachOptions.length - 1]!.onReady?.();
    });
    await flush();
    expect(view.dock.ready).toBe(true);
    expect(view.dock.loadFailed).toBeNull();
  });
});

describe('mixed-kind queue (P2, ADR-006)', () => {
  it('plays a local entry through the opvid video element and pauses YouTube', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.playList(
        [
          { linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'A' },
          { linkId: null, videoFileId: 7, videoId: 'http://opvid.localhost/v/7', title: 'Clip' },
        ],
        0,
      );
    });
    await flush();
    // Next -> the LOCAL entry: the iframe is torn down (the YouTube
    // player must not keep playing) and a video element with the opvid
    // source appears in the dock host.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(700); // past the rapid-press guard
    });
    act(() => {
      view.dock.queueNext();
    });
    await flush();
    expect(view.dock.queueIndex).toBe(1);
    expect(view.dock.selection?.videoFileId).toBe(7);
    const dock = document.querySelector('[data-testid=video-dock]');
    const video = dock?.querySelector('video');
    expect(video).not.toBeNull();
    expect((video as HTMLVideoElement).getAttribute('src')).toBe('http://opvid.localhost/v/7');
    expect(dock?.querySelector('iframe')).toBeNull();
  });
});

describe('dock transport dead-button rule (R3-P3)', () => {
  const LIST3_P3 = [
    { linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'A' },
    { linkId: 43, videoId: 'bXgP8z1KgQw', title: 'B' },
    { linkId: 44, videoId: 'cXhP8z1KgQx', title: 'C' },
  ];

  function attach(player: ReturnType<typeof fakePlayer>): void {
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return player;
    });
  }

  async function pastGuardP3(): Promise<void> {
    await act(async () => {
      await vi.advanceTimersByTimeAsync(700);
    });
  }

  it('single video from Links > Play here: full transport, Next disabled with tooltip', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    const player = fakePlayer();
    // The tick poller needs a matching identity plus a known timeline so
    // seekToPosition has a duration to clamp against.
    player.getDuration.mockReturnValue(300);
    player.getCurrentTime.mockReturnValue(30);
    player.getVideoData.mockReturnValue({ video_id: 'oAVhUAaVCVQ' });
    attach(player);
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    // No slot registered: the dock shows its mini transport row.
    expect(document.querySelector('[data-testid="video-dock"]')).not.toBeNull();
    // Full transport everywhere: prev/next ALWAYS render. With no list,
    // Previous restarts the video and Next is greyed with the tooltip.
    const prev = screen.getByRole('button', { name: 'Previous track' }) as HTMLButtonElement;
    expect(prev.disabled).toBe(false);
    const next = screen.getByRole('button', { name: 'Next track' }) as HTMLButtonElement;
    expect(next.disabled).toBe(true);
    expect(next.getAttribute('title')).toBe('Nothing next. Start from a list to use Next');
    // The ±10 s steps are live (ready player, duration 300):
    // position 30 -> back to 20, then 20 -> forward 30.
    fireEvent.click(screen.getByRole('button', { name: 'Back 10 seconds' }));
    expect(player.seekTo).toHaveBeenCalledWith(20, true);
    fireEvent.click(screen.getByRole('button', { name: 'Forward 10 seconds' }));
    expect(player.seekTo).toHaveBeenLastCalledWith(30, true);
    // Pressing Previous restarts the single video (seek to 0 + play).
    fireEvent.click(prev);
    expect(player.seekTo).toHaveBeenCalledWith(0, true);
    expect(player.playVideo).toHaveBeenCalled();
    // Play/pause stays live and labelled by state.
    expect(screen.getByRole('button', { name: 'Play' })).toBeTruthy();
  });

  it('three-video list: Next/Previous clicked in the dock move the queue index', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    mocks.linkVideoId.mockImplementation((linkId: number) =>
      linkId === 42
        ? Promise.resolve('oAVhUAaVCVQ')
        : linkId === 43
          ? Promise.resolve('bXgP8z1KgQw')
          : Promise.resolve('cXhP8z1KgQx'),
    );
    const player = fakePlayer();
    attach(player);
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.playList(LIST3_P3, 0);
    });
    await flush();
    await pastGuardP3();
    // From the dock's own buttons: Next loads entry B.
    fireEvent.click(screen.getByRole('button', { name: 'Next track' }));
    expect(view.dock.queueIndex).toBe(1);
    expect(player.loadVideoById).toHaveBeenLastCalledWith('bXgP8z1KgQw');
    await pastGuardP3();
    // Previous retraces through the visited history back to A.
    fireEvent.click(screen.getByRole('button', { name: 'Previous track' }));
    expect(view.dock.queueIndex).toBe(0);
    expect(player.loadVideoById).toHaveBeenLastCalledWith('oAVhUAaVCVQ');
  });

  it('RepeatMenu in the dock mini row is live', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    const player = fakePlayer();
    attach(player);
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    const menu = screen.getByRole('combobox', { name: 'Loop: off' });
    fireEvent.change(menu, { target: { value: 'list' } });
    expect(view.dock.loop).toEqual({ kind: 'list' });
  });

  it('N/P keys drive the same queueNext/queuePrevious (Video view only)', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    mocks.linkVideoId.mockImplementation((linkId: number) =>
      linkId === 42
        ? Promise.resolve('oAVhUAaVCVQ')
        : Promise.resolve('bXgP8z1KgQw'),
    );
    const player = fakePlayer();
    attach(player);
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    // The dock only listens while the Video view's slot is registered.
    const slot = document.createElement('div');
    act(() => {
      view.dock.registerSlot(slot);
    });
    await flush();
    await pastGuardP3();
    act(() => {
      view.dock.playList(LIST3_P3, 0);
    });
    await flush();
    await pastGuardP3();
    // N = next, P = previous, same handlers the buttons call.
    fireEvent.keyDown(window, { key: 'n' });
    expect(view.dock.queueIndex).toBe(1);
    await pastGuardP3();
    fireEvent.keyDown(window, { key: 'P' });
    expect(view.dock.queueIndex).toBe(0);
    // A focused button keeps its keys: no hijack.
    const button = document.createElement('button');
    document.body.appendChild(button);
    button.focus();
    fireEvent.keyDown(button, { key: 'n' });
    expect(view.dock.queueIndex).toBe(0);
    button.remove();
  });

  it('at the end of a list with repeat off Next is disabled; repeat-list re-enables it', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    mocks.linkVideoId.mockImplementation((linkId: number) =>
      linkId === 42
        ? Promise.resolve('oAVhUAaVCVQ')
        : Promise.resolve('bXgP8z1KgQw'),
    );
    const player = fakePlayer();
    attach(player);
    const view = renderDock();
    await playAndReady(view.dock, SEL, player);
    act(() => {
      view.dock.playList(LIST3_P3, 2);
    });
    await flush();
    await pastGuardP3();
    const next = screen.getByRole('button', { name: 'Next track' }) as HTMLButtonElement;
    expect(next.disabled).toBe(true);
    expect(next.getAttribute('title')).toBe('End of the list');
    // Whole-list repeat wraps, so Next comes back.
    act(() => {
      view.dock.setRepeat({ kind: 'list' });
    });
    expect((screen.getByRole('button', { name: 'Next track' }) as HTMLButtonElement).disabled).toBe(false);
  });
});

describe('late onReady after the watchdog (live WebView2 regression)', () => {
  // Live finding: in the real WebView2 window the YouTube iframe loads and
  // the thumbnail renders, but onReady arrives AFTER the 20 s watchdog
  // fired — the panel kept the stale "did not load" message even though
  // the player was live. A late onReady must clear loadFailed and
  // playerMessage so the error screen disappears and Play works.
  it('a late onReady clears the failure message and marks the player ready', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    mocks.linkVideoId.mockResolvedValue('oAVhUAaVCVQ');
    const late = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return late;
    });
    const view = renderDock();
    act(() => {
      view.dock.play(SEL);
    });
    await flush();
    // The watchdog fires at 20 s: the panel shows the failure.
    act(() => {
      vi.advanceTimersByTime(20_000);
    });
    await flush();
    expect(view.dock.loadFailed).toContain('did not respond');

    // The player is STILL alive (the iframe loaded in reality). A late
    // onReady arrives — it must clear the failure and set ready.
    act(() => {
      attachOptions[attachOptions.length - 1]!.onReady?.();
    });
    await flush();
    expect(view.dock.ready).toBe(true);
    expect(view.dock.loadFailed).toBeNull();
    expect(view.dock.playerMessage).toBeNull();
  });

  it('a late playing state after the watchdog also clears the failure', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    mocks.linkVideoId.mockResolvedValue('oAVhUAaVCVQ');
    const late = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation((options: AttachCapture) => {
      attachOptions.push(options);
      return late;
    });
    const view = renderDock();
    act(() => {
      view.dock.play(SEL);
    });
    await flush();
    act(() => {
      vi.advanceTimersByTime(20_000);
    });
    await flush();
    expect(view.dock.loadFailed).toContain('did not respond');

    // The user presses Play on the visible thumbnail: the player reports
    // a playing state — that too proves the player is live.
    act(() => {
      attachOptions[attachOptions.length - 1]!.onStateChange?.(1);
    });
    await flush();
    expect(view.dock.loadFailed).toBeNull();
    expect(view.dock.ready).toBe(true);
  });
});

// P1.1: local (own-video) entries must keep playing across tab switches,
// stay controllable from the mini transport and never restart at 0:00.
// jsdom does not implement media playback; stub play/pause on the
// prototype so the dock's calls are observable.
beforeAll(() => {
  window.HTMLMediaElement.prototype.play = vi.fn((): Promise<void> => Promise.resolve());
  window.HTMLMediaElement.prototype.pause = vi.fn();
});
afterAll(() => {
  delete (window.HTMLMediaElement.prototype as { play?: unknown }).play;
  delete (window.HTMLMediaElement.prototype as { pause?: unknown }).pause;
});

describe('local video playback persistence (P1.1)', () => {
  const LOCAL: VideoSelection = { linkId: null, videoFileId: 7, title: 'My own video' };

  function Harness(props: { selection: VideoSelection | null; probe?: (api: VideoDockApi) => void }) {
    const dock = useVideoDock();
    useEffect(() => {
      if (props.selection !== null) dock.play(props.selection);
    }, [props.selection, dock.play]);
    props.probe?.(dock);
    return null;
  }

  it('syncs playing state from the <video> element and drives it via togglePlay', () => {
    let api: VideoDockApi | null = null;
    render(
      <StrictMode>
        <VideoDockProvider onClosed={() => {}} onExpand={() => {}}>
          <Harness selection={LOCAL} probe={(d) => { api = d; }} />
        </VideoDockProvider>
      </StrictMode>,
    );
    const el = screen.getByTestId('video-dock-local') as HTMLVideoElement;
    expect(el.getAttribute('src')).toBe('http://opvid.localhost/v/7');
    // A play event on the element must flip dock.playing so the mini bar
    // and the phone chip reflect the real state.
    act(() => { el.dispatchEvent(new window.Event('play')); });
    expect(api!.playing).toBe(true);
    // jsdom keeps `paused` true even after a synthetic play event; model
    // the browser's state so togglePlay takes the pause branch.
    Object.defineProperty(el, 'paused', { get: () => false, configurable: true });
    // togglePlay with a local selection must pause the ELEMENT, not the
    // (nonexistent) YouTube player.
    act(() => { api!.togglePlay(); });
    expect(el.pause).toHaveBeenCalledTimes(1);
    act(() => { el.dispatchEvent(new window.Event('pause')); });
    expect(api!.playing).toBe(false);
  });

  it('restores position and play state after the element remounts (no 0:00 restart)', () => {
    const first = render(
      <VideoDockProvider onClosed={() => {}} onExpand={() => {}}>
        <Harness selection={LOCAL} />
      </VideoDockProvider>,
    );
    const el = screen.getByTestId('video-dock-local') as HTMLVideoElement;
    act(() => {
      el.currentTime = 33;
      // Playing state must survive too: model the browser's paused=false.
      Object.defineProperty(el, 'paused', { get: () => false, configurable: true });
      el.dispatchEvent(new window.Event('play'));
      el.dispatchEvent(new window.Event('timeupdate'));
    });
    first.unmount();
    // Fresh mount of the same selection: the saved position must come
    // back, and the saved playing state must resume playback.
    render(
      <VideoDockProvider onClosed={() => {}} onExpand={() => {}}>
        <Harness selection={LOCAL} />
      </VideoDockProvider>,
    );
    const el2 = screen.getByTestId('video-dock-local') as HTMLVideoElement;
    // jsdom: setting currentTime in onLoadedMetadata applies synchronously
    // once metadata is announced.
    act(() => { el2.dispatchEvent(new window.Event('loadedmetadata')); });
    expect(el2.currentTime).toBe(33);
    expect(el2.play).toHaveBeenCalled();
  });

  it('does not carry position across DIFFERENT local videos', () => {
    let api: VideoDockApi | null = null;
    render(
      <VideoDockProvider onClosed={() => {}} onExpand={() => {}}>
        <Harness selection={LOCAL} probe={(d) => { api = d; }} />
      </VideoDockProvider>,
    );
    const el = screen.getByTestId('video-dock-local') as HTMLVideoElement;
    act(() => {
      el.currentTime = 50;
      el.dispatchEvent(new window.Event('timeupdate'));
    });
    act(() => { api!.play({ linkId: null, videoFileId: 9, title: 'Other video' }); });
    const el2 = screen.getByTestId('video-dock-local') as HTMLVideoElement;
    expect(el2.getAttribute('src')).toBe('http://opvid.localhost/v/9');
    // jsdom does not reset currentTime on a src change (browsers do), so
    // assert the behavioral contract instead: the resume store holds the
    // position per file id — no entry for the new file, the old one kept.
    act(() => { el2.dispatchEvent(new window.Event('loadedmetadata')); });
    expect(localVideoResumeGet(9)).toBeUndefined();
    expect(localVideoResumeGet(7)?.time).toBe(50);
  });
});

// B2 (P1.4): the app hidden pauses the YouTube player exactly once;
// LOCAL entries keep playing (B1/P1.1).
describe('pause YouTube when hidden (B2/P1.4)', () => {
  function setHidden(value: boolean): void {
    Object.defineProperty(document, 'hidden', { configurable: true, get: () => value });
  }

  afterEach(() => {
    setHidden(false);
    document.dispatchEvent(new window.Event('visibilitychange'));
  });

  it('pauses the YouTube player when the page goes hidden', async () => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    const { dock } = renderDock();
    act(() => {
      dock.playList([{ linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'A' }], 0);
    });
    await flush();
    for (let i = 0; i < 20 && attachOptions.length === 0; i++) await flush();
    expect(attachOptions.length).toBeGreaterThan(0);
    act(() => { attachOptions[attachOptions.length - 1]!.onReady?.(); });
    await flush();
    const attached = dock.getPlayer();
    expect(attached).not.toBeNull();
    setHidden(true);
    act(() => { document.dispatchEvent(new window.Event('visibilitychange')); });
    await flush();
    expect(attached!.pauseVideo).toHaveBeenCalledTimes(1);
    setHidden(false);
    act(() => { document.dispatchEvent(new window.Event('visibilitychange')); });
    expect(attached!.pauseVideo).toHaveBeenCalledTimes(1);
  });

  it('does NOT pause a local video when the page goes hidden', async () => {
    window.HTMLMediaElement.prototype.play = vi.fn((): Promise<void> => Promise.resolve());
    window.HTMLMediaElement.prototype.pause = vi.fn();
    const LOCAL: VideoSelection = { linkId: null, videoFileId: 12, title: 'Local stays' };
    let api: VideoDockApi | null = null;
    function Probe(): null {
      const d = useVideoDock();
      useEffect(() => { d.play(LOCAL); }, [d.play]);
      api = d;
      return null;
    }
    render(<VideoDockProvider><Probe /></VideoDockProvider>);
    const el = screen.getByTestId('video-dock-local') as HTMLVideoElement;
    act(() => {
      el.dispatchEvent(new window.Event('play'));
      Object.defineProperty(el, 'paused', { get: () => false, configurable: true });
    });
    setHidden(true);
    act(() => { document.dispatchEvent(new window.Event('visibilitychange')); });
    await flush();
    expect(el.pause).not.toHaveBeenCalled();
    expect(api!.playing).toBe(true);
    delete (window.HTMLMediaElement.prototype as { play?: unknown }).play;
    delete (window.HTMLMediaElement.prototype as { pause?: unknown }).pause;
  });
});
