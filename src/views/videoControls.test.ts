import { describe, expect, it, vi, beforeEach } from 'vitest';
import {
  DEFAULT_VIDEO_PREFS,
  clampVolume,
  createVideoPrefsStore,
  formatTime,
  loopLabel,
  nextLoopMode,
  onEndedAction,
  parseLastPlaylist,
  parseLoop,
  parseShuffle,
  parseSpeed,
  parseVolume,
  rateChoices,
  resolveLastPlaylistCue,
  seekTarget,
  serializeLastPlaylist,
  serializeLoop,
  serializeShuffle,
  serializeSpeed,
  serializeVolume,
  type LoopMode,
} from './videoControls';

const bridgeMocks = vi.hoisted(() => ({
  getSetting: vi.fn(),
  setSetting: vi.fn(),
}));

vi.mock('../bridge', () => bridgeMocks);

describe('nextLoopMode (counted-repeat cycle, P1)', () => {
  it('walks off → x1 → x2 → x3 → x5 → forever → whole list → off', () => {
    const cycle: string[] = [];
    let mode: LoopMode = { kind: 'off' };
    for (let i = 0; i < 7; i += 1) {
      mode = nextLoopMode(mode);
      cycle.push(mode.kind === 'video' ? `video:${mode.count}` : mode.kind);
    }
    expect(cycle).toEqual(['video:1', 'video:2', 'video:3', 'video:5', 'video:forever', 'list', 'off']);
  });

  it('keeps the legacy stored one as forever inside the cycle', () => {
    expect(nextLoopMode({ kind: 'video', count: 'forever' })).toEqual({ kind: 'list' });
  });
});

describe('loopLabel', () => {
  it('names each state so the button itself explains it', () => {
    expect(loopLabel({ kind: 'off' })).toBe('Loop: off');
    expect(loopLabel({ kind: 'video', count: 2 }, 1)).toBe('Repeat x2 (1 left)');
    expect(loopLabel({ kind: 'list' })).toBe('Repeat: whole list');
  });
});

describe('onEndedAction (the state machine behind the ended event)', () => {
  it('stops when looping is off', () => {
    expect(onEndedAction({ kind: 'off' }, 1)).toBe('stop');
  });

  it('restarts the video for any this-video mode', () => {
    expect(onEndedAction({ kind: 'video', count: 1 }, 1)).toBe('restart');
    expect(onEndedAction({ kind: 'video', count: 'forever' }, 1)).toBe('restart');
  });

  it('advances a list with more than one item, restarts a list of one', () => {
    expect(onEndedAction({ kind: 'list' }, 3)).toBe('advance');
    expect(onEndedAction({ kind: 'list' }, 1)).toBe('restart');
    expect(onEndedAction({ kind: 'list' }, 0)).toBe('restart');
  });
});

describe('formatTime (elapsed/total display)', () => {
  it('formats m:ss below an hour', () => {
    expect(formatTime(0)).toBe('0:00');
    expect(formatTime(5)).toBe('0:05');
    expect(formatTime(59.9)).toBe('0:59');
    expect(formatTime(60)).toBe('1:00');
    expect(formatTime(246)).toBe('4:06');
  });

  it('formats h:mm:ss at and above an hour', () => {
    expect(formatTime(3600)).toBe('1:00:00');
    expect(formatTime(3661)).toBe('1:01:01');
  });

  it('treats missing or negative durations as zero', () => {
    expect(formatTime(-3)).toBe('0:00');
    expect(formatTime(Number.NaN)).toBe('0:00');
    expect(formatTime(Number.POSITIVE_INFINITY)).toBe('0:00');
  });
});

