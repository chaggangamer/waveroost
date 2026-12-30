import { useEffect, useMemo, useState } from 'react';
import { branding } from '../../config/branding';
import { isTauri, libraryTrackDetails, playerOutputOptions, playerSelectOutput, type OutputOptions, type QueueItemDto } from '../bridge';
import { artworkUrlFor } from './artworkUrl';
import { LyricsPanel } from './LyricsPanel';
import { stageGradient, stageSeed } from '../playback/artworkGradient';
import { formatMs } from '../playback/format';
import { engineErrorFrom, isRebuildableOutputError } from './audioBanner';
import { usePlayback } from '../playback/PlaybackProvider';
import { useActiveSource, type ActiveSourceState } from '../playback/ActiveSource';
import { useVideoDock } from './VideoDock';
import { nextDisabledReason, nextEnabled } from './queueDecisions';

/**
 * Batch A — the Now Playing experience: large artwork, artwork-reactive
 * stage, full transport, accurate progress, shuffle/repeat, loading/empty/
 * error states, global keyboard shortcuts. Every control drives the real
 * engine through the shared playback context (no fake surfaces).
 */

/**
 * Inline SVG music-note placeholder: the previous data:image/svg
 * URL is refused by the CSP img-src allow-list (no `data:` entry) in
 * production builds, so the placeholder never rendered there. An inline
 * element needs no CSP change at all — the strict allow-list stays as-is.
 */
function PlaceholderArt({ size }: { size: number }) {
  // P1.6: nothing playing / no artwork shows the Waveroost logo (the
  // bundled logo-mark; Vite inlines it as a data URI and the CSP allows
  // data: — see the F2 production-build fix).
  return (
    <img
      src={branding.logo}
      width={size}
      height={size}
      aria-hidden="true"
      alt=""
      draggable={false}
    />
  );
}

