import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react';
import { videoGate } from '../views/youtubeController';
import {
  playerChooseAudioFile,
  playerEvents,
  playerLoad,
  playerPause,
  playerPlay,
  playerRecoverOutput,
  playerSeek,
  playerSetVolume,
  playerStatus,
  queueAutoAdvance,
  queueClearAll,
  queueClearManual,
  queueMove,
  queueNext,
  queuePrevious,
  queueRemove,
  queueSetRepeat,
  queueSetShuffle,
  queueSnapshot,
  isTauri,
  type PlayerEvent,
  type PlayerStatus,
  type QueueSnapshotDto,
} from '../bridge';

/**
 * The single shared playback state for every surface (Now Playing view,
 * mini-player, queue drawer). One poll timer and one event subscription
 * live HERE — surfaces never talk to the engine directly, so there are no
 * duplicate playback states, engines or independent timers (Batch B rule).
 */

export interface PlaybackActions {
  play(): void;
  pause(): void;
  /** Play when not playing, pause when playing. */
  togglePlay(): void;
  seek(positionMs: number): void;
  setVolume(volume01: number): void;
  next(): void;
  previous(): void;
  setShuffle(on: boolean): void;
  cycleRepeat(): void;
  removeQueued(id: number): void;
  moveQueued(id: number, toPosition: number): void;
  clearManual(): void;
  clearAll(): void;
  /** Native file dialog + load (the one action needing the chooser). */
  chooseAndLoad(): void;
  recoverOutput(): void;
}

export interface PlaybackContextValue {
  /** Latest engine snapshot (polled + event-pushed). */
  status: PlayerStatus | null;
  /** Latest queue snapshot (repeat/shuffle/current come from here). */
  queue: QueueSnapshotDto | null;
  loading: boolean;
  /** Last failed action's message (cleared by the next action). */
  actionError: string | null;
  actions: PlaybackActions;
  refreshQueue(): void;
  /** Optimistic volume (0–1) while a slider drag is debouncing; null when
   *  no change is pending. Surfaces render this over `status.volume`. */
  pendingVolume: number | null;
  /** Optimistic seek position (ms) while a drag is debouncing. */
  pendingSeek: number | null;
}

const PlaybackContext = createContext<PlaybackContextValue | null>(null);

