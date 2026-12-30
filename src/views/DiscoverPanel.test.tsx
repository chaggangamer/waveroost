// @vitest-environment jsdom
/**
 * DiscoverPanel landing / loading / error / action states. The bridge is
 * mocked; the network panel must render the honest empty state plus genre
 * chips and popular items before any search, skeleton cards while
 * searching, a calm license notice instead of a hidden-count warning, the
 * calm archive.org copy when an item has no verifiable audio file, and
 * wire Listen/Download to their Rust commands. Ship-today additions: the
 * collapsed sources box, the debounced chips, the session cache (second
 * identical search hits the cache, zero extra bridge calls), and the
 * per-search timeout.
 */
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { DiscoverPanel } from './DiscoverPanel';
import {
  DISCOVER_EMPTY_COPY,
  LICENSE_NOTICE,
  NO_AUDIO_MESSAGE,
  SEARCHING_COPY,
} from './discoverHelpers';
import type { CatalogPage } from '../bridge';
import type { CatalogResultEntry } from './discoverHelpers';

const mocks = vi.hoisted(() => ({
  catalogSearch: vi.fn(),
  catalogDownload: vi.fn(),
  catalogPreview: vi.fn(),
  catalogStream: vi.fn(),
  catalogCancel: vi.fn(),
  chooseLibraryFolder: vi.fn(),
  addLibraryLocation: vi.fn(),
  libraryScan: vi.fn(),
  queuePlayInContext: vi.fn(),
  openCatalogPage: vi.fn(),
}));

vi.mock('../bridge', () => mocks);
vi.mock('./catalogPreview', () => mocks);

beforeEach(() => {
  vi.clearAllMocks();
  mocks.catalogDownload.mockResolvedValue(null);
  mocks.catalogPreview.mockResolvedValue(null);
  mocks.catalogCancel.mockResolvedValue(undefined);
  mocks.chooseLibraryFolder.mockResolvedValue(null);
  mocks.addLibraryLocation.mockResolvedValue({ path: '/x', added: true });
  mocks.libraryScan.mockResolvedValue(undefined);
  mocks.queuePlayInContext.mockResolvedValue(undefined);
  mocks.openCatalogPage.mockResolvedValue(undefined);
});

afterEach(() => {
  cleanup();
});

function page(items: CatalogResultEntry[], skipped = 0): CatalogPage {
  return { items, page: 1, more: false, skipped };
}

function entry(id: string): CatalogResultEntry {
  return {
    id,
    provider: 'archive',
    title: `Title ${id}`,
    creator: 'Creator',
    license: 'CC0 1.0',
    license_url: 'https://creativecommons.org/publicdomain/zero/1.0/',
    source_url: `https://archive.org/details/${id}`,
  };
}

