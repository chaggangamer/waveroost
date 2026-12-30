// @vitest-environment jsdom
/**
 * Playlists page: ONE unified card list for music and video
 * playlists (badges, counts, kind-appropriate actions, two-step delete)
 * and a create form with an explicit type selector. The bridge and the
 * dock are mocked; no IPC is touched.
 */
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PlaylistsPanel } from './PlaylistsPanel';

const mocks = vi.hoisted(() => ({
  playlistCreate: vi.fn(),
  playlistDelete: vi.fn(),
  playlistDuplicate: vi.fn(),
  playlistExportM3u: vi.fn(),
  playlistImportM3u: vi.fn(),
  playlistList: vi.fn(),  playlistMoveTrack: vi.fn(),
  playlistRemoveTrack: vi.fn(),
  playlistRename: vi.fn(),
  playlistTracks: vi.fn(),
  queueAppendBatch: vi.fn(),
  queuePlayInContext: vi.fn(),
  queuePlayNext: vi.fn(),
  videoPlaylistCreate: vi.fn(),
  videoPlaylistDelete: vi.fn(),
  videoPlaylistList: vi.fn(),
  videoPlaylistRename: vi.fn(),
  dockPlayList: vi.fn(),
}));

vi.mock('../bridge', () => mocks);
vi.mock('./VideoDock', () => ({
  useVideoDock: () => ({ playList: mocks.dockPlayList }),
}));

const MUSIC = { id: 1, name: 'Chill', track_count: 3, date_added: 0 };
const VIDEO = {
  id: 1,
  name: 'Mix',
  date_added: 0,
  entries: [
    {
      link_id: 42,
      position: 0,
      date_added: 1,
      url: 'https://www.youtube.com/watch?v=oAVhUAaVCVQ',
      video_id: 'oAVhUAaVCVQ',
      title: 'First video',
    },
  ],
};

beforeEach(() => {
  vi.clearAllMocks();
  mocks.playlistList.mockResolvedValue([MUSIC]);
  mocks.videoPlaylistList.mockResolvedValue([VIDEO]);
  mocks.playlistDelete.mockResolvedValue(undefined);
  mocks.videoPlaylistDelete.mockResolvedValue(undefined);
  mocks.playlistCreate.mockResolvedValue({ ...MUSIC, id: 9, name: 'New' });
  mocks.videoPlaylistCreate.mockResolvedValue({ ...VIDEO, id: 9, name: 'New' });
  mocks.playlistRename.mockResolvedValue(undefined);
  mocks.videoPlaylistRename.mockResolvedValue(undefined);
  mocks.queuePlayInContext.mockResolvedValue(undefined);
});

afterEach(() => {
  cleanup();
});

