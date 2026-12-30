import { useCallback, useEffect, useRef, useState } from 'react';
import { linkOpenExternal, openYoutubePlaylist } from '../bridge';
import { formatTime } from './videoControls';
import {
  SEEK_STEP_SECONDS,
  VOLUME_STEP,
  videoShortcutAction,
} from './videoShortcuts';
import { isTextEntryOrSliderTarget } from './shortcutGuard';
import { useVideoDock, RepeatMenu, type VideoSelection } from './VideoDock';
import { VideoPlaylists } from './VideoPlaylists';
import { VideoFiles } from './VideoFiles';
import { videoTabStore, type VideoTab } from './videoTabs';

export type { VideoSelection } from './VideoDock';

/**
 * The Video view (ADR 004): the slot the persistent dock player covers in
 * full layout, the panel's own controls (always BELOW the player, never
 * over it), and the dock/close actions.
 *
 * The player itself lives in `VideoDockProvider` and survives navigation:
 * leaving this view docks the player into a corner (still visible, never
 * below 200x200); closing it — here or on the dock — destroys the player,
 * so nothing plays in the background. The app never extracts, downloads
 * or proxies media, and the video is not part of the library, the queue
 * or the local-audio engine. Local playback and the video pause each
 * other through the shared gate, so the two are never audible at once.
 */

