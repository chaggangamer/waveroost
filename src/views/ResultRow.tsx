import { useState } from 'react';

/**
 * One catalog result row (Waveroost V2 slice B3): a pure presentational
 * grid row — text/tags on the left, ONE aligned action group on the
 * right. DiscoverPanel renders it today; Links/Library can adopt it by
 * passing their own fields and handlers. All layout lives in base.css
 * (.result-row*), so this component carries no inline layout styles.
 *
 * The action group is a single flex row ([Listen] [Download]
 * [Add to playlist v]) that only wraps below the 600px breakpoint
 * (pinned by a11yLayout.test.ts). While a download/preview runs, the
 * group is replaced by the per-card progress block so the row never
 * shows both at once.
 */

export interface ResultRowPlaylist {
  id: number;
  name: string;
}

export interface ResultRowProps {
  title: string;
  creator: string;
  license: string;
  provider: string;
  /** Full item URL; also the tooltip on the provider tag. */
  sourceUrl: string;
  /** Optional duration/size readout (e.g. "3.4 MB"); omitted when the
   *  catalog entry carries none. */
  meta?: string;
  /** idle = action group; busy = progress block; imported = "In library"
   *  badge plus the playlist menu (the file is local, no re-download). */
  state?: 'idle' | 'busy' | 'imported';
  /** Progress caption: phase text or "N% · received / total". */
  busyLabel?: string;
  busyPercent?: number;
  /** Per-card download/preview failure; calm copy, rendered under the row. */
  error?: string | null;
  errorArchiveUrl?: string;
  /** Test hook for the host panel's error assertions (e.g.
   *  "discover-download-error"); omitted when the host needs none. */
  errorTestId?: string;
  playlists?: ResultRowPlaylist[];
  /** Confirmation/hint for the last playlist action on this row. */
  playlistStatus?: string | null;
  onListen: () => void;
  onDownload: () => void;
  onAddToPlaylist?: (playlistId: number) => void;
  /** Fired when the playlist menu opens, so the host can (re)load the
   *  playlist list lazily instead of fetching for every row. */
  onOpenPlaylistMenu?: () => void;
  onCancelBusy?: () => void;
}

export function ResultRow({
  title,
  creator,
  license,
  provider,
  sourceUrl,
  meta,
  state = 'idle',
  busyLabel,
  busyPercent = 0,
  error,
  errorArchiveUrl,
  errorTestId,
  playlists = [],
  playlistStatus,
  onListen,
  onDownload,
  onAddToPlaylist,
  onOpenPlaylistMenu,
  onCancelBusy,
}: ResultRowProps) {
  // Menu state is local: opening one row's playlist list must not touch
  // any other row, and picking an entry closes it again.
  const [menuOpen, setMenuOpen] = useState(false);

  const actions =
    state === 'busy' ? (
      <span className="result-row-progress">
        <span role="status">{busyLabel}</span>
        <progress value={busyPercent} max={100} aria-label={`Download of ${title}`} />
        <button type="button" onClick={onCancelBusy}>
          Cancel
        </button>
      </span>
    ) : (
      <>
        {state === 'imported' ? <span role="status">In library ✓</span> : null}
        {state !== 'imported' ? (
          <button
            type="button"
            onClick={onListen}
            aria-label={`Listen to ${title} (${license})`}
          >
            Listen
          </button>
        ) : null}
        {state !== 'imported' ? (
          <button
            type="button"
            onClick={onDownload}
            aria-label={`Download ${title} (${license})`}
          >
            Download
          </button>
        ) : null}
        <span className="result-row-menu">
          <button
            type="button"
            aria-haspopup="true"
            aria-expanded={menuOpen}
            onClick={() => {
              onOpenPlaylistMenu?.();
              setMenuOpen((open) => !open);
            }}
          >
            Add to playlist ▾
          </button>
          {menuOpen ? (
            <span className="result-row-menu-list">
              {playlists.length === 0 ? (
                <span className="result-row-menu-empty">
                  No playlists yet — create one in Library.
                </span>
              ) : (
                playlists.map((playlist) => (
                  <button
                    key={playlist.id}
                    type="button"
                    aria-label={`Add to ${playlist.name}`}
                    onClick={() => {
                      setMenuOpen(false);
                      onAddToPlaylist?.(playlist.id);
                    }}
                  >
                    {playlist.name}
                  </button>
                ))
              )}
            </span>
          ) : null}
        </span>
      </>
    );

  return (
    <>
      <div className="result-row">
        <div className="result-row-info">
          <span className="result-row-title" title={title}>
            {title}
          </span>
          <span className="result-row-creator">{creator}</span>
          <span className="result-row-tags">
            <span className="tag" title={sourceUrl}>
              {license}
            </span>
            <span className="tag">{provider}</span>
          </span>
          {meta !== undefined ? <span className="result-row-meta">{meta}</span> : null}
        </div>
        <div className="result-row-side">
          <span className="result-row-actions" data-testid="result-row-actions">
            {actions}
          </span>
          {playlistStatus !== null && playlistStatus !== undefined ? (
            <span role="status" className="result-row-playlist-status">
              {playlistStatus}
            </span>
          ) : null}
        </div>
      </div>
      {error != null && error !== '' ? (
        <span role="status" data-testid={errorTestId} className="result-row-error">
          <p style={{ color: 'var(--danger-text)', margin: 0 }}>{error}</p>
          {errorArchiveUrl !== undefined ? (
            <a href={errorArchiveUrl} target="_blank" rel="noreferrer">
              Open on archive.org
            </a>
          ) : null}
        </span>
      ) : null}
    </>
  );
}
