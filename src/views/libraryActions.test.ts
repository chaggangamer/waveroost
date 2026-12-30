import { describe, expect, it } from 'vitest';
import type { Track } from '../bridge';
import {
  MAX_CONTEXT_TRACKS,
  NEW_PLAYLIST_ID,
  buildPlayContext,
  firstPlayableTrackId,
  isPlayableTrack,
  mergeRootWarnings,
  missingRowState,
  normalizePlaylistName,
  playlistPickerOptions,
  removeConfirmStep,
} from './libraryActions';

function track(id: number, missing = false): Track {
  return {
    id,
    path: `/m/${id}.mp3`,
    title: `Song ${id}`,
    artists: [`Artist ${id}`],
    album: null,
    album_artist: null,
    track_no: null,
    disc_no: null,
    duration_sec: 180,
    date_added: 0,
    album_art: null,
    missing,
  };
}

describe('missing-row policy (audit item 7)', () => {
  it('treats only non-missing rows as playable', () => {
    expect(isPlayableTrack(track(1))).toBe(true);
    expect(isPlayableTrack(track(1, true))).toBe(false);
    expect(missingRowState(track(1, true))).toBe('missing');
    expect(missingRowState(track(1))).toBe('present');
  });
});

describe('play context (audit items 7 + 9)', () => {
  it('drops missing rows from the context', () => {
    const ctx = buildPlayContext([track(1), track(2, true), track(3)], 1);
    expect(ctx).toEqual({ ids: [1, 3], startId: 1 });
  });

  it('refuses to start on a missing row (never queued silently)', () => {
    expect(buildPlayContext([track(1), track(2, true)], 2)).toBeNull();
  });

  it('returns null for an unknown start id or an empty list', () => {
    expect(buildPlayContext([track(1)], 99)).toBeNull();
    expect(buildPlayContext([], 1)).toBeNull();
  });

  it('caps a long context to the backend limit', () => {
    const many = Array.from({ length: MAX_CONTEXT_TRACKS + 250 }, (_, i) => track(i + 1));
    const ctx = buildPlayContext(many, 1);
    expect(ctx).not.toBeNull();
    expect(ctx!.ids.length).toBe(MAX_CONTEXT_TRACKS);
    expect(ctx!.ids).toContain(1);
  });

  it('keeps the start track inside the capped window when clicking late', () => {
    const many = Array.from({ length: MAX_CONTEXT_TRACKS + 250 }, (_, i) => track(i + 1));
    const late = MAX_CONTEXT_TRACKS + 200;
    const ctx = buildPlayContext(many, late);
    expect(ctx).not.toBeNull();
    expect(ctx!.ids.length).toBe(MAX_CONTEXT_TRACKS);
    expect(ctx!.ids).toContain(late);
    // The window ends at the last track (clicked near the end).
    expect(ctx!.ids[ctx!.ids.length - 1]).toBe(MAX_CONTEXT_TRACKS + 250);
  });
});

describe('playlist picker (audit item 2)', () => {
  it('appends the create-new entry after existing playlists', () => {
    const options = playlistPickerOptions([{ id: 1, name: 'Chill' }]);
    expect(options).toEqual([
      { id: 1, name: 'Chill' },
      { id: NEW_PLAYLIST_ID, name: 'New playlist…' },
    ]);
  });

  it('validates new playlist names', () => {
    expect(normalizePlaylistName('  Road Trip  ')).toBe('Road Trip');
    expect(normalizePlaylistName('   ')).toBeNull();
    expect(normalizePlaylistName('x'.repeat(121))).toBeNull();
  });
});

describe('two-step missing-track removal confirm (audit item 7)', () => {
  it('arms on the first click and executes only on the second click of the SAME row', () => {
    expect(removeConfirmStep(null, 7)).toEqual({ kind: 'arm' });
    expect(removeConfirmStep(7, 7)).toEqual({ kind: 'execute' });
  });

  it('disarms when a different row is clicked, never removing silently', () => {
    expect(removeConfirmStep(7, 9)).toEqual({ kind: 'disarm' });
    // The disarm is a single transition; the panel resets armedFor to null
    // and only the NEXT click on the previously armed row re-arms first —
    // there is no path where a single click removes a row.
    expect(removeConfirmStep(null, 7)).toEqual({ kind: 'arm' });
    expect(removeConfirmStep(9, 7)).toEqual({ kind: 'disarm' });
  });

  it('re-arms after execution is simulated via state reset', () => {
    // The panel resets armedFor to null after a successful removal; the
    // next click on any row must be an arm, not an execute.
    expect(removeConfirmStep(null, 7)).toEqual({ kind: 'arm' });
  });
});

describe('firstPlayableTrackId (Play playlist must not start on a missing row)', () => {
  it('returns the first non-missing entry id', () => {
    expect(
      firstPlayableTrackId([
        { track_id: 1, missing: true },
        { track_id: 2, missing: false },
        { track_id: 3, missing: false },
      ]),
    ).toBe(2);
    expect(firstPlayableTrackId([{ track_id: 5, missing: false }])).toBe(5);
  });

  it('returns null when nothing is playable', () => {
    expect(firstPlayableTrackId([{ track_id: 1, missing: true }])).toBeNull();
    expect(firstPlayableTrackId([])).toBeNull();
  });
});

describe('mergeRootWarnings', () => {
  it('replaces on a non-empty incoming list', () => {
    expect(mergeRootWarnings(['old'], ['skipped root X'])).toEqual(['skipped root X']);
    expect(mergeRootWarnings(undefined, ['a', 'b'])).toEqual(['a', 'b']);
  });

  it('clears warnings on an empty list and preserves them when a list is omitted', () => {
    expect(mergeRootWarnings(['kept'], [])).toEqual([]);
    expect(mergeRootWarnings(['kept'], undefined)).toEqual(['kept']);
    expect(mergeRootWarnings(undefined, undefined)).toEqual([]);
    expect(mergeRootWarnings([], [])).toEqual([]);
  });
});