function messageOf(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export function VideoPanel({
  selection,
  onClose,
}: {
  selection: VideoSelection | null;
  onClose: () => void;
}) {
  const dock = useVideoDock();
  const [openFailed, setOpenFailed] = useState<string | null>(null);
  // F1: the lower-section tab, remembered per app session.
  const [tabName, setTabName] = useState<VideoTab>(() => videoTabStore.load());

  // The dock positions itself exactly over this slot in full layout.
  const registerSlot = useCallback(
    (node: HTMLDivElement | null) => dock.registerSlot(node),
    [dock.registerSlot],
  );

  // The App's selection prop is the user's explicit "play here" request:
  // play it when it changes. A remount replays the same link, which the
  // dock's same-link check turns into a no-op for the queue. The panel
  // otherwise reads the CURRENT selection from the dock (which follows
  // queue entries after skip/auto-advance).
  const playedSelection = useRef<VideoSelection | null>(null);
  useEffect(() => {
    if (selection === null) return;
    if (playedSelection.current?.linkId === selection.linkId) return;
    playedSelection.current = selection;
    dock.play(selection);
  }, [selection, dock.play]);

  const current = dock.selection ?? selection;

  // Video-panel keyboard shortcuts (V5): the input/slider guard runs
  // FIRST, so a focused control keeps its native keys.
  useEffect(() => {
    const handler = (event: KeyboardEvent): void => {
      if (isTextEntryOrSliderTarget(event.target)) return;
      const action = videoShortcutAction(event.key, true);
      if (action === null) return;
      event.preventDefault();
      switch (action) {
        case 'toggle-play':
          dock.togglePlay();
          break;
        case 'toggle-mute':
          dock.toggleMute();
          break;
        case 'cycle-loop':
          dock.cycleLoop();
          break;
        case 'seek-back':
          dock.seekToPosition(Math.max(0, dock.position - SEEK_STEP_SECONDS));
          break;
        case 'seek-forward':
          dock.seekToPosition(dock.position + SEEK_STEP_SECONDS);
          break;
        case 'volume-up':
          dock.changeVolume(dock.volume + VOLUME_STEP);
          break;
        case 'volume-down':
          dock.changeVolume(dock.volume - VOLUME_STEP);
          break;
      }
    };
    window.addEventListener('keydown', handler);
    return () => window.removeEventListener('keydown', handler);
  }, [dock]);

  function openOnYouTube(): void {
    if (current === null || current.linkId === null) return;
    setOpenFailed(null);
    linkOpenExternal(current.linkId).catch((err: unknown) =>
      setOpenFailed(messageOf(err)),
    );
  }

  const loading =
    current !== null &&
    !dock.ready &&
    dock.loadFailed === null &&
    dock.playerMessage === null;
  const controlsDisabled = !dock.ready || dock.playerMessage !== null;
  const fallback = (
    <button type="button" onClick={openOnYouTube} style={{ minHeight: 'var(--target-min)' }}>
      Open on YouTube
    </button>
  );

  return (
    <section aria-labelledby="video-heading" style={{ marginTop: 'var(--space-6)' }}>
            <h2 id="video-heading">Video</h2>
      <div style={{ display: 'grid', gap: 'var(--space-2)', maxWidth: 640 }}>
        {current === null ? (
          <p data-testid="video-empty" style={{ color: 'var(--fg-muted)' }}>
            Nothing selected. Choose a saved link on the Links page and press
            “Play here”.
          </p>
        ) : (
          <>
            <p data-testid="video-title" style={{ fontWeight: 600 }}>
              {current.title}
            </p>
            <p style={{ color: 'var(--fg-muted)' }}>
              Plays in YouTube's own player. Videos are not part of your
              library or queue.
            </p>

            {/* The player stays visible at 16:9 and never smaller than
                200 x 200 while it is on screen (sized in base.css). The
                dock's fixed container sits exactly over this slot. */}
            <div ref={registerSlot} className="video-frame-host" data-testid="video-frame" />

            {loading ? (
              <p role="status" data-testid="video-loading">
                Loading the YouTube player…
              </p>
            ) : null}

            {dock.loadFailed !== null ? (
              <div role="alert" data-testid="video-load-failed">
                <p style={{ color: 'var(--danger-text)' }}>{dock.loadFailed}</p>
                {fallback}
              </div>
            ) : null}

            {dock.playerMessage !== null ? (
              <div role="alert" data-testid="video-error" data-reported={dock.playerMessage.reported}>
                <p style={{ color: 'var(--danger-text)' }}>{dock.playerMessage.text}</p>
                <p style={{ color: 'var(--fg-muted)' }}>
                  YouTube reported {dock.playerMessage.reported}.
                </p>
                {fallback}
              </div>
            ) : null}

            <div
              role="group"
              aria-label="Video playback controls"
              style={{ display: 'flex', flexWrap: 'wrap', gap: 'var(--space-2)', alignItems: 'center' }}
            >
              <button
                type="button"
                disabled={controlsDisabled}
                aria-pressed={dock.playing}
                onClick={dock.togglePlay}
                style={{ minHeight: 'var(--target-min)' }}
              >
                {dock.playing ? 'Pause' : 'Play'}
              </button>
              <button
                type="button"
                disabled={controlsDisabled}
                aria-pressed={dock.muted}
                aria-label={dock.muted ? 'Unmute video' : 'Mute video'}
                onClick={dock.toggleMute}
                style={{ minHeight: 'var(--target-min)' }}
              >
                {dock.muted ? 'Unmute' : 'Mute'}
              </button>
              <span style={{ display: 'flex', alignItems: 'center', gap: 'var(--space-1)' }}>
                <span style={{ color: 'var(--fg-muted)' }}>Volume</span>
                <input
                  type="range"
                  min={0}
                  max={100}
                  step={1}
                  value={dock.volume}
                  disabled={controlsDisabled}
                  aria-label="Video volume"
                  onChange={(event) => dock.changeVolume(Number(event.target.value))}
                  style={{ width: 120 }}
                />
              </span>
              <RepeatMenu
                repeat={dock.loop}
                repeatsUsed={dock.repeatsUsed}
                onSelect={dock.setRepeat}
              />
              {dock.queue.length > 0 ? (
                <>
                  <button
                    type="button"
                    disabled={controlsDisabled}
                    aria-label="Previous video in the list"
                    onClick={dock.queuePrevious}
                    style={{ minHeight: 'var(--target-min)' }}
                  >
                    ⏮ Prev
                  </button>
                  <button
                    type="button"
                    disabled={controlsDisabled}
                    aria-label="Next video in the list"
                    onClick={dock.queueNext}
                    style={{ minHeight: 'var(--target-min)' }}
                  >
                    Next ⏭
                  </button>
                  {/* B4: hand the CURRENT queue to YouTube as a temporary
                      playlist (watch_videos). Independent of playback
                      state — opening a list needs no live player. */}
                  <button
                    type="button"
                    aria-label="Open playlist on YouTube"
                    onClick={() => {
                      void openYoutubePlaylist(
                        dock.queue.map((entry) => entry.videoId).filter((id) => id !== ''),
                      );
                    }}
                    style={{ minHeight: 'var(--target-min)' }}
                  >
                    Open playlist on YouTube
                  </button>
                  <button
                    type="button"
                    disabled={controlsDisabled}
                    aria-pressed={dock.shuffle}
                    aria-label={dock.shuffle ? 'Shuffle is on' : 'Shuffle is off'}
                    onClick={() => dock.setShuffle(!dock.shuffle)}
                    style={{ minHeight: 'var(--target-min)' }}
                  >
                    Shuffle
                  </button>
                </>
              ) : null}
              {dock.rates.length > 1 ? (
                <span style={{ display: 'flex', alignItems: 'center', gap: 'var(--space-1)' }}>
                  <span style={{ color: 'var(--fg-muted)' }}>Speed</span>
                  <select
                    value={dock.rate}
                    disabled={controlsDisabled}
                    aria-label="Playback speed"
                    onChange={(event) => dock.changeRate(Number(event.target.value))}
                    style={{ minHeight: 'var(--target-min)' }}
                  >
                    {dock.rates.map((choice) => (
                      <option key={choice} value={choice}>
                        {choice}x
                      </option>
                    ))}
                  </select>
                </span>
              ) : null}
            </div>
            <div style={{ display: 'flex', flexWrap: 'wrap', gap: 'var(--space-2)', alignItems: 'center' }}>
              <input
                type="range"
                min={0}
                max={dock.duration}
                step={1}
                value={dock.duration === 0 ? 0 : Math.min(dock.position, dock.duration)}
                disabled={controlsDisabled || dock.duration === 0}
                aria-label="Video position"
                onChange={(event) => dock.seekToPosition(Number(event.target.value))}
                style={{ flex: '1 1 240px', minWidth: 160 }}
              />
              <span data-testid="video-time" style={{ color: 'var(--fg-muted)' }}>
                {formatTime(dock.position)} / {formatTime(dock.duration)}
              </span>
            </div>
            <div style={{ display: 'flex', flexWrap: 'wrap', gap: 'var(--space-2)' }}>
                  <button
                type="button"
                onClick={() => dock.setMode(dock.isMini ? 'full' : 'mini')}
                style={{ minHeight: 'var(--target-min)' }}
              >
                {dock.isMini ? 'Expand player' : 'Dock player'}
              </button>
              <button
                type="button"
                onClick={() => {
                  dock.close();
                  onClose();
                }}
                style={{ minHeight: 'var(--target-min)' }}
              >
                Close player
              </button>
            </div>
            <span style={{ color: 'var(--fg-muted)' }}>
              These controls sit below the player and never cover it;
              fullscreen stays on the player itself. “Dock player” keeps the
              video visible in a corner while you use other views.
            </span>
          </>
        )}

        {/* F1: the lower sections are TABS next to the player — they
            render ALWAYS: a playlist can be created before any
            link is chosen. The player stays visible above whichever tab
            is active. */}
            <div role="tablist" aria-label="Video view sections" style={{ display: 'flex', gap: 'var(--space-2)' }}>
              {(
                [
                  ['player', 'Player'],
                  ['playlists', 'Playlists'],
                  ['files', 'Own videos'],
                ] as Array<[VideoTab, string]>
              ).map(([tab, label]) => (
                <button
                  key={tab}
                  type="button"
                  role="tab"
                  aria-selected={tabName === tab}
                  onClick={() => {
                    setTabName(tab);
                    videoTabStore.save(tab);
                  }}
                  style={{
                    minHeight: 'var(--target-min)',
                    fontWeight: tabName === tab ? 700 : 400,
                    borderBottom: tabName === tab ? '2px solid var(--border-focus, #888)' : 'none',
                  }}
                >
                  {label}
                </button>
              ))}
            </div>
            {tabName === 'player' ? <UpNext /> : null}
            {tabName === 'playlists' ? <VideoPlaylists /> : null}
            {tabName === 'files' ? <VideoFiles /> : null}

            {openFailed !== null ? (
              <p role="alert" style={{ color: 'var(--danger-text)' }}>
                {openFailed}
              </p>
            ) : null}
      </div>
    </section>
  );
}

/** F1: the active list's remaining entries, under the player — one click
 *  jumps straight to an entry. */
function UpNext() {
  const dock = useVideoDock();
  // Absolute queue indices travel with the rows: duplicates of the same
  // link need distinct keys, and a click must jump to the row's own
  // index (indexOf would always hit the first duplicate).
  const upcoming = dock.queue
    .map((entry, index) => ({ entry, index }))
    .slice(dock.queueIndex + 1);
  if (dock.queue.length === 0) {
    return (
      <p data-testid="up-next-empty" style={{ color: 'var(--fg-muted)' }}>
        No list queued — open the Playlists tab to queue one.
      </p>
    );
  }
  return (
    <div data-testid="up-next">
      <p style={{ color: 'var(--fg-muted)', marginBottom: 'var(--space-1)' }}>
        Up next ({dock.queueIndex + 1}/{dock.queue.length})
      </p>
      <ol style={{ margin: 0, paddingLeft: 'var(--space-5)', display: 'grid', gap: 'var(--space-1)' }}>
        {upcoming.map((row) => (
          <li key={row.index} style={{ display: 'flex', gap: 'var(--space-2)', alignItems: 'center' }}>
            <button
              type="button"
              onClick={() => dock.playQueueIndex(row.index)}
              style={{
                minHeight: 'var(--target-min)',
                background: 'none',
                border: 'none',
                cursor: 'pointer',
                color: 'inherit',
                padding: 0,
                textAlign: 'left',
                flex: '1 1 auto',
              }}
            >
              {row.entry.title}
            </button>
          </li>
        ))}
      </ol>
      {upcoming.length === 0 ? (
        <p style={{ color: 'var(--fg-muted)', margin: 0 }}>End of the list.</p>
      ) : null}
    </div>
  );
}