function messageOf(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/**
 * Display-equality of two engine snapshots. The idle poll keeps a 1 Hz
 * recovery heartbeat even while paused, and every IPC response arrives as
 * a fresh object; without this gate each unchanged snapshot re-renders
 * every `usePlayback()` consumer once per second. The engine freezes
 * `position_ms` while paused (crates/media publishes position only in the
 * Playing branch), so a paused heartbeat is field-identical forever and
 * the gate holds until something actually changes.
 */
function sameStatus(a: PlayerStatus, b: PlayerStatus): boolean {
  return (
    a.state === b.state &&
    a.position_ms === b.position_ms &&
    a.duration_ms === b.duration_ms &&
    a.volume === b.volume &&
    a.track === b.track &&
    a.error === b.error
  );
}

const REPEAT_CYCLE = ['off', 'all', 'one'] as const;
export type RepeatMode = (typeof REPEAT_CYCLE)[number];

function nextRepeatMode(current: string): RepeatMode {
  const index = REPEAT_CYCLE.indexOf(current as RepeatMode);
  return REPEAT_CYCLE[(index + 1) % REPEAT_CYCLE.length] ?? 'off';
}

export function PlaybackProvider({ children }: { children: ReactNode }) {
  const [status, setStatus] = useState<PlayerStatus | null>(null);
  const [queue, setQueue] = useState<QueueSnapshotDto | null>(null);
  const [loading, setLoading] = useState(true);
  const [actionError, setActionError] = useState<string | null>(null);
  const prevStateRef = useRef<string | null>(null);
  // Bridge calls throw SYNCHRONOUSLY outside the Tauri shell (Channel
  // reads window.__TAURI_INTERNALS__), so browser mode never touches the
  // bridge: surfaces render their empty states with a clear action error.
  const bridgeAvailable = isTauri();

  const refreshQueue = useCallback(() => {
    queueSnapshot()
      .then(setQueue)
      .catch(() => undefined);
  }, []);

  // Initial load: status + queue, then relax the loading flag.
  useEffect(() => {
    if (!bridgeAvailable) {
      setLoading(false);
      return;
    }
    let cancelled = false;
    Promise.all([playerStatus(), queueSnapshot()])
      .then(([initialStatus, initialQueue]) => {
        if (cancelled) return;
        setStatus(initialStatus);
        setQueue(initialQueue);
        setLoading(false);
      })
      .catch(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [bridgeAvailable]);

  // ONE position poll for all surfaces. 5 Hz while playing (smooth
  // progress); 1 Hz otherwise (state display only).
  const playing = status?.state === 'Playing';
  // Whenever local playback starts, by any route (play, next, auto-advance,
  // recovery), an embedded video is paused so the two are never audible at
  // once. The video side does the mirror image when it starts.
  useEffect(() => {
    if (playing) videoGate.pauseActive();
  }, [playing]);
  useEffect(() => {
    if (!bridgeAvailable) return;
    const interval = playing ? 200 : 1000;
    // Out-of-order guard: a slow older poll response must never overwrite a
    // newer snapshot (the displayed position would roll backwards).
    let seq = 0;
    const timer = window.setInterval(() => {
      const request = ++seq;
      playerStatus()
        .then((next) => {
          if (request !== seq) return;
          // Pure updater: keep the previous object when the heartbeat
          // returned nothing new, so context consumers do not re-render
          // for an unchanged paused snapshot (StrictMode-safe).
          setStatus((prev) => (prev !== null && sameStatus(prev, next) ? prev : next));
          setLoading(false);
        })
        .catch(() => undefined);
    }, interval);
    return () => window.clearInterval(timer);
  }, [playing, bridgeAvailable]);

  // ONE typed event subscription. Drives status updates, queue
  // refresh on track transitions, and the exactly-once auto-advance guard
  // moved here from the old QueuePanel.
  // The typed channel resolves void — the bridge exposes NO unlisten — so a
  // superseded registration (StrictMode remount, provider remount) would
  // keep delivering into the stale closure and double-drive the queue
  // refresh / auto-advance. Only the registration the ref currently points
  // at may act; every stale handler turns itself inert.
  const activeEventHandlerRef = useRef<((event: PlayerEvent) => void) | null>(null);
  useEffect(() => {
    if (!bridgeAvailable) return;
    const handler = (event: PlayerEvent) => {
      if (activeEventHandlerRef.current !== handler) return;
      if (event.type !== 'state_changed') return;
      const prev = prevStateRef.current;
      prevStateRef.current = event.state;
      setStatus({
        state: event.state,
        track: event.track,
        position_ms: event.position_ms,
        duration_ms: event.duration_ms,
        volume: event.volume,
        error: null,
      });
      if (event.state === 'Ended' && prev !== 'Ended' && prev !== null) {
        // A failed auto-advance (missing next track, degraded audio
        // output) must SURFACE — the old `.catch(() => undefined)` stopped
        // playback silently with no message and no queue refresh.
        queueAutoAdvance()
          .then(refreshQueue)
          .catch((err: unknown) => setActionError(messageOf(err)));
      } else if (event.state === 'Playing' || event.state === 'Loading') {
        refreshQueue();
      }
    };
    activeEventHandlerRef.current = handler;
    playerEvents(handler).catch(() => {
      // Typed channel unavailable (e.g. browser mode): the status poll
      // above remains the sole source; auto-advance then has no live
      // trigger.
      if (activeEventHandlerRef.current === handler) {
        activeEventHandlerRef.current = null;
      }
    });
    return () => {
      if (activeEventHandlerRef.current === handler) {
        activeEventHandlerRef.current = null;
      }
    };
  }, [bridgeAvailable, refreshQueue]);

  // Optimistic play/pause intent: a toggle press must alternate even while
  // the engine's status poll (up to 200 ms) has not caught up — two quick
  // presses both saw the old state and commanded "play" twice, swallowing
  // the pause. Cleared when a settled engine state arrives so a failed
  // command self-heals to the real state.
  const playIntentRef = useRef<boolean | null>(null);
  const engineState = status?.state ?? null;
  useEffect(() => {
    if (
      engineState === 'Playing' ||
      engineState === 'Stopped' ||
      engineState === 'Paused' ||
      engineState === 'Ended' ||
      engineState === 'Error'
    ) {
      playIntentRef.current = null;
    }
  }, [engineState]);

  const act = useCallback(
    (fn: () => Promise<void>) => {
      if (!bridgeAvailable) {
        setActionError('backend not available in browser mode');
        return;
      }
      setActionError(null);
      fn().catch((err: unknown) => setActionError(messageOf(err)));
    },
    [bridgeAvailable],
  );

  // Queue-mutating actions refresh the snapshot AFTER the action settles
  // (audit item 11: the old shape called refreshQueue immediately, racing
  // the mutation and showing a stale queue).
  const queueAct = useCallback(
    (fn: () => Promise<void>) => {
      if (!bridgeAvailable) {
        setActionError('backend not available in browser mode');
        return;
      }
      setActionError(null);
      fn()
        .then(() => refreshQueue())
        .catch((err: unknown) => setActionError(messageOf(err)));
    },
    [bridgeAvailable, refreshQueue],
  );

  // Debounced volume + seek (audit item 6): the slider fires on every
  // pointer move; the engine command is coalesced so a drag produces one
  // IPC call per quiet period instead of dozens. The LOCAL value updates
  // immediately so the control tracks the pointer.
  const volumeTimer = useRef<number | null>(null);
  const seekTimer = useRef<number | null>(null);
  const [pendingVolume, setPendingVolume] = useState<number | null>(null);
  const [pendingSeek, setPendingSeek] = useState<number | null>(null);
  // The flush reads the pending value through a REF, never inside
  // the setState updater — updaters must be pure, and React may invoke them
  // TWICE under StrictMode (which fired the engine command twice).
  const pendingVolumeRef = useRef<number | null>(null);
  const pendingSeekRef = useRef<number | null>(null);

  const flushVolume = useCallback(() => {
    if (volumeTimer.current !== null) {
      window.clearTimeout(volumeTimer.current);
      volumeTimer.current = null;
    }
    const value = pendingVolumeRef.current;
    pendingVolumeRef.current = null;
    setPendingVolume(null);
    if (value !== null) act(() => playerSetVolume(value));
  }, [act]);

  const flushSeek = useCallback(() => {
    if (seekTimer.current !== null) {
      window.clearTimeout(seekTimer.current);
      seekTimer.current = null;
    }
    const value = pendingSeekRef.current;
    pendingSeekRef.current = null;
    setPendingSeek(null);
    if (value !== null) act(() => playerSeek(value));
  }, [act]);

  // Flush any pending slider value on unmount so a drag in progress is not
  // lost when the surface unmounts (the cleanup actually
  // flushes — the old shape only cleared the timers, dropping the value).
  useEffect(
    () => () => {
      flushVolume();
      flushSeek();
    },
    [flushVolume, flushSeek],
  );

  const actions = useMemo<PlaybackActions>(
    () => ({
      play: () => {
        playIntentRef.current = true;
        act(playerPlay);
      },
      pause: () => {
        playIntentRef.current = false;
        act(playerPause);
      },
      togglePlay: () => {
        // The pending intent wins over the (possibly stale) polled state.
        const playingNow = playIntentRef.current ?? status?.state === 'Playing';
        const target = !playingNow;
        playIntentRef.current = target;
        act(() => (target ? playerPlay() : playerPause()));
      },
      seek: (ms) => {
        pendingSeekRef.current = ms;
        setPendingSeek(ms);
        if (seekTimer.current !== null) window.clearTimeout(seekTimer.current);
        seekTimer.current = window.setTimeout(flushSeek, 180);
      },
      setVolume: (v) => {
        const clamped = Math.min(Math.max(v, 0), 1);
        pendingVolumeRef.current = clamped;
        setPendingVolume(clamped);
        if (volumeTimer.current !== null) window.clearTimeout(volumeTimer.current);
        volumeTimer.current = window.setTimeout(flushVolume, 150);
      },
      next: () => act(queueNext),
      previous: () => act(queuePrevious),
      setShuffle: (on) => queueAct(() => queueSetShuffle(on)),
      cycleRepeat: () =>
        queueAct(() => queueSetRepeat(nextRepeatMode(queue?.repeat ?? 'off'))),
      removeQueued: (id) => queueAct(() => queueRemove(id)),
      moveQueued: (id, toPosition) => queueAct(() => queueMove(id, toPosition)),
      clearManual: () => queueAct(queueClearManual),
      clearAll: () => queueAct(queueClearAll),
      chooseAndLoad: () =>
        act(async () => {
          const file = await playerChooseAudioFile();
          if (file !== null) await playerLoad(file);
        }),
      recoverOutput: () =>
        act(async () => {
          await playerRecoverOutput(false);
        }),
    }),
    [act, queueAct, queue?.repeat, status?.state, flushSeek, flushVolume],
  );

  const value = useMemo<PlaybackContextValue>(
    () => ({
      status,
      queue,
      loading,
      actionError,
      actions,
      refreshQueue,
      // Optimistic slider values (null = no pending change).
      pendingVolume,
      pendingSeek,
    }),
    [status, queue, loading, actionError, actions, refreshQueue, pendingVolume, pendingSeek],
  );

  return <PlaybackContext.Provider value={value}>{children}</PlaybackContext.Provider>;
}

export function usePlayback(): PlaybackContextValue {
  const value = useContext(PlaybackContext);
  if (value === null) {
    throw new Error('usePlayback must be used inside PlaybackProvider');
  }
  return value;
}
