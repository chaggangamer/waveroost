/**
 * Helpers for embedding a saved YouTube link through the official IFrame
 * Player API (ADR 004).
 *
 * The app never extracts media. It shows YouTube's own player inside the
 * window and hands it nothing but a validated video id. The id reaches us
 * from Rust (`link_video_id`), which re-checks the stored row; the checks
 * here are a second line of defence, so nothing but an 11-character id can
 * ever end up in an iframe URL.
 */

/** The official IFrame Player API script. */
export const IFRAME_API_URL = 'https://www.youtube.com/iframe_api';

/**
 * Privacy-enhanced embed host. It is the only frame origin the app's CSP
 * permits, and the only host an embed URL is ever built from.
 */
export const EMBED_HOST = 'https://www.youtube-nocookie.com';

/** True for the official 11-character video id alphabet and nothing else. */
export function isValidVideoId(id: string): boolean {
  return id.length === 11 && /^[A-Za-z0-9_-]{11}$/.test(id);
}

/**
 * True for a plain http(s) origin such as `http://tauri.localhost` or
 * `http://localhost:1420`: scheme, host, optional port, and no path,
 * query, fragment or credentials.
 */
export function isValidEmbedOrigin(origin: string): boolean {
  return /^https?:\/\/[A-Za-z0-9.-]+(:\d{1,5})?$/.test(origin);
}

/**
 * The embed URL for one video, or null if the id or origin is not valid.
 * The player is created from our own iframe element so the documented
 * "existing iframe" path is used; the API is enabled for exactly this
 * host origin, playback stays inline, and `rel=0` limits related videos
 * to the same channel (YouTube no longer offers a way to turn them off).
 */
export function embedUrl(videoId: string, origin: string): string | null {
  if (!isValidVideoId(videoId) || !isValidEmbedOrigin(origin)) {
    return null;
  }
  const params = new URLSearchParams();
  params.set('enablejsapi', '1');
  params.set('origin', origin);
  params.set('playsinline', '1');
  params.set('rel', '0');
  params.set('widget_referrer', origin);
  return `${EMBED_HOST}/embed/${videoId}?${params.toString()}`;
}

/** Player error numbers reported through `onError`. */
export const YOUTUBE_ERROR = {
  /** The request contains an invalid parameter value. */
  INVALID_PARAMETER: 2,
  /** The requested content cannot be played in an HTML5 player. */
  HTML5_PLAYER: 5,
  /** The video was not found (removed or private). */
  NOT_FOUND: 100,
  /** The owner does not allow playback in embedded players. */
  EMBED_NOT_ALLOWED: 101,
  /** The same restriction as 101, reported under a different number. */
  EMBED_NOT_ALLOWED_ALIAS: 150,
  /** Player setup was refused. Not in the reference list we checked; kept so
   *  it still gets a readable message if YouTube reports it. */
  PLAYER_CONFIG: 152,
  /** The request carries no referer or equivalent client identification. */
  REFERER_MISSING: 153,
} as const;

const MESSAGES: Readonly<Record<number, string>> = {
  [YOUTUBE_ERROR.INVALID_PARAMETER]:
    'This link does not point to a valid video. Check the saved URL.',
  [YOUTUBE_ERROR.HTML5_PLAYER]:
    'YouTube could not start its player for this video. Try again, or watch it on YouTube.',
  [YOUTUBE_ERROR.NOT_FOUND]:
    'This video is unavailable. It may have been removed or made private.',
  [YOUTUBE_ERROR.EMBED_NOT_ALLOWED]:
    'The owner of this video does not allow it to play outside YouTube. You can still watch it on YouTube.',
  [YOUTUBE_ERROR.EMBED_NOT_ALLOWED_ALIAS]:
    'This video is restricted from playing outside YouTube. You can still watch it on YouTube.',
  [YOUTUBE_ERROR.PLAYER_CONFIG]:
    'YouTube refused to set up its player for this video. Try again, or watch it on YouTube.',
  [YOUTUBE_ERROR.REFERER_MISSING]:
    'YouTube would not accept this app as the place the video plays in. Watch the video on YouTube instead.',
};

const GENERIC_MESSAGE =
  'YouTube could not play this video. Try again, or watch it on YouTube.';

/** A plain-language explanation for a player error number. */
export function youtubeErrorMessage(code: number): string {
  return MESSAGES[code] ?? GENERIC_MESSAGE;
}

/** Player state numbers reported through `onStateChange`. */
export const PLAYER_STATE = {
  UNSTARTED: -1,
  ENDED: 0,
  PLAYING: 1,
  PAUSED: 2,
  BUFFERING: 3,
  CUED: 5,
} as const;

/** True only while the video is actually producing sound. */
export function isAudibleState(state: number): boolean {
  return state === PLAYER_STATE.PLAYING;
}
