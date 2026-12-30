// @vitest-environment jsdom
/**
 * LibraryPanel focused tests. The bridge is mocked; the real player/IPC
 * are never touched.
 *
 * Covered here:
 *  - the inline playlist picker refuses a second add while one is in
 *    flight (the shell deliberately allows the same track twice in a
 *    playlist, so a rapid double-click would create a duplicate row);
 *  - the empty library renders its empty state with the actionable hint.
 */
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { LibraryPanel } from './LibraryPanel';
import type { LibraryPage, Link, Playlist, ScanStatus, Track } from '../bridge';

const mocks = vi.hoisted(() => ({
  libraryCount: vi.fn(),
  libraryBrowse: vi.fn(),
  libraryScanStatus: vi.fn(),
  favoriteList: vi.fn(),
  linkList: vi.fn(),
  onFileDrop: vi.fn(),
  playlistList: vi.fn(),
  playlistAddTracks: vi.fn(),
  playlistCreate: vi.fn(),
  videoPlaylistList: vi.fn(),
  videoPlaylistAddLink: vi.fn(),
  videoPlaylistCreate: vi.fn(),
  libraryScan: vi.fn(),
  addLibraryLocation: vi.fn(),
  chooseLibraryFolder: vi.fn(),
  listLibraryLocations: vi.fn(),
  libraryRemovedTracks: vi.fn(),
  libraryRestoreRemovedTracks: vi.fn(),
  libraryRemoveTrack: vi.fn(),
  libraryRemoveLocation: vi.fn(),
  dockPlayList: vi.fn(),
}));

vi.mock('../bridge', () => mocks);

// The shared dock is a context provider in production; the test stubs it
// with the same hand-off seam (playList) LibraryPanel uses for "Play here".
vi.mock('./VideoDock', () => ({
  VideoDockProvider: ({ children }: { children: React.ReactNode }) => <>{children}</>,
  useVideoDock: () => ({ playList: mocks.dockPlayList }),
  RepeatMenu: () => null,
}));

const track: Track = {
  id: 5,
  path: 'music/song.mp3',
  title: 'Song',
  artists: ['A'],
  album: null,
  album_artist: null,
  track_no: null,
  disc_no: null,
  duration_sec: 120,
  date_added: 0,
  album_art: null,
  missing: false,
};

const idleScan: ScanStatus = {
  running: false,
  files_seen: 0,
  ingested: 0,
  failed: 0,
  skipped_unsupported: 0,
  unchanged: 0,
  cancelled: false,
  elapsed_ms: null,
  root: null,
  error: null,
  missing_flagged: 0,
  relinked: 0,
  root_warnings: [],
};

beforeEach(() => {
  vi.clearAllMocks();
  mocks.libraryCount.mockResolvedValue(1);
  const page: LibraryPage = { items: [track], next_after: null };
  mocks.libraryBrowse.mockResolvedValue(page);
  mocks.libraryScanStatus.mockResolvedValue(idleScan);
  mocks.favoriteList.mockResolvedValue([]);
  mocks.linkList.mockResolvedValue([] as Link[]);
  mocks.videoPlaylistList.mockResolvedValue([]);
  mocks.onFileDrop.mockResolvedValue(() => undefined);
  mocks.listLibraryLocations.mockResolvedValue([]);
  mocks.libraryRemovedTracks.mockResolvedValue([]);
  mocks.libraryRemoveTrack.mockResolvedValue(undefined);
  mocks.libraryRemoveLocation.mockResolvedValue(undefined);
  mocks.libraryRestoreRemovedTracks.mockResolvedValue(1);
});

afterEach(() => {
  cleanup();
});