describe('PlaylistsPanel unified cards', () => {
  it('shows BOTH kinds as cards with badges and item counts', async () => {
    render(<PlaylistsPanel />);
    await waitFor(() => expect(screen.getByText('MUSIC')).toBeTruthy());
    expect(screen.getByText('VIDEO')).toBeTruthy();
    expect(screen.getByText('Chill')).toBeTruthy();
    expect(screen.getByText('Mix')).toBeTruthy();
    expect(screen.getByText('3 items')).toBeTruthy();
    expect(screen.getByText('1 item')).toBeTruthy();
  });

  it('offers Duplicate and Export only on music cards', async () => {
    render(<PlaylistsPanel />);
    await waitFor(() => expect(screen.getByText('Chill')).toBeTruthy());
    expect(screen.getByLabelText('Duplicate Chill')).toBeTruthy();
    expect(screen.getByLabelText('Export Chill as M3U')).toBeTruthy();
    expect(screen.queryByLabelText('Duplicate Mix')).toBeNull();
    expect(screen.queryByLabelText('Export Mix as M3U')).toBeNull();
  });

  it('renders the import summary message verbatim', async () => {
    mocks.playlistImportM3u.mockResolvedValue({
      playlist: { ...MUSIC, id: 9, name: 'Imported', track_count: 2 },
      added: 2,
      notFound: 1,
      skipped: 3,
      duplicates: 1,
      message: 'Added 2 tracks to Imported: 1 not found, 3 skipped (outside music folders, non-audio, or online), 1 duplicate.',
    });
    render(<PlaylistsPanel />);
    fireEvent.click(await screen.findByRole('button', { name: 'Import M3U…' }));
    await waitFor(() =>
      expect(screen.getByRole('status').textContent).toBe(
        'Added 2 tracks to Imported: 1 not found, 3 skipped (outside music folders, non-audio, or online), 1 duplicate.',
      ),
    );
  });

  it('renders the export summary message verbatim and does nothing on cancel', async () => {
    mocks.playlistExportM3u.mockResolvedValue({
      written: 4,
      skipped: 1,
      message: 'Exported 4 tracks to chill.m3u8. Paths are relative — safe to share. 1 video or online entry skipped.',
    });
    render(<PlaylistsPanel />);
    fireEvent.click(await screen.findByLabelText('Export Chill as M3U'));
    await waitFor(() =>
      expect(screen.getByRole('status').textContent).toBe(
        'Exported 4 tracks to chill.m3u8. Paths are relative — safe to share. 1 video or online entry skipped.',
      ),
    );
    // Cancelled dialog: bridge returns null, notice is cleared, no error.
    mocks.playlistExportM3u.mockResolvedValue(null);
    fireEvent.click(screen.getByLabelText('Export Chill as M3U'));
    await waitFor(() => expect(mocks.playlistExportM3u).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(screen.queryByRole('status')).toBeNull());
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('deletes with a two-step confirm (Really delete?)', async () => {
    render(<PlaylistsPanel />);
    const del = () => screen.getByLabelText('Delete playlist Chill');
    await waitFor(() => expect(del()).toBeTruthy());
    fireEvent.click(del());
    // Armed: the button relabels; nothing is deleted yet.
    expect(screen.getByLabelText('Confirm delete playlist Chill').textContent).toBe('Really delete?');
    expect(mocks.playlistDelete).not.toHaveBeenCalled();
    fireEvent.click(screen.getByLabelText('Confirm delete playlist Chill'));
    await waitFor(() => expect(mocks.playlistDelete).toHaveBeenCalledWith(1));
  });

  it('plays a video playlist through the dock hand-off', async () => {
    render(<PlaylistsPanel />);
    const play = () => screen.getByLabelText('Play video playlist Mix');
    await waitFor(() => expect(play()).toBeTruthy());
    fireEvent.click(play());
    expect(mocks.dockPlayList).toHaveBeenCalledTimes(1);
    const [items, start] = mocks.dockPlayList.mock.calls[0]!;
    expect(items).toEqual([
      { linkId: 42, videoFileId: undefined, videoId: 'oAVhUAaVCVQ', title: 'First video' },
    ]);
    expect(start).toBe(0);
  });

  it('creates through the type selector: Video routes to videoPlaylistCreate', async () => {
    render(<PlaylistsPanel />);
    await waitFor(() => expect(screen.getByText('Chill')).toBeTruthy());
    fireEvent.change(screen.getByLabelText('New playlist name'), { target: { value: 'Later' } });
    fireEvent.change(screen.getByLabelText('Playlist type'), { target: { value: 'video' } });
    fireEvent.click(screen.getByRole('button', { name: 'Create' }));
    await waitFor(() => expect(mocks.videoPlaylistCreate).toHaveBeenCalledWith('Later'));
    expect(mocks.playlistCreate).not.toHaveBeenCalled();
  });

  it('creates through the type selector: Music routes to playlistCreate', async () => {
    render(<PlaylistsPanel />);
    await waitFor(() => expect(screen.getByText('Chill')).toBeTruthy());
    fireEvent.change(screen.getByLabelText('New playlist name'), { target: { value: 'Later' } });
    fireEvent.click(screen.getByRole('button', { name: 'Create' }));
    await waitFor(() => expect(mocks.playlistCreate).toHaveBeenCalledWith('Later'));
    expect(mocks.videoPlaylistCreate).not.toHaveBeenCalled();
  });
});
