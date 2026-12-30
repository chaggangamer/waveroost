import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
  type SyntheticEvent,
} from 'react';
import { linkVideoId, videoPlayEvent } from '../bridge';
import { usePlayback } from '../playback/PlaybackProvider';
import {
  attachYouTubePlayer,
  createRealPlayer,
  loadIframeApi,
  videoGate,
  type YouTubePlayerLike,
} from './youtubeController';
import {
  embedUrl,
  isAudibleState,
  isValidVideoId,
  PLAYER_STATE,
  youtubeErrorMessage,
} from './youtubeHelpers';
import {
  clampVolume,
  nextLoopMode,
  rateChoices,
  videoSessionPrefs,
  type LoopMode,
} from './videoControls';
import {
  endedWithRepeat,
  nextDecision,
  nextDisabledReason,
  nextEnabled,
  positionOnLoad,
  previousDecision,
  repeatStatusLabel,
  serializeRepeat,
  REPEAT_MENU_COUNTS,
  type RepeatSetting,
} from './queueDecisions';
import { isTextEntryOrSliderTarget } from './shortcutGuard';
import {
  clampDockDrag,
  dockedRect,
  effectiveMode,
  MINI_DEFAULT_HEIGHT,
  MINI_DEFAULT_WIDTH,
  nearestDockCorner,
  type DockCorner,
  type DockMode,
  type DockStyle,
  localVideoResumeDelete,
  localVideoResumeGet,
  localVideoResumeSet,
} from './videoDockHelpers';
import { TransportButtons } from './TransportButtons';

/**
 * The persistent video player host (V2, ADR 004).
 *
 * The provider owns the ONE iframe and the ONE YT.Player for the whole
 * app session: it survives navigation between views. "Minimize" is a
 * DOCKED MINI PLAYER — the same player moved to a corner of the app,
 * always visible while it plays (never below 200x200). Layout switches
 * move the fixed-position CONTAINER only; the iframe element is never
 * reparented, because reparenting an iframe reloads it and would
 * interrupt playback. Closing the dock destroys the player, empties the
 * host and releases the mutual-exclusion gate, so nothing keeps playing
 * out of sight.
 *
 * This is not: extraction, downloading, or a second audio path. Local
 * playback and the video still pause each other through the shared gate.
 */

export interface VideoSelection {
  /** The saved-link row id (YouTube entries). */
  linkId: number | null;
  /** The own-video row id (local entries) — plays through opvid. */
  videoFileId?: number;
  title: string;
}

/** One queued list entry (V3/P2). `videoId` comes from Rust's validated,
 *  blanked list rows — blank entries never enter the queue. A local entry
 *  carries videoFileId instead and plays through the opvid protocol. */
export interface VideoQueueEntry {
  linkId: number | null;
  videoFileId?: number;
  /** The YouTube 11-char id (YouTube entries) or the opvid URL (local). */
  videoId: string;
  title: string;
}

/** Permissions the official player needs. None of them start playback on
 *  their own; sound starts only from a play control. */
const IFRAME_ALLOW = [
  'accelerometer',
  'autoplay',
  'clipboard-write',
  'encrypted-media',
  'gyroscope',
  'picture-in-picture',
  'web-share',
].join('; ');

const FRAME_ID = 'youtube-player-frame';
const PLAYER_LOAD_FAILED =
  'The YouTube player did not load. Check your connection and try again.';
const UNUSABLE_LINK = 'This saved link does not have a usable video id.';
const PLAYER_NEVER_READY =
  'The video player did not respond. Check your connection, then try again.';
/** How long a silent player has to signal ready or an error. */
const READY_WATCHDOG_MS = 20_000;

/**
 * Create the player iframe outside React's control. The YouTube API may
 * swap the iframe element for its own, which React must not be tracking.
 * Only a URL that passed `embedUrl` is ever assigned.
 */
function mountPlayerFrame(host: HTMLElement, videoId: string, origin: string): boolean {
  const src = embedUrl(videoId, origin);
  if (src === null) {
    return false;
  }
  host.replaceChildren();
  const frame = document.createElement('iframe');
  frame.id = FRAME_ID;
  frame.title = 'YouTube video player';
  frame.src = src;
  frame.allow = IFRAME_ALLOW;
  frame.allowFullscreen = true;
  // Send the app's origin as the referer of the embed request. This is the
  // browser default for a cross-origin frame; it is written out so a
  // document-wide policy cannot silently change it.
  frame.referrerPolicy = 'strict-origin-when-cross-origin';
  host.appendChild(frame);
  return true;
}

export interface VideoDockApi {
  /** The user's layout preference ('full' only holds while the Video view
   *  exists; navigating away docks automatically). */
  mode: DockMode;
  setMode(mode: DockMode): void;
  /** The effective layout right now. */
  isMini: boolean;
  /** What the dock is playing. */
  selection: VideoSelection | null;
  ready: boolean;
  playing: boolean;
  loadFailed: string | null;
  playerMessage: { text: string; reported: number } | null;
  /** Ask the dock to play a saved link. Same link: no-op (playback keeps
   *  running). Null: ignored. With `context`, the visible list snapshot
   *  becomes the queue (play-context capture), starting at the clicked
   *  item. */
  play(selection: VideoSelection | null, context?: PlayContext): void;
  registerSlot(node: HTMLDivElement | null): void;
  /** Stop playback, destroy the player and empty the host. */
  close(): void;
  getPlayer(): YouTubePlayerLike | null;
  // The panel's own controls (V1) — state plus official-API actions.
  volume: number;
  muted: boolean;
  loop: LoopMode;
  /** Replays already used of a counted this-video repeat (menu label). */
  repeatsUsed: number;
  rate: number;
  rates: number[];
  position: number;
  duration: number;
  togglePlay(): void;
  changeVolume(volume: number): void;
  toggleMute(): void;
  cycleLoop(): void;
  /** Pick a repeat mode directly (the menu). */
  setRepeat(next: RepeatSetting): void;
  changeRate(rate: number): void;
  seekToPosition(seconds: number): void;
  /** Jump straight to a queue entry (F1 "up next" list). */
  playQueueIndex(index: number): void;
  // List context (V3): what "Play list" queued, in playing order (entries
  // with a blanked video id are dropped before they get here).
  queue: VideoQueueEntry[];
  /** Position in the queue, or -1 when no list is loaded. */
  queueIndex: number;
  shuffle: boolean;
  /** Queue a playlist's entries and start at `startIndex` (cued; the user
   *  presses Play, same as a single link). */
  playList(
    entries: VideoQueueEntry[],
    startIndex: number,
  ): void;
  setShuffle(on: boolean): void;
  queueNext(): void;
  queuePrevious(): void;
  /** Clear the failed state and re-attach the current video. */
  reloadPlayer(): void;
}