describe('LibraryPanel', () => {
  it('a rapid double-click on a playlist choice adds the track once', async () => {
    mocks.playlistList.mockResolvedValue([
      { id: 7, name: 'Chill', track_count: 0, date_added: 0 } as Playlist,
    ]);
    mocks.playlistAddTracks.mockResolvedValue(undefined);
    render(<LibraryPanel />);

    // The row (and its picker button) appears once the page resolves.
    await screen.findByText('Song — A');
    fireEvent.click(screen.getByLabelText('Add Song to a playlist'));
    await screen.findByText('Chill');

    const choice = screen.getByRole('button', { name: 'Chill' });
    fireEvent.click(choice);
    fireEvent.click(choice);
    await act(async () => {});

    expect(mocks.playlistAddTracks).toHaveBeenCalledTimes(1);
    expect(mocks.playlistAddTracks).toHaveBeenCalledWith(7, [5]);
  });

  it('an empty library shows the empty state, not an error', async () => {
    mocks.libraryCount.mockResolvedValue(0);
    mocks.libraryBrowse.mockResolvedValue({ items: [], next_after: null });
    render(<LibraryPanel />);
    expect(await screen.findByTestId('library-empty')).toBeTruthy();
  });

  // ---- Requests 1-3: generalized two-step removal ----

  it('a present track removes after the two-step confirm with the owner copy', async () => {
    render(<LibraryPanel />);
    await screen.findByText('Song — A');
    // First click arms (no call yet).
    fireEvent.click(screen.getByLabelText('Remove Song from the library'));
    expect(mocks.libraryRemoveTrack).not.toHaveBeenCalled();
    expect(screen.getByText(/The file stays on your computer/)).toBeTruthy();
    // Second click executes through the generalized command.
    fireEvent.click(screen.getByLabelText('Confirm remove Song from the library'));
    await act(async () => {});
    expect(mocks.libraryRemoveTrack).toHaveBeenCalledWith(5);
  });

  it('a missing track removes through the same generalized flow', async () => {
    const missingTrack: Track = { ...track, id: 9, missing: true };
    mocks.libraryBrowse.mockResolvedValue({ items: [missingTrack], next_after: null });
    render(<LibraryPanel />);
    await screen.findByText('Song — A');
    fireEvent.click(screen.getByLabelText('Remove Song from the library'));
    fireEvent.click(screen.getByLabelText('Confirm remove Song from the library'));
    await act(async () => {});
    expect(mocks.libraryRemoveTrack).toHaveBeenCalledWith(9);
  });

  // ---- Request 4: multi-select ----

  it('multi-select builds a selection and removes it with one shared confirm', async () => {
    const second: Track = { ...track, id: 6, title: 'Second' };
    mocks.libraryBrowse.mockResolvedValue({ items: [track, second], next_after: null });
    render(<LibraryPanel />);
    await screen.findByText('Song — A');
    fireEvent.click(screen.getByLabelText('Select Song'));
    fireEvent.click(screen.getByLabelText('Select Second'));
    expect(screen.getByTestId('bulk-count').textContent).toBe('2 selected');
    fireEvent.click(screen.getByTestId('bulk-remove-arm'));
    expect(screen.getByText(/The file stays on your computer/)).toBeTruthy();
    fireEvent.click(screen.getByTestId('bulk-remove-confirm'));
    await act(async () => {});
    expect(mocks.libraryRemoveTrack).toHaveBeenCalledWith(5);
    expect(mocks.libraryRemoveTrack).toHaveBeenCalledWith(6);
    expect(mocks.libraryRemoveTrack).toHaveBeenCalledTimes(2);
  });

  // ---- Request 2: restore control ----

  it('the restore control lists guard rows and restores per item and all', async () => {
    mocks.libraryRemovedTracks.mockResolvedValue([
      { path: 'C:/Music/gone.mp3', removed_at: 1700000000 },
    ]);
    render(<LibraryPanel />);
    const region = await screen.findByTestId('removed-tracks');
    expect(region.textContent).toContain('1 removed from the library');
    // The list is collapsed by default; open it first.
    fireEvent.click(screen.getByRole('button', { name: 'Restore removed tracks' }));
    fireEvent.click(screen.getByLabelText('Restore C:/Music/gone.mp3'));
    await act(async () => {});
    expect(mocks.libraryRestoreRemovedTracks).toHaveBeenCalledWith('C:/Music/gone.mp3');
  });

  it('restore all clears every guard row', async () => {
    mocks.libraryRemovedTracks.mockResolvedValue([
      { path: 'C:/Music/gone.mp3', removed_at: 1700000000 },
      { path: 'C:/Music/other.mp3', removed_at: 1700000100 },
    ]);
    render(<LibraryPanel />);
    await screen.findByTestId('removed-tracks');
    fireEvent.click(screen.getByText('Restore removed tracks'));
    fireEvent.click(screen.getByTestId('restore-all'));
    await act(async () => {});
    expect(mocks.libraryRestoreRemovedTracks).toHaveBeenCalledWith(null);
  });

  // ---- Request 5: folder management ----

  it('lists registered folders and removes one after the shared confirm', async () => {
    mocks.listLibraryLocations.mockResolvedValue([
      { id: 3, path: 'C:/Music' },
    ]);
    render(<LibraryPanel />);
    const region = await screen.findByTestId('library-folders');
    expect(region.textContent).toContain('C:/Music');
    fireEvent.click(screen.getByLabelText('Remove folder C:/Music'));
    expect(mocks.libraryRemoveLocation).not.toHaveBeenCalled();
    expect(screen.getByText(/The file stays on your computer/)).toBeTruthy();
    fireEvent.click(screen.getByLabelText('Confirm remove folder C:/Music'));
    await act(async () => {});
    expect(mocks.libraryRemoveLocation).toHaveBeenCalledWith(3);
  });

  // ---- Request 7: untagged display fallback ----

  it('an untagged track shows the parent folder as the album', async () => {
    const untagged: Track = {
      ...track,
      title: 'some song',
      album: 'Unknown Album',
      path: 'C:/Music/Disco/some song.mp3',
    };
    mocks.libraryBrowse.mockResolvedValue({ items: [untagged], next_after: null });
    render(<LibraryPanel />);
    // Title = the file name (ingest stores the stem); album = the folder.
    await screen.findByText(/some song — A · Disco/);
  });

  it('a tagged track keeps its stored album', async () => {
    render(<LibraryPanel />);
    // track.album is null here; use a tagged variant instead.
    const tagged: Track = { ...track, album: 'Real Album' };
    mocks.libraryBrowse.mockResolvedValue({ items: [tagged], next_after: null });
    render(<LibraryPanel />);
    await screen.findByText(/Song — A · Real Album/);
  });
});