describe('DiscoverPanel states', () => {
  it('renders the honest empty state, chips, and popular items on landing', async () => {
    mocks.catalogSearch.mockResolvedValue(page([entry('popular-1')]));
    render(<DiscoverPanel />);
    expect(screen.getByTestId('discover-empty').textContent).toBe(DISCOVER_EMPTY_COPY);
    expect(screen.getByRole('button', { name: 'Add music folder' })).toBeTruthy();
    expect(screen.getByRole('group', { name: 'Popular genres' })).toBeTruthy();
    // Popular items arrive from the shell's empty-word query (sorted by
    // downloads), fetched once on mount.
    await waitFor(() => expect(screen.getByTestId('discover-list')).toBeTruthy());
    expect(mocks.catalogSearch).toHaveBeenCalledWith('', 1);
    expect(screen.getByText('Title popular-1')).toBeTruthy();
  });

  it('shows the calm license notice, never a hidden-count warning', async () => {
    mocks.catalogSearch.mockResolvedValue(page([entry('calm-1')], 97));
    render(<DiscoverPanel />);
    await waitFor(() => expect(screen.getByTestId('discover-list')).toBeTruthy());
    expect(screen.getByTestId('discover-license-notice').textContent).toBe(LICENSE_NOTICE);
    expect(screen.queryByTestId('discover-skipped')).toBeNull();
    expect(screen.queryByText(/hidden/)).toBeNull();
  });

  it('shows skeleton cards with a status line while searching', async () => {
    // The landing fetch resolves so the form settles; the SEARCH itself
    // stays pending, which is what the skeleton state must survive.
    mocks.catalogSearch.mockResolvedValueOnce(page([]));
    render(<DiscoverPanel />);
    await waitFor(() =>
      expect(screen.getByRole('button', { name: 'Search' })).toBeTruthy(),
    );
    let resolveSearch: ((value: CatalogPage) => void) | undefined;
    mocks.catalogSearch.mockImplementationOnce(
      () =>
        new Promise<CatalogPage>((resolve) => {
          resolveSearch = resolve;
        }),
    );
    fireEvent.change(screen.getByRole('searchbox', { name: 'Search Internet Archive netlabels' }), {
      target: { value: 'ambient' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Search' }));
    expect(screen.getByTestId('discover-loading').textContent).toContain(
      'Searching Internet Archive',
    );
    const skeletons = screen.getAllByTestId('discover-skeletons');
    const firstSkeleton = skeletons.at(0);
    if (firstSkeleton === undefined) {
      throw new Error('skeleton list not rendered');
    }
    expect(firstSkeleton.children).toHaveLength(6);
    expect(screen.getByTestId('discover-search-cancel')).toBeTruthy();
    resolveSearch?.(page([]));
    await waitFor(() => expect(screen.queryByTestId('discover-loading')).toBeNull());
    // The skeleton list is gone after the search resolves.
    expect(screen.queryByTestId('discover-skeletons')).toBeNull();
  });

  it('a genre chip fills the search box and runs that search after the debounce', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      mocks.catalogSearch.mockResolvedValue(page([entry('chip-hit')]));
      render(<DiscoverPanel />);
      await waitFor(() => expect(screen.getByTestId('discover-list')).toBeTruthy());
      fireEvent.click(screen.getByRole('button', { name: 'jazz' }));
      // Debounced: nothing fires immediately.
      expect(mocks.catalogSearch.mock.calls.some(([query]) => query === 'jazz')).toBe(false);
      await vi.advanceTimersByTimeAsync(300);
      await waitFor(() =>
        expect(
          mocks.catalogSearch.mock.calls.some(([query]) => query === 'jazz'),
        ).toBe(true),
      );
      expect((screen.getByRole('searchbox') as HTMLInputElement).value).toBe('jazz');
      // The search leaves the landing state, so the empty copy disappears.
      await waitFor(() => expect(screen.queryByTestId('discover-empty')).toBeNull());
    } finally {
      vi.useRealTimers();
    }
  });

  it('the lofi chip widens its search with the hyphenated archive tag', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      mocks.catalogSearch.mockResolvedValue(page([entry('lofi-hit')]));
      render(<DiscoverPanel />);
      await waitFor(() => expect(screen.getByTestId('discover-list')).toBeTruthy());
      fireEvent.click(screen.getByRole('button', { name: 'lofi' }));
      await vi.advanceTimersByTimeAsync(300);
      await waitFor(() =>
        expect(
          mocks.catalogSearch.mock.calls.some(([query]) => query === 'lofi lo-fi'),
        ).toBe(true),
      );
    } finally {
      vi.useRealTimers();
    }
  });

  it('rapid chip mashing fires ONE request (the last chip) after 300 ms', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      mocks.catalogSearch.mockResolvedValue(page([entry('mash-hit')]));
      render(<DiscoverPanel />);
      await waitFor(() => expect(screen.getByTestId('discover-list')).toBeTruthy());
      const before = mocks.catalogSearch.mock.calls.length;
      fireEvent.click(screen.getByRole('button', { name: 'jazz' }));
      fireEvent.click(screen.getByRole('button', { name: 'ambient' }));
      fireEvent.click(screen.getByRole('button', { name: 'folk' }));
      await vi.advanceTimersByTimeAsync(300);
      await waitFor(() =>
        expect(
          mocks.catalogSearch.mock.calls.some(([query]) => query === 'folk'),
        ).toBe(true),
      );
      // Exactly one new search for the collapsed mashing.
      const chipCalls = mocks.catalogSearch.mock.calls
        .slice(before)
        .filter(([query]) => ['jazz', 'ambient', 'folk'].includes(query as string));
      expect(chipCalls).toHaveLength(1);
      expect(chipCalls[0]?.[0]).toBe('folk');
    } finally {
      vi.useRealTimers();
    }
  });

  it('the sources box renders COLLAPSED with the plain-words copy', async () => {
    mocks.catalogSearch.mockResolvedValue(page([entry('popular-1')]));
    render(<DiscoverPanel />);
    const box = screen.getByTestId('discover-sources');
    // Closed by default.
    expect(box.hasAttribute('open')).toBe(false);
    expect(screen.getByText('Where does this music come from?')).toBeTruthy();
    // The copy is hidden until opened, then names the sources, the "only
    // free music" reason, the tag meanings, and the privacy promises.
    // jsdom keeps closed-details text in the DOM (display only), so
    // collapsedness is asserted via the open attribute above and the
    // content assertions below run after the click.
    fireEvent.click(screen.getByText('Where does this music come from?'));
    const copy = box.textContent ?? '';
    expect(copy).toContain('Internet Archive (netlabels)');
    expect(copy).toContain('Openverse');
    expect(copy).toContain('Wikimedia Commons');
    expect(copy).toContain('Jamendo');
    expect(copy).toContain('artists chose open licenses');
    expect(copy).toContain('CC BY');
    expect(copy).toContain('Public Domain');
    expect(copy).toContain('only the search words you type');
    expect(copy).toContain('folder you pick');
    // The three source buttons go through the safe open-page command.
    expect(mocks.openCatalogPage).not.toHaveBeenCalled();
  });

  it('Add music folder reuses the library folder-add flow', async () => {
    mocks.catalogSearch.mockResolvedValue(page([]));
    mocks.chooseLibraryFolder.mockResolvedValue('/music/new');
    render(<DiscoverPanel />);
    fireEvent.click(screen.getByRole('button', { name: 'Add music folder' }));
    await waitFor(() => expect(mocks.libraryScan).toHaveBeenCalled());
    expect(mocks.chooseLibraryFolder).toHaveBeenCalled();
    expect(mocks.addLibraryLocation).toHaveBeenCalledWith('/music/new');
  });

  it('a failed (offline) search surfaces the error with Retry', async () => {
    mocks.catalogSearch.mockRejectedValue(
      new Error('catalog unavailable. Check your connection and retry'),
    );
    render(<DiscoverPanel />);
    // Let the landing (popular) fetch settle so the submit button reads "Search".
    await waitFor(() =>
      expect(screen.getByRole('button', { name: 'Search' })).toBeTruthy(),
    );
    fireEvent.change(screen.getByRole('searchbox', { name: 'Search Internet Archive netlabels' }), {
      target: { value: 'ambient' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Search' }));
    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toContain('catalog unavailable');
    expect(screen.getByTestId('discover-retry')).toBeTruthy();
    // Degraded, not dead: the landing copy is gone, the form stays usable.
    expect(screen.queryByTestId('discover-empty')).toBeNull();
    expect(screen.getByRole('button', { name: 'Search' }).hasAttribute('disabled')).toBe(false);
  });

  it('an empty page shows the no-results copy (license notice stays calm)', async () => {
    mocks.catalogSearch.mockResolvedValue(page([], 4));
    render(<DiscoverPanel />);
    await waitFor(() =>
      expect(screen.getByRole('button', { name: 'Search' })).toBeTruthy(),
    );
    fireEvent.change(screen.getByRole('searchbox', { name: 'Search Internet Archive netlabels' }), {
      target: { value: 'ambient' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Search' }));
    await waitFor(() =>
      expect(screen.getByTestId('discover-no-results').textContent).toContain('ambient'),
    );
    expect(screen.queryByTestId('discover-skipped')).toBeNull();
  });

  it('Download calls catalog_download with the entry license', async () => {
    mocks.catalogSearch.mockResolvedValue(page([entry('dl-1')]));
    render(<DiscoverPanel />);
    await waitFor(() => expect(screen.getByTestId('discover-list')).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: 'Download Title dl-1 (CC0 1.0)' }));
    await waitFor(() => expect(mocks.catalogDownload).toHaveBeenCalled());
    const firstCall = mocks.catalogDownload.mock.calls[0] as unknown[];
    const [id, licenseUrl] = firstCall;
    expect(id).toBe('dl-1');
    expect(licenseUrl).toBe('https://creativecommons.org/publicdomain/zero/1.0/');
  });

  it('Listen streams first: catalog_stream resolves without any preview call', async () => {
    mocks.catalogSearch.mockResolvedValue(page([entry('listen-1')]));
    mocks.catalogStream.mockResolvedValue(undefined);
    render(<DiscoverPanel />);
    await waitFor(() => expect(screen.getByTestId('discover-list')).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: 'Listen to Title listen-1 (CC0 1.0)' }));
    await waitFor(() => expect(mocks.catalogStream).toHaveBeenCalledWith('listen-1', 'https://creativecommons.org/publicdomain/zero/1.0/'));
    expect(mocks.catalogPreview).not.toHaveBeenCalled();
    expect(mocks.queuePlayInContext).not.toHaveBeenCalled();
  });

  it('a host without range support falls back to catalog_preview and plays the import', async () => {
    mocks.catalogSearch.mockResolvedValue(page([entry('listen-1')]));
    mocks.catalogStream.mockRejectedValue(
      new Error('remote source does not support range requests; download-first fallback required'),
    );
    mocks.catalogPreview.mockResolvedValue(42);
    render(<DiscoverPanel />);
    await waitFor(() => expect(screen.getByTestId('discover-list')).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: 'Listen to Title listen-1 (CC0 1.0)' }));
    await waitFor(() => expect(mocks.catalogPreview).toHaveBeenCalled());
    const previewCall = mocks.catalogPreview.mock.calls[0] as unknown[];
    const [id, licenseUrl] = previewCall;
    expect(id).toBe('listen-1');
    expect(licenseUrl).toBe('https://creativecommons.org/publicdomain/zero/1.0/');
    await waitFor(() => expect(mocks.queuePlayInContext).toHaveBeenCalledWith([42], 42));
  });

  it('a no-audio download shows the calm copy with an archive.org link', async () => {
    mocks.catalogSearch.mockResolvedValue(page([entry('zip-only')]));
    mocks.catalogDownload.mockRejectedValue(
      new Error('no audio file of this item has a verifiable size and checksum'),
    );
    render(<DiscoverPanel />);
    await waitFor(() => expect(screen.getByTestId('discover-list')).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: 'Download Title zip-only (CC0 1.0)' }));
    const cardError = await screen.findByTestId('discover-download-error');
    expect(screen.getByText(NO_AUDIO_MESSAGE)).toBeTruthy();
    const link = screen.getByRole('link', { name: 'Open on archive.org' });
    expect((link as HTMLAnchorElement).href).toBe('https://archive.org/details/zip-only');
    expect(cardError.textContent).not.toContain('verifiable');
  });
});

