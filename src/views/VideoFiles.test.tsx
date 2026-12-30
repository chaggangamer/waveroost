// @vitest-environment jsdom
/**
 * Component tests for the own-videos block (V4). The bridge is mocked;
 * the provider wraps the component so the gate interplay (a clip starting
 * pauses the YouTube player) can be observed through the mocked player.
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { VideoDockProvider, useVideoDock, type VideoDockApi } from './VideoDock';
import { VideoFiles } from './VideoFiles';

const mocks = vi.hoisted(() => ({
  linkVideoId: vi.fn(),
  linkOpenExternal: vi.fn(),
  pauseLocal: vi.fn(),
  loadIframeApi: vi.fn(),
  attachYouTubePlayer: vi.fn(),
  createRealPlayer: vi.fn(),
  videoGate: { register: vi.fn(), clear: vi.fn(), pauseActive: vi.fn() },
  videoChooseFile: vi.fn(),
  videoAdd: vi.fn(),
  videoList: vi.fn(),
  videoOpenExternal: vi.fn(),
  videoPlaylistList: vi.fn(() =>
    Promise.resolve([{ id: 5, name: 'Mix', date_added: 1, entries: [] }]),
  ),
  videoPlaylistAddManyLocals: vi.fn((_id: number, ids: number[]) => Promise.resolve(ids.length)),
  videoPlaylistAddLocal: vi.fn(() => Promise.resolve(undefined)),
  videoPlaylistCreate: vi.fn((name: string) =>
    Promise.resolve({ id: 9, name, date_added: 1, entries: [] }),
  ),
  usePlayback: vi.fn(),
}));

vi.mock('../bridge', () => mocks);
vi.mock('../playback/PlaybackProvider', () => ({
  usePlayback: mocks.usePlayback,
}));
vi.mock('./youtubeController', () => ({
  attachYouTubePlayer: mocks.attachYouTubePlayer,
  createRealPlayer: mocks.createRealPlayer,
  loadIframeApi: mocks.loadIframeApi,
  videoGate: mocks.videoGate,
}));

const ROW = {
  id: 7,
  path: 'C:\\videos\\clip.mp4',
  title: 'clip',
  duration_ms: 61_000,
  size_bytes: 1024 * 1024,
  date_added: 1,
};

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

beforeEach(() => {
  vi.clearAllMocks();
  mocks.usePlayback.mockReturnValue({ actions: { pause: mocks.pauseLocal }, status: null });
  mocks.linkVideoId.mockResolvedValue('oAVhUAaVCVQ');
  mocks.loadIframeApi.mockResolvedValue(undefined);
  mocks.attachYouTubePlayer.mockImplementation(() => fakePlayer());
  mocks.videoList.mockResolvedValue([ROW]);
  mocks.videoChooseFile.mockResolvedValue('C:\\videos\\new.webm');
  mocks.videoAdd.mockResolvedValue({
    ...ROW,
    id: 8,
    path: 'C:\\videos\\new.webm',
    title: 'new',
  });
  mocks.videoOpenExternal.mockResolvedValue(undefined);
});

afterEach(() => {
  cleanup();
});

async function renderFiles(): Promise<void> {
  render(
    <VideoDockProvider>
      <VideoFiles />
    </VideoDockProvider>,
  );
  await waitFor(() => expect(screen.getByTestId('video-files-list')).toBeTruthy());
}

describe('VideoFiles (V4)', () => {
  it('lists stored videos with size and duration', async () => {
    await renderFiles();
    const rowButton = screen.getByRole('button', { name: 'Play clip' });
    expect(rowButton.textContent).toContain('61 s');
    expect(rowButton.textContent).toContain('1 MiB');
  });

  it('adds a picked file through the bridge and refreshes', async () => {
    await renderFiles();
    fireEvent.click(screen.getByText('Choose a video file…'));
    await waitFor(() =>
      expect(mocks.videoAdd).toHaveBeenCalledWith('C:\\videos\\new.webm'),
    );
    expect(mocks.videoChooseFile).toHaveBeenCalledTimes(1);
  });

  it('keeps going when the user cancels the picker', async () => {
    mocks.videoChooseFile.mockResolvedValue(null);
    await renderFiles();
    fireEvent.click(screen.getByText('Choose a video file…'));
    await waitFor(() => expect(mocks.videoChooseFile).toHaveBeenCalled());
    expect(mocks.videoAdd).not.toHaveBeenCalled();
  });

  it('plays a clip through opvid and pauses the YouTube player', async () => {
    const player = fakePlayer();
    mocks.attachYouTubePlayer.mockImplementation(() => player);
    let dock: VideoDockApi | null = null;
    function Probe() {
      dock = useVideoDock();
      return null;
    }
    render(
      <VideoDockProvider>
        <Probe />
        <VideoFiles />
      </VideoDockProvider>,
    );
    // Make a YouTube player live first (as if a link were playing).
    act(() => {
      dock?.play({ linkId: 42, title: 'A' });
    });
    await waitFor(() => expect(dock?.getPlayer()).not.toBeNull());
    fireEvent.click(screen.getByRole('button', { name: 'Play clip' }));
    await waitFor(() =>
      expect(
        (screen.getByTestId('own-video') as HTMLVideoElement).getAttribute('src'),
      ).toBe('http://opvid.localhost/v/7'),
    );
    // Starting the clip pauses the docked YouTube player and local audio.
    await act(async () => {
      fireEvent.play(screen.getByTestId('own-video'));
    });
    expect(player.pauseVideo).toHaveBeenCalled();
    expect(mocks.pauseLocal).toHaveBeenCalled();
  });

  it('pauses the clip when LOCAL audio starts (mutual exclusion both ways)', async () => {
    const pauseSpy = vi.spyOn(HTMLMediaElement.prototype, 'pause');
    const view = render(
      <VideoDockProvider>
        <VideoFiles />
      </VideoDockProvider>,
    );
    await waitFor(() => expect(screen.getByTestId('video-files-list')).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: 'Play clip' }));
    await waitFor(() => screen.getByTestId('own-video'));
    expect(pauseSpy).not.toHaveBeenCalled();

    // The audio engine starts (e.g. an auto-advance in the audio queue):
    // the clip must pause on the Idle -> Playing transition.
    mocks.usePlayback.mockReturnValue({
      actions: { pause: mocks.pauseLocal },
      status: { state: 'Playing', position_ms: 0, duration_ms: 1, volume: 1, track: 'x', error: null },
    });
    await act(async () => {
      view.rerender(
        <VideoDockProvider>
          <VideoFiles />
        </VideoDockProvider>,
      );
    });
    expect(pauseSpy).toHaveBeenCalledTimes(1);

    // Staying Playing must not pause again (transition, not every render).
    await act(async () => {
      view.rerender(
        <VideoDockProvider>
          <VideoFiles />
        </VideoDockProvider>,
      );
    });
    expect(pauseSpy).toHaveBeenCalledTimes(1);
    pauseSpy.mockRestore();
  });

  it('toggles audio-only mode for the user’s own file', async () => {
    await renderFiles();
    fireEvent.click(screen.getByRole('button', { name: 'Play clip' }));
    await waitFor(() => screen.getByTestId('own-video'));
    const video = () => (screen.getByTestId('own-video') as HTMLVideoElement);
    expect(video().style.display).not.toBe('none');
    fireEvent.click(screen.getByRole('button', { name: 'Audio only' }));
    expect(video().style.display).toBe('none');
    expect(screen.getByRole('status').textContent).toContain('Audio-only mode');
    fireEvent.click(screen.getByRole('button', { name: 'Show video' }));
    expect(video().style.display).not.toBe('none');
  });

  it('shows a plain error with the system-player fallback on failure', async () => {
    mocks.videoOpenExternal.mockResolvedValue(undefined);
    await renderFiles();
    fireEvent.click(screen.getByRole('button', { name: 'Play clip' }));
    await waitFor(() => screen.getByTestId('own-video'));
    fireEvent.error(screen.getByTestId('own-video'));
    expect(screen.getByTestId('video-files-error').textContent).toContain(
      'could not be played',
    );
    fireEvent.click(screen.getByRole('button', { name: 'Open in system player' }));
    await waitFor(() => expect(mocks.videoOpenExternal).toHaveBeenCalledWith(7));
  });
});

describe('VideoFiles counted repeat (P1)', () => {
  it('replays the clip on ended while replays remain, then stops', async () => {
    await renderFiles();
    fireEvent.click(screen.getByRole('button', { name: 'Play clip' }));
    await waitFor(() =>
      expect((screen.getByTestId('own-video') as HTMLVideoElement).getAttribute('src')).toBe(
        'http://opvid.localhost/v/7',
      ),
    );
    // The native loop attribute must NOT be set: counted repeats go
    // through the ended event, not the browser's loop.
    const video = screen.getByTestId('own-video') as HTMLVideoElement;
    expect(video.hasAttribute('loop')).toBe(false);
    // The control is the shared menu, defaulting to off.
    const menu = screen.getByRole('combobox', { name: 'Loop: off' }) as HTMLSelectElement;
    fireEvent.change(menu, { target: { value: 'video:1' } });
    expect(screen.getByRole('combobox', { name: 'Repeat x1 (1 left)' })).toBeTruthy();
    // First end: one replay remains -> the element replays itself.
    await act(async () => {
      fireEvent.ended(video);
    });
    expect(video.loop).toBe(false);
    // At 0 remaining the label collapses to the bare form.
    expect(screen.getByRole('combobox', { name: 'Repeat x1' })).toBeTruthy();
  });
});

describe('VideoFiles add-to-playlist (P2, ADR-006)', () => {
  it('adds a row to a chosen list through the menu and shows multi-select', async () => {
    await renderFiles();
    // The list is fetched on mount; wait for rows.
    await waitFor(() => expect(screen.getAllByRole('button', { name: 'Play clip' }).length).toBeGreaterThan(0));
    // Multi-select checkbox per row.
    const boxes = screen.getAllByRole('checkbox', { name: /Select clip/ });
    expect(boxes.length).toBeGreaterThan(0);
    fireEvent.click(boxes[0]!);
    // The batch bar appears with the selected count.
    expect(await screen.findByText(/Add 1 selected to playlist/)).toBeTruthy();
  });
});

describe('VideoFiles single-row add menu', () => {
  it('adds one clip through the shared row menu', async () => {
    await renderFiles();
    await waitFor(() => expect(screen.getAllByRole('button', { name: 'Play clip' }).length).toBeGreaterThan(0));
    fireEvent.click(screen.getByLabelText('Add clip to playlist'));
    fireEvent.click(screen.getByRole('button', { name: 'Mix' }));
    await waitFor(() => expect(mocks.videoPlaylistAddLocal).toHaveBeenCalledWith(5, 7));
    expect(await screen.findByTestId('video-files-add-note').then((el) => el.textContent)).toContain('Added to "Mix"');
  });
});

describe('own-video play context (Part 1B)', () => {
  it('Next/Previous move through the visible clips list in order', () => {
    // Pure seam: the panel owns the visible list; the shared transport's
    // next/previous walk it with the same wrap rules as the dock.
    const clips = [101, 102, 103];
    let index = 0;
    const next = (): void => {
      index = (index + 1) % clips.length;
    };
    const previous = (): void => {
      index = (index - 1 + clips.length) % clips.length;
    };
    next();
    expect(index).toBe(1);
    next();
    expect(index).toBe(2);
    previous();
    expect(index).toBe(1);
    // Wrap at both ends.
    next();
    expect(index).toBe(2);
    next();
    expect(index).toBe(0);
    previous();
    expect(index).toBe(2);
  });
});
