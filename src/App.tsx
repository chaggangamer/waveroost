import { useEffect, useRef, useState } from 'react';
import { branding } from '../config/branding';
import {
  getDbStatus,
  getAppInfo,
  isTauri,
  type AppInfo,
} from './bridge';
import { audioErrorShouldRefresh } from './views/audioBanner';
import { PlaybackProvider, usePlayback } from './playback/PlaybackProvider';
import { ActiveSourceProvider } from './playback/ActiveSource';
import { NowPlayingPanel } from './views/NowPlayingPanel';
import { VideoDockProvider, useVideoDock } from './views/VideoDock';
import { MiniPlayer } from './views/MiniPlayer';
import { QueueDrawer } from './views/QueueDrawer';
import { LibraryPanel } from './views/LibraryPanel';
import { PlaylistsPanel } from './views/PlaylistsPanel';
import { DiscoverPanel } from './views/DiscoverPanel';
import { LinksPanel } from './views/LinksPanel';
import { VideoPanel, type VideoSelection } from './views/VideoPanel';
import { GlobalShortcuts } from './views/GlobalShortcuts';
import { TrayBridge } from './playback/TrayBridge';

type Phase =
  | { kind: 'loading' }
  | { kind: 'browser-mode' }
  | { kind: 'safe-mode' | 'bridge-error'; message: string }
  | { kind: 'ready' };

type View = 'now-playing' | 'library' | 'playlists' | 'links' | 'discover' | 'video';

const NAV_ITEMS: { view: View; label: string; glyph: string }[] = [
  { view: 'now-playing', label: 'Now Playing', glyph: '♪' },
  { view: 'library', label: 'Library', glyph: '▤' },
  { view: 'playlists', label: 'Playlists', glyph: '☰' },
  { view: 'discover', label: 'Discover', glyph: '✦' },
  { view: 'links', label: 'Links', glyph: '↗' },
  { view: 'video', label: 'Video', glyph: '▶' },
];

/**
 * Top-level routing by startup state:
 *   safe-mode (ER-4) → read-only banner, no destructive actions
 *   otherwise → the app shell, IMMEDIATELY. No mandatory onboarding
 *   gate — adding music folders, individual files, drag-and-drop and
 *   YouTube links all happen inside the shell itself.
 */
