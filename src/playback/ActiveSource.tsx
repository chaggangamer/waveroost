import {
  createContext,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react';
import { usePlayback } from './PlaybackProvider';
import { useVideoDock } from '../views/VideoDock';
import { loopLabel, type LoopMode } from '../views/videoControls';

/**
 * The unified "active source" model (F2): whichever of the three
 * playback surfaces (local audio | YouTube dock | the user's own video
 * clip) most recently STARTED playing is the active one; the bottom bar
 * and the Now Playing view render it. The mutual-exclusion gate still
 * guarantees only one is audible at a time — this model only decides what
 * the shared surfaces display and drive.
 *
 * When nothing is playing, the last active source stays selected (its
 * title/position remain visible, paused); with nothing ever started, the
 * kind is 'none' and surfaces fall back to their audio empty states.
 */

export type ActiveSourceKind = 'audio' | 'youtube' | 'own-video' | 'none';

export interface ActiveSourceState {
  kind: ActiveSourceKind;
  title: string;
  playing: boolean;
  positionMs: number;
  durationMs: number;
  /** Loop label + toggle for the active source; null when the source has
   *  no loop control. */
  loop: { label: string; cycle(): void } | null;
  actions: {
    togglePlay(): void;
    /** Seconds for video sources, milliseconds for audio. */
    seek(amount: number, unit: 'sec' | 'ms'): void;
    /** null = the source has no queue (hide prev/next). */
    next: (() => void) | null;
    previous: (() => void) | null;
  };
}

export interface OwnVideoSource {
  title: string;
  playing: boolean;
  positionSec: number;
  durationSec: number;
  loop: LoopMode;
  /** Replays already used of a counted this-video repeat. */
  repeatsUsed?: number;
  togglePlay(): void;
  seek(sec: number): void;
  cycleLoop(): void;
  /** Walk the panel's visible clip list (Part 1B play context). When
   *  present, the shared transport shows real Next/Previous buttons. */
  next?: () => void;
  previous?: () => void;
}

interface ActiveSourceContextValue extends ActiveSourceState {
  /** VideoFiles pushes its clip state here (null = nothing registered). */
  setOwnVideo(state: OwnVideoSource | null): void;
}

const ActiveSourceContext = createContext<ActiveSourceContextValue | null>(null);

export function ActiveSourceProvider({ children }: { children: ReactNode }) {
  const playback = usePlayback();
  const dock = useVideoDock();
  const [own, setOwn] = useState<OwnVideoSource | null>(null);
  const ownRef = useRef<OwnVideoSource | null>(null);
  ownRef.current = own;

  // The source that most recently STARTED playing wins; when paused we
  // keep showing the last active source. This is STATE, not a ref:
  // a ref written in an effect and read during render left the shared
  // surfaces on the previous source until an unrelated re-render.
  const [lastStarted, setLastStarted] = useState<
    Exclude<ActiveSourceKind, 'none'>
  >('audio');
  const audioPlaying = playback.status?.state === 'Playing';
  const prevAudio = useRef(false);
  const prevYoutube = useRef(false);
  const prevOwn = useRef(false);
  useEffect(() => {
    if (audioPlaying && !prevAudio.current) setLastStarted('audio');
    prevAudio.current = audioPlaying;
  }, [audioPlaying]);
  useEffect(() => {
    if (dock.playing && !prevYoutube.current) setLastStarted('youtube');
    prevYoutube.current = dock.playing;
  }, [dock.playing]);
  useEffect(() => {
    const playing = ownRef.current?.playing ?? false;
    if (playing && !prevOwn.current) setLastStarted('own-video');
    prevOwn.current = playing;
  });

  const audioCurrent =
    playback.queue?.items.find((item) => item.is_current) ?? null;
  const audioHasTrack =
    audioCurrent !== null || (playback.status?.track ?? null) !== null;

  const active: ActiveSourceKind = (() => {
    switch (lastStarted) {
      case 'youtube':
        return dock.selection !== null ? 'youtube' : 'none';
      case 'own-video':
        return own !== null ? 'own-video' : 'none';
      case 'audio':
        return audioHasTrack || playback.status !== null ? 'audio' : 'none';
      default:
        return 'none';
    }
  })();

  const value = useMemo<ActiveSourceContextValue>(() => {
    const kind = active;
    if (kind === 'youtube' && dock.selection !== null) {
      return {
        kind,
        title: dock.selection.title,
        playing: dock.playing,
        positionMs: Math.round(dock.position * 1000),
        durationMs: Math.round(dock.duration * 1000),
        loop: {
          label: loopLabel(dock.loop, dock.repeatsUsed),
          cycle: dock.cycleLoop,
        },
        actions: {
          togglePlay: dock.togglePlay,
          seek: (amount, unit) =>
            dock.seekToPosition(unit === 'ms' ? Math.round(amount / 1000) : amount),
          // Full transport everywhere: the dock's queueNext/queuePrevious
          // exist for every source — Previous restarts when there is no
          // list (or >3 s into the item), and Next at the end of a list is
          // a guarded no-op the UI greys out instead of hiding.
          next: dock.queueNext,
          previous: dock.queuePrevious,
        },
        setOwnVideo: setOwn,
      };
    }
    if (kind === 'own-video' && own !== null) {
      return {
        kind,
        title: own.title,
        playing: own.playing,
        positionMs: Math.round(own.positionSec * 1000),
        durationMs: Math.round(own.durationSec * 1000),
        loop: {
          label: loopLabel(own.loop, own.repeatsUsed ?? 0),
          cycle: own.cycleLoop,
        },
        actions: {
          togglePlay: own.togglePlay,
          seek: (amount, unit) =>
            own.seek(unit === 'ms' ? Math.round(amount / 1000) : amount),
          next: own.next ?? null,
          previous: own.previous ?? null,
        },
        setOwnVideo: setOwn,
      };
    }
    const playing = playback.status?.state === 'Playing';
    const current = playback.queue?.items.find((item) => item.is_current) ?? null;
    return {
      kind: audioHasTrack || playback.status !== null ? 'audio' : 'none',
      title: current?.title ?? playback.status?.track ?? 'Nothing playing',
      playing,
      positionMs: playback.pendingSeek ?? playback.status?.position_ms ?? 0,
      durationMs: playback.status?.duration_ms ?? 0,
      loop: {
        label: `Repeat ${playback.queue?.repeat ?? 'off'}`,
        cycle: playback.actions.cycleRepeat,
      },
      actions: {
        togglePlay: playback.actions.togglePlay,
        seek: (amount) => playback.actions.seek(amount),
        next: playback.actions.next,
        previous: playback.actions.previous,
      },
      setOwnVideo: setOwn,
    };
  }, [
    active,
    dock.selection,
    dock.playing,
    dock.position,
    dock.duration,
    dock.loop,
    dock.cycleLoop,
    dock.togglePlay,
    dock.seekToPosition,
    dock.queueNext,
    dock.queuePrevious,
    own,
    playback.status,
    playback.queue,
    playback.pendingSeek,
    playback.actions,
    audioHasTrack,
  ]);

  return <ActiveSourceContext.Provider value={value}>{children}</ActiveSourceContext.Provider>;
}

export function useActiveSource(): ActiveSourceState {
  const value = useContext(ActiveSourceContext);
  if (value === null) {
    throw new Error('useActiveSource must be used inside ActiveSourceProvider');
  }
  return value;
}

/** VideoFiles registers its clip state so the unified surfaces can show
 *  and drive the own-video source. Outside the provider this is a no-op
 *  (isolated component tests). Unmounting the registering surface MUST
 *  unregister it — a stale registration kept the shared surfaces on a
 *  dead source whose controls no-op'd against the detached element. */
export function useOwnVideoRegistration(state: OwnVideoSource | null): void {
  const value = useContext(ActiveSourceContext);
  const setOwnVideo = value?.setOwnVideo;
  useEffect(() => {
    if (setOwnVideo !== undefined) {
      setOwnVideo(state);
    }
    return () => {
      setOwnVideo?.(null);
    };
  }, [state, setOwnVideo]);
}
