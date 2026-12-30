/**
 * Video-panel keyboard shortcuts (V5): Space = play/pause, M = mute,
 * L = cycle loop, ArrowLeft/ArrowRight = seek ±5 s, ArrowUp/ArrowDown =
 * volume ±5. Pure and DOM-free: the caller passes the event key and the
 * panel wires the returned action to the dock.
 *
 * The existing `isTextEntryOrSliderTarget` guard applies FIRST (the
 * panel checks it before calling this) so a focused input, slider or
 * select keeps its native keys — an arrow never hijacks a slider.
 */

export type VideoShortcutAction =
  | 'toggle-play'
  | 'toggle-mute'
  | 'cycle-loop'
  | 'seek-back'
  | 'seek-forward'
  | 'volume-up'
  | 'volume-down';

/** The action for a keyboard event, or null when the key is not bound.
 *  `hasVideo` = something is loaded to act on. */
export function videoShortcutAction(
  key: string,
  hasVideo: boolean,
): VideoShortcutAction | null {
  if (!hasVideo) {
    return null;
  }
  switch (key) {
    case ' ':
    case 'Spacebar':
      return 'toggle-play';
    case 'm':
    case 'M':
      return 'toggle-mute';
    case 'l':
    case 'L':
      return 'cycle-loop';
    case 'ArrowLeft':
      return 'seek-back';
    case 'ArrowRight':
      return 'seek-forward';
    case 'ArrowUp':
      return 'volume-up';
    case 'ArrowDown':
      return 'volume-down';
    default:
      return null;
  }
}

/// Seek/volume steps, shared by the panel's shortcut wiring.
export const SEEK_STEP_SECONDS = 5;
export const VOLUME_STEP = 5;