describe('clampVolume', () => {
  it('keeps 0..100 and rounds whole steps', () => {
    expect(clampVolume(0)).toBe(0);
    expect(clampVolume(42)).toBe(42);
    expect(clampVolume(100)).toBe(100);
    expect(clampVolume(150)).toBe(100);
    expect(clampVolume(-5)).toBe(0);
  });

  it('treats non-finite input as zero', () => {
    expect(clampVolume(Number.NaN)).toBe(0);
    expect(clampVolume(Number.POSITIVE_INFINITY)).toBe(100);
  });
});

describe('rateChoices (speed selector: 0.5x–2x, only what the player reports)', () => {
  it('keeps only finite rates inside 0.5..2, sorted and deduplicated', () => {
    expect(rateChoices([1, 0.5, 2, 0.25, 0.75, 1.25, 1.5, 1.75, 2, -1, 4, Number.NaN])).toEqual([
      0.5, 0.75, 1, 1.25, 1.5, 1.75, 2,
    ]);
  });

  it('is empty when the player reports nothing usable', () => {
    expect(rateChoices([])).toEqual([]);
    expect(rateChoices([0.25, 3])).toEqual([]);
  });
});

describe('seekTarget', () => {
  it('clamps to the video length', () => {
    expect(seekTarget(100, 30, 246)).toBe(130);
    expect(seekTarget(240, 30, 246)).toBe(246);
    expect(seekTarget(10, -20, 246)).toBe(0);
  });

  it('never seeks when the duration is unknown', () => {
    expect(seekTarget(10, 30, 0)).toBe(0);
  });
});

describe('createVideoPrefsStore (values remembered per session)', () => {
  it('starts empty and remembers the last saved values', () => {
    const store = createVideoPrefsStore();
    expect(store.load()).toBeNull();
    store.save({ volume: 40, muted: true, loop: { kind: 'video', count: 'forever' }, rate: 1.5 });
    expect(store.load()).toEqual({ volume: 40, muted: true, loop: { kind: 'video', count: 'forever' }, rate: 1.5 });
    store.save({ volume: 70, muted: false, loop: { kind: 'off' }, rate: 1 });
    expect(store.load()).toEqual({ volume: 70, muted: false, loop: { kind: 'off' }, rate: 1 });
  });

  it('two stores are independent; the app singleton is shared', () => {
    const a = createVideoPrefsStore();
    const b = createVideoPrefsStore();
    a.save({ volume: 10, muted: false, loop: { kind: 'list' }, rate: 0.5 });
    expect(b.load()).toBeNull();
  });
});

