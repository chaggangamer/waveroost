// @vitest-environment jsdom
/**
 * ResultRow contract (Waveroost V2 slice B3): one grid row, ONE aligned
 * action group in a single container, two-line-clamped title with a
 * tooltip, license/provider tags, and the three row states (idle, busy,
 * imported) plus the playlist menu. Pure presentational — handlers are
 * spies, no bridge involved.
 */
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ResultRow } from './ResultRow';

afterEach(() => {
  cleanup();
});

const base = {
  title: 'A Very Long Album Title That Should Clamp After Two Lines',
  creator: 'Netlabel Artist',
  license: 'CC BY-SA 4.0',
  provider: 'archive',
  sourceUrl: 'https://archive.org/details/example',
  onListen: vi.fn(),
  onDownload: vi.fn(),
};

describe('ResultRow layout contract', () => {
  it('renders one action group holding Listen, Download, and the playlist menu', () => {
    render(<ResultRow {...base} />);
    const group = screen.getByTestId('result-row-actions');
    expect(group.className).toBe('result-row-actions');
    expect(group.querySelectorAll('button')).toHaveLength(3);
    expect(group.textContent).toContain('Listen');
    expect(group.textContent).toContain('Download');
    expect(group.textContent).toContain('Add to playlist');
    // Every action lives in the SAME group container (the misalignment
    // defect was Listen stacked above Download in separate blocks).
    for (const name of ['Listen to A Very Long Album Title That Should Clamp After Two Lines (CC BY-SA 4.0)', 'Download A Very Long Album Title That Should Clamp After Two Lines (CC BY-SA 4.0)']) {
      expect(group.querySelector(`button[aria-label="${name}"]`)).not.toBeNull();
    }
  });

  it('clamps the title and carries the full text as the tooltip', () => {
    render(<ResultRow {...base} />);
    const title = screen.getByText(base.title);
    expect(title.getAttribute('title')).toBe(base.title);
    expect(title.className).toBe('result-row-title');
  });

  it('shows creator, license tag, provider tag, and the optional meta readout', () => {
    render(<ResultRow {...base} meta="3.4 MB" />);
    expect(screen.getByText('Netlabel Artist').className).toBe('result-row-creator');
    const tags = screen.getAllByText(/CC BY-SA 4.0|archive/);
    expect(tags).toHaveLength(2);
    expect(tags[0]?.getAttribute('title')).toBe(base.sourceUrl);
    expect(screen.getByText('3.4 MB').className).toBe('result-row-meta');
  });

  it('omits the meta slot when the entry carries no duration/size', () => {
    const { container } = render(<ResultRow {...base} />);
    expect(container.querySelector('.result-row-meta')).toBeNull();
  });
});

describe('ResultRow states', () => {
  it('busy replaces the action group with progress, bytes, and Cancel', () => {
    const cancel = vi.fn();
    render(
      <ResultRow
        {...base}
        state="busy"
        busyLabel="42% · 1.2 MB / 3.0 MB"
        busyPercent={42}
        onCancelBusy={cancel}
      />,
    );
    expect(screen.getByRole('status').textContent).toBe('42% · 1.2 MB / 3.0 MB');
    expect(screen.getByRole('progressbar')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(cancel).toHaveBeenCalledTimes(1);
    // No action buttons while busy.
    expect(screen.queryByRole('button', { name: /Listen to/ })).toBeNull();
    expect(screen.queryByRole('button', { name: /Download/ })).toBeNull();
  });

  it('imported shows the badge and the playlist menu instead of Listen/Download', () => {
    render(
      <ResultRow
        {...base}
        state="imported"
        playlists={[{ id: 7, name: 'Chill' }]}
        onAddToPlaylist={vi.fn()}
      />,
    );
    expect(screen.getByText('In library ✓')).toBeTruthy();
    expect(screen.queryByRole('button', { name: /Listen to/ })).toBeNull();
    expect(screen.queryByRole('button', { name: /Download/ })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Add to playlist ▾' }));
    expect(screen.getByRole('button', { name: 'Add to Chill' })).toBeTruthy();
  });

  it('the playlist menu opens, picks, closes, and reports its status line', () => {
    const pick = vi.fn();
    render(
      <ResultRow {...base} playlists={[{ id: 7, name: 'Chill' }]} onAddToPlaylist={pick} playlistStatus="Added to Chill ✓" />,
    );
    // Menu closed initially; the status line renders outside it.
    expect(screen.queryByRole('button', { name: 'Add to Chill' })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Add to playlist ▾' }));
    fireEvent.click(screen.getByRole('button', { name: 'Add to Chill' }));
    expect(pick).toHaveBeenCalledWith(7);
    // Picking closes the menu.
    expect(screen.queryByRole('button', { name: 'Add to Chill' })).toBeNull();
    expect(screen.getByText('Added to Chill ✓')).toBeTruthy();
  });

  it('an empty playlist library explains where to create one', () => {
    render(<ResultRow {...base} playlists={[]} onAddToPlaylist={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: 'Add to playlist ▾' }));
    expect(screen.getByText(/No playlists yet/)).toBeTruthy();
  });

  it('renders the calm per-card error with its archive.org link', () => {
    render(
      <ResultRow
        {...base}
        error="This release has no single audio file we can verify."
        errorArchiveUrl="https://archive.org/details/zip-only"
        errorTestId="discover-download-error"
      />,
    );
    const errorBlock = screen.getByTestId('discover-download-error');
    expect(errorBlock.textContent).toContain('no single audio file');
    const link = screen.getByRole('link', { name: 'Open on archive.org' }) as HTMLAnchorElement;
    expect(link.href).toBe('https://archive.org/details/zip-only');
  });

  it('fires the listen and download handlers', () => {
    render(<ResultRow {...base} />);
    fireEvent.click(screen.getByRole('button', { name: `Listen to ${base.title} (${base.license})` }));
    fireEvent.click(screen.getByRole('button', { name: `Download ${base.title} (${base.license})` }));
    expect(base.onListen).toHaveBeenCalledTimes(1);
    expect(base.onDownload).toHaveBeenCalledTimes(1);
  });
});
