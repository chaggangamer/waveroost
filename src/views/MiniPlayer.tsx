import { artworkUrlFor } from './artworkUrl';
import { branding } from '../../config/branding';
import { formatMs } from '../playback/format';
import { usePlayback } from '../playback/PlaybackProvider';
import { useActiveSource, type ActiveSourceState } from '../playback/ActiveSource';

/**
 * Batch B — the persistent mini-player bar. Always mounted under the app
 * shell; renders the UNIFIED active source (F2): local audio, the
 * YouTube dock, or the user's own video clip — title, play/pause,
 * prev/next, progress and loop for whichever most recently started.
 */

interface MiniPlayerProps {
  /** Switch the main view to the full Now Playing experience. */
  onExpand(): void;
  /** Toggle the queue drawer. */
  onToggleQueue(): void;
  /** Whether the queue drawer is currently open (aria-pressed). */
  queueOpen: boolean;
}

function formatSeconds(sec: number): string {
  const whole = Math.max(0, Math.floor(sec));
  return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, '0')}`;
}

/** The unified controls row: prev, play/pause, next, loop — the full
 *  transport (prev/next always render for the YouTube dock; the dock's
 *  guards make a no-queue Previous restart and an end-of-list Next a
 *  UI-level no-op). */
function UnifiedControls({ source }: { source: ActiveSourceState }) {
  return (
    <div className="mini-controls" role="group" aria-label="Playback controls">
      {source.actions.previous !== null ? (
        <button
          type="button"
          aria-label="Previous track"
          title="Previous track (P)"
          onClick={source.actions.previous}
        >
          ⏮
        </button>
      ) : null}
      <button
        type="button"
        className="mini-play"
        aria-label={source.playing ? 'Pause' : 'Play'}
        onClick={source.actions.togglePlay}
      >
        {source.playing ? '⏸' : '▶'}
      </button>
      {source.actions.next !== null ? (
        <button
          type="button"
          aria-label="Next track"
          title="Next track (N)"
          onClick={source.actions.next}
        >
          ⏭
        </button>
      ) : null}
      {source.loop !== null ? (
        <button
          type="button"
          aria-label={source.loop.label}
          title={source.loop.label}
          onClick={source.loop.cycle}
        >
          ↻
        </button>
      ) : null}
    </div>
  );
}

export function MiniPlayer({ onExpand, onToggleQueue, queueOpen }: MiniPlayerProps) {
  const { status, queue, actions } = usePlayback();
  const active = useActiveSource();

  const current = queue?.items.find((item) => item.is_current) ?? null;
  const audioPlaying = status?.state === 'Playing';
  const art = artworkUrlFor(current);

  const isAudio = active.kind === 'audio' || active.kind === 'none';
  const title = active.title;
  const duration = active.durationMs;
  const position = active.positionMs;
  const progress = duration > 0 ? Math.min(100, (position / duration) * 100) : 0;
  const timeText =
    active.kind === 'youtube' || active.kind === 'own-video'
      ? `${formatSeconds(position / 1000)} / ${formatSeconds(duration / 1000)}`
      : `${formatMs(position)} / ${formatMs(duration)}`;

  return (
    <aside className="mini-player" aria-label="Mini player" data-testid="mini-player">
      <button
        type="button"
        className="mini-expand"
        aria-label="Open Now Playing"
        title="Open Now Playing"
        onClick={onExpand}
      >
        {isAudio && art !== null ? (
          <img src={art} alt="" width={44} height={44} />
        ) : (
          <span className="mini-art-fallback" aria-hidden="true">
            {/* P1.6: no artwork / nothing playing shows the Waveroost
                logo (bundled logo-mark, inlined as a data URI). */}
            <img src={branding.logo} alt="" width={24} height={24} draggable={false} />
          </span>
        )}
        <span className="mini-meta">
          <span className="mini-title">{title}</span>
          <span className="mini-artists">
            {isAudio
              ? (current?.artists ?? '') || '\u00a0'
              : active.kind === 'youtube'
                ? 'YouTube'
                : 'Own video'}
          </span>
        </span>
      </button>
      <div className="mini-progress" aria-hidden="true">
        <div className="mini-progress-fill" style={{ width: `${progress}%` }} />
      </div>
      <span className="mini-time">{timeText}</span>
      {isAudio ? (
        <div className="mini-controls" role="group" aria-label="Playback controls">
          <button type="button" aria-label="Previous track" onClick={actions.previous}>
            ⏮
          </button>
          <button
            type="button"
            className="mini-play"
            aria-label={audioPlaying ? 'Pause' : 'Play'}
            onClick={actions.togglePlay}
          >
            {audioPlaying ? '⏸' : '▶'}
          </button>
          <button type="button" aria-label="Next track" onClick={actions.next}>
            ⏭
          </button>
        </div>
      ) : (
        <UnifiedControls source={active} />
      )}
      {isAudio ? (
        <button
          type="button"
          className="mini-queue"
          aria-label="Toggle queue drawer"
          aria-pressed={queueOpen}
          title="Queue"
          onClick={onToggleQueue}
        >
          ☰
        </button>
      ) : null}
    </aside>
  );
}
