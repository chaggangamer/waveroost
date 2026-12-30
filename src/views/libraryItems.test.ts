import { describe, expect, it } from 'vitest';

import type { Link, Track } from '../bridge';
import {
  libraryContentState,
  localItem,
  matchesQuery,
  youtubeItem,
} from './libraryItems';

function track(id: number, title: string, opts?: Partial<Track>): Track {
  return {
    id,
    path: `/m/${id}.mp3`,
    title,
    artists: ['Artist A'],
    album: 'Album One',
    album_artist: null,
    track_no: null,
    disc_no: null,
    duration_sec: 120,
    date_added: 1_000,
    album_art: null,
    missing: false,
    ...opts,
  };
}

function link(id: number, title: string, videoId = 'abc12345678'): Link {
  return {
    id,
    url: `https://www.youtube.com/watch?v=${videoId}`,
    video_id: videoId,
    title,
    date_added: 2_000,
  };
}

describe('localItem / youtubeItem — unified source tags', () => {
  it('tags each source and passes through real values unchanged', () => {
    const local = localItem(track(1, 'Local Song'));
    const yt = youtubeItem(link(9, 'CHAIYA CHAIYA'));
    expect(local).toMatchObject({ source: 'local', track: { title: 'Local Song' } });
    expect(yt).toMatchObject({ source: 'youtube', link: { title: 'CHAIYA CHAIYA' } });
  });

  it('passes through real metadata only — no invented fields on YouTube items', () => {
    const item = youtubeItem(link(9, 'CHAIYA CHAIYA'));
    expect(item.source).toBe('youtube');
    // Only what the links table stores: title, url, video_id, date.
    expect('artist' in item).toBe(false);
    expect('album' in item).toBe(false);
    expect('duration' in item).toBe(false);
    if (item.source === 'youtube') {
      expect(item.link.url).toContain('watch?v=abc12345678');
    }
  });

  it('keeps ids distinct — the union does not merge or rewrite ids', () => {
    // The model is a pass-through: two rows with identical URLs cannot come
    // from the bridge (UNIQUE constraint), and local track id 1 and link
    // id 1 coexist untouched.
    const local = localItem(track(1, 'Same Id As Link'));
    const yt = youtubeItem(link(1, 'CHAIYA CHAIYA'));
    expect(local).toMatchObject({ source: 'local', track: { id: 1 } });
    expect(yt).toMatchObject({ source: 'youtube', link: { id: 1 } });
  });
});

describe('matchesQuery', () => {
  const local = localItem(track(1, 'Alpha Song', { artists: ['The Beats'], album: 'Waves' }));
  const yt = youtubeItem(link(9, 'CHAIYA CHAIYA', 'chaiya00000'));

  it('matches local title, artist and album', () => {
    expect(matchesQuery(local, 'alpha')).toBe(true);
    expect(matchesQuery(local, 'beats')).toBe(true);
    expect(matchesQuery(local, 'waves')).toBe(true);
  });

  it('matches link titles case-insensitively', () => {
    expect(matchesQuery(yt, 'chaiya')).toBe(true);
    expect(matchesQuery(yt, 'CHAIYA')).toBe(true);
  });

  it('matches link url (video id)', () => {
    expect(matchesQuery(yt, 'chaiya00000')).toBe(true);
  });

  it('matches both sources for an empty query', () => {
    expect(matchesQuery(local, '   ')).toBe(true);
    expect(matchesQuery(yt, '   ')).toBe(true);
  });

  it('keeps sources distinct — a local-only term does not match a link', () => {
    expect(matchesQuery(yt, 'Waves')).toBe(false);
    expect(matchesQuery(local, 'nothing matches this')).toBe(false);
  });
});

describe('libraryContentState', () => {
  it('is empty when both sources are empty', () => {
    expect(libraryContentState(0, 0, '', 0)).toBe('empty');
    expect(libraryContentState(null, 0, '', 0)).toBe('empty');
  });

  it('is content when only a saved link exists (no local tracks)', () => {
    expect(libraryContentState(0, 1, '', 1)).toBe('content');
  });

  it('is no-results when a query matches nothing despite content', () => {
    expect(libraryContentState(5, 2, 'zzz', 0)).toBe('no-results');
  });

  it('is content when the query matches something', () => {
    expect(libraryContentState(5, 2, 'chaiya', 1)).toBe('content');
  });

  it('is content when content exists without a query even mid-page-load', () => {
    expect(libraryContentState(5, 0, '', 0)).toBe('content');
  });
});