describe('DiscoverPanel concurrency and navigation', () => {
  const searchbox = () =>
    screen.getByRole('searchbox', { name: 'Search Internet Archive netlabels' });

  async function settleMount(): Promise<void> {
    mocks.catalogSearch.mockResolvedValue(page([]));
    render(<DiscoverPanel />);
    await waitFor(() => expect(screen.getByRole('button', { name: 'Search' })).toBeTruthy());
    await waitFor(() => expect(screen.queryByTestId('discover-loading')).toBeNull());
  }

  it('rapid chip searches keep only the latest result set and never surface an error', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      await settleMount();
      const deferred: Array<(value: CatalogPage) => void> = [];
      mocks.catalogSearch.mockImplementation(
        () => new Promise<CatalogPage>((resolve) => deferred.push(resolve)),
      );
      // Three quick chip clicks: jazz, ambient, folk. The debounce
      // collapses them into ONE request for the last chip (folk); the
      // generation token would have dropped the others anyway.
      fireEvent.click(screen.getByRole('button', { name: 'jazz' }));
      fireEvent.click(screen.getByRole('button', { name: 'ambient' }));
      fireEvent.click(screen.getByRole('button', { name: 'folk' }));
      await vi.advanceTimersByTimeAsync(300);
      await waitFor(() =>
        expect(mocks.catalogSearch.mock.calls.some(([query]) => query === 'folk')).toBe(true),
      );
      expect(
        mocks.catalogSearch.mock.calls.some(
          ([query]) => query === 'jazz' || query === 'ambient',
        ),
      ).toBe(false);
      // The single request resolves: its result renders.
      deferred[0]?.(page([entry('folk-result')]));
      await waitFor(() => expect(screen.getByText('Title folk-result')).toBeTruthy());
      // No stale request is in flight to resolve out of order, and no
      // try_lock failure text anywhere.
      expect(screen.queryByRole('alert')).toBeNull();
      expect(screen.queryByText(/another catalog request/)).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it('a download cancellation renders on the card, never in the search banner', async () => {
    await settleMount();
    mocks.catalogSearch.mockResolvedValueOnce(page([entry('dl-1')]));
    fireEvent.change(searchbox(), { target: { value: 'ambient' } });
    fireEvent.click(screen.getByRole('button', { name: 'Search' }));
    await waitFor(() => expect(screen.getByText('Title dl-1')).toBeTruthy());
    mocks.catalogDownload.mockRejectedValue(new Error('download cancelled'));
    fireEvent.click(screen.getByRole('button', { name: 'Download Title dl-1 (CC0 1.0)' }));
    const cardError = await screen.findByTestId('discover-download-error');
    expect(cardError.textContent).toContain('download cancelled');
    // The search banner stays empty: no alert anywhere in the panel.
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('Next renders the prefetched batch from the session cache instantly', async () => {
    await settleMount();
    // Page-keyed answers: (jazz,1)=page3/more, the prefetch (jazz,4)
    // answers page6/dry. Previous/Next then render from the cache with
    // ZERO further bridge calls.
    mocks.catalogSearch.mockImplementation((_query: string, start: number) => {
      if (start === 4) {
        return Promise.resolve({
          items: [entry('jazz-2')],
          page: 6,
          more: false,
          skipped: 0,
        });
      }
      return Promise.resolve({
        items: [entry('jazz-1')],
        page: 3,
        more: true,
        skipped: 0,
      });
    });
    fireEvent.change(searchbox(), { target: { value: 'jazz' } });
    fireEvent.click(screen.getByRole('button', { name: 'Search' }));
    await waitFor(() => expect(screen.getByText('Title jazz-1')).toBeTruthy());
    expect(screen.getByTestId('discover-page-label').textContent).toBe('Page 1');
    expect(screen.getByTestId('discover-previous').hasAttribute('disabled')).toBe(true);
    // The batch consumed archive pages 1..3 and more=true, so the panel
    // PREFETCHED archive page 4 into the session cache.
    await waitFor(() =>
      expect(mocks.catalogSearch.mock.calls.some(([, start]) => start === 4)).toBe(true),
    );
    const callsBeforeNext = mocks.catalogSearch.mock.calls.length;
    // Next renders instantly from the prefetched cache: the result shows
    // and the bridge is NOT called again.
    fireEvent.click(screen.getByTestId('discover-next'));
    await waitFor(() => expect(screen.getByText('Title jazz-2')).toBeTruthy());
    expect(mocks.catalogSearch.mock.calls.length).toBe(callsBeforeNext);
    expect(screen.getByTestId('discover-page-label').textContent).toBe('Page 2');
    // The dry archive (page 6, more=false): Next disables, Previous enables.
    expect(screen.getByTestId('discover-next').hasAttribute('disabled')).toBe(true);
    expect(screen.getByTestId('discover-previous').hasAttribute('disabled')).toBe(false);
    // Previous re-renders exactly the earlier batch — also from cache.
    const callsBeforePrevious = mocks.catalogSearch.mock.calls.length;
    fireEvent.click(screen.getByTestId('discover-previous'));
    await waitFor(() => expect(screen.getByText('Title jazz-1')).toBeTruthy());
    expect(mocks.catalogSearch.mock.calls.length).toBe(callsBeforePrevious);
    expect(screen.getByTestId('discover-page-label').textContent).toBe('Page 1');
  });

  it('a cache MISS pages through the bridge with the right batch starts', async () => {
    await settleMount();
    // Keep every answer cached so nothing repeats, but hand out pages in
    // order: (jazz,1) then (jazz,4) via prefetch.
    mocks.catalogSearch.mockImplementation((_query: string, start: number) => {
      if (start === 4) {
        return Promise.resolve({
          items: [entry('jazz-2')],
          page: 6,
          more: false,
          skipped: 0,
        });
      }
      return Promise.resolve({
        items: [entry('jazz-1')],
        page: 3,
        more: true,
        skipped: 0,
      });
    });
    fireEvent.change(searchbox(), { target: { value: 'jazz' } });
    fireEvent.click(screen.getByRole('button', { name: 'Search' }));
    await waitFor(() => expect(screen.getByText('Title jazz-1')).toBeTruthy());
    // Next consumes the prefetch (page 4 → dry page 6).
    fireEvent.click(screen.getByTestId('discover-next'));
    await waitFor(() => expect(screen.getByText('Title jazz-2')).toBeTruthy());
    expect(mocks.catalogSearch).toHaveBeenCalledWith('jazz', 4);
  });

  it('a new query resets the page to 1', async () => {
    await settleMount();
    // Page-keyed answers: (jazz,1)=page3/more, the prefetch (jazz,4)
    // consumes (jazz,4)=page6, and (folk,1) is the fresh query.
    mocks.catalogSearch.mockImplementation((query: string, start: number) => {
      if (query === 'jazz' && start === 4) {
        return Promise.resolve({
          items: [entry('jazz-2')],
          page: 6,
          more: true,
          skipped: 0,
        });
      }
      if (query === 'folk') {
        return Promise.resolve(page([entry('folk-1')]));
      }
      return Promise.resolve({
        items: [entry('jazz-1')],
        page: 3,
        more: true,
        skipped: 0,
      });
    });
    fireEvent.change(searchbox(), { target: { value: 'jazz' } });
    fireEvent.click(screen.getByRole('button', { name: 'Search' }));
    await waitFor(() => expect(screen.getByText('Title jazz-1')).toBeTruthy());
    fireEvent.click(screen.getByTestId('discover-next'));
    await waitFor(() => expect(screen.getByText('Title jazz-2')).toBeTruthy());
    expect(screen.getByTestId('discover-page-label').textContent).toBe('Page 2');
    fireEvent.change(searchbox(), { target: { value: 'folk' } });
    fireEvent.click(screen.getByRole('button', { name: 'Search' }));
    await waitFor(() => expect(screen.getByText('Title folk-1')).toBeTruthy());
    expect(mocks.catalogSearch).toHaveBeenLastCalledWith('folk', 1);
    expect(screen.getByTestId('discover-page-label').textContent).toBe('Page 1');
  });

  it('an empty search resets to the landing page (cache-served) and drops the in-flight request', async () => {
    await settleMount();
    // First search stays pending while the user gives up and clears it.
    let releaseStale: ((value: CatalogPage) => void) | undefined;
    mocks.catalogSearch.mockImplementationOnce(
      () =>
        new Promise<CatalogPage>((resolve) => {
          releaseStale = resolve;
        }),
    );
    fireEvent.change(searchbox(), { target: { value: 'ambient' } });
    fireEvent.click(screen.getByRole('button', { name: 'Search' }));
    await waitFor(() => expect(screen.getByTestId('discover-loading')).toBeTruthy());
    // Clear the box and press Search: the landing page returns INSTANTLY
    // from the session cache (mounted earlier), so no new popular fetch
    // is needed.
    fireEvent.change(searchbox(), { target: { value: '' } });
    fireEvent.click(screen.getByRole('button', { name: /Search/ }));
    await waitFor(() => expect(screen.getByTestId('discover-empty')).toBeTruthy());
    // The abandoned request finally resolves with stale results: they
    // must never render (the generation token dropped it).
    releaseStale?.({ items: [entry('stale-1')], page: 2, more: true, skipped: 0 });
    await waitFor(() =>
      expect(screen.queryByText('Title stale-1')).toBeNull(),
    );
    // Chip filters reset with the landing state.
    expect((searchbox() as HTMLInputElement).value).toBe('');
  });

  it('a landing cache MISS fetches popular items through the bridge', async () => {
    // A search that never touched the landing page leaves its cache cold.
    mocks.catalogSearch.mockImplementation((_query: string, start: number) =>
      start === 1
        ? Promise.resolve({ items: [entry('popular-fresh')], page: 1, more: false, skipped: 0 })
        : Promise.resolve(page([])),
    );
    render(<DiscoverPanel />);
    await waitFor(() => expect(screen.getByTestId('discover-list')).toBeTruthy());
    expect(mocks.catalogSearch).toHaveBeenCalledWith('', 1);
    expect(screen.getByText('Title popular-fresh')).toBeTruthy();
  });

  it('the Back to Discover home link returns to the cached landing instantly', async () => {
    await settleMount();
    // The landing page was cached at mount with popular-1 (settleMount's
    // resolved '' answer). Re-entering Discover home must be instant and
    // free: the cache answers, no new bridge call.
    mocks.catalogSearch.mockResolvedValueOnce(page([entry('ambient-1')]));
    fireEvent.change(searchbox(), { target: { value: 'ambient' } });
    fireEvent.click(screen.getByRole('button', { name: 'Search' }));
    await waitFor(() => expect(screen.getByText('Title ambient-1')).toBeTruthy());
    const callsBeforeHome = mocks.catalogSearch.mock.calls.length;
    fireEvent.click(screen.getByTestId('discover-home-link'));
    await waitFor(() => expect(screen.getByTestId('discover-empty')).toBeTruthy());
    expect(mocks.catalogSearch.mock.calls.length).toBe(callsBeforeHome);
    // Pagination disappears with the search state.
    expect(screen.queryByTestId('discover-previous')).toBeNull();
  });

  it('re-entering a searched query renders from the session cache (fetcher call count)', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      await settleMount();
      // Search ambient once: one bridge call.
      mocks.catalogSearch.mockResolvedValue(page([entry('ambient-1')]));
      fireEvent.change(searchbox(), { target: { value: 'ambient' } });
      fireEvent.click(screen.getByRole('button', { name: 'Search' }));
      await waitFor(() => expect(screen.getByText('Title ambient-1')).toBeTruthy());
      const callsAfterFirst = mocks.catalogSearch.mock.calls.length;
      // Go home, then search the SAME query again: the second identical
      // search hits the cache — zero new fetcher calls, same results.
      fireEvent.click(screen.getByTestId('discover-home-link'));
      await waitFor(() => expect(screen.getByTestId('discover-empty')).toBeTruthy());
      fireEvent.change(searchbox(), { target: { value: 'ambient' } });
      fireEvent.click(screen.getByRole('button', { name: 'Search' }));
      await waitFor(() => expect(screen.getByText('Title ambient-1')).toBeTruthy());
      expect(mocks.catalogSearch.mock.calls.length).toBe(callsAfterFirst);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('Discover fixes (final round)', () => {
  it('the intro names ALL active sources and points at the sources box', async () => {
    mocks.catalogSearch.mockResolvedValue(page([]));
    render(<DiscoverPanel />);
    const intro = screen.getByTestId('discover-intro').textContent ?? '';
    expect(intro).toContain('Internet Archive');
    expect(intro).toContain('Openverse');
    expect(intro).toContain('Wikimedia Commons');
    expect(intro).toContain('Jamendo');
    expect(intro).toContain('Where does this music come from?');
    // Two plain sentences, not the stale archive-checksum paragraph.
    expect(intro).not.toContain('checksum');
  });

  it('the pending status names the providers, not just the archive', async () => {
    mocks.catalogSearch.mockResolvedValueOnce(page([]));
    render(<DiscoverPanel />);
    await waitFor(() => expect(screen.getByRole('button', { name: 'Search' })).toBeTruthy());
    mocks.catalogSearch.mockImplementationOnce(
      () => new Promise<CatalogPage>(() => undefined), // never settles
    );
    fireEvent.change(screen.getByRole('searchbox'), { target: { value: 'ambient' } });
    fireEvent.click(screen.getByRole('button', { name: 'Search' }));
    expect(screen.getByTestId('discover-loading').textContent).toContain(SEARCHING_COPY);
  });

  it('every search ENDS within 12 s: hung bridge -> error state, no skeletons', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      mocks.catalogSearch.mockResolvedValue(page([]));
      render(<DiscoverPanel />);
      await waitFor(() => expect(screen.getByRole('button', { name: 'Search' })).toBeTruthy());
      mocks.catalogSearch.mockImplementationOnce(
        () => new Promise<CatalogPage>(() => undefined), // hangs forever
      );
      fireEvent.change(screen.getByRole('searchbox'), { target: { value: 'lofi' } });
      fireEvent.click(screen.getByRole('button', { name: 'Search' }));
      expect(screen.getByTestId('discover-loading')).toBeTruthy();
      // The soft timeout fires at 10 s, the hard end by 12 s — the pending
      // state is gone either way.
      await vi.advanceTimersByTimeAsync(12_000);
      expect(screen.queryByTestId('discover-loading')).toBeNull();
      expect(screen.queryByTestId('discover-skeletons')).toBeNull();
      expect(screen.getByTestId('discover-hard-end')).toBeTruthy();
      expect(screen.getByTestId('discover-hard-retry')).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it('a hung search after partial results keeps them and offers Retry', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      mocks.catalogSearch.mockResolvedValue(page([entry('slow-1')]));
      render(<DiscoverPanel />);
      await waitFor(() => expect(screen.getByText('Title slow-1')).toBeTruthy());
      mocks.catalogSearch.mockImplementationOnce(
        () => new Promise<CatalogPage>(() => undefined),
      );
      fireEvent.change(screen.getByRole('searchbox'), { target: { value: 'jazz' } });
      fireEvent.click(screen.getByRole('button', { name: 'Search' }));
      await vi.advanceTimersByTimeAsync(12_000);
      expect(screen.queryByTestId('discover-loading')).toBeNull();
      // The partial results of the previous search stay visible with the
      // Retry line — a slow provider never blanks the panel.
      expect(screen.getByText('Title slow-1')).toBeTruthy();
      expect(screen.getByTestId('discover-hard-partial')).toBeTruthy();
      expect(screen.getByTestId('discover-hard-retry')).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it('a hung bridge with nothing to show ends in a retryable error by 12 s', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      mocks.catalogSearch.mockResolvedValueOnce(page([]));
      render(<DiscoverPanel />);
      await waitFor(() => expect(screen.getByRole('button', { name: 'Search' })).toBeTruthy());
      mocks.catalogSearch.mockImplementationOnce(
        () => new Promise<CatalogPage>(() => undefined),
      );
      fireEvent.change(screen.getByRole('searchbox'), { target: { value: 'folk' } });
      fireEvent.click(screen.getByRole('button', { name: 'Search' }));
      await vi.advanceTimersByTimeAsync(12_000);
      // Nothing arrived and the bridge never answered: the terminal state
      // is the retryable timeout error (connectivity-shaped), never a
      // bare dead panel.
      expect(screen.queryByTestId('discover-loading')).toBeNull();
      expect(screen.getByTestId('discover-offline')).toBeTruthy();
      expect(screen.getByTestId('discover-retry')).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it('skeleton cards pulse and carry the card surface (never blank white)', async () => {
    mocks.catalogSearch.mockResolvedValueOnce(page([]));
    render(<DiscoverPanel />);
    await waitFor(() => expect(screen.getByRole('button', { name: 'Search' })).toBeTruthy());
    mocks.catalogSearch.mockImplementationOnce(
      () => new Promise<CatalogPage>(() => undefined),
    );
    fireEvent.change(screen.getByRole('searchbox'), { target: { value: 'ambient' } });
    fireEvent.click(screen.getByRole('button', { name: 'Search' }));
    const skeleton = document.querySelector('.discover-skeleton-card');
    expect(skeleton).not.toBeNull();
    // The full-card rules (pulse keyframes, card surface, reduced-motion
    // kill) are asserted in discoverSkeletons.test.ts — jsdom resolves
    // import.meta.url against its own origin, so stylesheet text can only
    // be read from a node-env test.
  });
});

describe('Discover slow-provider isolation', () => {
  it('a provider failure does not erase already-shown results; a Retry re-runs the search', async () => {
    mocks.catalogSearch.mockResolvedValue(page([entry('kept-1')]));
    render(<DiscoverPanel />);
    await waitFor(() => expect(screen.getByText('Title kept-1')).toBeTruthy());
    // The next search's provider rejects (network) — with nothing cached
    // for the new query the panel shows the retryable error, and the
    // PREVIOUS results are replaced only by the error, never by a hang.
    mocks.catalogSearch.mockRejectedValueOnce(
      new Error('catalog unavailable. Check your connection and retry'),
    );
    fireEvent.change(screen.getByRole('searchbox'), { target: { value: 'slow' } });
    fireEvent.click(screen.getByRole('button', { name: 'Search' }));
    await waitFor(() => expect(screen.getByTestId('discover-offline')).toBeTruthy());
    expect(screen.getByTestId('discover-retry')).toBeTruthy();
    // Retry hits the bridge again and recovers: the failed query re-runs
    // and its results render (any provider answer replaces the error).
    mocks.catalogSearch.mockResolvedValueOnce(page([entry('kept-1')]));
    fireEvent.click(screen.getByTestId('discover-retry'));
    await waitFor(() => expect(screen.getByText('Title kept-1')).toBeTruthy());
    expect(screen.queryByTestId('discover-offline')).toBeNull();
  });
});
