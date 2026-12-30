import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  addLibraryLocation,
  catalogCancel,
  openCatalogPage,
  catalogDownload,
  catalogSearch,
  chooseLibraryFolder,
  libraryScan,
  playlistAddTracks,
  playlistList,
  catalogPreview,
  catalogStream,
  queuePlayInContext,
  type CatalogDownloadEvent,
  type CatalogPage,
} from '../bridge';
import {
  DISCOVER_EMPTY_COPY,
  DISCOVER_HOME_PAGE,
  GENRE_CHIPS,
  LICENSE_NOTICE,
  NO_AUDIO_MESSAGE,
  SEARCH_HARD_END_MS,
  SEARCH_TIMEOUT_MS,
  SEARCHING_COPY,
  SKELETON_COUNT,
  STILL_SEARCHING_COPY,
  type CatalogResultEntry,
  type DiscoverPageState,
  type SessionCache,
  CHIP_DEBOUNCE_MS,
  chipSearchText,
  clampQuery,
  createSessionCache,
  debounce,
  formatBytes,
  isNoAudioError,
  isOfflineError,
  nextBatch,
  previousBatch,
  progressPercent,
  sessionCacheGet,
  sessionCacheSet,
  sessionCacheKey,
} from './discoverHelpers';
import { ResultRow, type ResultRowPlaylist } from './ResultRow';

/**
 * The Discover view (ADR 003): search Internet Archive's "netlabels"
 * collection for openly licensed music and listen to or download it.
 *
 * Compliance posture (LEGAL_BOUNDARIES §2/§3, ADR-003): all catalog HTTP
 * traffic runs Rust-side over an HTTPS-only, allow-listed client — the
 * webview gains no network capability and the CSP has NO delta. Only
 * entries whose license URL is an explicit CC0 / CC-BY / CC-BY-SA /
 * Public Domain license are surfaced (the server-side query excludes
 * NC/ND variants and the shell refuses anything else). Downloads and
 * previews verify size + provider SHA-1 before anything is imported or
 * played, and the stored license + attribution are shown in track details
 * and Now Playing. No telemetry, no keys, no result caching beyond the
 * session.
 *
 * Concurrency (S3): every search bumps a generation token; only the
 * latest generation's response is applied. A superseded request is
 * abandoned — its result OR error is dropped — so rapid chip clicks never
 * race and never surface another request's failure. The single-active
 * lease on the Rust side is for DOWNLOADS ONLY.
 *
 * Error routing (S3 addendum): search failures render in the banner;
 * download/preview failures render per-card. The two states never
 * overwrite each other, so a cancelled download can never look like a
 * failed search.
 */

type BusyState = {
  id: string;
  phase: 'downloading' | 'importing' | 'preparing';
  percent: number;
  received: number;
  total: number;
};

type ErrorState = {
  message: string;
  /** Archive item the calm "open on archive.org" link points at. */
  id: string | null;
  /** Connectivity failures get a Retry affordance. */
  retryable: boolean;
};

/** Per-card download/preview failure; keyed by entry so it renders on
 *  the card that failed and dies with the next attempt on that card. */
type DownloadError = {
  id: string;
  message: string;
};

function errorStateOf(err: unknown): ErrorState {
  const message = err instanceof Error ? err.message : String(err);
  return {
    message: isNoAudioError(message) ? NO_AUDIO_MESSAGE : message,
    id: null,
    // The soft timeout is connectivity-shaped: Retry makes sense, so it
    // rides the same affordance as the offline error instead of dying as
    // a non-retryable dead end.
    retryable: isOfflineError(message) || message.includes('taking too long'),
  };
}

/** Rejects after `ms` so one slow (or hung) provider can never hold the
 *  panel hostage; the caller shows partial results or a Retry instead.
 *  The message matches isOfflineError's "retryable" probe so the timeout
 *  ALWAYS renders the Retry affordance. */