export function NowPlayingPanel({ onExpandVideo }: { onExpandVideo?: () => void } = {}) {
  const active = useActiveSource();
  const { status, queue, loading, actionError, actions, pendingVolume, pendingSeek } =
    usePlayback();
  const [artFailed, setArtFailed] = useState(false);

  // F2: when the active source is a video (YouTube dock or the user's own
  // clip), Now Playing renders the unified video block — title,
  // seek/progress, play/pause, prev/next and loop for THAT source (see
  // VideoNowPlaying below). No thumbnails, no new image origins (an inline
  // glyph icon is used).
  const isVideo = active.kind === 'youtube' || active.kind === 'own-video';

  const current: QueueItemDto | null =
    queue?.items.find((item) => item.is_current) ?? null;
  const art = artworkUrlFor(current);
  const gradient = useMemo(
    () =>
      stageGradient(
        stageSeed(
          current?.album_art ?? null,
          current?.album ?? current?.title ?? status?.track ?? null,
        ),
      ),
    [current?.album_art, current?.album, current?.title, status?.track],
  );

  // Reset the broken-artwork fallback whenever the artwork changes.
  useEffect(() => {
    setArtFailed(false);
  }, [art]);

  // Attribution line (ADR 003 §7): shown when the current track came from
  // a catalog download. The Library track-details view is the authoritative,
  // error-surfacing surface; here a failed fetch simply clears the line.
  // While a video source is showing the audio track's attribution is not on
  // screen, so the fetch is skipped and re-run when audio becomes active.
  const attributionTrackId = current?.track_id ?? null;
  const [attribution, setAttribution] = useState<string | null>(null);
  useEffect(() => {
    let cancelled = false;
    setAttribution(null);
    if (isVideo || attributionTrackId === null) return;
    libraryTrackDetails(attributionTrackId)
      .then((details) => {
        if (!cancelled) setAttribution(details.attribution);
      })
      .catch(() => {
        if (!cancelled) setAttribution(null);
      });
    return () => {
      cancelled = true;
    };
  }, [attributionTrackId, isVideo]);

  // F2 video block. It must stay BELOW every hook above: it used to
  // early-return before the audio branch's useMemo/useState/useEffect, so
  // every audio<->video switch changed the hook count and React threw
  // "Rendered fewer hooks than expected" (NowPlayingPanel.test.tsx).
  if (isVideo) {
    return <VideoNowPlaying active={active} onExpandVideo={onExpandVideo} />;
  }

  const playing = status?.state === 'Playing';
  const hasTrack = current !== null || (status?.track ?? null) !== null;
  const duration = status?.duration_ms ?? 0;
  // Optimistic slider values (audit item 6): while a drag debounces, render
  // the pending value so the control tracks the pointer.
  const position = pendingSeek ?? status?.position_ms ?? 0;
  const volume = pendingVolume ?? status?.volume ?? 1;
  const engineError = engineErrorFrom(status);
  // Output-worded errors are rebuildable (device_recovery_decision parity).
  const outputError = isRebuildableOutputError(engineError);

  // NOTE: keyboard shortcuts are app-wide now (App.tsx GlobalShortcuts) —
  // they must work on every view and even when a button has focus (audit
  // item 11), so this view no longer owns a keydown listener.

  if (loading) {
    return (
      <section
        className="now-playing now-playing-loading"
        aria-label="Now playing"
        data-testid="now-playing"
      >
        <div className="now-art now-art-loading" aria-hidden="true" />
        <p role="status">connecting to the audio engine…</p>
      </section>
    );
  }

  if (!hasTrack) {
    return (
      <section
        className="now-playing now-playing-empty"
        aria-label="Now playing"
        data-testid="now-playing"
      >
        <div className="now-art now-art-empty" aria-hidden="true">
          <PlaceholderArt size={72} />
        </div>
        <h2 className="now-title">Nothing playing</h2>
        <p className="now-empty-hint">
          Play something from your library, playlist, or open an audio file.
        </p>
        <button type="button" className="np-primary" onClick={actions.chooseAndLoad}>
          Open audio file…
        </button>
        <OutputSelector />
        {/* The engine error block must exist in the EMPTY state too —
            with no audio device and nothing queued, the "Rebuild audio
            output" button was otherwise unreachable, while the audio banner
            told the user to use it. */}
        {engineError !== null ? (
          <div role="alert" className="np-error-block" data-testid="player-error">
            <p>{engineError}</p>
            {outputError ? (
              <button type="button" onClick={actions.recoverOutput}>
                Rebuild audio output
              </button>
            ) : null}
          </div>
        ) : null}
        {actionError !== null ? <p role="alert" className="np-error">{actionError}</p> : null}
      </section>
    );
  }

  return (
    <>
      <section
      className="now-playing"
      aria-label="Now playing"
      data-testid="now-playing"
      style={{ background: `linear-gradient(160deg, ${gradient.from}, ${gradient.to})` }}
    >
      <div className="now-stage">
        <div className={`now-art${art === null || artFailed ? ' now-art-placeholder' : ''}`}>
          {art !== null && !artFailed ? (
            <img
              src={art}
              alt={current?.album ? `Album artwork: ${current.album}` : 'Album artwork'}
              onError={() => setArtFailed(true)}
            />
          ) : (
            <PlaceholderArt size={96} />
          )}
        </div>
        <div className="now-meta">
          <p className="now-album">{current?.album ?? 'Unknown album'}</p>
          <h2 className="now-title">{current?.title ?? status?.track ?? 'Unknown title'}</h2>
          <p className="now-artists">{current?.artists || 'Unknown artist'}</p>
          {attribution !== null ? (
            <p
              className="now-attribution"
              data-testid="now-attribution"
              style={{ color: 'var(--fg-muted)' }}
            >
              {attribution}
            </p>
          ) : null}
          <OutputSelector />

          {engineError !== null ? (
            <div role="alert" className="np-error-block" data-testid="player-error">
              <p>{engineError}</p>
              {outputError ? (
                <button type="button" onClick={actions.recoverOutput}>
                  Rebuild audio output
                </button>
              ) : null}
            </div>
          ) : null}
          {actionError !== null ? <p role="alert" className="np-error">{actionError}</p> : null}

          <div className="np-progress">
            <span className="np-time">{formatMs(position)}</span>
            <input
              type="range"
              className="np-seek"
              min={0}
              max={Math.max(duration, 1)}
              value={Math.min(position, Math.max(duration, 1))}
              onChange={(event) => actions.seek(Number(event.target.value))}
              aria-label="Seek position"
              aria-valuetext={`${formatMs(position)} of ${formatMs(duration)}`}
              disabled={duration === 0}
            />
            <span className="np-time">{formatMs(duration)}</span>
          </div>

          <div className="np-controls" role="group" aria-label="Playback controls">
            <button
              type="button"
              className="np-side"
              aria-pressed={queue?.shuffle ?? false}
              aria-label={`Shuffle ${queue?.shuffle ? 'on' : 'off'}`}
              title={`Shuffle ${queue?.shuffle ? 'on' : 'off'}`}
              onClick={() => actions.setShuffle(!(queue?.shuffle ?? false))}
            >
              ⇄<span className="np-state">{queue?.shuffle ? ' on' : ' off'}</span>
            </button>
            <button
              type="button"
              className="np-side"
              aria-label="Previous track"
              title="Previous track"
              onClick={actions.previous}
            >
              ⏮
            </button>
            <button
              type="button"
              className="np-play"
              aria-label={playing ? 'Pause' : 'Play'}
              title={playing ? 'Pause' : 'Play'}
              onClick={actions.togglePlay}
            >
              {playing ? '⏸' : '▶'}
            </button>
            <button
              type="button"
              className="np-side"
              aria-label="Next track"
              title="Next track"
              onClick={actions.next}
            >
              ⏭
            </button>
            <button
              type="button"
              className="np-side"
              aria-label={`Repeat ${queue?.repeat ?? 'off'}`}
              title={`Repeat ${queue?.repeat ?? 'off'}`}
              onClick={actions.cycleRepeat}
            >
              ↻<span className="np-state"> {queue?.repeat ?? 'off'}</span>
            </button>
          </div>

          <div className="np-volume">
            <span aria-hidden="true">🔈</span>
            <input
              type="range"
              className="np-volume-slider"
              min={0}
              max={100}
              value={Math.round(volume * 100)}
              onChange={(event) => actions.setVolume(Number(event.target.value) / 100)}
              aria-label="Volume percent"
            />
            <span className="np-time" aria-hidden="true">
              {Math.round(volume * 100)}%
            </span>
          </div>
        </div>
      </div>
    </section>
      <LyricsPanel />
    </>
  );
}

