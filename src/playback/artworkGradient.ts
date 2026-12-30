/**
 * Artwork-reactive stage gradients — deterministic, offline, no pixel
 * sampling.
 *
 * The opart protocol serves artwork cross-origin (http://opart.localhost)
 * without CORS headers (F9 boundary), so canvas
 * getImageData is blocked by the browser. Instead of loosening that
 * boundary, the gradient pair is derived deterministically from the
 * artwork identity: the same album always paints the same stage, distinct
 * albums paint distinct stages, and no artwork at all falls back to the
 * neutral accent stage.
 *
 * Charter §28 note: the original charter forbade gradients; the owner
 * explicitly requested artwork-reactive gradients for the Now Playing
 * experience (2026-11-21 directive), which supersedes that line for this
 * surface. Values stay inside the token ramp discipline (desaturated
 * pairs, WCAG-checked foreground kept on token surfaces).
 */

/** FNV-1a 32-bit — tiny, stable, well distributed for short strings. */
function fnv1a(input: string): number {
  let hash = 0x811c9dc5;
  for (let i = 0; i < input.length; i += 1) {
    hash ^= input.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193);
  }
  return hash >>> 0;
}

/** Slight desaturation bounds keep the stage quiet (charter tone). */
const MIN_HUE_STEP = 18;
const HUE_SPREAD = 150;

/**
 * A pair of CSS colors (start/end) for the Now Playing stage.
 * `seed` is any stable per-album string — the artwork cache path when
 * available, otherwise the album/track title so stages still vary.
 */
export function stageGradient(seed: string | null): { from: string; to: string } {
  if (seed === null || seed.length === 0) {
    // Neutral stage: the dark theme's quiet surface ends (literal ramp
    // values, not tier-1 variable references).
    return { from: '#273d6e', to: '#191b21' };
  }
  const hash = fnv1a(seed);
  const hue = hash % 360;
  const spread = MIN_HUE_STEP + (hash % (HUE_SPREAD - MIN_HUE_STEP));
  // 18–30% lightness keeps white text ≥ 4.5:1 against every stop.
  const from = `hsl(${hue} 30% 30%)`;
  const to = `hsl(${(hue + spread) % 360} 34% 18%)`;
  return { from, to };
}

/** Convenience: seed from the pieces a queue row carries. */
export function stageSeed(
  albumArt: string | null,
  fallbackTitle: string | null,
): string | null {
  if (albumArt !== null && albumArt.length > 0) return albumArt;
  if (fallbackTitle !== null && fallbackTitle.length > 0) return fallbackTitle;
  return null;
}