function withTimeout<T>(promise: Promise<T>, ms: number): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(
      () => reject(new Error('the catalog is taking too long; check your connection and retry')),
      ms,
    );
    promise.then(
      (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      (error: unknown) => {
        clearTimeout(timer);
        reject(error);
      },
    );
  });
}

export function DiscoverPanel() {
  const [query, setQuery] = useState('');
  const [pageData, setPageData] = useState<CatalogPage | null>(null);
  // The ONE pagination source of truth (S1): buttons and the label derive
  // from this, never from the response's internal archive page.
  const [pageState, setPageState] = useState<DiscoverPageState>(DISCOVER_HOME_PAGE);
  const [searchedFor, setSearchedFor] = useState('');
  const [hasSearched, setHasSearched] = useState(false);
  const [loading, setLoading] = useState(false);
  /** True when the last search hit the 10 s timeout but partial results
   *  had already arrived: they stay visible with a "still searching" note
   *  instead of being replaced by an error wall. */
  const [timedOut, setTimedOut] = useState(false);
  /** Hard-end watchdog (owner brief): every search ENDS within 12 s —
   *  results, partial results + Retry, or an error. The timer is the
   *  backstop for a hung bridge call that even withTimeout cannot reject
   *  cleanly; it always terminates the pending state. */
  const [hardEnded, setHardEnded] = useState(false);
  const [searchError, setSearchError] = useState<ErrorState | null>(null);
  const [downloadError, setDownloadError] = useState<DownloadError | null>(null);
  const [busy, setBusy] = useState<BusyState | null>(null);
  const [imported, setImported] = useState<Record<string, boolean>>({});
  const [addingFolder, setAddingFolder] = useState(false);
  /** Playlists for the per-row "Add to playlist" menu (V2 B3). */
  const [playlists, setPlaylists] = useState<ResultRowPlaylist[]>([]);
  /** Last "added to <name>" confirmation, per entry id. */
  const [playlistStatus, setPlaylistStatus] = useState<Record<string, string>>({});
  const mounted = useRef(true);
  // Generation token (S3): incremented per search; responses from older
  // generations are dropped, whatever they carry.
  const generation = useRef(0);
  // Session cache (ship-today): per (query, page) results live 10 minutes,
  // so Back/Next/Previous and re-entering Discover are instant. The ref
  // survives remounts within the session like the imported-track map.
  const cache = useRef<SessionCache | null>(null);
  if (cache.current === null) {
    cache.current = createSessionCache();
  }
  // Current page snapshot for the soft-timeout path (read inside
  // callbacks without re-creating them on every render).
  const pageDataRef = useRef<CatalogPage | null>(null);
  pageDataRef.current = pageData;
  // Chip debounce (ship-today): rapid chip clicks collapse into ONE
  // request 300 ms after the last click; the generation token still drops
  // anything stale that does fire.
  const chipDebounce = useRef(
    debounce((term: string) => {
      setQuery(term);
      runSearchRef.current(DISCOVER_HOME_PAGE, term);
    }, CHIP_DEBOUNCE_MS),
  );
  // Stable handle so the debounced closure can call the latest runSearch
  // without re-creating the debouncer (and losing its pending timer).
  const runSearchRef = useRef<(target: DiscoverPageState, term?: string) => void>(() => {});
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      chipDebounce.current.cancel();
    };
  }, []);

  // Hard-end watchdog: whenever `loading` turns true, a 12 s timer is
  // armed; when it fires the pending state terminates no matter what the
  // bridge does. Results that arrived stay on screen with a Retry line
  // (the soft timeout already covers the graceful path); an empty panel
  // gets the plain error. The generation check keeps a NEW search's
  // loading state alive — only the generation that armed the timer ends.
  useEffect(() => {
    if (!loading) return;
    const ticket = generation.current;
    const timer = setTimeout(() => {
      if (mounted.current && generation.current === ticket) {
        setLoading(false);
        setHardEnded(true);
      }
    }, SEARCH_HARD_END_MS);
    return () => clearTimeout(timer);
  }, [loading]);

  const runSearch = useCallback(
    (target: DiscoverPageState, term?: string) => {
      // Supersede any in-flight request FIRST: nothing below can race it.
      const ticket = ++generation.current;
      setHardEnded(false);
      const cleaned = clampQuery(term ?? query);
      if (cleaned === '') {
        // Empty search = back to the landing page (S2): reset page and
        // filter state, drop stale results, and refetch popular items.
        setHasSearched(false);
        setPageData(null);
        setSearchedFor('');
        setQuery('');
        setSearchError(null);
        setLoading(true);
        fetchPage('', DISCOVER_HOME_PAGE.startPage, ticket)
          .then((data) => {
            if (mounted.current && generation.current === ticket) {
              setPageData(data);
              setPageState(DISCOVER_HOME_PAGE);
            }
          })
          .catch((err: unknown) => {
            if (mounted.current && generation.current === ticket) {
              setSearchError(errorStateOf(err));
            }
          })
          .finally(() => {
            if (mounted.current && generation.current === ticket) {
              setLoading(false);
            }
          });
        return;
      }
      setHasSearched(true);
      setLoading(true);
      setSearchError(null);
      fetchPage(cleaned, target.startPage, ticket)
        .then((data) => {
          if (mounted.current && generation.current === ticket) {
            setPageData(data);
            setPageState(target);
            setSearchedFor(cleaned);
            // Prefetch (ship-today): when the archive offers more, the
            // next batch is already in the cache before the user clicks
            // Next, so the click renders instantly. Warm only, never
            // rendered. The term is passed explicitly: the closure's
            // searchedFor still holds the PREVIOUS search at this point.
            if (data.more) {
              prefetch(cleaned, target.startPage === 1 ? data.page + 1 : target.startPage + (data.page - target.startPage) + 1);
            }
          }
        })
        .catch((err: unknown) => {
          if (mounted.current && generation.current === ticket) {
            setSearchError(errorStateOf(err));
          }
        })
        .finally(() => {
          if (mounted.current && generation.current === ticket) {
            setLoading(false);
          }
        });
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [query],
  );
  runSearchRef.current = runSearch;

  /** One catalog_search round trip: session cache first, then the network
   *  behind a 10 s timeout, then cache the answer. `ticket` tags the
   *  generation the fetch belongs to (cache writes are unconditional —
   *  a cached answer is correct no matter which generation asked). */
  function fetchPage(cleaned: string, startPage: number, _ticket: number): Promise<CatalogPage> {
    const store = cache.current;
    if (store === null) {
      return Promise.reject(new Error('catalog state unavailable'));
    }
    const key = sessionCacheKey('discover', cleaned, startPage);
    const cached = sessionCacheGet(store, key, Date.now());
    if (cached !== null) {
      setTimedOut(false);
      return Promise.resolve(cached);
    }
    return withTimeout(catalogSearch(cleaned, startPage), SEARCH_TIMEOUT_MS)
      .then((data) => {
        setTimedOut(false);
        sessionCacheSet(store, key, data, Date.now());
        return data;
      })
      .catch((err: unknown) => {
        // A timeout with results already on screen is a soft failure:
        // keep them and say so. Only a bare panel turns it into an error.
        if (results.length > 0 && err instanceof Error && err.message.includes('taking too long')) {
          setTimedOut(true);
          return pageDataRef.current ?? (() => { throw err; })();
        }
        throw err;
      });
  }

  /** Warms the cache for a future page (fire-and-forget; errors ignored —
   *  the real click re-fetches through fetchPage and surfaces them). */
  function prefetch(term: string, nextStartPage: number): void {
    const store = cache.current;
    if (store === null) return;
    const key = sessionCacheKey('discover', term, nextStartPage);
    if (sessionCacheGet(store, key, Date.now()) !== null) return;
    catalogSearch(term, nextStartPage)
      .then((data) => {
        sessionCacheSet(store, key, data, Date.now());
      })
      .catch(() => {});
  }

  // Landing page: with no search typed, show popular open-licensed items
  // (the shell's empty-word query sorts the allowlisted collection by
  // downloads). A failure here is retryable but never fatal. The session
  // cache makes re-entering Discover instant; the Rust side adds its own
  // 24 h disk cache behind this.
  useEffect(() => {
    const ticket = ++generation.current;
    setLoading(true);
    fetchPage('', DISCOVER_HOME_PAGE.startPage, ticket)
      .then((data) => {
        if (mounted.current && generation.current === ticket) {
          setPageData(data);
          setPageState(DISCOVER_HOME_PAGE);
        }
      })
      .catch((err: unknown) => {
        if (mounted.current && generation.current === ticket) {
          setSearchError(errorStateOf(err));
        }
      })
      .finally(() => {
        if (mounted.current && generation.current === ticket) {
          setLoading(false);
        }
      });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  async function addMusicFolder(): Promise<void> {
    if (addingFolder) return;
    setAddingFolder(true);
    setSearchError(null);
    try {
      const path = await chooseLibraryFolder();
      if (path !== null) {
        await addLibraryLocation(path);
        await libraryScan();
      }
    } catch (err: unknown) {
      setSearchError(errorStateOf(err));
    } finally {
      setAddingFolder(false);
    }
  }

  function onBusyEvent(event: CatalogDownloadEvent): void {
    if (event.type === 'progress') {
      setBusy((state) =>
        state === null
          ? state
          : {
              ...state,
              phase: state.phase === 'preparing' ? 'downloading' : state.phase,
              received: event.received,
              total: event.total,
              percent: progressPercent(event.received, event.total),
            },
      );
    } else {
      setBusy((state) => (state === null ? state : { ...state, phase: 'importing' }));
    }
  }

  function startDownload(entry: CatalogResultEntry): void {
    if (busy !== null) return;
    setBusy({ id: entry.id, phase: 'downloading', percent: 0, received: 0, total: 0 });
    setDownloadError(null);
    catalogDownload(entry.id, entry.license_url, onBusyEvent)
      .then((trackId) => {
        if (trackId !== null) {
          importedTrackIds.current[entry.id] = trackId;
          setImported((previous) => ({ ...previous, [entry.id]: true }));
        }
      })
      .catch((err: unknown) => {
        // Per-card, never the search banner: a download cancellation is
        // download state, not a failed search.
        if (mounted.current) {
          setDownloadError({ id: entry.id, message: errorStateOf(err).message });
        }
      })
      .finally(() => {
        if (mounted.current) setBusy(null);
      });
  }

  // Listen: Rust downloads into a preview cache (size + sha1 verified),
  // imports it into the library, and playback starts through the ordinary
  // queue/engine path — bottom bar, license display, and the video gate
  // all behave like any local track. The webview never fetches audio.
  function startListen(entry: CatalogResultEntry): void {
    if (busy !== null) return;
    setBusy({ id: entry.id, phase: 'preparing', percent: 0, received: 0, total: 0 });
    setDownloadError(null);
    // Streaming first: starts in seconds while data flows. A host
    // without Range support reports the stable no-range wording and we
    // fall back to the download-first preview path.
    catalogStream(entry.id, entry.license_url)
      .then(() => {
        // Streaming started: the engine owns playback from here.
        if (mounted.current) setBusy(null);
      })
      .catch((streamErr: unknown) => {
        const message = streamErr instanceof Error ? streamErr.message : String(streamErr);
        if (!message.includes('range requests')) throw streamErr;
        // Download-first fallback for hosts without Range support: the
        // preview import hands back a track id we can queue like a file.
        if (!mounted.current) return;
        setBusy({ id: entry.id, phase: 'preparing', percent: 0, received: 0, total: 0 });
        catalogPreview(entry.id, entry.license_url, onBusyEvent)
          .then((trackId) => {
            if (!mounted.current) return;
            if (trackId !== null) {
              importedTrackIds.current[entry.id] = trackId;
              setImported((previous) => ({ ...previous, [entry.id]: true }));
              setBusy(null);
              // Play context = the VISIBLE result list in shown order,
              // limited to results already imported (others are not in the
              // library yet). Starting at the just-imported track makes
              // Next/Previous walk what the user actually sees. Items that
              // are not imported yet are skipped by id lookup upstream.
              const visible = pageData?.items ?? [];
              const contextIds = visible
                .map((item) => importedTrackIds.current[item.id])
                .filter((id): id is number => typeof id === 'number');
              const ids = contextIds.length > 0 ? contextIds : [trackId];
              return queuePlayInContext(ids, trackId).catch((err: unknown) => {
                setSearchError(errorStateOf(err));
              });
            }
            setBusy(null);
          })
            .catch((err: unknown) => {
              if (mounted.current) {
                setDownloadError({ id: entry.id, message: errorStateOf(err).message });
                setBusy(null);
              }
            });
      })
      .catch((err: unknown) => {
        if (mounted.current) {
          setDownloadError({ id: entry.id, message: errorStateOf(err).message });
          setBusy(null);
        }
      });
  }

  function cancelBusy(): void {
    catalogCancel().catch((err: unknown) =>
      setSearchError(errorStateOf(err)),
    );
  }

  // "Cancel" on the skeleton: abandon the in-flight generation so its
  // late response cannot overwrite whatever the user does next.
  function cancelSearch(): void {
    generation.current += 1;
    setLoading(false);
  }

  // Playlist menu (V2 B3): the list loads when the menu first opens — a
  // panel that never opens a menu costs zero playlist queries. Failure
  // degrades to the menu's empty copy, never the search banner.
  const loadPlaylists = useCallback(() => {
    playlistList()
      .then((rows) => {
        if (mounted.current) {
          setPlaylists(rows.map(({ id, name }) => ({ id, name })));
        }
      })
      .catch(() => {
        if (mounted.current) setPlaylists([]);
      });
  }, []);

  // Preview/download already imported the file, so its track id is what
  // gets appended; the row keeps showing "In library ✓" either way.
  function addToPlaylist(entry: CatalogResultEntry, playlistId: number, trackId: number): void {
    playlistAddTracks(playlistId, [trackId])
      .then(() => {
        if (mounted.current) {
          const name = playlists.find((p) => p.id === playlistId)?.name ?? 'playlist';
          setPlaylistStatus((previous) => ({ ...previous, [entry.id]: `Added to ${name} ✓` }));
        }
      })
      .catch((err: unknown) => {
        if (mounted.current) {
          setDownloadError({ id: entry.id, message: errorStateOf(err).message });
        }
      });
  }

  const landing = !hasSearched;
  const skeletons = useMemo(() => Array.from({ length: SKELETON_COUNT }, (_, i) => i), []);
  const results = useMemo<CatalogResultEntry[]>(
    () => (pageData === null ? [] : (pageData.items as CatalogResultEntry[])),
    [pageData],
  );
  // Track id of the most recent preview/download import per entry: the
  // key the playlist append needs after "In library ✓" appears.
  const importedTrackIds = useRef<Record<string, number>>({});

  return (
    <section aria-labelledby="discover-heading" style={{ marginTop: 'var(--space-6)' }}>
      <h2 id="discover-heading">Discover free music</h2>
      <div style={{ display: 'grid', gap: 'var(--space-2)', maxWidth: 640 }}>
        <p style={{ color: 'var(--fg-muted)' }} data-testid="discover-intro">
          Search free music from Internet Archive, Openverse and Wikimedia
          Commons — Jamendo joins in when a Jamendo key is set in Settings.
          Every result is openly licensed; see "Where does this music come
          from?" below for what that means.
        </p>

        <form
          style={{ display: 'flex', gap: 'var(--space-2)', flexWrap: 'wrap' }}
          onSubmit={(event) => {
            event.preventDefault();
            // A fresh query always lands on page 1; an empty one resets
            // to the landing page (S2).
            runSearch(DISCOVER_HOME_PAGE);
          }}
        >
          <label style={{ display: 'grid', flex: '2 1 280px', gap: 'var(--space-1)' }}>
            Search free music
            <input
              type="search"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder="artist, genre, or label…"
              aria-label="Search Internet Archive netlabels"
              maxLength={240}
              style={{ minHeight: 'var(--target-min)' }}
            />
          </label>
          {/* Always enabled: an empty query means "back to Discover home",
              and a new search supersedes the running one (S3). */}
          <button type="submit" style={{ minHeight: 'var(--target-min)', alignSelf: 'end' }}>
            {loading ? 'Searching…' : 'Search'}
          </button>
        </form>

        {landing ? (
          <div data-testid="discover-landing" style={{ display: 'grid', gap: 'var(--space-2)' }}>
            <p data-testid="discover-empty" style={{ color: 'var(--fg-muted)' }}>
              {DISCOVER_EMPTY_COPY}
            </p>
            <div style={{ display: 'flex', gap: 'var(--space-2)', flexWrap: 'wrap' }}>
              <button
                type="button"
                disabled={addingFolder}
                style={{ minHeight: 'var(--target-min)' }}
                onClick={addMusicFolder}
              >
                Add music folder
              </button>
            </div>
          </div>
        ) : null}

        {/* Genre chips stay mounted through searches: they are the
            quick-search affordance. Rapid clicks DEBOUNCE (300 ms) into
            one request; the generation token still drops any response
            that does fire out of order (S3). */}
        <div role="group" aria-label="Popular genres" style={{ display: 'flex', gap: 'var(--space-1)', flexWrap: 'wrap' }}>
          {GENRE_CHIPS.map((genre) => (
            <button
              key={genre}
              type="button"
              data-testid={`discover-chip-${genre}`}
              onClick={() => {
                chipDebounce.current.trigger(chipSearchText(genre));
              }}
            >
              {genre}
            </button>
          ))}
        </div>

        {/* Where does this music come from? (ship-today) Native
            details/summary: closed by default, keyboard accessible, no
            JS state to leak. Plain words only — who the sources are, why
            only free music, what the tags mean, what is and is not sent
            anywhere. */}
        <details data-testid="discover-sources" className="discover-sources">
          <summary style={{ cursor: 'pointer' }}>Where does this music come from?</summary>
          <div style={{ display: 'grid', gap: 'var(--space-2)', color: 'var(--fg-muted)' }}>
            <p style={{ margin: 0 }}>
              Results come from four free-music catalogs:{' '}
              <button
                type="button"
                className="link-button"
                onClick={() => {
                  void openCatalogPage('archive', 'netlabels').catch((err: unknown) =>
                    setSearchError(errorStateOf(err)),
                  );
                }}
              >
                Internet Archive (netlabels)
              </button>
              ,{' '}
              <button
                type="button"
                className="link-button"
                onClick={() => {
                  void openCatalogPage('openverse', 'audio').catch((err: unknown) =>
                    setSearchError(errorStateOf(err)),
                  );
                }}
              >
                Openverse
              </button>
              ,{' '}
              <button
                type="button"
                className="link-button"
                onClick={() => {
                  void openCatalogPage('commons', 'commons-home').catch((err: unknown) =>
                    setSearchError(errorStateOf(err)),
                  );
                }}
              >
                Wikimedia Commons
              </button>
              , and Jamendo when a Jamendo key was added in Settings. Every
              result card names its source, its license tag, and a "Source"
              link to the original page.
            </p>
            <p style={{ margin: 0 }}>
              Only free music appears here because the artists chose open
              licenses. Commercial songs from labels or streaming apps are
              not allowed here, so you will not find them.
            </p>
            <p style={{ margin: 0 }}>
              The tags mean how you may use the music: CC0 and Public
              Domain are the most free (almost no conditions), CC BY lets
              you share and reuse if you credit the artist, CC BY-SA adds
              that remixes must carry the same license.
            </p>
            <p style={{ margin: 0 }}>
              Privacy: only the search words you type are sent to those
              sites to run the search. Nothing else is sent anywhere — no
              account, no tracking, no listening data. Downloads go only
              to the folder you pick, and are verified against the
              published checksums before anything is imported.
            </p>
          </div>
        </details>

        {loading ? (
          <div data-testid="discover-loading" aria-live="polite" style={{ display: 'grid', gap: 'var(--space-2)' }}>
            <p style={{ color: 'var(--fg-muted)', margin: 0 }}>{SEARCHING_COPY}</p>
            <ul data-testid="discover-skeletons" className="discover-skeleton-list" style={{ listStyle: 'none', padding: 0, margin: 0 }}>
              {skeletons.map((index) => (
                <li key={index} aria-hidden="true" className="discover-skeleton-card" />
              ))}
            </ul>
            <button
              type="button"
              data-testid="discover-search-cancel"
              onClick={cancelSearch}
              style={{ justifySelf: 'start' }}
            >
              Cancel
            </button>
          </div>
        ) : null}

        {/* Hard end (owner brief): the watchdog fired with nothing to
            show — say so and offer Retry instead of a bare dead panel. */}
        {hardEnded && results.length === 0 && !loading ? (
          <div role="alert" data-testid="discover-hard-end" style={{ display: 'grid', gap: 'var(--space-1)', justifyItems: 'start' }}>
            <p style={{ color: 'var(--danger-text)', margin: 0 }}>
              The search did not finish. One of the catalogs may be slow or unreachable.
            </p>
            <button
              type="button"
              data-testid="discover-hard-retry"
              onClick={() => runSearch(DISCOVER_HOME_PAGE, searchedFor)}
            >
              Retry
            </button>
          </div>
        ) : null}
        {/* Hard end with partial results: keep them visible, offer Retry. */}
        {hardEnded && results.length > 0 && !loading ? (
          <p data-testid="discover-hard-partial" style={{ color: 'var(--fg-muted)', margin: 0 }}>
            Some catalogs did not answer.{' '}
            <button
              type="button"
              className="link-button"
              data-testid="discover-hard-retry"
              onClick={() => runSearch(DISCOVER_HOME_PAGE, searchedFor)}
            >
              Retry
            </button>
          </p>
        ) : null}

        {/* Partial results (ship-today): when the previous search timed
            out but results already arrived, say so instead of staying
            silent. The skeleton state above covers the nothing-yet case. */}
        {timedOut && results.length > 0 && !loading ? (
          <p data-testid="discover-still-searching" style={{ color: 'var(--fg-muted)', margin: 0 }}>
            {STILL_SEARCHING_COPY}
          </p>
        ) : null}

        {searchError !== null ? (
          <div
            role="alert"
            data-testid={searchError.retryable ? 'discover-offline' : 'discover-error'}
            style={{ display: 'grid', gap: 'var(--space-1)', justifyItems: 'start' }}
          >
            <p style={{ color: 'var(--danger-text)', margin: 0 }}>{searchError.message}</p>
            {searchError.id !== null ? (
              <button
                type="button"
                onClick={() => {
                  void openCatalogPage('archive', searchError.id as string).catch((err: unknown) =>
                    setSearchError(errorStateOf(err)),
                  );
                }}
              >
                Open on archive.org
              </button>
            ) : null}
            {searchError.retryable ? (
              <button
                type="button"
                data-testid="discover-retry"
                onClick={() => runSearch(DISCOVER_HOME_PAGE, searchedFor)}
              >
                Retry
              </button>
            ) : null}
          </div>
        ) : null}

        {!landing ? (
          <button
            type="button"
            data-testid="discover-home-link"
            onClick={() => runSearch(DISCOVER_HOME_PAGE, '')}
            style={{ justifySelf: 'start', alignSelf: 'start' }}
          >
            Back to Discover home
          </button>
        ) : null}

        {pageData !== null && results.length === 0 && !landing && !loading ? (
          <p data-testid="discover-no-results" style={{ color: 'var(--fg-muted)' }}>
            No openly licensed results for “{searchedFor}”.
          </p>
        ) : null}

        {pageData !== null && results.length > 0 ? (
          <p data-testid="discover-license-notice" style={{ color: 'var(--fg-muted)', margin: 0 }}>
            {LICENSE_NOTICE}
          </p>
        ) : null}

        {pageData !== null && results.length > 0 ? (
          <ul data-testid="discover-list" className="discover-list" style={{ listStyle: 'none', padding: 0, margin: 0 }}>
            {results.map((entry) => {
              const importedHere = imported[entry.id] === true;
              const trackId = importedTrackIds.current[entry.id];
              const state = busy !== null && busy.id === entry.id
                ? 'busy'
                : importedHere
                  ? 'imported'
                  : 'idle';
              return (
                <li key={entry.id} className="discover-list-item">
                  <ResultRow
                    title={entry.title}
                    creator={entry.creator}
                    license={entry.license}
                    provider={entry.provider}
                    sourceUrl={entry.source_url}
                    state={state}
                    busyLabel={
                      busy !== null && busy.id === entry.id
                        ? busy.phase === 'importing'
                          ? 'Importing…'
                          : busy.phase === 'preparing'
                            ? 'Preparing…'
                            : `${busy.percent}% · ${formatBytes(busy.received)} / ${formatBytes(busy.total)}`
                        : undefined
                    }
                    busyPercent={busy !== null && busy.id === entry.id ? busy.percent : 0}
                    error={downloadError !== null && downloadError.id === entry.id ? downloadError.message : null}
                    errorArchiveUrl={
                      downloadError !== null && downloadError.id === entry.id
                        ? `https://archive.org/details/${downloadError.id}`
                        : undefined
                    }
                    errorTestId="discover-download-error"
                    playlists={playlists}
                    playlistStatus={playlistStatus[entry.id] ?? null}
                    onListen={() => startListen(entry)}
                    onDownload={() => startDownload(entry)}
                    onAddToPlaylist={(playlistId) => {
                      if (trackId !== undefined) addToPlaylist(entry, playlistId, trackId);
                    }}
                    onOpenPlaylistMenu={loadPlaylists}
                    onCancelBusy={cancelBusy}
                  />
                </li>
              );
            })}
          </ul>
        ) : null}

        {/* Pagination (S1): buttons and the label derive from pageState —
            the response's internal archive page is batch bookkeeping only.
            ONE toolbar row (V2 B3): Previous / Page N / Next aligned. */}
        {pageData !== null && !landing ? (
          <div className="discover-pagination" style={{ display: 'flex', gap: 'var(--space-2)', alignItems: 'center', flexWrap: 'wrap' }}>
            <button
              type="button"
              data-testid="discover-previous"
              disabled={loading || pageState.page <= 1}
              onClick={() => runSearch(previousBatch(pageState), searchedFor)}
            >
              Previous page
            </button>
            <span data-testid="discover-page-label" style={{ color: 'var(--fg-muted)' }}>
              Page {pageState.page}
            </span>
            <button
              type="button"
              data-testid="discover-next"
              disabled={loading || !pageData.more}
              onClick={() => runSearch(nextBatch(pageState, pageData.page), searchedFor)}
            >
              Next page
            </button>
          </div>
        ) : null}
      </div>
    </section>
  );
}
