import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  CHIP_DEBOUNCE_MS,
  CHIP_EXTRA_WORDS,
  DISCOVER_EMPTY_COPY,
  GENRE_CHIPS,
  LICENSE_NOTICE,
  MAX_QUERY_LENGTH,
  NO_AUDIO_MESSAGE,
  NO_AUDIO_SNIPPET,
  SEARCH_TIMEOUT_MS,
  SESSION_CACHE_MAX,
  SESSION_CACHE_TTL_MS,
  SKELETON_COUNT,
  chipSearchText,
  clampQuery,
  createSessionCache,
  debounce,
  formatBytes,
  isNoAudioError,
  isOfflineError,
  progressPercent,
  sessionCacheGet,
  sessionCacheKey,
  sessionCacheSet,
} from './discoverHelpers';

describe('discover helpers', () => {
  it('trims the query and caps it at the server limit', () => {
    expect(clampQuery('  ambient  ')).toBe('ambient');
    expect(clampQuery('x'.repeat(MAX_QUERY_LENGTH + 40))).toHaveLength(
      MAX_QUERY_LENGTH,
    );
    expect(MAX_QUERY_LENGTH).toBe(240);
  });

  it('treats a blank query as empty so the panel can refuse the search', () => {
    expect(clampQuery('   ')).toBe('');
  });

  it('offers the eight landing-page genre chips', () => {
    expect(GENRE_CHIPS).toEqual([
      'ambient',
      'electronic',
      'lofi',
      'jazz',
      'classical',
      'folk',
      'experimental',
      'chiptune',
    ]);
  });

  it('widens the lofi chip with its hyphenated archive tag', () => {
    expect(chipSearchText('lofi')).toBe('lofi lo-fi');
    expect(chipSearchText('jazz')).toBe('jazz');
    expect(CHIP_EXTRA_WORDS.jazz).toBeUndefined();
  });

  it('keeps the honest empty-state copy exact', () => {
    expect(DISCOVER_EMPTY_COPY).toBe(
      'Discover finds free, legally shareable music only. Songs from labels or streaming apps are not here. Add your own songs from Library.',
    );
  });

  it('replaces the hidden-count warning with the calm license notice', () => {
    expect(LICENSE_NOTICE).toBe('Showing openly licensed music only.');
  });

  it('maps the no-audio shell error to the calm archive.org copy', () => {
    expect(isNoAudioError(`catalog: ${NO_AUDIO_SNIPPET}`)).toBe(true);
    expect(isNoAudioError('download cancelled')).toBe(false);
    expect(NO_AUDIO_MESSAGE).toContain('Open it on the Internet Archive');
    expect(NO_AUDIO_MESSAGE).not.toContain(NO_AUDIO_SNIPPET);
  });

  it('spots connectivity failures for the Retry affordance', () => {
    expect(
      isOfflineError('catalog unavailable. Check your connection and retry'),
    ).toBe(true);
    expect(isOfflineError('download cancelled')).toBe(false);
  });

  it('formats byte counts for per-card progress', () => {
    expect(formatBytes(0)).toBe('0 B');
    expect(formatBytes(-5)).toBe('0 B');
    expect(formatBytes(Number.NaN)).toBe('0 B');
    expect(formatBytes(512)).toBe('512 B');
    expect(formatBytes(2048)).toBe('2.0 KB');
    expect(formatBytes(5 * 1024 * 1024)).toBe('5.0 MB');
    expect(formatBytes(3.5 * 1024 ** 3)).toBe('3.5 GB');
  });

  it('exposes the skeleton placeholder count', () => {
    expect(SKELETON_COUNT).toBe(6);
  });

  it('computes a clamped download percentage', () => {
    expect(progressPercent(0, 100)).toBe(0);
    expect(progressPercent(50, 100)).toBe(50);
    expect(progressPercent(150, 100)).toBe(100);
    expect(progressPercent(10, 0)).toBe(0);
    expect(progressPercent(10, -5)).toBe(0);
    expect(progressPercent(Number.NaN, 100)).toBe(0);
  });
});

describe('session result cache', () => {
  it('serves the second identical search from the cache', () => {
    const cache = createSessionCache();
    const key = sessionCacheKey('discover', 'ambient', 1);
    expect(sessionCacheGet(cache, key, 0)).toBeNull();
    const stored = { items: [], page: 1, more: false, skipped: 0 };
    sessionCacheSet(cache, key, stored, 1000);
    expect(sessionCacheGet(cache, key, 2000)).toBe(stored);
  });

  it('expires entries after the 10 minute TTL', () => {
    const cache = createSessionCache();
    const key = sessionCacheKey('discover', 'ambient', 1);
    sessionCacheSet(cache, key, { items: [], page: 1, more: false, skipped: 0 }, 0);
    expect(SESSION_CACHE_TTL_MS).toBe(10 * 60 * 1000);
    // Just inside the TTL: a hit.
    expect(sessionCacheGet(cache, key, SESSION_CACHE_TTL_MS)).not.toBeNull();
    // One tick past it: a miss, and the entry is dropped.
    expect(sessionCacheGet(cache, key, SESSION_CACHE_TTL_MS + 1)).toBeNull();
    expect(cache.size).toBe(0);
  });

  it('evicts the least recently used entry when full', () => {
    const cache = createSessionCache();
    for (let index = 0; index < SESSION_CACHE_MAX; index += 1) {
      sessionCacheSet(
        cache,
        sessionCacheKey('discover', `q${index}`, 1),
        { items: [], page: 1, more: false, skipped: 0 },
        index,
      );
    }
    expect(cache.size).toBe(SESSION_CACHE_MAX);
    // Touch the oldest entry so it becomes most recently used.
    expect(sessionCacheGet(cache, sessionCacheKey('discover', 'q0', 1), 9999)).not.toBeNull();
    // One more entry: the NEW oldest (q1) goes, q0 survives.
    sessionCacheSet(
      cache,
      sessionCacheKey('discover', 'new', 1),
      { items: [], page: 1, more: false, skipped: 0 },
      10_000,
    );
    expect(cache.size).toBe(SESSION_CACHE_MAX);
    expect(sessionCacheGet(cache, sessionCacheKey('discover', 'q0', 1), 10_001)).not.toBeNull();
    expect(sessionCacheGet(cache, sessionCacheKey('discover', 'q1', 1), 10_001)).toBeNull();
  });
});

describe('chip debounce', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('collapses rapid clicks into one call after 300 ms of quiet', () => {
    expect(CHIP_DEBOUNCE_MS).toBe(300);
    const action = vi.fn();
    const { trigger } = debounce(action, CHIP_DEBOUNCE_MS);
    trigger('jazz');
    vi.advanceTimersByTime(100);
    trigger('ambient');
    vi.advanceTimersByTime(100);
    trigger('folk');
    expect(action).not.toHaveBeenCalled();
    vi.advanceTimersByTime(CHIP_DEBOUNCE_MS - 1);
    expect(action).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(action).toHaveBeenCalledTimes(1);
    expect(action).toHaveBeenCalledWith('folk');
  });

  it('cancel drops a pending call (panel unmount)', () => {
    const action = vi.fn();
    const { trigger, cancel } = debounce(action, CHIP_DEBOUNCE_MS);
    trigger('jazz');
    cancel();
    vi.advanceTimersByTime(1000);
    expect(action).not.toHaveBeenCalled();
  });
});

describe('search timeout', () => {
  it('bounds a hung search at 10 seconds', () => {
    expect(SEARCH_TIMEOUT_MS).toBe(10_000);
  });
});
