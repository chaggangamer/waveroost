/**
 * Glue between the Video panel and YouTube's IFrame Player API (ADR 004).
 *
 * Everything here is written against a small player interface so the logic
 * is tested with a fake player instead of the real YouTube global. The only
 * code that touches the real global is `createRealPlayer` at the bottom.
 */

import { EMBED_HOST, IFRAME_API_URL, embedUrl } from './youtubeHelpers';

/** The slice of YouTube's player that the panel uses. Every method is an
 *  official IFrame API call; the panel's own controls sit below the player
 *  and only drive these (ADR 004 compliance rules). */
export interface YouTubePlayerLike {
  playVideo(): void;
  pauseVideo(): void;
  destroy(): void;
  getDuration(): number;
  getCurrentTime(): number;
  setVolume(volume: number): void;
  mute(): void;
  unMute(): void;
  isMuted(): boolean;
  seekTo(seconds: number, allowSeekAhead: boolean): void;
  setPlaybackRate(rate: number): void;
  getAvailablePlaybackRates(): number[];
  /** Loads another video into the live player and plays it. */
  loadVideoById(videoId: string): void;
  /** Loads another video into the live player without playing it. */
  cueVideoById(videoId: string): void;
  /** Official API: the current playback state (0 = ended/unstarted). */
  getPlayerState(): number;
  /** Official API: metadata of the LOADED video — the identity check for
   *  stale-tick filtering. */
  getVideoData(): { video_id: string };
}

/** Callbacks YouTube invokes on the host page. The shipped widget passes
 *  each value as an event object with the number under `data`; a bare
 *  number is accepted too. */
export interface PlayerEvents {
  onReady(): void;
  onStateChange(event: number | { data: number }): void;
  onError(event: number | { data: number }): void;
}

/** The number behind a player callback argument, or -1 if there is none. */
function eventNumber(event: number | { data: number } | undefined): number {
  const raw = typeof event === 'number' ? event : event?.data;
  const value = Number(raw);
  return Number.isFinite(value) ? value : -1;
}

export interface AttachOptions {
  /** `id` of the iframe element already carrying the embed URL. */
  iframeId: string;
  videoId: string;
  origin: string;
  createPlayer: (
    elementId: string,
    config: { events: PlayerEvents },
  ) => YouTubePlayerLike;
  onReady?: () => void;
  onStateChange?: (state: number) => void;
  onError?: (code: number) => void;
}

/**
 * Attach the API to an existing iframe. Returns null, and creates nothing,
 * unless the id and origin would form a valid embed URL. The player is
 * given event handlers only: the video is already named in the iframe's
 * own `src`, so no other player setting can be injected from here.
 */
export function attachYouTubePlayer(options: AttachOptions): YouTubePlayerLike | null {
  if (embedUrl(options.videoId, options.origin) === null) {
    return null;
  }
  const events: PlayerEvents = {
    onReady: () => options.onReady?.(),
    onStateChange: (event) => options.onStateChange?.(eventNumber(event)),
    onError: (event) => options.onError?.(eventNumber(event)),
  };
  try {
    return options.createPlayer(options.iframeId, { events });
  } catch {
    // The constructor is missing or the script is in an unexpected state;
    // the panel shows its "player did not load" state.
    return null;
  }
}

/**
 * Wrap a script loader so concurrent and repeated callers share one load.
 * A failed load is not remembered, so the next attempt can retry.
 */
export function createIframeApiLoader(inject: () => Promise<void>): () => Promise<void> {
  let pending: Promise<void> | null = null;
  return () => {
    if (pending === null) {
      pending = inject();
      pending.catch(() => {
        pending = null;
      });
    }
    return pending;
  };
}

/** How long the player script may take to become usable. After that the
 *  panel stops waiting and shows its "did not load" message. */
const API_LOAD_TIMEOUT_MS = 15_000;

/**
 * Resolve once the player constructor exists, or reject when it has not
 * appeared within `timeoutMs`.
 *
 * `iframe_api` finishing is not enough: that script only defines a stub
 * and injects a second, asynchronous script that provides `YT.Player`.
 * Constructing a player in the first script's `load` handler throws
 * "not a constructor". `YT.ready` is the documented hook that runs its
 * callback once the second script is done (at once, if it already is).
 *
 * This page holds no handle on that second script, so a load that stalls
 * would otherwise wait forever.
 */
export function whenApiUsable(
  yt: { ready?: (callback: () => void) => void } | undefined,
  timeoutMs: number = API_LOAD_TIMEOUT_MS,
): Promise<void> {
  return new Promise((resolve, reject) => {
    if (yt === undefined || typeof yt.ready !== 'function') {
      reject(new Error('the YouTube player script did not load'));
      return;
    }
    const timer = setTimeout(() => {
      reject(new Error('the YouTube player script did not load'));
    }, timeoutMs);
    yt.ready(() => {
      clearTimeout(timer);
      resolve();
    });
  });
}

function injectIframeApi(): Promise<void> {
  return new Promise((resolve, reject) => {
    const script = document.createElement('script');
    script.src = IFRAME_API_URL;
    script.async = true;
    script.onload = () => {
      const yt = (window as unknown as { YT?: { ready?: (callback: () => void) => void } })
        .YT;
      void whenApiUsable(yt).then(resolve, reject);
    };
    script.onerror = () => {
      script.remove();
      reject(new Error('the YouTube player script did not load'));
    };
    document.head.appendChild(script);
  });
}

/** Loads the official API script once per session. */
export const loadIframeApi = createIframeApiLoader(injectIframeApi);

export interface VideoGate {
  /** Make `pauser` the video that local playback should pause. */
  register(pauser: () => void): void;
  /** Forget `pauser` when its player is gone. */
  clear(pauser: () => void): void;
  /** Pause the current video, if there is one. */
  pauseActive(): void;
}

/**
 * Coordinates the video with the local-audio engine so the two are never
 * audible at once. The engine side calls `pauseActive` whenever local
 * playback starts; the video side pauses the engine when it starts.
 */
export function createVideoGate(): VideoGate {
  let active: (() => void) | null = null;
  return {
    register(pauser) {
      active = pauser;
    },
    clear(pauser) {
      if (active === pauser) {
        active = null;
      }
    },
    pauseActive() {
      if (active === null) {
        return;
      }
      try {
        active();
      } catch {
        // The player was torn down between registering and pausing.
      }
    },
  };
}

/** The app-wide gate shared by the playback engine and the Video panel. */
export const videoGate = createVideoGate();

/**
 * Construct the real `YT.Player`, isolated so nothing else needs the
 * global.
 *
 * The widget script builds the embed URL from the `host` it finds in
 * `YTConfig`. It is set here to the privacy-enhanced host, so the frame
 * can only ever point at the one origin the CSP allows.
 */
export function createRealPlayer(
  elementId: string,
  config: { events: PlayerEvents },
): YouTubePlayerLike {
  const view = window as unknown as {
    YT: { Player: new (id: string, playerConfig: object) => YouTubePlayerLike };
    YTConfig?: { host?: string };
  };
  view.YTConfig = { ...view.YTConfig, host: EMBED_HOST };
  return new view.YT.Player(elementId, config);
}
