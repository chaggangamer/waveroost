// @vitest-environment jsdom
/**
 * Component tests for the video playlist manager (V3). The bridge is
 * mocked at the module level; the provider wraps the component so the
 * "Play list" hand-off can be observed through the dock state.
 */
import { cleanup, fireEvent, render, screen, waitFor, act } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { VideoDockProvider, useVideoDock, type VideoDockApi } from './VideoDock';
import { recencyLabel, VideoPlaylists } from './VideoPlaylists';
import { videoSessionPrefs } from './videoControls';

const mocks = vi.hoisted(() => ({
  linkVideoId: vi.fn(),
  linkOpenExternal: vi.fn(),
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
  videoRecentlyPlayed: vi.fn(),
  getSetting: vi.fn(),
  setSetting: vi.fn(),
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

const LIST = {
  id: 5,
  name: 'Mix',
  date_added: 1,
  entries: [
    {
      link_id: 42,
      position: 0,
      date_added: 1,
      url: 'https://www.youtube.com/watch?v=oAVhUAaVCVQ',
      video_id: 'oAVhUAaVCVQ',
      title: 'First video',
    },
    {
      link_id: 43,
      position: 1,
      date_added: 2,
      url: 'https://www.youtube.com/watch?v=dQw4w9WgXcQ',
      video_id: 'dQw4w9WgXcQ',
      title: 'Second video',
    },
  ],
};

const LINKS = [
  { id: 42, url: LIST.entries[0]!.url, video_id: 'oAVhUAaVCVQ', title: 'First video', date_added: 1 },
  { id: 44, url: 'https://www.youtube.com/watch?v=abcdefghij_', video_id: 'abcdefghij_', title: 'Third video', date_added: 3 },
];

beforeEach(() => {
  vi.clearAllMocks();
  mocks.linkVideoId.mockResolvedValue('oAVhUAaVCVQ');
  mocks.loadIframeApi.mockResolvedValue(undefined);
  mocks.attachYouTubePlayer.mockImplementation(() => ({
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
  }));
  mocks.linkList.mockResolvedValue(LINKS);
  mocks.videoPlaylistList.mockResolvedValue([LIST]);
  mocks.videoPlaylistCreate.mockResolvedValue({ id: 9, name: 'x', date_added: 1, entries: [] });
  mocks.videoPlaylistDelete.mockResolvedValue(undefined);
  mocks.videoPlaylistAddLink.mockResolvedValue(undefined);
  mocks.videoPlaylistMoveEntry.mockResolvedValue(undefined);
  mocks.videoPlaylistRemoveEntry.mockResolvedValue(undefined);
  mocks.videoRecentlyPlayed.mockResolvedValue([]);
  mocks.getSetting.mockResolvedValue(null);
  mocks.setSetting.mockResolvedValue(undefined);
});

afterEach(() => {
  cleanup();
});

async function renderManager(): Promise<{ dock: VideoDockApi }> {
  let dock: VideoDockApi | null = null;
  function Probe() {
    dock = useVideoDock();
    return null;
  }
  render(
    <VideoDockProvider>
      <Probe />
      <VideoPlaylists />
    </VideoDockProvider>,
  );
  await waitFor(() => expect(screen.getByTestId('video-playlists-list')).toBeTruthy());
  return {
    get dock(): VideoDockApi {
      if (dock === null) throw new Error('probe did not render');
      return dock;
    },
  };
}

describe('VideoPlaylists (V3)', () => {
  it('lists playlists with their entries', async () => {
    await renderManager();
    expect(screen.getByText('Mix')).toBeTruthy();
    // The titles appear in the entry list (and again in the add-select).
    expect(screen.getAllByText('First video').length).toBeGreaterThan(0);
    expect(screen.getAllByText('Second video').length).toBeGreaterThan(0);
  });

  it('creates a list and refreshes', async () => {
    await renderManager();
    fireEvent.change(screen.getByLabelText('New playlist name'), {
      target: { value: 'Chill' },
    });
    fireEvent.click(screen.getByText('Create list'));
    await waitFor(() =>
      expect(mocks.videoPlaylistCreate).toHaveBeenCalledWith('Chill'),
    );
  });

  it('hands the whole list to the dock when Play list is pressed', async () => {
    const view = await renderManager();
    fireEvent.click(screen.getByRole('button', { name: 'Play list' }));
    await waitFor(() => expect(view.dock.queue.length).toBe(2));
    expect(view.dock.queue[0]).toEqual({
      linkId: 42,
      videoId: 'oAVhUAaVCVQ',
      title: 'First video',
    });
  });

  it('adds a saved link to a list', async () => {
    await renderManager();
    fireEvent.change(screen.getByLabelText('Link to add to Mix'), {
      target: { value: '44' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Add' }));
    await waitFor(() =>
      expect(mocks.videoPlaylistAddLink).toHaveBeenCalledWith(5, 44),
    );
  });

  it('moves and removes entries through the commands', async () => {
    await renderManager();
    fireEvent.click(screen.getByRole('button', { name: 'Move First video down' }));
    await waitFor(() =>
      expect(mocks.videoPlaylistMoveEntry).toHaveBeenCalledWith(5, 0, 1),
    );
    fireEvent.click(screen.getByRole('button', { name: 'Remove Second video from the list' }));
    await waitFor(() =>
      expect(mocks.videoPlaylistRemoveEntry).toHaveBeenCalledWith(5, 1),
    );
  });

  it('deletes a list with a two-step confirm', async () => {
    await renderManager();
    fireEvent.click(screen.getByRole('button', { name: 'Delete Mix' }));
    expect(mocks.videoPlaylistDelete).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Confirm delete Mix' }));
    await waitFor(() => expect(mocks.videoPlaylistDelete).toHaveBeenCalledWith(5));
  });
});

describe('VideoPlaylists create feedback (F4)', () => {
  it('explains a disabled Create button and confirms the created list', async () => {
    await renderManager();
    // Empty name: the button is disabled AND the page says why.
    expect(screen.getByRole('button', { name: 'Create list' }).hasAttribute('disabled')).toBe(true);
    expect(screen.getByText(/enter a name to enable/i)).toBeTruthy();
    // Type a name, submit, and a success notice appears with the name.
    const input = screen.getByLabelText('New playlist name');
    fireEvent.change(input, { target: { value: 'Road trip' } });
    fireEvent.submit(input.closest('form') as HTMLFormElement);
    await waitFor(() => expect(screen.getByText(/created "Road trip"/i)).toBeTruthy());
    // The input is cleared for the next list.
    expect((input as HTMLInputElement).value).toBe('');
  });

  it('shows the entry count per list', async () => {
    await renderManager();
    // LIST has two entries (from the shared mock).
    expect(screen.getByText(/2 videos/i)).toBeTruthy();
  });

  it('surfaces the duplicate-add refusal inline', async () => {
    mocks.videoPlaylistAddLink.mockRejectedValueOnce(
      'that video is already in this list',
    );
    await renderManager();
    const select = screen.getByLabelText(/Link to add to Mix/) as HTMLSelectElement;
    fireEvent.change(select, { target: { value: String(LINKS[0]!.id) } });
    fireEvent.click(screen.getByRole('button', { name: 'Add' }));
    await waitFor(() =>
      expect(screen.getByText(/that video is already in this list/i)).toBeTruthy(),
    );
  });
});

describe('VideoPlaylists last-playlist restore (Package C)', () => {
  beforeEach(() => {
    // The prefs store is module-global: park a distinct baseline cue so a
    // previous test's write never suppresses this test's write (the store
    // skips rewriting unchanged values, same convention as VideoDock's
    // session-prefs reset).
    videoSessionPrefs.saveLastPlaylist({ id: 0, index: 0 });
  });

  it('stores the restart cue when Play list is pressed', async () => {
    await renderManager();
    fireEvent.click(screen.getByRole('button', { name: 'Play list' }));
    await waitFor(() =>
      expect(mocks.setSetting).toHaveBeenCalledWith(
        'video.lastPlaylist',
        '{"id":5,"index":0}',
      ),
    );
  });

  it('offers Resume for the stored last playlist and cues the saved entry', async () => {
    mocks.getSetting.mockResolvedValue('{"id":5,"index":1}');
    const view = await renderManager();
    const resume = await screen.findByRole('button', { name: /Resume "Mix"/i });
    fireEvent.click(resume);
    await waitFor(() => expect(view.dock.queue.length).toBe(2));
    // The clicked entry is the SECOND one (index 1) — the dock cued it.
    expect(view.dock.queueIndex).toBe(1);
    // The clicked cue is stored (it differs from the baseline parked in
    // beforeEach).
    await waitFor(() =>
      expect(mocks.setSetting).toHaveBeenCalledWith(
        'video.lastPlaylist',
        '{"id":5,"index":1}',
      ),
    );
  });

  it('offers no Resume when nothing was stored or the list is gone', async () => {
    await renderManager();
    await waitFor(() =>
      expect(screen.queryByRole('button', { name: /Resume/i })).toBeNull(),
    );
  });
});

describe('recencyLabel (recently played)', () => {
  const now = 1_700_000_000;

  it('labels fresh to month-old plays, clamping clock skew', () => {
    expect(recencyLabel(now - 10, now)).toBe('just now');
    expect(recencyLabel(now - 60, now)).toBe('1 min ago');
    expect(recencyLabel(now - 5 * 60, now)).toBe('5 min ago');
    expect(recencyLabel(now - 3600, now)).toBe('1 hour ago');
    expect(recencyLabel(now - 3 * 86400, now)).toBe('3 days ago');
    expect(recencyLabel(now - 40 * 86400, now)).toBe('a while ago');
    // A timestamp in the future (clock skew) is still "just now".
    expect(recencyLabel(now + 100, now)).toBe('just now');
  });
});

describe('VideoPlaylists recently played', () => {
  const NOW_SECS = 1_700_000_000;
  const RECENT = [
    {
      link_id: 42,
      video_id: 'oAVhUAaVCVQ',
      title: 'First video',
      played_at: NOW_SECS - 2 * 3600,
    },
    {
      link_id: 45,
      video_id: '',
      title: 'Broken video',
      played_at: NOW_SECS - 90,
    },
  ];

  beforeEach(() => {
    mocks.videoRecentlyPlayed.mockResolvedValue(RECENT);
    // The component derives recency from Date.now(); pin it so the labels
    // are deterministic (restored in the afterEach below).
    vi.spyOn(Date, 'now').mockReturnValue(NOW_SECS * 1000);
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('renders recent rows with title and relative recency', async () => {
    await renderManager();
    await screen.findByTestId('recently-played');
    expect(screen.getByText(/First video — 2 hours ago/)).toBeTruthy();
    expect(screen.getByRole('button', { name: /Play First video/i })).toBeTruthy();
  });

  it('renders a blanked video_id row title-only and not playable', async () => {
    await renderManager();
    await screen.findByTestId('recently-played');
    expect(screen.getByText(/Broken video/)).toBeTruthy();
    expect(screen.queryByRole('button', { name: /Play Broken video/i })).toBeNull();
  });

  it('plays a recent row through the same dock hand-off', async () => {
    const view = await renderManager();
    const row = await screen.findByRole('button', { name: /Play First video/i });
    fireEvent.click(row);
    await waitFor(() => expect(view.dock.queue.length).toBe(1));
    expect(view.dock.queue[0]).toEqual({
      linkId: 42,
      videoId: 'oAVhUAaVCVQ',
      title: 'First video',
    });
  });

  it('asks the bridge for a bounded list', async () => {
    await renderManager();
    await waitFor(() =>
      expect(mocks.videoRecentlyPlayed).toHaveBeenCalledWith(8),
    );
  });

  it('hides the section when there is no history', async () => {
    mocks.videoRecentlyPlayed.mockResolvedValue([]);
    await renderManager();
    await waitFor(() =>
      expect(screen.queryByTestId('recently-played')).toBeNull(),
    );
  });
});

describe('VideoPlaylists sleep timer', () => {
  it('shows nothing while Off and counts down once armed', async () => {
    await renderManager();
    expect(screen.queryByTestId('sleep-timer-remaining')).toBeNull();
    vi.useFakeTimers();
    try {
      fireEvent.change(screen.getByLabelText('Sleep timer'), {
        target: { value: '15' },
      });
      act(() => {
        vi.advanceTimersByTime(0);
      });
      expect(screen.getByTestId('sleep-timer-remaining').textContent).toMatch(
        /15 min left/,
      );
      act(() => {
        vi.advanceTimersByTime(60_000);
      });
      expect(screen.getByTestId('sleep-timer-remaining').textContent).toMatch(
        /14 min left/,
      );
    } finally {
      vi.useRealTimers();
    }
  });

  it('pauses the video gate and local audio when it fires', async () => {
    await renderManager();
    vi.useFakeTimers();
    try {
      fireEvent.change(screen.getByLabelText('Sleep timer'), {
        target: { value: '15' },
      });
      act(() => {
        vi.advanceTimersByTime(15 * 60_000);
      });
      expect(mocks.videoGate.pauseActive).toHaveBeenCalledTimes(1);
      expect(mocks.pauseLocal).toHaveBeenCalledTimes(1);
      // The countdown is gone once the timer has fired.
      expect(screen.queryByTestId('sleep-timer-remaining')).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it('choosing Off cancels the armed timer', async () => {
    await renderManager();
    vi.useFakeTimers();
    try {
      const select = screen.getByLabelText('Sleep timer');
      fireEvent.change(select, { target: { value: '15' } });
      fireEvent.change(select, { target: { value: '0' } });
      expect(screen.queryByTestId('sleep-timer-remaining')).toBeNull();
      act(() => {
        vi.advanceTimersByTime(20 * 60_000);
      });
      expect(mocks.videoGate.pauseActive).not.toHaveBeenCalled();
      expect(mocks.pauseLocal).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });
});
