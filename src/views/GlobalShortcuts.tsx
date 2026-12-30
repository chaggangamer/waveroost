import { useEffect } from 'react';
import { usePlayback } from '../playback/PlaybackProvider';
import { isTextEntryOrSliderTarget } from './shortcutGuard';

/**
 * App-wide transport shortcuts (audit 2026-11-25 item 11).
 *
 * Previously the shortcuts lived on the Now Playing view and bailed out
 * whenever a BUTTON had focus — which is almost always, right after a
 * click — so Space silently stopped working. This component is mounted
 * once for the whole app and:
 *
 *  - ignores text entry (INPUT/TEXTAREA/SELECT/contentEditable) so typing
 *    in the search box or a playlist name is never hijacked;
 *  - DOES work when a button or link has focus (Space/arrows are still
 *    prevented from re-activating the focused control);
 *  - handles the hardware media keys (MediaPlayPause/MediaTrackNext/
 *    MediaTrackPrevious/MediaStop) where the webview delivers them.
 *
 * `enabled` is turned off on the Video view: those keys belong to the
 * video there, and the local engine must not start behind it.
 */
export function GlobalShortcuts({ enabled = true }: { enabled?: boolean }) {
  const { status, actions, queue, pendingSeek, pendingVolume } = usePlayback();
  const duration = status?.duration_ms ?? 0;
  // Rapid arrow presses must accumulate through the provider's 180 ms seek
  // debounce: build on the pending target, not the stale polled position
  // (which does not move until the engine answers).
  const position = pendingSeek ?? status?.position_ms ?? 0;
  // The mute toggle must flip against the optimistic pending volume so it
  // still alternates while a slider drag is debouncing.
  const volume = pendingVolume ?? status?.volume ?? 1;

  useEffect(() => {
    if (!enabled) return;

    function onKeyDown(event: KeyboardEvent): void {
      // Ignore EVERY form control and slider —
      // text entry (input/textarea/select/contentEditable) AND range
      // inputs keep their native behavior (typing / arrow-key adjustment),
      // plus ARIA sliders. Never hijack them.
      if (isTextEntryOrSliderTarget(event.target)) {
        return;
      }

      // Hardware media keys (no modifier; the webview maps them to these
      // key names where the platform delivers them).
      switch (event.key) {
        case 'MediaPlayPause':
          event.preventDefault();
          actions.togglePlay();
          return;
        case 'MediaTrackNext':
          event.preventDefault();
          actions.next();
          return;
        case 'MediaTrackPrevious':
          event.preventDefault();
          actions.previous();
          return;
        case 'MediaStop':
          event.preventDefault();
          actions.pause();
          return;
        default:
          break;
      }

      if (event.ctrlKey || event.metaKey || event.altKey) {
        // Ctrl/Cmd + arrows: next/previous (kept from the old view).
        if (event.key === 'ArrowRight') {
          event.preventDefault();
          actions.next();
        } else if (event.key === 'ArrowLeft') {
          event.preventDefault();
          actions.previous();
        }
        return;
      }

      if (event.key === ' ') {
        // Space toggles playback. preventDefault stops the browser from
        // also "clicking" a focused button (double action) and from
        // scrolling the page.
        event.preventDefault();
        actions.togglePlay();
      } else if (event.key === 'ArrowRight') {
        event.preventDefault();
        actions.seek(Math.min(position + 5000, Math.max(duration, position)));
      } else if (event.key === 'ArrowLeft') {
        event.preventDefault();
        actions.seek(Math.max(position - 5000, 0));
      } else if (event.key === 'm' || event.key === 'M') {
        // Quick mute toggle (predictable and reversible).
        event.preventDefault();
        actions.setVolume(volume > 0 ? 0 : 1);
      } else if (event.key === 'n' || event.key === 'N') {
        // N/P: the same handlers the media keys call (owner brief). On the
        // Video view this listener is disabled and the dock owns N/P.
        event.preventDefault();
        actions.next();
      } else if (event.key === 'p' || event.key === 'P') {
        event.preventDefault();
        actions.previous();
      } else if (event.key === 's' || event.key === 'S') {
        event.preventDefault();
        actions.setShuffle(!(queue?.shuffle ?? false));
      }
    }
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [enabled, actions, duration, position, volume, queue?.shuffle]);

  return null;
}
