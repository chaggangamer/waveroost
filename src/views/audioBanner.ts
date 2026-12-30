/**
 * Shared audio-status helpers: pure decision logic for the audio
 * banner and the engine-error blocks, unit-testable without a webview.
 */

/** True when a state transition means the db-status (audio availability)
 *  decision should be re-fetched: the engine LEAVING its Error state (a
 *  successful "Rebuild audio output" publishes a fresh Idle/Loading/Playing
 *  snapshot). While the state stays Error, no refetch is needed. */
export function audioErrorShouldRefresh(
  prevState: string | null | undefined,
  nextState: string | null | undefined,
): boolean {
  return prevState === 'Error' && nextState !== 'Error';
}

/** The engine error worth rendering, if any (Error state only — the shell
 *  publishes `error` only for Error). */
export function engineErrorFrom(
  status: { state: string; error?: string | null } | null | undefined,
): string | null {
  return status?.state === 'Error' ? (status.error ?? 'playback error') : null;
}

/** Output-worded errors are rebuildable — parity with the Rust decision
 *  fn (`device_recovery_decision`: "audio output" prefix or
 *  device/cpal/rodio markers; decode-class wording is NOT rebuildable). */
export function isRebuildableOutputError(message: string | null): boolean {
  if (message === null) return false;
  const lowered = message.toLowerCase();
  return (
    lowered.startsWith('audio output') ||
    lowered.includes('device') ||
    lowered.includes('cpal') ||
    lowered.includes('rodio')
  );
}
