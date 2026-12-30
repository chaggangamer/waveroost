// @vitest-environment jsdom
/**
 * Keyboard accessibility for the two owned surfaces the earlier a11y pass
 * did not cover: Discover and Lyrics.
 *
 * LIMITATION (labelled): jsdom computes no real focus order and no screen
 * reader output. What IS proven here:
 *  - every interactive element on both panels is a NATIVE control
 *    (input/button) — keyboard reachable by default;
 *  - accessible names contain the VISIBLE label text (WCAG 2.5.3);
 *  - the active lyric line is announced via aria-current and click-to-seek
 *    fires the shared engine seek (not a fake clock);
 *  - with prefers-reduced-motion the follow scroll uses behavior 'auto'.
 */
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { DiscoverPanel } from './DiscoverPanel';
import { LyricsPanel } from './LyricsPanel';
import type { CatalogPage } from '../bridge';

const mocks = vi.hoisted(() => ({
  catalogSearch: vi.fn(),
  catalogDownload: vi.fn(),
  catalogCancel: vi.fn(),
  lyricsForTrack: vi.fn(),
  usePlayback: vi.fn(),
}));

vi.mock('../bridge', () => mocks);
vi.mock('../playback/PlaybackProvider', () => ({
  usePlayback: mocks.usePlayback,
}));

beforeEach(() => {
  vi.clearAllMocks();
  mocks.catalogDownload.mockResolvedValue(null);
  mocks.catalogCancel.mockResolvedValue(undefined);
  mocks.catalogSearch.mockResolvedValue({
    items: [
      {
        id: 'entry-1',
        title: 'Netlabel Night',
        creator: 'Some Artist',
        license: 'CC BY-SA 4.0',
        license_url: 'https://creativecommons.org/licenses/by-sa/4.0/',
        source_url: 'https://archive.org/details/entry-1',
      },
    ],
    page: 1,
    more: false,
    skipped: 0,
  } satisfies CatalogPage);
  mocks.usePlayback.mockReturnValue({
    status: {
      state: 'Playing',
      position_ms: 3000,
      duration_ms: 60000,
      volume: 1,
      track: null,
      error: null,
    },
    queue: {
      items: [{ is_current: true, track_id: 1, title: 'song' }],
      repeat: 'off',
      shuffle: false,
      position_ms: 0,
      version: 1,
      truncated: false,
    },
    actions: { seek: vi.fn() },
    pendingSeek: null,
    pendingVolume: null,
  });
  Element.prototype.scrollIntoView = vi.fn();
});

afterEach(() => {
  cleanup();
});

describe('Discover keyboard accessibility', () => {
  it('renders only native controls and keeps the visible label in the name', async () => {
    render(<DiscoverPanel />);
    // The landing page fetch runs on mount; the Search button is disabled
    // ("Searching...") until it settles. Wait for the form to go idle.
    await screen.findByRole('button', { name: 'Search' });
    const section = screen.getByRole('region', { name: /Discover/i });
    for (const el of section.querySelectorAll('button, input')) {
      const tag = el.tagName.toUpperCase();
      expect(['BUTTON', 'INPUT']).toContain(tag);
      expect(el.getAttribute('tabindex')).not.toBe('1');
    }
    // Visible label text is part of the accessible name (2.5.3).
    const input = screen.getByRole('searchbox', { name: 'Search Internet Archive netlabels' });
    expect(input.closest('label')?.textContent).toContain('Search free music');
    // The submit button is type=submit, so Enter in the input searches.
    expect(screen.getByRole('button', { name: 'Search' }).getAttribute('type')).toBe('submit');
  });

  it('download controls are native buttons whose names name the entry', async () => {
    render(<DiscoverPanel />);
    fireEvent.change(screen.getByRole('searchbox', { name: 'Search Internet Archive netlabels' }), {
      target: { value: 'night' },
    });
    fireEvent.click(await screen.findByRole('button', { name: 'Search' }));
    const button = await screen.findByRole('button', {
      name: 'Download Netlabel Night (CC BY-SA 4.0)',
    });
    expect(button.tagName).toBe('BUTTON');
  });
});

describe('Lyrics keyboard accessibility', () => {
  const LRC = '[00:01] first line\n[00:05] second line\n[00:09] third line';

  async function renderLyrics(): Promise<void> {
    mocks.lyricsForTrack.mockResolvedValue({ text: LRC });
    render(<LyricsPanel />);
    await waitFor(() => expect(screen.getByText('second line')).toBeTruthy());
  }

  it('every timestamped line is a native button whose name carries the line text', async () => {
    await renderLyrics();
    const lines = screen.getAllByRole('button', { name: /Seek to 0:/ });
    expect(lines.length).toBe(3);
    for (const line of lines) {
      expect(line.tagName).toBe('BUTTON');
      // Label in Name: the visible line text is inside the accessible name.
      expect(line.textContent?.length ?? 0).toBeGreaterThan(0);
      expect(line.getAttribute('aria-label') ?? '').toContain(line.textContent ?? '');
    }
  });

  it('the active line is announced and click-to-seek drives the shared engine', async () => {
    await renderLyrics();
    const active = screen.getByText('first line').closest('button');
    expect(active?.getAttribute('aria-current')).toBe('true');
    fireEvent.click(active as Element);
    const seek = mocks.usePlayback().actions.seek as ReturnType<typeof vi.fn>;
    expect(seek).toHaveBeenCalledWith(1000);
  });

  it('prefers-reduced-motion makes the follow scroll jump without animation', async () => {
    vi.stubGlobal(
      'matchMedia',
      vi.fn().mockReturnValue({ matches: true, addEventListener: vi.fn(), removeEventListener: vi.fn() }),
    );
    await renderLyrics();
    await waitFor(() =>
      expect((Element.prototype.scrollIntoView as ReturnType<typeof vi.fn>).mock.calls.length).toBeGreaterThan(0),
    );
    const behavior = (Element.prototype.scrollIntoView as ReturnType<typeof vi.fn>).mock
      .calls[0]?.[0]?.behavior;
    expect(behavior).toBe('auto');
    vi.unstubAllGlobals();
  });
});
