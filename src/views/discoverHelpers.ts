/**
 * Discover-panel helpers (ADR 003). The Rust command validates every
 * input independently — these client-side mirrors only avoid doomed
 * requests and keep the progress display sane.
 */
import type { CatalogEntry, CatalogPage } from '../bridge';

/** Mirror of the shell's 240-character search guard. */
export const MAX_QUERY_LENGTH = 240;

/** View mirror of the shell's unified catalog entry (A5): every result
 *  names its provider. The bridge type gains this field when the lead
 *  folds the reported diff; the shell already sends it. */
export interface CatalogResultEntry extends CatalogEntry {
  provider: string;
}

/**
 * Pagination state (S1): the visible page number, the archive batch the
 * page was fetched from, and the batch starts of earlier pages so
 * Previous re-fetches exactly what was shown. The ONE source of truth —
 * the panel derives every button and the label from this state; the next
 * batch always starts after the response's last-consumed archive page,
 * because Rust-side batches merge up to three archive pages.
 */
export interface DiscoverPageState {
  page: number;
  startPage: number;
  /** Batch start of each earlier page, most recent last. */
  history: number[];
}

/** The landing page: popular items, no search, page 1. */
export const DISCOVER_HOME_PAGE: DiscoverPageState = { page: 1, startPage: 1, history: [] };

/** Target for the page after the current one: the next unconsumed batch. */
export function nextBatch(state: DiscoverPageState, lastArchivePage: number): DiscoverPageState {
  return {
    page: state.page + 1,
    startPage: lastArchivePage + 1,
    history: [...state.history, state.startPage],
  };
}

/** Target for the page before the current one, or home from page 1. */
export function previousBatch(state: DiscoverPageState): DiscoverPageState {
  const startPage = state.history.at(-1) ?? DISCOVER_HOME_PAGE.startPage;
  return {
    page: Math.max(1, state.page - 1),
    startPage,
    history: state.history.slice(0, -1),
  };
}

/** Landing-page genres; picking a chip just fills the search box. */
export const GENRE_CHIPS = [
  'ambient',
  'electronic',
  'lofi',
  'jazz',
  'classical',
  'folk',
  'experimental',
  'chiptune',
] as const;

/**
 * Extra search words per chip. The shell ORs every word over
 * title/creator/subject, so a chip can widen its match (the archive tags
 * lo-fi releases "lo-fi", never "lofi") without changing the query shape.
 */
export const CHIP_EXTRA_WORDS: Partial<Record<(typeof GENRE_CHIPS)[number], string>> = {
  lofi: 'lo-fi',
};

/** Expands a chip genre into the full search text sent to the shell. */
export function chipSearchText(genre: string): string {
  const extra = CHIP_EXTRA_WORDS[genre as (typeof GENRE_CHIPS)[number]];
  return extra === undefined ? genre : `${genre} ${extra}`;
}

/** The honest empty state shown before any search. */
export const DISCOVER_EMPTY_COPY =
  'Discover finds free, legally shareable music only. Songs from labels or streaming apps are not here. Add your own songs from Library.';

/** Calm one-line notice replacing the old "N hidden results" warning:
 *  the tightened server-side license clause now hides NC/ND items, so
 *  nothing the user could want is being silently dropped. */
export const LICENSE_NOTICE = 'Showing openly licensed music only.';

/** The shell's error when an item ships no single verifiable audio file
 *  (typically a zip-only upload). Matched verbatim against the Rust
 *  message so the panel can answer calmly instead of echoing it. */
export const NO_AUDIO_SNIPPET =
  'no audio file of this item has a verifiable size and checksum';

export const NO_AUDIO_MESSAGE =
  'This release has no single audio file we can verify (it may be zipped up). Open it on the Internet Archive to grab it directly.';

/** True when a download/preview error means "no usable audio file". */
export function isNoAudioError(message: string): boolean {
  return message.includes(NO_AUDIO_SNIPPET);
}

/** True when the failure is connectivity, so a Retry makes sense. */
export function isOfflineError(message: string): boolean {
  return message.includes('catalog unavailable');
}

/** Human-readable byte count for per-card progress (never NaN/negative). */
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return '0 B';
  }
  if (bytes < 1024) {
    return `${Math.round(bytes)} B`;
  }
  const units = ['KB', 'MB', 'GB'];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 100 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
}

/** Placeholder count for the loading skeleton list. */
export const SKELETON_COUNT = 6;

