import { useEffect, useMemo, useState } from 'react';
import { lyricsForTrack } from '../bridge';
import { activeLineIndex, parseLrc, type ParsedLrc } from './lrc';
import { usePlayback } from '../playback/PlaybackProvider';

/**
 * Batch C — synchronized-lyrics state, wired to the SHARED playback
 * context. No independent playback clock (position comes from the
 * provider's status) and no additional polling (derivation only); the
 * fetch re-runs when the current track changes and is cancelled on
 * supersede.
 */

type LyricsState =
  | { kind: 'unavailable' }
  | { kind: 'loading' }
  | { kind: 'missing' }
  | { kind: 'ready'; parsed: ParsedLrc };

const EMPTY: ParsedLrc['lines'] = [];

export interface UseLyricsResult {
  state: LyricsState;
  /** Index of the active line at the CURRENT shared position; -1 before
   *  the first line. Recomputed on every position update (seek/pause/
   *  resume all flow through the same shared status). */
  activeIndex: number;
}

export function useLyrics(): UseLyricsResult {
  const { status, queue } = usePlayback();
  const current = queue?.items.find((item) => item.is_current) ?? null;
  const trackId = current?.track_id ?? null;
  const [state, setState] = useState<LyricsState>({ kind: 'unavailable' });

  useEffect(() => {
    if (trackId === null) {
      setState({ kind: 'unavailable' });
      return;
    }
    let cancelled = false;
    setState({ kind: 'loading' });
    lyricsForTrack(trackId)
      .then((dto) => {
        if (cancelled) return;
        if (dto === null || dto.text.length === 0) {
          setState({ kind: 'missing' });
        } else {
          setState({ kind: 'ready', parsed: parseLrc(dto.text) });
        }
      })
      .catch(() => {
        if (!cancelled) setState({ kind: 'missing' });
      });
    return () => {
      cancelled = true;
    };
  }, [trackId]);

  const lines = state.kind === 'ready' ? state.parsed.lines : EMPTY;
  const positionMs = status?.position_ms ?? 0;
  const activeIndex = useMemo(
    () => activeLineIndex(lines, positionMs),
    [lines, positionMs],
  );

  return { state, activeIndex };
}
