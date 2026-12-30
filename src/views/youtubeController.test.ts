import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  attachYouTubePlayer,
  createIframeApiLoader,
  createRealPlayer,
  createVideoGate,
  whenApiUsable,
  type PlayerEvents,
  type YouTubePlayerLike,
} from './youtubeController';

/** A stand-in for the `YT` object as it exists right after `iframe_api`
 *  has run: a stub with `ready`, and no `Player` yet. */
function stubApi() {
  const waiting: Array<() => void> = [];
  return {
    api: {
      ready(callback: () => void) {
        waiting.push(callback);
      },
    },
    finishLoading() {
      for (const callback of waiting.splice(0)) callback();
    },
    pendingCount: () => waiting.length,
  };
}

describe('whenApiUsable', () => {
  it('does not resolve while only the stub exists (no Player yet)', async () => {
    const stub = stubApi();
    let resolved = false;
    void whenApiUsable(stub.api).then(() => {
      resolved = true;
    });
    await Promise.resolve();
    expect(resolved).toBe(false);
    expect(stub.pendingCount()).toBe(1);
    stub.finishLoading();
    await Promise.resolve();
    expect(resolved).toBe(true);
  });

  it('resolves immediately when the player script has already finished', async () => {
    await expect(
      whenApiUsable({
        ready(callback) {
          callback();
        },
      }),
    ).resolves.toBeUndefined();
  });

  it('rejects when the script did not define the API', async () => {
    await expect(whenApiUsable(undefined)).rejects.toThrow('did not load');
    await expect(whenApiUsable({} as never)).rejects.toThrow('did not load');
  });

  it('gives up when the player script never finishes, so the panel can say so', async () => {
    // YouTube's second script reports neither success nor failure to this
    // page. A stalled load would otherwise leave the panel on "Loading"
    // forever instead of on its "did not load" message and fallback.
    vi.useFakeTimers();
    try {
      const stub = stubApi();
      const outcome = whenApiUsable(stub.api).then(
        () => 'usable',
        (err: Error) => err.message,
      );
      await vi.runAllTimersAsync();
      await expect(Promise.race([outcome, 'still waiting'])).resolves.toMatch(
        /did not load/,
      );
      // Finishing late does not turn the failure into a success.
      stub.finishLoading();
      await expect(outcome).resolves.toMatch(/did not load/);
    } finally {
      vi.useRealTimers();
    }
  });

  it('cancels the time limit once the script is usable', async () => {
    vi.useFakeTimers();
    try {
      const stub = stubApi();
      const result = whenApiUsable(stub.api);
      stub.finishLoading();
      await expect(result).resolves.toBeUndefined();
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });
});

const VALID_ID = 'oAVhUAaVCVQ';
const ORIGIN = 'http://tauri.localhost';

function fakePlayer(): YouTubePlayerLike & { calls: string[] } {
  const calls: string[] = [];
  return {
    calls,
    playVideo: () => calls.push('play'),
    pauseVideo: () => calls.push('pause'),
    destroy: () => calls.push('destroy'),
    getDuration: () => 0,
    getCurrentTime: () => 0,
    setVolume: () => undefined,
    mute: () => undefined,
    unMute: () => undefined,
    isMuted: () => false,
    seekTo: () => undefined,
    setPlaybackRate: () => undefined,
    getAvailablePlaybackRates: () => [1],
    cueVideoById: () => undefined,
    loadVideoById: () => undefined,
    getPlayerState: () => 1,
    getVideoData: () => ({ video_id: '' }),
  };
}

describe('attachYouTubePlayer', () => {
  it('refuses an invalid id or origin without ever creating a player', () => {
    let created = 0;
    const player = attachYouTubePlayer({
      iframeId: 'yt-player',
      videoId: 'javascript:alert(1)',
      origin: ORIGIN,
      createPlayer: () => {
        created += 1;
        return fakePlayer();
      },
    });
    expect(player).toBeNull();
    expect(created).toBe(0);
  });

  it('passes the iframe id and ONLY the event handlers to the player factory', () => {
    let seenId = '';
    let seenConfig: Record<string, unknown> | null = null;
    attachYouTubePlayer({
      iframeId: 'yt-player',
      videoId: VALID_ID,
      origin: ORIGIN,
      createPlayer: (id, config) => {
        seenId = id;
        seenConfig = config;
        return fakePlayer();
      },
    });
    expect(seenId).toBe('yt-player');
    expect(Object.keys(seenConfig!)).toEqual(['events']);
    expect(Object.keys(seenConfig!.events as object).sort()).toEqual([
      'onError',
      'onReady',
      'onStateChange',
    ]);
  });

  it('forwards the YouTube callbacks to the panel handlers untouched', () => {
    const seen: Array<[string, number | undefined]> = [];
    const player = attachYouTubePlayer({
      iframeId: 'yt-player',
      videoId: VALID_ID,
      origin: ORIGIN,
      createPlayer: (_id, config) => {
        const events = (config as { events: PlayerEvents }).events;
        events.onReady();
        events.onStateChange(1);
        events.onError(153);
        events.onStateChange(0);
        return fakePlayer();
      },
      onReady: () => seen.push(['ready', undefined]),
      onStateChange: (state) => seen.push(['state', state]),
      onError: (code) => seen.push(['error', code]),
    });
    expect(player).not.toBeNull();
    expect(seen).toEqual([
      ['ready', undefined],
      ['state', 1],
      ['error', 153],
      ['state', 0],
    ]);
  });

  it('returns null instead of throwing when the factory throws', () => {
    const player = attachYouTubePlayer({
      iframeId: 'yt-player',
      videoId: VALID_ID,
      origin: ORIGIN,
      createPlayer: () => {
        throw new Error('YT missing');
      },
    });
    expect(player).toBeNull();
  });

  it("unwraps the event object the real widget passes to onStateChange", () => {
    // Observed against YouTube's shipped widget: onStateChange receives
    // `{ data: <state>, target }`, not a bare number. Comparing that
    // object with the playing state is always false, which would stop the
    // video from ever pausing local playback.
    const states: number[] = [];
    attachYouTubePlayer({
      iframeId: 'yt-player',
      videoId: VALID_ID,
      origin: ORIGIN,
      createPlayer: (_id, config) => {
        const events = (config as { events: PlayerEvents }).events;
        events.onStateChange({ data: 1 });
        events.onStateChange({ data: 2 });
        events.onStateChange(5);
        events.onStateChange({ data: NaN });
        return fakePlayer();
      },
      onStateChange: (state) => states.push(state),
    });
    expect(states).toEqual([1, 2, 5, -1]);
  });

  it('unwraps the error object the real widget passes to onError', () => {
    const codes: number[] = [];
    attachYouTubePlayer({
      iframeId: 'yt-player',
      videoId: VALID_ID,
      origin: ORIGIN,
      createPlayer: (_id, config) => {
        (config as { events: PlayerEvents }).events.onError({ data: 153 });
        return fakePlayer();
      },
      onError: (code) => codes.push(code),
    });
    expect(codes).toEqual([153]);
  });
});

describe('createRealPlayer (the only code that touches the real YT global)', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  /** The page as YouTube's own script leaves it: a `Player` constructor and
   *  the host the widget builds its iframe address from. */
  function stubYoutubeGlobal(): Array<[string, unknown]> {
    const constructed: Array<[string, unknown]> = [];
    const player = fakePlayer();
    vi.stubGlobal('window', {
      YTConfig: { host: 'https://www.youtube.com', setByTheScript: true },
      YT: {
        Player: class {
          constructor(id: string, config: unknown) {
            constructed.push([id, config]);
            return player;
          }
        },
      },
    });
    return constructed;
  }

  it('pins the embed host to the one origin the CSP allows for frames', () => {
    stubYoutubeGlobal();
    createRealPlayer('yt-player', {
      events: { onReady() {}, onStateChange() {}, onError() {} },
    });
    const view = globalThis as unknown as { window: { YTConfig: unknown } };
    // Keys the script set are left alone; only the host is replaced.
    expect(view.window.YTConfig).toEqual({
      host: 'https://www.youtube-nocookie.com',
      setByTheScript: true,
    });
  });

  it('constructs the Player on the iframe with exactly the given config', () => {
    const constructed = stubYoutubeGlobal();
    const events: PlayerEvents = {
      onReady() {},
      onStateChange() {},
      onError() {},
    };
    const player = createRealPlayer('yt-player', { events });
    expect(constructed).toEqual([['yt-player', { events }]]);
    expect(player).toHaveProperty('playVideo');
  });
});

