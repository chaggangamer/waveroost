import { useState } from 'react';
import type { VideoPlaylist } from '../bridge';

export interface VideoRowMenuProps {
  /** The video playlists offered by the menu (already loaded by the host). */
  playlists: VideoPlaylist[];
  /** Called with the chosen playlist id; the host performs the add. */
  onAdd: (playlistId: number) => void;
  /** Called with the typed name for "New list…"; the host creates (and
   *  usually then adds to) the new list. */
  onCreateNew: (name: string) => void;
  /** Row identity for the accessible name, e.g. the row title or
   *  "3 selected links". */
  label: string;
}

/**
 * Shared "Add to playlist" menu for video rows: one compact
 * toggle instead of a per-row select+Add pair. Lists the existing video
 * playlists plus a "New list…" flow, then closes. The menu is a plain
 * group of native buttons (no ARIA menu-role machinery) so it stays
 * keyboard-operable by default, matching the native-controls-only audit
 * rule the video surfaces are held to.
 */
export function VideoRowMenu({ playlists, onAdd, onCreateNew, label }: VideoRowMenuProps) {
  const [open, setOpen] = useState(false);
  // "New list…" swaps the menu body for a name input; closing resets it.
  const [creating, setCreating] = useState(false);
  const [newName, setNewName] = useState('');

  function close(): void {
    setOpen(false);
    setCreating(false);
    setNewName('');
  }

  const nameId = `video-row-menu-name-${label.replace(/\s+/g, '-').toLowerCase()}`;

  return (
    <span style={{ position: 'relative', display: 'inline-flex' }}>
      <button
        type="button"
        data-testid="video-row-menu-toggle"
        aria-haspopup="true"
        aria-expanded={open}
        aria-label={`Add ${label} to playlist`}
        style={{ minHeight: 'var(--target-min)' }}
        onClick={() => (open ? close() : setOpen(true))}
      >
        Add to playlist ▾
      </button>
      {open ? (
        <span
          data-testid="video-row-menu-list"
          role="group"
          aria-label={`Add ${label} to playlist`}
          style={{
            position: 'absolute',
            top: '100%',
            left: 0,
            zIndex: 2,
            minWidth: 200,
            display: 'grid',
            gap: 'var(--space-1)',
            padding: 'var(--space-2)',
            background: 'var(--bg-surface)',
            border: '1px solid var(--border-subtle)',
            borderRadius: 6,
            boxShadow: '0 2px 8px rgba(0,0,0,0.15)',
          }}
          onKeyDown={(event) => {
            if (event.key === 'Escape') close();
          }}
        >
          {creating ? (
            <form
              style={{ display: 'grid', gap: 'var(--space-1)' }}
              onSubmit={(event) => {
                event.preventDefault();
                const name = newName.trim();
                if (name === '') return;
                onCreateNew(name);
                close();
              }}
            >
              <input
                id={nameId}
                type="text"
                value={newName}
                autoFocus
                maxLength={200}
                aria-label="New list name"
                placeholder="New list name"
                onChange={(event) => setNewName(event.target.value)}
                style={{ minHeight: 'var(--target-min)' }}
              />
              <button type="submit" style={{ minHeight: 'var(--target-min)' }}>
                Create
              </button>
            </form>
          ) : (
            <>
              {playlists.length === 0 ? (
                <span style={{ color: 'var(--fg-muted)' }}>No video playlists yet.</span>
              ) : (
                playlists.map((playlist) => (
                  <button
                    key={playlist.id}
                    type="button"
                    style={{ minHeight: 'var(--target-min)', textAlign: 'left' }}
                    onClick={() => {
                      onAdd(playlist.id);
                      close();
                    }}
                  >
                    {playlist.name}
                  </button>
                ))
              )}
              <button
                type="button"
                data-testid="video-row-menu-new"
                style={{ minHeight: 'var(--target-min)', textAlign: 'left' }}
                onClick={() => setCreating(true)}
              >
                New list…
              </button>
            </>
          )}
        </span>
      ) : null}
    </span>
  );
}
