// @vitest-environment jsdom
/**
 * QueueDrawer tests. The playback context and bridge are mocked.
 *
 * Covered here:
 *  - rows act on ABSOLUTE queue indices even when several rows carry the
 *    same title (the same track queued twice — each row has its own queue
 *    row id, and React keys stay unique);
 *  - the manual/context source badge exposes its label to the
 *    accessibility tree (a bare span's aria-label is not announced; the
 *    badge needs role="img").
 */
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { QueueDrawer } from './QueueDrawer';
import type { QueueItemDto } from '../bridge';

const mocks = vi.hoisted(() => ({
  usePlayback: vi.fn(),
  playlistList: vi.fn(),
  playlistCreate: vi.fn(),
  playlistAddTracks: vi.fn(),
  queueSaveAsPlaylist: vi.fn(),
}));

vi.mock('../playback/PlaybackProvider', () => ({ usePlayback: mocks.usePlayback }));
vi.mock('../bridge', () => mocks);

function row(id: number, title: string, isCurrent = false): QueueItemDto {
  return {
    id,
    track_id: 5,
    source: 'manual',
    title,
    artists: 'Artist',
    album: null,
    duration_sec: 120,
    album_art: null,
    missing: false,
    is_current: isCurrent,
  };
}

const actions = {
  moveQueued: vi.fn(),
  removeQueued: vi.fn(),
  setShuffle: vi.fn(),
  cycleRepeat: vi.fn(),
  clearManual: vi.fn(),
  clearAll: vi.fn(),
};

beforeEach(() => {
  vi.clearAllMocks();
  mocks.usePlayback.mockReturnValue({
    queue: {
      items: [row(11, 'Same Song', true), row(12, 'Same Song')],
      repeat: 'off',
      shuffle: false,
      position_ms: 0,
      version: 1,
      truncated: false,
    },
    status: { state: 'Playing' },
    actionError: null,
    actions,
  });
});

afterEach(() => {
  cleanup();
});

describe('QueueDrawer', () => {
  it('moves duplicate-titled rows by their absolute queue index', () => {
    const keyErrors: string[] = [];
    const errorSpy = vi.spyOn(console, 'error').mockImplementation((...args: unknown[]) => {
      keyErrors.push(args.map(String).join(' '));
    });
    render(<QueueDrawer open onClose={() => undefined} />);
    errorSpy.mockRestore();

    // Two rows with the SAME title but distinct queue row ids: unique
    // React keys (no duplicate-key warning) and per-row actions.
    const keyProblems = keyErrors.filter((line) => line.includes('unique key'));
    expect(keyProblems).toEqual([]);

    const downButtons = screen.getAllByLabelText('Move Same Song down');
    expect(downButtons).toHaveLength(2);
    const upButtons = screen.getAllByLabelText('Move Same Song up');
    expect(upButtons).toHaveLength(2);

    const firstDown = downButtons[0];
    expect(firstDown).toBeDefined();
    act(() => {
      if (firstDown !== undefined) fireEvent.click(firstDown);
    });
    expect(actions.moveQueued).toHaveBeenLastCalledWith(11, 1);

    const secondUp = upButtons[1];
    expect(secondUp).toBeDefined();
    act(() => {
      if (secondUp !== undefined) fireEvent.click(secondUp);
    });
    expect(actions.moveQueued).toHaveBeenLastCalledWith(12, 0);

    // The current row cannot be removed; the other one can, by its own id.
    const removeButtons = screen.getAllByLabelText('Remove Same Song');
    const firstRemove = removeButtons[0];
    const secondRemove = removeButtons[1];
    expect(firstRemove).toHaveProperty('disabled', true);
    expect(secondRemove).toBeDefined();
    act(() => {
      if (secondRemove !== undefined) fireEvent.click(secondRemove);
    });
    expect(actions.removeQueued).toHaveBeenLastCalledWith(12);
  });

  it('exposes the manual/context source badge accessibly', () => {
    render(<QueueDrawer open onClose={() => undefined} />);
    // role="img" gives the aria-label a role to attach to; without it the
    // label is dropped by assistive tech on a plain span.
    const badges = screen.getAllByRole('img', { name: 'segment manual' });
    expect(badges).toHaveLength(2);
    const firstBadge = badges[0];
    expect(firstBadge?.getAttribute('title')).toBe('Queued manually');
  });

  it('a rapid double-click on a playlist choice adds the track once', async () => {
    // Single-row fixture (the shared beforeEach has two same-titled rows,
    // which would render two pickers for the shared track_id).
    mocks.usePlayback.mockReturnValue({
      queue: {
        items: [row(11, 'Same Song', true)],
        repeat: 'off',
        shuffle: false,
        position_ms: 0,
        version: 1,
        truncated: false,
      },
      status: { state: 'Playing' },
      actionError: null,
      actions,
    });
    // The shell allows the same track twice in a playlist, so a second
    // add while the first is still in flight would create a duplicate row.
    mocks.playlistList.mockResolvedValue([
      { id: 7, name: 'Chill', track_count: 0, date_added: 0 },
    ]);
    mocks.playlistAddTracks.mockResolvedValue(undefined);
    render(<QueueDrawer open onClose={() => undefined} />);

    await act(async () => {
      fireEvent.click(screen.getByLabelText('Add Same Song to a playlist'));
    });
    const choice = screen.getByRole('button', { name: 'Chill' });
    fireEvent.click(choice);
    fireEvent.click(choice);
    await act(async () => {});

    expect(mocks.playlistAddTracks).toHaveBeenCalledTimes(1);
    expect(mocks.playlistAddTracks).toHaveBeenCalledWith(7, [5]);
  });
});
