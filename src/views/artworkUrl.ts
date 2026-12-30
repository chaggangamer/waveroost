import type { QueueItemDto } from '../bridge';

/**
 * Artwork URL for a queue row — the read-only opart protocol from the
 * app-owned artwork cache (same delivery as LibraryPanel). Null when the
 * row carries no artwork.
 */
export function artworkUrlFor(item: QueueItemDto | null): string | null {
  if (item === null || item.album_art === null || item.album_art.length === 0) {
    return null;
  }
  return artworkUrlFromRelPath(item.album_art);
}

/**
 * Single source of the opart URL construction (LibraryPanel built
 * the same string inline; one helper so the scheme lives in exactly one
 * place).
 */
export function artworkUrlFromRelPath(relPath: string): string {
  return `http://opart.localhost/${relPath}`;
}
