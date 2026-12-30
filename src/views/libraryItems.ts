import type { Link, Track } from '../bridge';

/**
 * Unified Library view model — a typed discriminated union over
 * the two REAL storage models (tracks table / links table). Nothing is
 * merged at the database level, no IDs are rewritten, and YouTube items
 * never expose metadata that does not exist (no artist/album/duration).
 *
 * Playback policy is structural: only `source: 'local'` items are playable
 * through the native engine; `source: 'youtube'` items expose only the
 * validated external-open action (ADR 002 — no streaming, extraction or
 * proxying through the audio engine, ever).
 */

export type LibraryItem =
  | { source: 'local'; track: Track }
  | { source: 'youtube'; link: Link };

export function localItem(track: Track): LibraryItem {
  return { source: 'local', track };
}

export function youtubeItem(link: Link): LibraryItem {
  return { source: 'youtube', link };
}

/** Case-insensitive substring match across the fields each source really
 *  has: local → title/artists/album; link → title/url. */
export function matchesQuery(item: LibraryItem, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (q.length === 0) return true;
  if (item.source === 'local') {
    const haystack = [
      item.track.title,
      item.track.artists.join('; '),
      item.track.album ?? '',
    ]
      .join(' ')
      .toLowerCase();
    return haystack.includes(q);
  }
  return `${item.link.title} ${item.link.url}`.toLowerCase().includes(q);
}

/**
 * Empty/no-results state derivation for the unified Library.
 *  - 'empty': both sources have nothing at all
 *  - 'no-results': content exists but the current query matched nothing
 *  - 'content': there is something to render
 */
export function libraryContentState(
  localCount: number | null,
  linksCount: number,
  query: string,
  visibleItems: number,
): 'empty' | 'no-results' | 'content' {
  const hasAnyContent = (localCount ?? 0) > 0 || linksCount > 0;
  if (!hasAnyContent) return 'empty';
  if (visibleItems === 0 && query.trim().length > 0) return 'no-results';
  return 'content';
}