/**
 * F2: the unified video block for a YouTube-dock or own-clip active
 * source. Extracted from NowPlayingPanel so the audio path's hooks keep a
 * stable order — this renders only from the active-source state.
 */
function VideoNowPlaying({
  active,
  onExpandVideo,
}: {
  active: ActiveSourceState;
  /** Optional: switches the app to the Video view (App wires it). */
  onExpandVideo?: () => void;
}) {
  const duration = Math.round(active.durationMs / 1000);
  const position = Math.round(active.positionMs / 1000);
  const kindLabel = active.kind === 'youtube' ? 'YouTube' : 'Own video';
  // Full transport everywhere: the dock context supplies the queue state
  // that decides whether Next is greyed (end of list / nothing queued).
  // Own-video clips are not in any queue, so their Next stays disabled.
  const dock = useVideoDock();
  const isYoutube = active.kind === 'youtube';
  const nextDisabled = isYoutube
    ? !nextEnabled(dock.loop, dock.queue.length, dock.queueIndex, dock.shuffle)
    : true;
  const nextReason = isYoutube
    ? nextDisabledReason(dock.loop, dock.queue.length, dock.queueIndex)
    : 'Nothing next. Start from a list to use Next';
  // Expand (P3): the real player lives in the dock/Video view — there is
  // never a second iframe here (ADR-004). The button is a pointer, not a
  // fake square; standalone renders (tests) just show the collapsed card.
  const [expanded, setExpanded] = useState(false);
  return (
    <section
      className="now-playing"
      aria-label="Now playing"
      data-testid="now-playing-video"
      style={{ background: 'linear-gradient(160deg, #1d1d2b, #101018)' }}
    >
      <div className="now-stage">
        {expanded ? (
          <button
            type="button"
            data-testid="now-video-expanded"
            onClick={() => setExpanded(false)}
            style={{
              display: 'grid',
              placeItems: 'center',
              gap: 'var(--space-2)',
              minHeight: 96,
              flex: '0 0 auto',
              width: 160,
              background: 'none',
              border: '1px solid var(--border-subtle)',
              borderRadius: 8,
              color: 'inherit',
              cursor: 'pointer',
              padding: 'var(--space-2)',
            }}
          >
            <span aria-hidden="true" style={{ fontSize: 28 }}>▶</span>
            <span>The video plays in the dock — click to collapse this note</span>
          </button>
        ) : (
          <button
            type="button"
            data-testid="now-video-expand"
            onClick={() => {
              setExpanded(true);
              onExpandVideo?.();
            }}
            aria-label="Show the video: open the Video view"
            style={{
              display: 'grid',
              placeItems: 'center',
              minHeight: 96,
              flex: '0 0 auto',
              width: 160,
              background: 'rgba(255,255,255,0.06)',
              border: '1px solid var(--border-subtle)',
              borderRadius: 8,
              color: 'inherit',
              cursor: 'pointer',
              padding: 'var(--space-2)',
            }}
          >
            <span aria-hidden="true" style={{ fontSize: 28 }}>▶</span>
            <span>Show the video</span>
          </button>
        )}
        <div className="now-meta">
          <p className="now-album">{kindLabel}</p>
          <h2 className="now-title" data-testid="now-playing-video-title">
            {active.title}
          </h2>
          <div className="np-progress">
            <span className="np-time">{position}s</span>
            <input
              type="range"
              className="np-seek"
              min={0}
              max={Math.max(duration, 1)}
              value={Math.min(position, Math.max(duration, 1))}
              onChange={(event) => active.actions.seek(Number(event.target.value), 'sec')}
              aria-label="Seek position"
              aria-valuetext={`${position} of ${duration} seconds`}
              disabled={duration === 0}
            />
            <span className="np-time">{duration}s</span>
          </div>
          <div className="np-controls" role="group" aria-label="Playback controls">
            {/* Full transport everywhere: prev/next ALWAYS render. For the
                YouTube dock both drive the dock queue (Previous restarts on
                the first item); an own clip has no queue, so its Next is
                greyed with the start-from-a-list tooltip. The ±10 s steps
                sit between them, exactly like the dock row. */}
            {active.actions.previous !== null ? (
              <button
                type="button"
                className="np-side"
                aria-label="Previous track"
                title="Previous track (P)"
                onClick={active.actions.previous}
              >
                ⏮
              </button>
            ) : null}
            <button
              type="button"
              className="np-side"
              aria-label="Back 10 seconds"
              title="Back 10 seconds"
              onClick={() => active.actions.seek(-10, 'sec')}
            >
              ⟲10
            </button>
            <button
              type="button"
              className="np-play"
              aria-label={active.playing ? 'Pause' : 'Play'}
              onClick={active.actions.togglePlay}
            >
              {active.playing ? '⏸' : '▶'}
            </button>
            <button
              type="button"
              className="np-side"
              aria-label="Forward 10 seconds"
              title="Forward 10 seconds"
              onClick={() => active.actions.seek(10, 'sec')}
            >
              10⟳
            </button>
            <button
              type="button"
              className="np-side"
              aria-label="Next track"
              title={nextDisabled ? nextReason : 'Next track (N)'}
              onClick={active.actions.next ?? undefined}
              disabled={nextDisabled || active.actions.next === null}
            >
              ⏭
            </button>
            {active.loop !== null ? (
              <button
                type="button"
                className="np-side"
                aria-label={active.loop.label}
                onClick={active.loop.cycle}
              >
                ↻<span className="np-state"> {active.loop.label.replace('Loop: ', '').replace('Repeat ', '')}</span>
              </button>
            ) : null}
          </div>
        </div>
      </div>
    </section>
  );
}