describe('video.* setting persistence (Package C)', () => {
  beforeEach(() => {
    vi.resetAllMocks();
    bridgeMocks.setSetting.mockResolvedValue(undefined);
  });

  it('serializes and validates each video.* value on both sides', () => {
    expect(serializeVolume(40)).toBe('0.4');
    expect(serializeVolume(100)).toBe('1');
    expect(serializeVolume(0)).toBe('0');
    expect(serializeVolume(Number.NaN)).toBeNull();
    expect(parseVolume('0.4')).toBe(40);
    expect(parseVolume('1')).toBe(100);
    expect(parseVolume('1.5')).toBeNull();
    expect(parseVolume('-1')).toBeNull();
    expect(parseVolume('bogus')).toBeNull();
    expect(serializeLoop({ kind: 'list' })).toBe('list');
    // The legacy stored one reads back as this-video forever; the new
    // counted forms round-trip.
    expect(parseLoop('one')).toEqual({ kind: 'video', count: 'forever' });
    expect(parseLoop('video:3')).toEqual({ kind: 'video', count: 3 });
    expect(parseLoop('bogus')).toBeNull();
    expect(serializeSpeed(1.25)).toBe('1.25');
    expect(serializeSpeed(3)).toBeNull();
    expect(parseSpeed('0.5')).toBe(0.5);
    expect(parseSpeed('3')).toBeNull();
    expect(serializeShuffle(true)).toBe('1');
    expect(serializeShuffle(false)).toBe('0');
    expect(parseShuffle('1')).toBe(true);
    expect(parseShuffle('0')).toBe(false);
    expect(parseShuffle('yes')).toBeNull();
  });

  it('save writes the exact video.* keys with validated values', async () => {
    const store = createVideoPrefsStore();
    store.save({ volume: 40, muted: false, loop: { kind: 'video', count: 'forever' }, rate: 1.5, shuffle: true });
    await vi.waitFor(() => {
      expect(bridgeMocks.setSetting).toHaveBeenCalledWith('video.volume', '0.4');
      expect(bridgeMocks.setSetting).toHaveBeenCalledWith('video.loop', 'video:forever');
      expect(bridgeMocks.setSetting).toHaveBeenCalledWith('video.speed', '1.5');
      expect(bridgeMocks.setSetting).toHaveBeenCalledWith('video.shuffle', '1');
    });
  });

  it('a save without shuffle never writes the shuffle key', () => {
    const store = createVideoPrefsStore();
    store.save({ volume: 40, muted: false, loop: { kind: 'video', count: 'forever' }, rate: 1 });
    expect(bridgeMocks.setSetting).not.toHaveBeenCalledWith(
      'video.shuffle',
      expect.anything(),
    );
  });

  it('skips rewriting keys whose value did not change', () => {
    const store = createVideoPrefsStore();
    store.save({ volume: 40, muted: false, loop: { kind: 'video', count: 'forever' }, rate: 1.5 });
    store.save({ volume: 40, muted: true, loop: { kind: 'video', count: 'forever' }, rate: 1.5 });
    const volumeWrites = bridgeMocks.setSetting.mock.calls.filter(
      ([key]) => key === 'video.volume',
    );
    expect(volumeWrites.length).toBe(1);
  });

  it('hydrate fills the store from getSetting exactly once', async () => {
    bridgeMocks.getSetting.mockImplementation((key: string) => {
      switch (key) {
        case 'video.volume':
          return Promise.resolve('0.75');
        case 'video.loop':
          return Promise.resolve('list');
        case 'video.speed':
          return Promise.resolve('1.25');
        case 'video.shuffle':
          return Promise.resolve('1');
        default:
          return Promise.resolve(null);
      }
    });
    const store = createVideoPrefsStore();
    expect(await store.hydrate()).toEqual({
      volume: 75,
      muted: false,
      loop: { kind: 'list' },
      rate: 1.25,
      shuffle: true,
    });
    // A second hydrate must not re-read: first use only.
    expect(await store.hydrate()).toEqual({
      volume: 75,
      muted: false,
      loop: { kind: 'list' },
      rate: 1.25,
      shuffle: true,
    });
    expect(bridgeMocks.getSetting.mock.calls.length).toBe(4);
  });

  it('hydrate ignores invalid stored values and yields defaults', async () => {
    bridgeMocks.getSetting.mockImplementation((key: string) =>
      key === 'video.volume' ? Promise.resolve('42') : Promise.resolve(null),
    );
    const store = createVideoPrefsStore();
    expect(await store.hydrate()).toEqual(DEFAULT_VIDEO_PREFS);
  });

  it('hydrate survives an unavailable bridge (session-only fallback)', async () => {
    bridgeMocks.getSetting.mockImplementation(() => {
      throw new Error('bridge unavailable: not running inside the Tauri webview');
    });
    const store = createVideoPrefsStore();
    expect(await store.hydrate()).toEqual(DEFAULT_VIDEO_PREFS);
  });

  it('a session save wins over the stored values when hydrate runs late', async () => {
    bridgeMocks.getSetting.mockImplementation(() => Promise.resolve('0.1'));
    const store = createVideoPrefsStore();
    store.save({ volume: 40, muted: false, loop: { kind: 'off' }, rate: 1 });
    expect(await store.hydrate()).toEqual({
      volume: 40,
      muted: false,
      loop: { kind: 'off' },
      rate: 1,
    });
  });

  it('hydrated values are not rewritten by an identical save', async () => {
    bridgeMocks.getSetting.mockImplementation((key: string) =>
      key === 'video.volume' ? Promise.resolve('0.4') : Promise.resolve(null),
    );
    const store = createVideoPrefsStore();
    await store.hydrate();
    bridgeMocks.setSetting.mockClear();
    store.save({ volume: 40, muted: false, loop: { kind: 'off' }, rate: 1 });
    const volumeWrites = bridgeMocks.setSetting.mock.calls.filter(
      ([key]) => key === 'video.volume',
    );
    expect(volumeWrites.length).toBe(0);
  });

  it('saveLastPlaylist and loadLastPlaylist round-trip the JSON cue', async () => {
    bridgeMocks.getSetting.mockResolvedValue('{"id":7,"index":2}');
    const store = createVideoPrefsStore();
    store.saveLastPlaylist({ id: 7, index: 2 });
    expect(bridgeMocks.setSetting).toHaveBeenCalledWith(
      'video.lastPlaylist',
      '{"id":7,"index":2}',
    );
    expect(await store.loadLastPlaylist()).toEqual({ id: 7, index: 2 });
  });

  it('loadLastPlaylist yields null for missing or malformed stored cues', async () => {
    bridgeMocks.getSetting.mockResolvedValue(null);
    const store = createVideoPrefsStore();
    expect(await store.loadLastPlaylist()).toBeNull();
    bridgeMocks.getSetting.mockResolvedValue('{"id":"7"}');
    expect(await store.loadLastPlaylist()).toBeNull();
    bridgeMocks.getSetting.mockResolvedValue('not json');
    expect(await store.loadLastPlaylist()).toBeNull();
  });

  it('lastPlaylist values are validated on write and read', () => {
    expect(serializeLastPlaylist({ id: 7, index: 2 })).toBe('{"id":7,"index":2}');
    expect(serializeLastPlaylist({ id: -1, index: 0 })).toBeNull();
    expect(serializeLastPlaylist({ id: 7, index: -2 })).toBeNull();
    expect(serializeLastPlaylist({ id: Number.NaN, index: 0 })).toBeNull();
    expect(parseLastPlaylist('{"id":7,"index":2}')).toEqual({ id: 7, index: 2 });
    expect(parseLastPlaylist('{"index":2,"id":7}')).toEqual({ id: 7, index: 2 });
    expect(parseLastPlaylist('{"id":"7","index":2}')).toBeNull();
    expect(parseLastPlaylist('{"id":7,"index":2,"extra":true}')).toBeNull();
    expect(parseLastPlaylist('{"id":7}')).toBeNull();
    expect(parseLastPlaylist('[1,2]')).toBeNull();
    expect(parseLastPlaylist(`{"id":${'1'.repeat(300)}}`)).toBeNull();
  });

  it('resolveLastPlaylistCue clamps to a real playlist and entry', () => {
    const playlists = [
      { id: 5, name: 'Mix', date_added: 1, entries: [] },
      {
        id: 7,
        name: 'Road',
        date_added: 2,
        entries: [
          { link_id: 1, position: 0, date_added: 1, url: 'u', video_id: 'v1', title: 'A' },
          { link_id: 2, position: 1, date_added: 2, url: 'u', video_id: 'v2', title: 'B' },
        ],
      },
    ];
    expect(resolveLastPlaylistCue(playlists, { id: 7, index: 1 })).toEqual({
      playlist: playlists[1],
      index: 1,
    });
    // An out-of-range index clamps to the last entry.
    expect(resolveLastPlaylistCue(playlists, { id: 7, index: 99 })).toEqual({
      playlist: playlists[1],
      index: 1,
    });
    // An empty or unknown playlist is not cueable.
    expect(resolveLastPlaylistCue(playlists, { id: 5, index: 0 })).toBeNull();
    expect(resolveLastPlaylistCue(playlists, { id: 999, index: 0 })).toBeNull();
  });
});