describe('createIframeApiLoader', () => {
  it('loads the script once for concurrent and later callers', async () => {
    let loads = 0;
    const load = createIframeApiLoader(async () => {
      loads += 1;
    });
    await Promise.all([load(), load(), load()]);
    await load();
    expect(loads).toBe(1);
  });

  it('does not cache a failed load, so a later retry can succeed', async () => {
    let attempts = 0;
    const load = createIframeApiLoader(async () => {
      attempts += 1;
      if (attempts === 1) throw new Error('offline');
    });
    await expect(load()).rejects.toThrow('offline');
    await expect(load()).resolves.toBeUndefined();
    expect(attempts).toBe(2);
  });
});

describe('createVideoGate (only one audio at a time)', () => {
  it('pauses the registered video and tolerates having none', () => {
    const gate = createVideoGate();
    expect(() => gate.pauseActive()).not.toThrow();
    let paused = 0;
    gate.register(() => {
      paused += 1;
    });
    gate.pauseActive();
    expect(paused).toBe(1);
  });

  it('forgets a cleared video and keeps only the latest one', () => {
    const gate = createVideoGate();
    const calls: string[] = [];
    const first = () => calls.push('first');
    const second = () => calls.push('second');
    gate.register(first);
    gate.register(second);
    gate.pauseActive();
    expect(calls).toEqual(['second']);
    gate.clear(second);
    gate.pauseActive();
    expect(calls).toEqual(['second']);
  });

  it('survives a pauser that throws', () => {
    const gate = createVideoGate();
    gate.register(() => {
      throw new Error('player gone');
    });
    expect(() => gate.pauseActive()).not.toThrow();
  });
});