/** A play context handed to `play()`: the visible list in its CURRENT
 *  order (later sort/filter changes must not reorder a running context),
 *  starting at the clicked item. Capped by PLAY_CONTEXT_CAP. */
export interface PlayContext {
  entries: VideoQueueEntry[];
  startIndex: number;
}

/** The play-context cap (owner brief): larger visible lists still play,
 *  just with the first 500 as the queue. */
const PLAY_CONTEXT_CAP = 500;

const VideoDockContext = createContext<VideoDockApi | null>(null);

export function useVideoDock(): VideoDockApi {
  const value = useContext(VideoDockContext);
  if (value === null) {
    throw new Error('useVideoDock must be used inside VideoDockProvider');
  }
  return value;
}

export function VideoDockProvider({
  children,
  onClosed,
  onExpand,
  queueDrawerOpen,
}: {
  children: ReactNode;
  /** Called after close() so the app can drop its selection too. */
  onClosed?: () => void;
  /** Called when the dock's Expand button is pressed. */
  onExpand?: () => void;
  /** Whether the queue drawer is open: the mini dock shifts left by the
   *  drawer's width so it never covers it. */
  queueDrawerOpen?: boolean;
}) {
  const { actions } = usePlayback();
  // Read through a ref so player callbacks never go stale.
  const pauseLocal = useRef(actions.pause);
  pauseLocal.current = actions.pause;

  const hostRef = useRef<HTMLDivElement | null>(null);
  const player = useRef<YouTubePlayerLike | null>(null);
  // The video id the live player was mounted/cued for.
  const attachedForVideo = useRef<string | null>(null);
  // The LATEST requested video id, written synchronously with every
  // setVideoId so a stale lifecycle-effect run (scheduled from an older
  // render) is recognized and skipped instead of re-cuing an old video
  // over a fresh load.
  const videoIdRef = useRef<string | null>(null);
  const forgetPauser = useRef<(() => void) | null>(null);

  const [hostReady, setHostReady] = useState(false);
  const [selection, setSelection] = useState<VideoSelection | null>(null);
  const selectionRef = useRef<VideoSelection | null>(null);
  selectionRef.current = selection;
  const [videoId, setVideoId] = useState<string | null>(null);
  // Bumped by reloadPlayer: a failed attach must be re-attemptable from
  // the error screen without re-picking the link.
  const [attachRetry, setAttachRetry] = useState(0);
  const [mode, setMode] = useState<DockMode>('full');
  const [slot, setSlot] = useState<HTMLDivElement | null>(null);
  const [ready, setReady] = useState(false);
  // Mirror for non-reactive checks (the ready watchdog callback).
  const readyRef = useRef(false);
  readyRef.current = ready;
  // The ready watchdog is generation-scoped and lives in a ref so a
  // videoId change before ready cannot silently disarm it: every attach
  // attempt AND every cue of a not-yet-ready player (re)arms it, and only
  // onReady/onError/teardown clear it.
  const readyWatchdogRef = useRef<{
    timer: ReturnType<typeof setTimeout>;
    seq: number;
  } | null>(null);
  const clearReadyWatchdog = useCallback((): void => {
    const w = readyWatchdogRef.current;
    if (w !== null) {
      clearTimeout(w.timer);
      readyWatchdogRef.current = null;
    }
  }, []);
  const armReadyWatchdog = useCallback((seq: number): void => {
    clearReadyWatchdog();
    readyWatchdogRef.current = {
      timer: setTimeout(() => {
        readyWatchdogRef.current = null;
        if (attachSeqRef.current === seq && !readyRef.current) {
          setLoadFailed(PLAYER_NEVER_READY);
        }
      }, READY_WATCHDOG_MS),
      seq,
    };
  }, [clearReadyWatchdog]);
  const [playing, setPlaying] = useState(false);
  const [loadFailed, setLoadFailed] = useState<string | null>(null);
  const [playerMessage, setPlayerMessage] = useState<{
    text: string;
    reported: number;
  } | null>(null);
  const [volume, setVolumeState] = useState(100);
  const [muted, setMuted] = useState(false);
  const [loop, setLoop] = useState<LoopMode>({ kind: 'off' });
  const [rate, setRate] = useState(1);
  const [rates, setRates] = useState<number[]>([]);
  const [position, setPosition] = useState(0);
  const [duration, setDuration] = useState(0);
  const [queue, setQueue] = useState<VideoQueueEntry[]>([]);
  const [queueIndex, setQueueIndex] = useState(-1);
  const [shuffle, setShuffleState] = useState(false);
  // Dock dragging (F5): while dragging, `drag` holds the clamped
  // container offset; on release the dock snaps to the nearest corner.
  const [drag, setDrag] = useState<{ x: number; y: number } | null>(null);
  const [corner, setCorner] = useState<DockCorner>('bottom-right');
  const dragStart = useRef<{ px: number; py: number; ox: number; oy: number } | null>(null);
  const [rect, setRect] = useState<{
    top: number;
    left: number;
    width: number;
    height: number;
  } | null>(null);
  const loopRef = useRef<LoopMode>({ kind: 'off' });
  loopRef.current = loop;
  // Mirror for the watchdog callbacks: a late live player must know the
  // panel is showing a failure so it can clear it (non-reactive read).
  const loadFailedRef = useRef<string | null>(null);
  loadFailedRef.current = loadFailed;
  // Counted-repeat state: how many of the requested replays have been
  // used for the CURRENT item. Reset on every manual load, next and
  // previous (see resetRepeatCounter calls); the auto-advance path
  // carries it through endedWithRepeat's return value instead.
  // The counter is state (not just a ref): the menu label shows the
  // remaining replays, so a change must re-render.
  const [repeatsUsed, setRepeatsUsed] = useState(0);
  const repeatsUsedRef = useRef(0);
  repeatsUsedRef.current = repeatsUsed;
  // After a loop-one restart, if the player is STILL on the
  // end screen (getPlayerState 0) ~1.5 s later, retry once — the first
  // seekTo+play right after ENDED is occasionally ignored by the widget.
  const restartSafety = useRef<number | null>(null);
  const clearRestartSafety = useCallback((): void => {
    if (restartSafety.current !== null) {
      window.clearTimeout(restartSafety.current);
      restartSafety.current = null;
    }
  }, []);
  const restartCurrent = useCallback((): void => {
    const current = player.current;
    if (current === null) return;
    current.seekTo(0, true);
    current.playVideo();
  }, []);
  const armRestartSafety = useCallback((): void => {
    clearRestartSafety();
    restartSafety.current = window.setTimeout(() => {
      restartSafety.current = null;
      const current = player.current;
      if (current !== null && current.getPlayerState() === 0) {
        current.seekTo(0, true);
        current.playVideo();
      }
    }, 1_500);
  }, [clearRestartSafety]);
  const playingRef = useRef(false);
  playingRef.current = playing;
  const queueRef = useRef<VideoQueueEntry[]>([]);
  queueRef.current = queue;
  const queueIndexRef = useRef(-1);
  queueIndexRef.current = queueIndex;
  const shuffleRef = useRef(false);
  shuffleRef.current = shuffle;
  // Monotonic time of the last load; events older than it are stale
  // than the load are stale and are ignored.
  const lastLoadMsRef = useRef(-100_000);
  // Visited queue entries for Previous (most recent last, capped) so it
  // can retrace shuffle jumps; fallback without history is the list order.
  const queueHistoryRef = useRef<number[]>([]);
  // An explicit play request (Play list) issued before the player existed:
  // honoured the moment the attach completes, so the requested entry really
  // starts instead of staying cued.
  const pendingStartRef = useRef<string | null>(null);
  // Attach generation: bumped on every new attach attempt and on teardown;
  // handlers from superseded generations are dead.
  const attachSeqRef = useRef(0);
  const positionRef = useRef(0);
  positionRef.current = position;

  // P1.1 local-video control path: the <video> element ref plus the last
  // known playback state of the CURRENT local file. The element can
  // remount when the dock changes layout (tab switches, drag, resize);
  // onLoadedMetadata restores this position and play state so a tab
  // switch never restarts the video at 0:00.
  const localVideoRef = useRef<HTMLVideoElement | null>(null);

  // Viewport width as state so the drawer reserve reacts to window
  // resizes: a render-time-only computation goes stale whenever nothing
  // else re-renders the provider.
  const [viewportWidth, setViewportWidth] = useState(() => window.innerWidth);
  useEffect(() => {
    const onResize = (): void => setViewportWidth(window.innerWidth);
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);
  const isMini = effectiveMode(mode, slot !== null) === 'mini';

  // Width of the open queue drawer (base.css: 90vw capped at 360 px) —
  // the dock reserves this much right-hand space so it never covers it.
  const drawerReserve =
    queueDrawerOpen === true
      ? Math.min(360, Math.floor(viewportWidth * 0.9))
      : 0;
  // The drag handlers are stable ([] deps); they read the ref so a drag
  // uses the live reserve even if the drawer opened or the window was
  // resized after the handlers were created.
  const drawerReserveRef = useRef(drawerReserve);
  drawerReserveRef.current = drawerReserve;

  // Whether the current selection came from a queue entry: such
  // selections already carry the validated video id (the queue stores it
  // from the scan), so the resolver must not re-run and — if a slow IPC
  // answer later disagrees — must never clobber the freshly loaded entry.
  const selectionFromQueueRef = useRef(false);

  // Ask Rust for the validated id of the requested link. The id is never
  // cleared back to null here — only close() tears the player down.
  useEffect(() => {
    if (selection === null || selectionFromQueueRef.current) return;
    // A local (own-video) selection resolves its source through opvid —
    // there is no saved-link row to ask about.
    if (selection.videoFileId !== undefined) return;
    let cancelled = false;
    linkVideoId(selection.linkId ?? 0)
      .then((id) => {
        if (cancelled || selectionFromQueueRef.current) return;
        if (isValidVideoId(id)) {
          videoIdRef.current = id;
          setVideoId(id);
        } else {
          setLoadFailed(UNUSABLE_LINK);
        }
      })
      .catch((err: unknown) => {
        if (!cancelled) {
          setLoadFailed(err instanceof Error ? err.message : String(err));
        }
      });
    return () => {
      cancelled = true;
    };
  }, [selection]);

  // P1.1: a new local file resets the transport readouts; the element's
  // own timeupdate re-syncs position immediately after.
  const localVideoFileId = selection?.videoFileId;
  useEffect(() => {
    if (localVideoFileId === undefined) return;
    setPosition(0);
    setDuration(0);
  }, [localVideoFileId]);

  const onLocalTimeUpdate = useCallback((event: SyntheticEvent<HTMLVideoElement>): void => {
    const el = event.currentTarget;
    const fileId = selectionRef.current?.videoFileId;
    if (fileId !== undefined) {
      localVideoResumeSet(fileId, { time: el.currentTime, playing: !el.paused });
    }
    setPosition(Math.max(0, Math.floor(el.currentTime)));
  }, []);

  // B2 (P1.4): the app hidden — minimized, closed to tray, or the phone
  // Home'd — pauses the YouTube player only (YouTube is a visible-player
  // experience). LOCAL entries keep playing in the background (B1/P1.1):
  // the <video> element is never touched here. pauseVideo on an
  // already-paused player is a no-op, so no paused-state tracking needed.
  useEffect(() => {
    const onVisibility = (): void => {
      if (!document.hidden) return;
      if (selectionRef.current?.videoFileId !== undefined) return;
      player.current?.pauseVideo();
    };
    document.addEventListener('visibilitychange', onVisibility);
    return () => document.removeEventListener('visibilitychange', onVisibility);
  }, []);

  // Metadata is the first moment currentTime is settable: apply the saved
  // resume point here (same file remounting after a tab switch) and
  // publish the duration for the transport bar.
  const onLocalVideoLoaded = useCallback((event: SyntheticEvent<HTMLVideoElement>): void => {
    const el = event.currentTarget;
    setDuration(Math.max(0, Math.floor(el.duration || 0)));
    const fileId = selectionRef.current?.videoFileId;
    const saved = fileId === undefined ? undefined : localVideoResumeGet(fileId);
    if (saved !== undefined && saved.time > 0) {
      el.currentTime = saved.time;
      if (saved.playing && el.paused) {
        void el.play().catch(() => {});
      }
    }
  }, []);

  // The whole player lifecycle over videoId transitions: first video mounts
  // and attaches, later videos cue the live player, null (close) tears it
  // down. Provider unmount is handled by its own effect below.
  useEffect(() => {
    // Stale-run guard: an effect run scheduled from an
    // older render must not act after a newer load already cued a
    // different video.
    if (videoIdRef.current !== videoId) return;
    if (videoId === null) {
      // Close (or idle): stop playback and destroy everything.
      forgetPauser.current?.();
      forgetPauser.current = null;
      attachSeqRef.current += 1;
      player.current?.destroy();
      player.current = null;
      attachedForVideo.current = null;
      clearReadyWatchdog();
      setReady(false);
      setPlaying(false);
      hostRef.current?.replaceChildren();
      return;
    }
    if (player.current !== null) {
      // Same live player, new video: cue it, never recreate. When the
      // player is not ready yet, (re)arm the watchdog for this attempt —
      // otherwise a videoId change before ready would leave the panel on
      // "Loading" with no timeout at all.
      if (attachedForVideo.current !== videoId) {
        player.current.cueVideoById(videoId);
        attachedForVideo.current = videoId;
        setPlayerMessage(null);
        armReadyWatchdog(attachSeqRef.current);
      }
      return;
    }
    const host = hostRef.current;
    if (host === null) return; // re-runs when the dock host appears
    if (!mountPlayerFrame(host, videoId, window.location.origin)) {
      setLoadFailed(UNUSABLE_LINK);
      return;
    }
    // Each attach attempt gets a generation token.
    // Event handlers stay alive as long as their generation is the latest
    // — videoId changes (skip, playQueueIndex) must NOT kill them:
    // killing the only attached handler is what made the selection go
    // stale after every skip. Teardown bumps the generation, invalidating
    // everything.
    const mySeq = ++attachSeqRef.current;
    // Nothing below may leave the panel on "Loading" forever — including
    // the silent case: the player constructed but never signals ready or
    // error.
    armReadyWatchdog(mySeq);

    loadIframeApi()
      .then(() => {
        // A superseded attempt must not construct a player. Constructing
        // adopts the CURRENT frame element for the old generation, and the
        // stale teardown below then destroys it — removing the iframe the
        // fresh attempt was about to attach (the real constructor finds no
        // element and the panel lands on "did not load" with an empty,
        // black frame). Only the latest generation may build a player.
        if (attachSeqRef.current !== mySeq) return null;
        return attachYouTubePlayer({
          iframeId: FRAME_ID,
          videoId,
          origin: window.location.origin,
          createPlayer: createRealPlayer,
          onReady: () => {
            if (attachSeqRef.current === mySeq) {
              clearReadyWatchdog();
              setReady(true);
              // A late ready (the live WebView2 case: the iframe loads but
              // onReady arrives after the watchdog fired) must clear the
              // stale "did not load" message — the player is live.
              setLoadFailed(null);
              setPlayerMessage(null);
            }
          },
          onStateChange: (state) => {
            if (attachSeqRef.current !== mySeq) return;
            const audible = isAudibleState(state);
            setPlaying(audible);
            // A playing state after the watchdog fired (late live player)
            // proves the player works: clear the stale failure messages.
            if (audible && loadFailedRef.current !== null) {
              setLoadFailed(null);
              setPlayerMessage(null);
              setReady(true);
              clearReadyWatchdog();
            }
            // Starting the video pauses local playback.
            if (audible) pauseLocal.current();
            if (state === PLAYER_STATE.ENDED) {
              // The decision core ignores a stale ENDED that arrives
              // within the rapid-press window of a fresh load, then
              // applies the repeat semantics (counted replays first).
              const step = endedWithRepeat(
                loopRef.current,
                repeatsUsedRef.current,
                queueRef.current.length,
                queueIndexRef.current,
                msSinceLastLoad(),
                shuffleRef.current,
                Math.random,
              );
              repeatsUsedRef.current = step.repeatsUsed;
              setRepeatsUsed(step.repeatsUsed);
              const effect = step.effect;
              if (effect.kind === 'load') {
                if (effect.history === undefined) {
                  queueHistoryRef.current = [
                    ...queueHistoryRef.current.slice(-49),
                    queueIndexRef.current,
                  ];
                } else {
                  queueHistoryRef.current = effect.history;
                }
                playQueueIndex(effect.index);
              } else if (effect.kind === 'restart') {
                restartCurrent();
                armRestartSafety();
              }
              // 'stop' and 'ignore': nothing plays on.
            } else {
              // Any other state means the restart (or a manual play)
              // worked — the safety net is no longer needed.
              clearRestartSafety();
            }
          },
          onError: (code) => {
            if (attachSeqRef.current !== mySeq) return;
            clearReadyWatchdog();
            setPlayerMessage({ text: youtubeErrorMessage(code), reported: code });
          },
        });
      })
      .then((attached) => {
        if (attachSeqRef.current !== mySeq) {
          attached?.destroy();
          return;
        }
        if (attached === null) {
          clearReadyWatchdog();
          setLoadFailed(PLAYER_LOAD_FAILED);
          return;
        }
        player.current = attached;
        attachedForVideo.current = videoId;
        // An explicit play request that predated the player starts now.
        if (pendingStartRef.current === videoId) {
          pendingStartRef.current = null;
          attached.playVideo();
        }
        // Local playback pauses the video through the shared gate.
        const pauser = () => attached.pauseVideo();
        videoGate.register(pauser);
        forgetPauser.current = () => videoGate.clear(pauser);
      })
      .catch(() => {
        if (attachSeqRef.current === mySeq) {
          clearReadyWatchdog();
          setLoadFailed(PLAYER_LOAD_FAILED);
        }
      });

    return () => {
      // The ready watchdog is intentionally NOT cleared here: a videoId
      // change before ready must keep it armed (the next run re-arms or
      // the cue path takes over).
      clearRestartSafety();
    };
  }, [videoId, hostReady, attachRetry, clearRestartSafety, armReadyWatchdog, clearReadyWatchdog]);

  // Provider teardown (app shutdown): stop playback, release the gate.
  useEffect(() => {
    return () => {
      forgetPauser.current?.();
      forgetPauser.current = null;
      player.current?.destroy();
      player.current = null;
    };
  }, []);

  // Once ready: apply the session's remembered preferences, read what the
  // player reports as available, and keep the position bar in step.
  useEffect(() => {
    if (!ready) return;
    const current = player.current;
    if (current === null) return;
    const prefs = videoSessionPrefs.load();
    if (prefs !== null) {
      current.setVolume(clampVolume(prefs.volume));
      setVolumeState(clampVolume(prefs.volume));
      if (prefs.muted) {
        current.mute();
        setMuted(true);
      }
      if (prefs.rate !== 1) {
        current.setPlaybackRate(prefs.rate);
      }
      setRate(prefs.rate);
      setLoop(prefs.loop);
      if (prefs.shuffle !== undefined) {
        setShuffleState(prefs.shuffle);
        shuffleRef.current = prefs.shuffle;
      }
    }
    setRates(rateChoices(current.getAvailablePlaybackRates()));
    const tick = (): void => {
      // Right after a load the widget briefly reports the OLD video's
      // time/duration. Ignore ticks until the loaded video's identity
      // matches AND the stale window (1.5 s) has passed.
      if (msSinceLastLoad() < 1_500) return;
      const data = current.getVideoData();
      if (data.video_id !== '' && data.video_id !== attachedForVideo.current) return;
      const seconds = Math.max(0, Math.floor(current.getDuration() || 0));
      setDuration((prev) => (seconds > 0 ? seconds : prev));
      setPosition(Math.max(0, current.getCurrentTime() || 0));
    };
    tick();
    const timer = window.setInterval(tick, 500);
    return () => window.clearInterval(timer);
  }, [ready]);

  // In full layout the fixed container must sit exactly over the Video
  // view's slot; keep it in step with scrolling, resizing and layout.
  useEffect(() => {
    if (selection === null || isMini || slot === null) {
      setRect(null);
      return;
    }
    const sync = (): void => {
      const r = slot.getBoundingClientRect();
      setRect({ top: r.top, left: r.left, width: r.width, height: r.height });
    };
    sync();
    window.addEventListener('resize', sync);
    window.addEventListener('scroll', sync, true);
    // One-shot fallback: layout can settle a beat after mount (fonts,
    // async panels), and WebViews without ResizeObserver still get one
    // corrected position this way.
    const fallback = window.setTimeout(sync, 250);
    let observer: ResizeObserver | null = null;
    if (typeof ResizeObserver === 'function') {
      observer = new ResizeObserver(sync);
      observer.observe(slot);
    }
    return () => {
      window.removeEventListener('resize', sync);
      window.removeEventListener('scroll', sync, true);
      window.clearTimeout(fallback);
      observer?.disconnect();
    };
  }, [selection, isMini, slot]);

  // The queue loader must be declared before `play`, which delegates the
  // play-context path to it.
  const playList = useCallback(
    (
      entries: VideoQueueEntry[],
      startIndex: number,
    ): void => {
      const usable = entries.filter((entry) => entry.videoId !== '');
      setQueue(usable);
      queueRef.current = usable;
      const safe = Math.min(Math.max(0, startIndex), Math.max(0, usable.length - 1));
      setQueueIndex(safe);
      queueIndexRef.current = safe;
      const entry = usable[safe];
      if (entry !== undefined) {
        // The entry choice is explicit — the selection follows the entry
        // even when a stale selection carries the same linkId. The entry
        // already carries the validated id, so it is applied directly
        // (no resolver round-trip): a live player loads it at once, a
        // first mount gets it through the state.
        selectionFromQueueRef.current = true;
        const nextSelection = {
      linkId: entry.linkId,
      videoFileId: entry.videoFileId,
      title: entry.title,
    };
        setSelection(nextSelection);
        selectionRef.current = nextSelection;
        if (player.current === null) {
          pendingStartRef.current = entry.videoId;
        }
        const livePlayer = player.current;
        const alreadyPlaying = attachedForVideo.current === entry.videoId;
        videoIdRef.current = entry.videoId;
        setVideoId(entry.videoId);
        attachedForVideo.current = entry.videoId;
        if (livePlayer !== null && !alreadyPlaying) {
          livePlayer.loadVideoById(entry.videoId);
          lastLoadMsRef.current = performance.now();
          setPosition(positionOnLoad());
          setDuration(0);
          setPlaying(true);
          playingRef.current = true;
        }
      }
    },
    [],
  );

  const play = useCallback((next: VideoSelection | null, context?: PlayContext): void => {
    if (next === null) return;
    // A manual load starts a fresh counted-repeat run.
    repeatsUsedRef.current = 0;
  setRepeatsUsed(0);
    // Play-context capture: starting from a visible list queues THAT list
    // in its current order, starting at the clicked item — Next/Previous
    // are useful by default. The queue snapshot is taken now; changing
    // sort/filter later never reorders the running context.
    if (context !== undefined) {
      playList(context.entries.slice(0, PLAY_CONTEXT_CAP), context.startIndex);
      return;
    }
    // The same-link check runs FIRST: a remount of the Video panel
    // replays play(selection) and the queued list must survive it. The
    // queue is dropped only when the link genuinely changes (a directly
    // chosen link is not a list).
    if (selectionRef.current?.linkId !== next.linkId) {
      setQueue([]);
      queueRef.current = [];
      setQueueIndex(-1);
      queueIndexRef.current = -1;
    }
    selectionFromQueueRef.current = false;
    setSelection((prev) => {
      // The same-video check must include the local file id: two own-video
      // entries both carry linkId undefined, and undefined === undefined
      // would silently refuse every switch between them.
      if (prev !== null && prev.linkId === next.linkId && prev.videoFileId === next.videoFileId) {
        return prev; // same video: keep playing, change nothing
      }
      return next;
    });
  }, [playList]);

  /** Start playing queue entry `index` on the live player (auto-advance,
   *  next, previous): loads AND plays without recreating anything. Every
   *  load tags itself (lastLoadMs) and resets position/duration to 0, so
   *  the seek bar and stale events from the previous video cannot leak
   *  into the fresh one. */
  const playQueueIndex = useCallback((index: number): void => {
    const list = queueRef.current;
    const current = player.current;
    if (current === null || list.length === 0) return;
    const wrapped = ((index % list.length) + list.length) % list.length;
    const entry = list[wrapped];
    if (entry === undefined || entry.videoId === '') return;
    // The selection FOLLOWS the queue entry (title included), and
    // videoId + attachedForVideo are updated BEFORE the load so the
    // lifecycle effect sees attachedForVideo === videoId and does not
    // cue the same video again on top of loadVideoById.
    const nextSelection = {
      linkId: entry.linkId,
      videoFileId: entry.videoFileId,
      title: entry.title,
    };
    selectionFromQueueRef.current = true;
    setSelection(nextSelection);
    selectionRef.current = nextSelection;
    videoIdRef.current = entry.videoId;
    setVideoId(entry.videoId);
    attachedForVideo.current = entry.videoId;
    current.loadVideoById(entry.videoId);
    lastLoadMsRef.current = performance.now();
    // Fire-and-forget: the recently-played log is best-effort local
    // data; a failed write must never disturb playback.
    if (entry.linkId !== null) {
      void videoPlayEvent(entry.linkId).catch(() => undefined);
    }
    setQueueIndex(wrapped);
    queueIndexRef.current = wrapped;
    setPosition(positionOnLoad());
    setDuration(0);
    setPlaying(true);
    playingRef.current = true;
  }, []);

  /** Monotonic milliseconds since the last load. */
  const msSinceLastLoad = useCallback((): number => {
    return performance.now() - lastLoadMsRef.current;
  }, []);

  function setShuffle(on: boolean): void {
    setShuffleState(on);
    shuffleRef.current = on;
    videoSessionPrefs.save({ volume, muted, loop, rate, shuffle: on });
  }

  const queueNext = useCallback((): void => {
    // Next is a manual load: the counted-repeat counter starts over.
    repeatsUsedRef.current = 0;
  setRepeatsUsed(0);
    const effect = nextDecision(
      shuffleRef.current,
      queueRef.current.length,
      queueIndexRef.current,
      msSinceLastLoad(),
      Math.random,
      loopRef.current,
    );
    if (effect.kind === 'load') {
      queueHistoryRef.current = [
        ...queueHistoryRef.current.slice(-49),
        queueIndexRef.current,
      ];
      playQueueIndex(effect.index);
    }
  }, [playQueueIndex, msSinceLastLoad]);

  const queuePrevious = useCallback((): void => {
    // Previous is a manual load: the counted-repeat counter starts over.
    repeatsUsedRef.current = 0;
  setRepeatsUsed(0);
    // No list (a directly played video): Previous always restarts it.
    if (queueRef.current.length === 0) {
      const current = player.current;
      if (current !== null) {
        current.seekTo(0, true);
        current.playVideo();
        setPosition(0);
      }
      return;
    }
    const effect = previousDecision(
      positionRef.current,
      queueRef.current.length,
      queueIndexRef.current,
      msSinceLastLoad(),
      queueHistoryRef.current,
    );
    if (effect.kind === 'load') {
      queueHistoryRef.current = effect.history ?? queueHistoryRef.current;
      playQueueIndex(effect.index);
    } else if (effect.kind === 'restart') {
      // Previous within the first seconds restarts the same entry.
      const current = player.current;
      if (current !== null) {
        current.seekTo(0, true);
        current.playVideo();
        setPosition(0);
      }
    }
  }, [playQueueIndex, msSinceLastLoad]);

  // N/P = next/previous while the Video view exists (its slot is
  // registered). GlobalShortcuts is disabled there (App.tsx), so the dock
  // owns these keys — on every other view the audio GlobalShortcuts handle
  // N/P instead, so the two listeners can never double-handle one press.
  // The shared input/slider/button guard keeps a focused control's keys.
  useEffect(() => {
    if (slot === null) return;
    const onKey = (event: KeyboardEvent): void => {
      if (event.ctrlKey || event.metaKey || event.altKey) return;
      if (isTextEntryOrSliderTarget(event.target)) return;
      if (event.key === 'n' || event.key === 'N') {
        event.preventDefault();
        queueNext();
      } else if (event.key === 'p' || event.key === 'P') {
        event.preventDefault();
        queuePrevious();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [slot, queueNext, queuePrevious]);

  const close = useCallback((): void => {
    setSelection(null);
    videoIdRef.current = null;
    setVideoId(null);
    // Explicit close forgets the local file's resume point too: a
    // reopened dock starts clean, matching the position reset below.
    localVideoResumeDelete(selectionRef.current?.videoFileId);
    setLoadFailed(null);
    setPlayerMessage(null);
    setAttachRetry(0);
    // Closing forgets the whole session — queue, index and the last
    // position/duration, so a reopened dock starts clean.
    setQueue([]);
    queueRef.current = [];
    setQueueIndex(-1);
    queueIndexRef.current = -1;
    setPosition(0);
    positionRef.current = 0;
    setDuration(0);
    // The lifecycle effect tears the player down and releases the gate.
    onClosed?.();
  }, [onClosed]);

  /** Re-attempt a failed attach (the error screen's Try again). */
  const reloadPlayer = useCallback((): void => {
    setLoadFailed(null);
    setPlayerMessage(null);
    // A watchdog failure can leave a constructed-but-dead player attached;
    // unless it is torn down here, the lifecycle effect's "same live
    // player" branch skips the re-attach for the same video and the error
    // screen's only way out is a dead end.
    forgetPauser.current?.();
    forgetPauser.current = null;
    attachSeqRef.current += 1;
    player.current?.destroy();
    player.current = null;
    attachedForVideo.current = null;
    clearReadyWatchdog();
    setReady(false);
    setPlaying(false);
    hostRef.current?.replaceChildren();
    setAttachRetry((n) => n + 1);
  }, []);

  const togglePlay = useCallback((): void => {
    // Local (own-video) entries play through the <video> element, not the
    // YouTube controller — the mini transport must drive the real element.
    if (selectionRef.current?.videoFileId !== undefined) {
      const el = localVideoRef.current;
      if (el === null) return;
      if (el.paused) {
        void el.play().catch(() => {});
      } else {
        el.pause();
      }
      return;
    }
    const current = player.current;
    if (current === null) return;
    if (playingRef.current) {
      current.pauseVideo();
    } else {
      current.playVideo();
    }
  }, []);

  function changeVolume(value: number): void {
    const next = clampVolume(value);
    setVolumeState(next);
    player.current?.setVolume(next);
    videoSessionPrefs.save({ volume: next, muted, loop, rate });
  }

  function toggleMute(): void {
    const current = player.current;
    if (current === null) return;
    const next = !muted;
    if (next) {
      current.mute();
    } else {
      current.unMute();
    }
    setMuted(next);
    videoSessionPrefs.save({ volume, muted: next, loop, rate });
  }

  function seekToPosition(value: number): void {
    // Local entries seek on the <video> element itself.
    if (selectionRef.current?.videoFileId !== undefined) {
      const el = localVideoRef.current;
      if (el === null) return;
      const target = Math.min(el.duration || duration, Math.max(0, value));
      el.currentTime = target;
      setPosition(Math.floor(target));
      return;
    }
    const current = player.current;
    if (current === null || duration === 0) return;
    // Seeks during the stale window would land on the old video's
    // timeline — ignore them.
    if (msSinceLastLoad() < 1_500) return;
    const target = Math.min(duration, Math.max(0, Math.floor(value)));
    current.seekTo(target, true);
    setPosition(target);
  }

  function cycleLoop(): void {
    setRepeat(nextLoopMode(loop));
  }

  function setRepeat(next: RepeatSetting): void {
    // A mode change starts a fresh counted-repeat run.
    repeatsUsedRef.current = 0;
  setRepeatsUsed(0);
    setLoop(next);
    videoSessionPrefs.save({ volume, muted, loop: next, rate });
  }

  function changeRate(value: number): void {
    player.current?.setPlaybackRate(value);
    setRate(value);
    videoSessionPrefs.save({ volume, muted, loop, rate: value });
  }

  const hostRefCallback = useCallback((node: HTMLDivElement | null) => {
    hostRef.current = node;
    setHostReady(node !== null);
  }, []);

  // Mini-dock dragging (F5): pointer events on the host area move the
  // container; buttons keep working (drag starts only on the host itself);
  // release snaps to the nearest corner.
  const onDockPointerDown = useCallback(
    (event: React.PointerEvent<HTMLDivElement>) => {
      if ((event.target as HTMLElement).closest('button') !== null) return;
      const rect = event.currentTarget.getBoundingClientRect();
      const natural = dockedRect(
        'mini',
        null,
        null,
        'bottom-right',
        drawerReserveRef.current,
      );
      const ox = rect.left - (natural.left ?? window.innerWidth - (natural.right ?? 0) - MINI_DEFAULT_WIDTH);
      const oy = rect.top - (natural.top ?? window.innerHeight - (natural.bottom ?? 0) - MINI_DEFAULT_HEIGHT);
      dragStart.current = { px: event.clientX, py: event.clientY, ox, oy };
      event.currentTarget.setPointerCapture(event.pointerId);
    },
    [],
  );

  const onDockPointerMove = useCallback(
    (event: React.PointerEvent<HTMLDivElement>) => {
      const start = dragStart.current;
      if (start === null) return;
      const width = event.currentTarget.getBoundingClientRect().width || MINI_DEFAULT_WIDTH;
      const height = event.currentTarget.getBoundingClientRect().height || MINI_DEFAULT_HEIGHT;
      const next = clampDockDrag(
        start.ox + (event.clientX - start.px),
        start.oy + (event.clientY - start.py),
        window.innerWidth,
        window.innerHeight,
        width,
        height,
        drawerReserveRef.current,
      );
      setDrag(next);
    },
    [],
  );

  const onDockPointerUp = useCallback(
    (event: React.PointerEvent<HTMLDivElement>) => {
      const start = dragStart.current;
      dragStart.current = null;
      if (start === null) return;
      const rect = event.currentTarget.getBoundingClientRect();
      setCorner(
        nearestDockCorner(
          rect.left + rect.width / 2,
          rect.top + rect.height / 2,
          window.innerWidth,
          window.innerHeight,
        ),
      );
      setDrag(null);
    },
    [],
  );

  const value = useMemo<VideoDockApi>(
    () => ({
      mode,
      setMode,
      isMini,
      selection,
      ready,
      playing,
      loadFailed,
      playerMessage,
      play,
      registerSlot: setSlot,
      close,
      getPlayer: () => player.current,
      volume,
      muted,
      loop,
      repeatsUsed: repeatsUsedRef.current,
      rate,
      rates,
      position,
      duration,
      togglePlay,
      changeVolume,
      toggleMute,
      cycleLoop,
      setRepeat,
      changeRate,
      seekToPosition,
      playQueueIndex,
      queue,
      queueIndex,
      shuffle,
      playList,
      setShuffle,
      queueNext,
      queuePrevious,
      reloadPlayer,
    }),
    // Control actions close over the freshest render's state by design.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [
      mode,
      isMini,
      selection,
      ready,
      playing,
      loadFailed,
      playerMessage,
      volume,
      muted,
      loop,
      rate,
      rates,
      position,
      duration,
      play,
      close,
      togglePlay,
      queue,
      queueIndex,
      shuffle,
      playList,
      setShuffle,
      queueNext,
      queuePrevious,
      playQueueIndex,
      reloadPlayer,
    ],
  );

  const style: DockStyle | undefined =
    selection === null
      ? undefined
      : dockedRect(
          isMini ? 'mini' : 'full',
          rect,
          isMini ? drag : null,
          corner,
          drawerReserve,
        );

  return (
    <VideoDockContext.Provider value={value}>
      {children}
      {selection !== null && style !== undefined ? (
        <div data-testid="video-dock" style={{ zIndex: 60, ...style }}>
          {selection.videoFileId !== undefined ? (
            /* Local (own-video) entry: a plain <video> over the opvid
               protocol replaces the YouTube iframe entirely — the iframe
               is torn down so the two can never sound together. */
            <video
              ref={localVideoRef}
              data-testid="video-dock-local"
              src={`http://opvid.localhost/v/${selection.videoFileId}`}
              controls
              aria-label={selection.title}
              onPlay={() => setPlaying(true)}
              onPause={() => setPlaying(false)}
              onTimeUpdate={onLocalTimeUpdate}
              onLoadedMetadata={onLocalVideoLoaded}
              style={
                isMini
                  ? { width: '100%', height: MINI_DEFAULT_HEIGHT, minHeight: 0 }
                  : { width: '100%', height: '100%', background: '#000' }
              }
            />
          ) : (
            <div
              ref={hostRefCallback}
              className="video-frame-host"
              data-testid="video-dock-host"
              onPointerDown={isMini ? onDockPointerDown : undefined}
              onPointerMove={isMini ? onDockPointerMove : undefined}
              onPointerUp={isMini ? onDockPointerUp : undefined}
              style={
                isMini
                  ? // Mini: the hard 200x200 floor wins over the 16:9 wish.
                    {
                      width: '100%',
                      height: MINI_DEFAULT_HEIGHT,
                      minWidth: 0,
                      minHeight: 0,
                      touchAction: 'none',
                      cursor: 'grab',
                    }
                  : { width: '100%', height: '100%' }
              }
            />
          )}
          {isMini ? (
            <div
              style={{
                display: 'flex',
                flexWrap: 'wrap',
                gap: 'var(--space-2)',
                alignItems: 'center',
                paddingTop: 'var(--space-1)',
              }}
            >
              {/* F5: transport controls live BELOW the mini player, never
                  over the app's transport bar. Full transport everywhere:
                  prev/next ALWAYS render (Previous restarts on the first
                  item), the ±10 s steps sit between them, Next is greyed
                  with a tooltip at the end of the list, and the seek steps
                  wait for a ready player with a known duration. Seeks route
                  through seekToPosition, which keeps the stale-window guard
                  and the duration clamp. */}
              <TransportButtons
                compact
                playing={playing}
                onTogglePlay={togglePlay}
                onPrevious={queuePrevious}
                onNext={queueNext}
                onSeek={(deltaSec) => seekToPosition(position + deltaSec)}
                nextDisabled={!nextEnabled(loop, queue.length, queueIndex, shuffle)}
                nextDisabledReason={nextDisabledReason(loop, queue.length, queueIndex)}
                seekDisabled={!ready || duration === 0}
                seekDisabledReason="The player is not ready yet"
                repeatSlot={
                  <RepeatMenu
                    repeat={loop}
                    repeatsUsed={repeatsUsedRef.current}
                    onSelect={setRepeat}
                  />
                }
                shuffleSlot={
                  queue.length > 1 ? (
                    <button
                      type="button"
                      aria-label={`Shuffle ${shuffle ? 'on' : 'off'}`}
                      aria-pressed={shuffle}
                      title={`Shuffle ${shuffle ? 'on' : 'off'}`}
                      onClick={() => setShuffle(!shuffle)}
                      style={{ minHeight: 'var(--target-min)', fontSize: '0.9em' }}
                    >
                      ⇄
                    </button>
                  ) : null
                }
              />
              <span style={{ flex: '1 1 auto' }} />
              <button
                type="button"
                onClick={() => {
                  setMode('full');
                  onExpand?.();
                }}
                style={{ minHeight: 'var(--target-min)' }}
              >
                Expand
              </button>
              <button type="button" onClick={close} style={{ minHeight: 'var(--target-min)' }}>
                Close
              </button>
            </div>
          ) : null}
        </div>
      ) : null}
    </VideoDockContext.Provider>
  );
}

/** The single repeat control (P1): a native menu listing every mode, plus
 *  the click-to-cycle behavior the button always had. A native select
 *  keeps keyboard and screen-reader behavior for free; the visible label
 *  shows the remaining replays while a counted mode is running. */
export function RepeatMenu(props: {
  repeat: RepeatSetting;
  repeatsUsed: number;
  onSelect: (next: RepeatSetting) => void;
}): React.JSX.Element {
  const { repeat, repeatsUsed, onSelect } = props;
  const stored = serializeRepeat(repeat);
  const options: { value: string; label: string; mode: RepeatSetting }[] = [
    { value: 'off', label: 'Repeat: off', mode: { kind: 'off' } },
    ...REPEAT_MENU_COUNTS.map((n) => ({
      value: `video:${n}`,
      label: `This video x${n} (plays ${n + 1}x total)`,
      mode: { kind: 'video', count: n } as RepeatSetting,
    })),
    {
      value: 'video:forever',
      label: 'This video forever',
      mode: { kind: 'video', count: 'forever' } as RepeatSetting,
    },
    { value: 'list', label: 'Whole list', mode: { kind: 'list' } },
  ];
  return (
    <select
      aria-label={repeatStatusLabel(repeat, repeatsUsed)}
      value={stored}
      onChange={(event) => {
        const match = options.find((option) => option.value === event.target.value);
        if (match !== undefined) onSelect(match.mode);
      }}
      style={{ minHeight: 'var(--target-min)' }}
    >
      {options.map((option) => (
        <option key={option.value} value={option.value}>
          {option.label}
        </option>
      ))}
    </select>
  );
}