describe('LibraryPanel Saved YouTube section', () => {
  const ytLink: Link = {
    id: 42,
    url: 'https://www.youtube.com/watch?v=oAVhUAaVCVQ',
    video_id: 'oAVhUAaVCVQ',
    title: 'Saved video',
    date_added: 1,
  };

  it('renders saved links in their own section with row actions', async () => {
    mocks.linkList.mockResolvedValue([ytLink]);
    mocks.videoPlaylistList.mockResolvedValue([
      { id: 7, name: 'Mix', date_added: 1, entries: [] },
    ]);
    render(<LibraryPanel />);
    const section = await screen.findByTestId('library-youtube');
    expect(section.textContent).toContain('Saved video');
    // The row offers the same actions as the Links page.
    expect(screen.getByLabelText('Play Saved video in the app')).toBeTruthy();
    expect(screen.getByLabelText('Open Saved video on YouTube')).toBeTruthy();
    expect(screen.getByLabelText('Add Saved video to playlist')).toBeTruthy();
  });

  it('hands the link to the shared dock on Play here', async () => {
    mocks.linkList.mockResolvedValue([ytLink]);
    render(<LibraryPanel />);
    fireEvent.click(await screen.findByLabelText('Play Saved video in the app'));
    expect(mocks.dockPlayList).toHaveBeenCalledWith(
      [{ linkId: 42, videoId: 'oAVhUAaVCVQ', title: 'Saved video' }],
      0,
    );
  });

  it('adds a saved link to a video playlist through the menu', async () => {
    mocks.linkList.mockResolvedValue([ytLink]);
    mocks.videoPlaylistList.mockResolvedValue([
      { id: 7, name: 'Mix', date_added: 1, entries: [] },
    ]);
    mocks.videoPlaylistAddLink.mockResolvedValue(undefined);
    render(<LibraryPanel />);
    fireEvent.click(await screen.findByLabelText('Add Saved video to playlist'));
    fireEvent.click(screen.getByRole('button', { name: 'Mix' }));
    await act(async () => {});
    expect(mocks.videoPlaylistAddLink).toHaveBeenCalledWith(7, 42);
    expect(await screen.findByText(/Added to "Mix"/)).toBeTruthy();
  });

  it('the empty state offers an Add music folder button wired to the folder flow', async () => {
    mocks.libraryCount.mockResolvedValue(0);
    mocks.libraryBrowse.mockResolvedValue({ items: [], next_after: null });
    mocks.chooseLibraryFolder.mockResolvedValue(null); // the user cancels
    mocks.addLibraryLocation.mockResolvedValue(undefined);
    mocks.libraryScan.mockResolvedValue(undefined);
    render(<LibraryPanel />);
    const empty = await screen.findByTestId('library-empty');
    const button = empty.querySelector('button') as HTMLButtonElement;
    expect(button.textContent).toBe('Add music folder');
    fireEvent.click(button);
    await act(async () => {});
    expect(mocks.chooseLibraryFolder).toHaveBeenCalled();
  });
});

// P1.5: the Saved YouTube rows must keep their action text on one line
// (the owner's report: cut-off titles, Remove wrapping onto its own line
// on the Links page — same row pattern).
describe('LibraryPanel Saved YouTube row layout (P1.5)', () => {
  const ytLink: Link = {
    id: 51,
    url: 'https://www.youtube.com/watch?v=oAVhUAaVCVQ',
    video_id: 'oAVhUAaVCVQ',
    title: 'A very long saved video title that would be cut off',
    date_added: 1,
  };

  it('keeps the row action buttons unwrapped', async () => {
    mocks.linkList.mockResolvedValue([ytLink]);
    mocks.videoPlaylistList.mockResolvedValue([
      { id: 7, name: 'Mix', date_added: 1, entries: [] },
    ]);
    render(<LibraryPanel />);
    await screen.findByTestId('library-youtube');
    const playHere = screen.getByLabelText('Play A very long saved video title that would be cut off in the app');
    expect(playHere.style.whiteSpace).toBe('nowrap');
    expect(playHere.style.flexGrow).toBe('0');
    const open = screen.getByLabelText('Open A very long saved video title that would be cut off on YouTube');
    expect(open.style.whiteSpace).toBe('nowrap');
    // The title span ellipsizes instead of being cut without indication.
    const titleSpan = screen.getByTitle(ytLink.url);
    expect(titleSpan.style.whiteSpace).toBe('nowrap');
    expect(titleSpan.style.textOverflow).toBe('ellipsis');
  });
});
