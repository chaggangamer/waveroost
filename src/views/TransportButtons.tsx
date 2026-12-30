/**
 * Shared transport row (R3-P3, extended): the owner wants the FULL
 * transport everywhere — both 10-second seek steps AND previous/next, at
 * all times. The canonical order is
 *   Previous track | Back 10 s | Play/Pause | Forward 10 s | Next track
 *   | Repeat | Shuffle (only when a list exists).
 *
 * The old "dead-button rule" (null handlers swap the queue button for a
 * seek step) is gone: callers now always pass real handlers (the dock's
 * queueNext/queuePrevious exist for every source), and NEXT can be
 * DISABLED instead — a disabled button with a tooltip ("End of the
 * list") is honest, a vanished one is not.
 */

/** Seek-step size, matching NowPlayingPanel's 10-second steps. */
const TRANSPORT_SEEK_SECONDS = 10;

/** Every control in the row, labelled so tests and tooltips share the
 *  exact wording. */
export const TRANSPORT_LABELS = {
  previous: 'Previous track',
  back: 'Back 10 seconds',
  forward: 'Forward 10 seconds',
  next: 'Next track',
} as const;

export interface TransportButtonsProps {
  /** Queue step back. Always rendered; restarts on the first item. */
  onPrevious: () => void;
  /** Queue step forward. Always rendered; disabled per `nextDisabled`. */
  onNext: () => void;
  /** Relative seek in seconds; the caller clamps (e.g. seekToPosition). */
  onSeek(deltaSec: number): void;
  playing: boolean;
  onTogglePlay(): void;
  /** Repeat control rendered after Next when provided (the canonical
   *  order puts Repeat inside the row; the dock renders its select). */
  repeatSlot?: React.ReactNode;
  /** Shuffle toggle rendered last; only shown when a list exists
   *  (`shuffleAvailable`). Omitted entirely when null. */
  shuffleSlot?: React.ReactNode;
  /** True when Next must be greyed (end of list / nothing queued). */
  nextDisabled?: boolean;
  /** Tooltip for the disabled Next control. */
  nextDisabledReason?: string;
  /** True when the ±10 s steps must be greyed (player not ready or no
   *  duration to clamp against). Both steps share the state. */
  seekDisabled?: boolean;
  /** Tooltip for the disabled seek steps. */
  seekDisabledReason?: string;
  /** Mini-dock sizing: same touch targets, tighter type. */
  compact?: boolean;
}

export function TransportButtons(props: TransportButtonsProps): React.JSX.Element {
  const {
    onPrevious,
    onNext,
    onSeek,
    playing,
    onTogglePlay,
    repeatSlot = null,
    shuffleSlot = null,
    nextDisabled = false,
    nextDisabledReason = '',
    seekDisabled = false,
    seekDisabledReason = '',
    compact = false,
  } = props;
  const style: React.CSSProperties = {
    minHeight: 'var(--target-min)',
    ...(compact ? { fontSize: '0.9em' } : {}),
  };
  return (
    <>
      <button
        type="button"
        aria-label={TRANSPORT_LABELS.previous}
        title="Previous track (P)"
        onClick={onPrevious}
        style={style}
      >
        ⏮
      </button>
      <button
        type="button"
        aria-label={TRANSPORT_LABELS.back}
        title={seekDisabled ? seekDisabledReason : 'Back 10 seconds'}
        onClick={() => onSeek(-TRANSPORT_SEEK_SECONDS)}
        disabled={seekDisabled}
        style={style}
      >
        ⟲10
      </button>
      <button
        type="button"
        aria-label={playing ? 'Pause' : 'Play'}
        title={playing ? 'Pause' : 'Play'}
        onClick={onTogglePlay}
        style={style}
      >
        {playing ? '⏸' : '▶'}
      </button>
      <button
        type="button"
        aria-label={TRANSPORT_LABELS.forward}
        title={seekDisabled ? seekDisabledReason : 'Forward 10 seconds'}
        onClick={() => onSeek(TRANSPORT_SEEK_SECONDS)}
        disabled={seekDisabled}
        style={style}
      >
        10⟳
      </button>
      <button
        type="button"
        aria-label={TRANSPORT_LABELS.next}
        title={nextDisabled ? nextDisabledReason : 'Next track (N)'}
        onClick={onNext}
        disabled={nextDisabled}
        style={style}
      >
        ⏭
      </button>
      {repeatSlot}
      {shuffleSlot}
    </>
  );
}
