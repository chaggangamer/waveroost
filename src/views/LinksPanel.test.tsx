// @vitest-environment jsdom
/**
 * LinksPanel: rows use the shared add-to-playlist menu (no
 * per-row select+Add pair), a checkbox toolbar adds the selected links to
 * one list, and Remove uses the two-step confirm.
 */
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { LinksPanel } from './LinksPanel';

const mocks = vi.hoisted(() => ({
  linkList: vi.fn(),
  linkAdd: vi.fn(),
  linkDelete: vi.fn(),
  linkOpenExternal: vi.fn(),
  linksAddBulk: vi.fn(),
  videoPlaylistList: vi.fn(),
  videoPlaylistAddLink: vi.fn(),
  videoPlaylistCreate: vi.fn(),
}));

vi.mock('../bridge', () => mocks);

const LINK = {
  id: 42,
  url: 'https://www.youtube.com/watch?v=oAVhUAaVCVQ',
  video_id: 'oAVhUAaVCVQ',
  title: 'Test video',
  date_added: 1,
};

const LINK2 = { ...LINK, id: 43, title: 'Second video' };

beforeEach(() => {
  vi.resetAllMocks();
  mocks.linkList.mockResolvedValue([LINK]);
  mocks.videoPlaylistList.mockResolvedValue([
    { id: 7, name: 'Mix', date_added: 1, entries: [] },
  ]);
  // A successful add resolves like the real bridge; the duplicate test
  // overrides this with its rejection.
  mocks.videoPlaylistAddLink.mockResolvedValue(undefined);
  mocks.videoPlaylistCreate.mockResolvedValue({ id: 9, name: 'x', date_added: 1, entries: [] });
  mocks.linkDelete.mockResolvedValue(undefined);
});

afterEach(() => {
  cleanup();
});

async function renderPanel(): Promise<void> {
  render(<LinksPanel onPlayHere={vi.fn()} />);
  await waitFor(() => expect(screen.getByText('Test video')).toBeTruthy());
}

describe('LinksPanel add-to-playlist (F4, shared menu)', () => {
  it('adds a link through the shared menu (no per-row select)', async () => {
    await renderPanel();
    // The cluttered per-row select+Add pair is gone.
    expect(screen.queryByLabelText(/Choose a video playlist/)).toBeNull();
    // The menu lists the playlist by name and calls the bridge.
    fireEvent.click(screen.getByLabelText('Add Test video to playlist'));
    fireEvent.click(screen.getByRole('button', { name: 'Mix' }));
    await waitFor(() => expect(mocks.videoPlaylistAddLink).toHaveBeenCalledWith(7, 42));
    expect(await screen.findByText(/added to "Mix"/i)).toBeTruthy();
  });

  it('shows the duplicate refusal inline without losing the row', async () => {
    mocks.videoPlaylistAddLink.mockRejectedValue('that video is already in this list');
    await renderPanel();
    fireEvent.click(screen.getByLabelText('Add Test video to playlist'));
    fireEvent.click(screen.getByRole('button', { name: 'Mix' }));
    await waitFor(() =>
      expect(screen.getByText(/that video is already in this list/i)).toBeTruthy(),
    );
    // The row survives (it was NOT removed by a failed add).
    expect(screen.getByText('Test video')).toBeTruthy();
  });

  it('New list… creates a playlist and adds the link', async () => {
    await renderPanel();
    fireEvent.click(screen.getByLabelText('Add Test video to playlist'));
    fireEvent.click(screen.getByTestId('video-row-menu-new'));
    const input = screen.getByLabelText('New list name') as HTMLInputElement;
    fireEvent.change(input, { target: { value: 'Fresh' } });
    fireEvent.submit(input.closest('form') as HTMLFormElement);
    await waitFor(() => expect(mocks.videoPlaylistCreate).toHaveBeenCalledWith('Fresh'));
    await waitFor(() => expect(mocks.videoPlaylistAddLink).toHaveBeenCalledWith(9, 42));
  });
});

describe('LinksPanel checkbox toolbar', () => {
  it('adds the selected links to one playlist and reports the count', async () => {
    mocks.linkList.mockResolvedValue([LINK, LINK2]);
    await renderPanel();
    fireEvent.click(screen.getByLabelText('Select link Test video'));
    fireEvent.click(screen.getByLabelText('Select link Second video'));
    const toolbar = screen.getByTestId('links-toolbar');
    expect(toolbar.textContent).toContain('Add 2 selected');
    fireEvent.click(screen.getByLabelText('Add 2 selected links to playlist'));
    fireEvent.click(screen.getByRole('button', { name: 'Mix' }));
    await waitFor(() => expect(mocks.videoPlaylistAddLink).toHaveBeenCalledWith(7, 42));
    await waitFor(() => expect(mocks.videoPlaylistAddLink).toHaveBeenCalledWith(7, 43));
    expect(await screen.findByText(/Added 2 of 2 selected/)).toBeTruthy();
  });
});

describe('LinksPanel two-step remove', () => {
  it('removes only on the second click', async () => {
    await renderPanel();
    const del = () => screen.getByLabelText('Remove Test video');
    fireEvent.click(del());
    expect(screen.getByLabelText('Confirm remove Test video').textContent).toBe('Really delete?');
    expect(mocks.linkDelete).not.toHaveBeenCalled();
    fireEvent.click(screen.getByLabelText('Confirm remove Test video'));
    await waitFor(() => expect(mocks.linkDelete).toHaveBeenCalledWith(42));
  });
});

// P1.5: the row actions must keep their text on one line even at narrow
// widths (the owner's report: "Remove wraps onto its own line"), and the
// title must ellipsize instead of being cut without indication.
describe('LinksPanel row layout (P1.5)', () => {
  it('keeps action button text unwrapped and the title ellipsized', async () => {
    await renderPanel();
    const remove = screen.getByLabelText('Remove Test video');
    expect(remove.style.whiteSpace).toBe('nowrap');
    expect(remove.style.flexGrow).toBe('0');
    expect(remove.style.flexShrink).toBe('0');
    const playHere = screen.getByLabelText('Play Test video in the app');
    expect(playHere.style.whiteSpace).toBe('nowrap');
    const open = screen.getByLabelText('Open Test video in the system browser');
    expect(open.style.whiteSpace).toBe('nowrap');
    // Title button: shrinkable (minWidth 0) + ellipsis.
    const title = screen.getByLabelText('Open Test video in the system browser');
    const titleButton = title.closest('span')?.querySelector('button');
    expect(titleButton?.style.whiteSpace).toBe('nowrap');
    expect(titleButton?.style.textOverflow).toBe('ellipsis');
  });
});