/** Trimmed, length-capped search text. An empty result means "no search". */
export function clampQuery(query: string): string {
  return query.trim().slice(0, MAX_QUERY_LENGTH);
}

/** 0–100 percent of a verified download, or 0 when the total is unknown
 *  or the numbers are not sane (a NaN or inverted total never renders). */
export function progressPercent(received: number, total: number): number {
  if (!Number.isFinite(received) || !Number.isFinite(total) || total <= 0) {
    return 0;
  }
  return Math.min(100, Math.max(0, Math.round((received / total) * 100)));
}

// ---- Session result cache (Discover ship-today) ---------------------------
//
// Every successful search is remembered per (provider-group key, query,
// page) for 10 minutes, so Back/Next/Previous and re-entering Discover are
// instant and a prefetch never costs a second network round trip. Only
// the merged page the bridge already returns is stored — the fetcher is
// injected so tests can count calls.

/** 10 minutes; the Rust landing cache uses 24 h, this one just covers a
 *  browsing session without ever growing unbounded beyond it. */
export const SESSION_CACHE_TTL_MS = 10 * 60 * 1000;

/** Maximum cached entries; evicted oldest-first (insertion order). */
export const SESSION_CACHE_MAX = 64;

interface SessionCacheEntry {
  page: CatalogPage;
  /** Insertion time; expired entries are treated as misses. */
  storedAt: number;
}

export type SessionCache = Map<string, SessionCacheEntry>;

/** Cache key: the fetch is the merged (provider-group, query, page) call. */
export function sessionCacheKey(scope: string, query: string, page: number): string {
  return `${scope}\u0000${query}\u0000${page}`;
}

export function createSessionCache(): SessionCache {
  return new Map();
}

/** Reads a fresh entry; a hit is also moved to the end so eviction always
 *  drops the least recently used entry, never one in active use. */
export function sessionCacheGet(
  cache: SessionCache,
  key: string,
  now: number,
): CatalogPage | null {
  const entry = cache.get(key);
  if (entry === undefined) {
    return null;
  }
  if (now - entry.storedAt > SESSION_CACHE_TTL_MS) {
    cache.delete(key);
    return null;
  }
  cache.delete(key);
  cache.set(key, entry);
  return entry.page;
}

/** Stores a page; the oldest entry is dropped when the cache is full. */
export function sessionCacheSet(
  cache: SessionCache,
  key: string,
  page: CatalogPage,
  now: number,
): void {
  if (cache.size >= SESSION_CACHE_MAX) {
    const oldest = cache.keys().next();
    if (!oldest.done) {
      cache.delete(oldest.value);
    }
  }
  cache.set(key, { page, storedAt: now });
}

/**
 * Debounce (chip ship-today): returns a wrapped trigger that only calls
 * `action` once inputs stop for `waitMs`. The returned cancel drops a
 * pending call (the panel cancels on unmount), and a fire-and-forget
 * wrapper never leaks a timer outside the panel's lifetime.
 */
export function debounce<Args extends unknown[]>(
  action: (...args: Args) => void,
  waitMs: number,
): { trigger: (...args: Args) => void; cancel: () => void } {
  let timer: ReturnType<typeof setTimeout> | null = null;
  return {
    trigger(...args: Args) {
      if (timer !== null) {
        clearTimeout(timer);
      }
      timer = setTimeout(() => {
        timer = null;
        action(...args);
      }, waitMs);
    },
    cancel() {
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
    },
  };
}

/** 300 ms: fast enough to feel instant, long enough to collapse rapid
 *  chip mashing into one request. */
export const CHIP_DEBOUNCE_MS = 300;

/** Per-search timeout: one slow provider never holds the panel hostage
 *  past this; partial results (whatever arrived) are fine. */
export const SEARCH_TIMEOUT_MS = 10_000;

/** Every search ENDS within this window (owner brief): past it the panel
 *  shows results, an error, or partial results + Retry — never a skeleton
 *  forever. Slightly above SEARCH_TIMEOUT_MS so the soft timeout lands
 *  first and partial results can still win. */
export const SEARCH_HARD_END_MS = 12_000;

/** The pending status names the providers being asked, not just the
 *  archive — the merged search fans out to all active providers. */
export const SEARCHING_COPY = 'Searching Internet Archive, Openverse, Wikimedia Commons…';

/** "Still searching X…" copy for the pending state. */
export const STILL_SEARCHING_COPY = 'Still searching… showing what arrived so far.';
