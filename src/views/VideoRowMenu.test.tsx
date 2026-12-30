// @vitest-environment jsdom
/**
 * Shared "Add to playlist" menu: the menu opens, lists the
 * existing video playlists plus "New list…", and routes the pick or the
 * typed new name back to the host.
 */
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { VideoRowMenu } from './VideoRowMenu';
import type { VideoPlaylist } from '../bridge';

const PLAYLISTS: VideoPlaylist[] = [
  { id: 5, name: 'Mix', date_added: 1, entries: [] },
  { id: 6, name: 'Chill', date_added: 2, entries: [] },
];

afterEach(() => {
  cleanup();
});

describe('VideoRowMenu', () => {
  it('opens and lists the playlists plus New list…', () => {
    render(
      <VideoRowMenu playlists={PLAYLISTS} onAdd={vi.fn()} onCreateNew={vi.fn()} label="Test video" />,
    );
    fireEvent.click(screen.getByLabelText('Add Test video to playlist'));
    expect(screen.getByText('Mix')).toBeTruthy();
    expect(screen.getByText('Chill')).toBeTruthy();
    expect(screen.getByTestId('video-row-menu-new')).toBeTruthy();
  });

  it('calls onAdd with the chosen playlist id and closes', () => {
    const onAdd = vi.fn();
    render(
      <VideoRowMenu playlists={PLAYLISTS} onAdd={onAdd} onCreateNew={vi.fn()} label="Test video" />,
    );
    fireEvent.click(screen.getByLabelText('Add Test video to playlist'));
    fireEvent.click(screen.getByText('Mix'));
    expect(onAdd).toHaveBeenCalledWith(5);
    expect(screen.queryByTestId('video-row-menu-list')).toBeNull();
  });

  it('New list… shows a name input and calls onCreateNew with it', () => {
    const onCreateNew = vi.fn();
    render(
      <VideoRowMenu playlists={PLAYLISTS} onAdd={vi.fn()} onCreateNew={onCreateNew} label="Row" />,
    );
    fireEvent.click(screen.getByLabelText('Add Row to playlist'));
    fireEvent.click(screen.getByTestId('video-row-menu-new'));
    const input = screen.getByLabelText('New list name') as HTMLInputElement;
    fireEvent.change(input, { target: { value: 'Fresh' } });
    fireEvent.submit(input.closest('form') as HTMLFormElement);
    expect(onCreateNew).toHaveBeenCalledWith('Fresh');
    expect(screen.queryByTestId('video-row-menu-list')).toBeNull();
  });

  it('an empty name does not call onCreateNew', () => {
    const onCreateNew = vi.fn();
    render(
      <VideoRowMenu playlists={PLAYLISTS} onAdd={vi.fn()} onCreateNew={onCreateNew} label="Row" />,
    );
    fireEvent.click(screen.getByLabelText('Add Row to playlist'));
    fireEvent.click(screen.getByTestId('video-row-menu-new'));
    fireEvent.submit(screen.getByLabelText('New list name').closest('form') as HTMLFormElement);
    expect(onCreateNew).not.toHaveBeenCalled();
  });
});
