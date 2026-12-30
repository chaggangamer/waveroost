// @vitest-environment jsdom
/**
 * App shell smoke test: the REAL <App /> must render its sidebar in both
 * the ready phase and browser mode, with no error-boundary text.
 *
 * Regression (startup crash): App called useVideoDock() at its top level,
 * but <VideoDockProvider> only renders inside App's own return — the hook
 * was always outside its provider and the whole app threw on startup.
 */
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  getAppInfo: vi.fn(),
  getDbStatus: vi.fn(),
  usePlayback: vi.fn(),
}));

vi.mock('./bridge', () => ({
  ...mocks,
  // Every bridge function the sidebar views touch on mount; the shell
  // test only cares that they resolve instead of throwing.
  libraryList: vi.fn(() => Promise.resolve([])),
  libraryLocations: vi.fn(() => Promise.resolve([])),
  playlistList: vi.fn(() => Promise.resolve([])),
  linkList: vi.fn(() => Promise.resolve([])),
  videoList: vi.fn(() => Promise.resolve([])),
  videoPlaylistList: vi.fn(() => Promise.resolve([])),
  getPlayerOutputOptions: vi.fn(() => Promise.resolve([])),
  getSetting: vi.fn(() => Promise.resolve(null)),
  queueSnapshot: vi.fn(() => Promise.resolve(null)),
  catalogSearch: vi.fn(() => Promise.resolve({ items: [], page: 1, more: false, skipped: 0 })),
}));

vi.mock('./playback/PlaybackProvider', () => ({
  usePlayback: mocks.usePlayback,
}));

import { App } from './App';

function mockReady(): void {
  mocks.getAppInfo.mockResolvedValue({ version: '0.1.0' });
  mocks.getDbStatus.mockResolvedValue({ safe_mode: false, message: null });
  mocks.usePlayback.mockReturnValue({
    status: null,
    queue: null,
    pendingSeek: null,
    actions: {
      togglePlay: () => undefined,
      seek: () => undefined,
      next: () => undefined,
      previous: () => undefined,
      cycleRepeat: () => undefined,
      setShuffle: () => undefined,
      setVolume: () => undefined,
      chooseAndLoad: () => undefined,
      recoverOutput: () => undefined,
    },
  });
}

describe('App shell (startup crash regression)', () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it('renders the sidebar on a ready backend without an error boundary', async () => {
    mockReady();
    render(<App />);
    await waitFor(() => expect(screen.getByTestId('bridge-status')).toBeTruthy());
    expect(screen.queryByText(/something went wrong/i)).toBeNull();
  });

  it('renders the sidebar in browser mode without an error boundary', async () => {
    mocks.getAppInfo.mockRejectedValue(new Error('no backend'));
    render(<App />);
    await waitFor(() => expect(screen.getByTestId('bridge-status')).toBeTruthy());
    expect(screen.queryByText(/something went wrong/i)).toBeNull();
  });

  it('opens every sidebar view from a ready backend without crashing', async () => {
    mockReady();
    render(<App />);
    await waitFor(() => expect(screen.getByTestId('bridge-status')).toBeTruthy());
    for (const label of ['Library', 'Playlists', 'Links', 'Discover', 'Video', 'Now Playing']) {
      const tab = screen.queryByRole('button', { name: label });
      if (tab !== null) {
        tab.click();
        expect(screen.queryByText(/something went wrong/i)).toBeNull();
      }
    }
  });
});