export function App() {
  const [phase, setPhase] = useState<Phase>({ kind: 'loading' });
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [view, setView] = useState<View>('library');
  // The saved link chosen for the Video panel; the player itself lives in
  // the persistent dock below and survives switching views (docked mini
  // player). Closing it — panel or dock — tears the player down.
  const [video, setVideo] = useState<VideoSelection | null>(null);
  const [queueOpen, setQueueOpen] = useState(false);
  const [localError, setLocalError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        const appInfo = await getAppInfo();
        if (cancelled) return;
        setInfo(appInfo);
        const status = await getDbStatus();
        if (cancelled) return;
        if (status.safe_mode) {
          setPhase({ kind: 'safe-mode', message: status.message ?? 'database unavailable' });
          return;
        }
        setPhase({ kind: 'ready' });
      } catch (err) {
        if (cancelled) return;
        const message = err instanceof Error ? err.message : String(err);
        // Browser mode (plain `vite` dev without the shell): the full
        // surface renders and every panel degrades to its own empty/error
        // state — layout stays inspectable without the backend.
        if (!isTauri()) {
          setPhase({ kind: 'browser-mode' });
        } else {
          setPhase({ kind: 'bridge-error', message });
        }
        if (message.length > 0) setLocalError(message);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  if (phase.kind === 'loading') {
    return (
      <main style={{ padding: 'var(--space-4)' }}>
        <h1>{branding.productName}</h1>
        <p data-testid="bridge-status">connecting to backend…</p>
      </main>
    );
  }

  if (phase.kind === 'safe-mode' || phase.kind === 'bridge-error') {
    return (
      <main style={{ padding: 'var(--space-4)' }}>
        <h1>{branding.productName}</h1>
        <div role="alert" data-testid={phase.kind === 'safe-mode' ? 'safe-mode' : 'bridge-status'}>
          <p>
            <strong>
              {phase.kind === 'safe-mode' ? 'Library database needs attention.' : 'Bridge error.'}
            </strong>{' '}
            {phase.message}
          </p>
          {phase.kind === 'safe-mode' ? (
            <p>Your files are untouched. The app stays in read-only mode.</p>
          ) : null}
        </div>
      </main>
    );
  }

  // ready and browser-mode both render the full shell. In browser mode the
  // startup failure is surfaced without blocking layout inspection.
  return (
    <PlaybackProvider>
      <TrayBridge />
      <VideoDockProvider onClosed={() => setVideo(null)} onExpand={() => setView('video')} queueDrawerOpen={queueOpen}>
      <ActiveSourceProvider>
      {phase.kind === 'browser-mode' ? (
        <p data-testid="bridge-status" role="alert" className="browser-mode-banner">
          browser mode — backend not available{localError !== null ? `: ${localError}` : ''}
        </p>
      ) : null}
      <div className="shell">
        <nav className="sidebar" aria-label="Primary">
          <span className="brand">
            <img className="brand-logo" src={branding.logo} alt="" width={24} height={24} />
            <span className="brand-name">{branding.productName}</span>
          </span>
          {NAV_ITEMS.map((item) => (
            <button
              key={item.view}
              type="button"
              className={`nav-item${view === item.view ? ' nav-item-active' : ''}`}
              aria-label={item.label}
              aria-current={view === item.view ? 'page' : undefined}
              onClick={() => setView(item.view)}
            >
              <span aria-hidden="true" className="nav-glyph">
                {item.glyph}
              </span>
              <span className="nav-label">{item.label}</span>
            </button>
          ))}
        </nav>
        <main className="content" data-testid="ready">
          {/* Playback degraded, library fully usable:
              the banner now lives inside the provider and CLEARS itself when
              the engine leaves its Error state (recovery succeeded). */}
          <AudioBanner />
          {view === 'now-playing' ? <NowPlayingPanel onExpandVideo={() => setView('video')} /> : null}
          {view === 'library' ? <LibraryPanel /> : null}
          {view === 'playlists' ? <PlaylistsPanel onOpenVideo={() => setView('video')} /> : null}
          {view === 'discover' ? <DiscoverPanel /> : null}
          {view === 'links' ? (
            <LinksPlay
              onPlayHere={(link) => {
                setVideo({ linkId: link.id, title: link.title });
                setView('video');
              }}
              onOpened={() => setView('video')}
            />
          ) : null}
          {view === 'video' ? <VideoPanel selection={video} onClose={() => setVideo(null)} /> : null}
          {info !== null ? <p className="backend-version">backend v{info.version}</p> : null}
        </main>
        <QueueDrawer open={queueOpen} onClose={() => setQueueOpen(false)} />
        <MiniPlayer
          onExpand={() => setView('now-playing')}
          onToggleQueue={() => setQueueOpen((open) => !open)}
          queueOpen={queueOpen}
        />
        {/* Local transport keys stay off the Video view so Space and the
            arrows cannot start local playback behind a video. */}
        <GlobalShortcuts enabled={view !== 'video'} />
      </div>
      </ActiveSourceProvider>
      </VideoDockProvider>
    </PlaybackProvider>
  );
}

/**
 * The audio banner lives INSIDE the provider and re-fetches the db
 * status when the engine LEAVES its Error state — a successful "Rebuild
 * audio output" publishes a fresh snapshot, and the banner clears. The old
 * shape fetched once at mount and stayed forever even after recovery. The
 * startup fetch stays in App (safe-mode gating needs it before the provider
 * exists); this component owns only the runtime refresh.
 */
function AudioBanner() {
  const { status } = usePlayback();
  const [audioError, setAudioError] = useState<string | null>(null);
  const prevEngineState = useRef<string | null>(null);

  const refetch = (): void => {
    if (!isTauri()) return;
    getDbStatus()
      .then((status) => setAudioError(status.audio_output_error ?? null))
      .catch(() => undefined); // a failed poll keeps the current banner
  };

  // Initial fetch (mount) — replaces App's old one-shot at ready-time.
  useEffect(() => {
    refetch();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Refresh when the engine transitions out of Error (recovery succeeded).
  useEffect(() => {
    const next = status?.state ?? null;
    if (audioErrorShouldRefresh(prevEngineState.current, next)) {
      refetch();
    }
    prevEngineState.current = next;
  }, [status?.state]);

  if (audioError === null) return null;
  return (
    <p role="status" data-testid="audio-unavailable" className="audio-unavailable-banner">
      Playback unavailable: {audioError}. Your library still works — connect an
      audio output device, then use “Rebuild audio output” on the Now Playing view.
    </p>
  );
}

/** The Links view with play-context capture (Part 1B). Lives INSIDE
 *  <VideoDockProvider>: it calls useVideoDock(), which throws outside the
 *  provider — App itself must never call it (startup crash regression). */
function LinksPlay(props: {
  onPlayHere: (link: { id: number; title: string }) => void;
  onOpened: () => void;
}): React.JSX.Element {
  const dock = useVideoDock();
  return (
    <LinksPanel
      onPlayHere={props.onPlayHere}
      onPlayHereAll={(links, index) => {
        // Play-context capture: the whole visible list in its current
        // order, starting at the clicked row. The dock drops blank video
        // ids itself; playback starts even when some rows are unplayable.
        dock.playList(
          links.map((link) => ({
            linkId: link.id,
            videoId: link.video_id,
            title: link.title,
          })),
          index,
        );
        props.onOpened();
      }}
    />
  );
}