function OutputSelector() {
  const [options, setOptions] = useState<OutputOptions | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (!isTauri()) return null;

  async function changeOutput(device: string | null): Promise<void> {
    setBusy(true);
    setError(null);
    try {
      await playerSelectOutput(device);
      setOptions(await playerOutputOptions());
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  function refresh(): void {
    setError(null);
    playerOutputOptions().then(setOptions).catch((err: unknown) => {
      setError(err instanceof Error ? err.message : String(err));
    });
  }

  return (
    <details className="audio-output-options" onToggle={(event) => { if (event.currentTarget.open) refresh(); }}>
      <summary>Audio output</summary>
      {options !== null ? (
        <select aria-label="Audio output device" value={options.selected ?? ''} disabled={busy}
          onChange={(event) => { void changeOutput(event.target.value || null); }}>
          <option value="">System default</option>
          {options.selected !== null && !options.devices.some((device) => device.id === options.selected) ? (
            <option value={options.selected}>Preferred device unavailable</option>
          ) : null}
          {options.devices.map((device) => <option value={device.id} key={device.id}>{device.name}</option>)}
        </select>
      ) : null}
      <button type="button" disabled={busy} onClick={refresh}>Refresh devices</button>
      {error !== null ? <p role="alert">{error}</p> : null}
    </details>
  );
}
