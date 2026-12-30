import { useEffect, useState } from 'react';
import { playlistAddTracks, playlistCreate, playlistList, queueSaveAsPlaylist, type Playlist } from '../bridge';
import { artworkUrlFor } from './artworkUrl';
import { formatMs } from '../playback/format';
import { usePlayback } from '../playback/PlaybackProvider';
import { NEW_PLAYLIST_ID, normalizePlaylistName, playlistPickerOptions } from './libraryActions';

/**
 * Batch C — the queue drawer. Every row action is backed by a real bridge
 * API (remove, move up/down, shuffle, repeat, clear); the current row is
 * highlighted. Jump-to-arbitrary-item is NOT offered — the shell only
 * exposes relative next/previous (report: no backed API for absolute
 * selection, and queuePlayInContext would rebuild the queue).
 */

interface QueueDrawerProps {
  open: boolean;
  onClose(): void;
}

export function QueueDrawer({ open, onClose }: QueueDrawerProps) {
  const { queue, actions, actionError, status } = usePlayback();
  const items = queue?.items ?? [];
  // Audit item 2: per-row "Add to playlist" picker.
  const [pickerFor, setPickerFor] = useState<number | null>(null);
  const [playlists, setPlaylists] = useState<Playlist[]>([]);
  const [newName, setNewName] = useState('');
  const [pickerError, setPickerError] = useState<string | null>(null);
  const [saveName, setSaveName] = useState<string | null>(null);
  const [saveMessage, setSaveMessage] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  // One in-flight add-to-playlist at a time: the shell deliberately allows
  // the same track twice in a playlist, so a rapid double-click on a choice
  // would otherwise create a duplicate row.
  const [adding, setAdding] = useState(false);

  // Escape closes the drawer (standard drawer behavior).
  useEffect(() => {
    if (!open) return;
    function onKeyDown(event: KeyboardEvent): void {
      if (event.key === 'Escape') onClose();
    }
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [open, onClose]);

  // A closed drawer must not keep a picker mounted (it would be inert
  // anyway, but its state should reset with the drawer).
  useEffect(() => {
    if (!open) {
      setPickerFor(null);
      setNewName('');
      setPickerError(null);
      setSaveName(null);
      setSaveMessage(null);
      setAdding(false);
    }
  }, [open]);

  function openPicker(trackId: number): void {
    setPickerError(null);
    setPickerFor(trackId);
    setNewName('');
    playlistList()
      .then(setPlaylists)
      .catch((err: unknown) =>
        setPickerError(err instanceof Error ? err.message : String(err)),
      );
  }

  function addToPlaylist(trackId: number, playlistId: number): void {
    if (adding) return;
    setPickerError(null);
    const finish = (): void => {
      setAdding(false);
      setPickerFor(null);
      setNewName('');
    };
    if (playlistId === NEW_PLAYLIST_ID) {
      const name = normalizePlaylistName(newName);
      if (name === null) {
        setPickerError('enter a playlist name (1–120 characters)');
        return;
      }
      setAdding(true);
      playlistCreate(name)
        .then((created) => playlistAddTracks(created.id, [trackId]))
        .then(finish)
        .catch((err: unknown) => {
          setAdding(false);
          setPickerError(err instanceof Error ? err.message : String(err));
        });
      return;
    }
    setAdding(true);
    playlistAddTracks(playlistId, [trackId])
      .then(finish)
      .catch((err: unknown) => {
        setAdding(false);
        setPickerError(err instanceof Error ? err.message : String(err));
      });
  }

  function moveRow(index: number, delta: number): void {
    const target = index + delta;
    if (target < 0 || target >= items.length) return;
    const id = items[index]?.id;
    if (id === undefined) return;
    actions.moveQueued(id, target);
  }

  async function saveQueue(): Promise<void> {
    const name = normalizePlaylistName(saveName ?? '');
    if (name === null || saving) return;
    setSaving(true);
    setPickerError(null);
    setSaveMessage(null);
    try {
      const playlist = await queueSaveAsPlaylist(name);
      setSaveName(null);
      setSaveMessage(`Saved ${playlist.track_count} tracks to ${playlist.name}.`);
    } catch (err: unknown) {
      setPickerError(err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  }

  const repeatLabel = queue?.repeat ?? 'off';

  return (
    <aside
      className={`queue-drawer${open ? ' queue-drawer-open' : ''}`}
      aria-label="Playback queue"
      data-testid="queue-drawer"
      aria-hidden={!open}
      // Audit item 13: `inert` removes the closed drawer's subtree from the
      // tab order and the accessibility tree (React 19 supports the
      // boolean prop). CSS `visibility: hidden` already covers the resting
      // state; `inert` also covers the transition window.
      inert={!open}
    >
      <header className="queue-header">
        <h2>Queue</h2>
        <span className="queue-count" role="status">
          {items.length} in queue
        </span>
        <button type="button" className="queue-close" aria-label="Close queue drawer" onClick={onClose}>
          ×
        </button>
      </header>
      <div className="queue-body">
        {items.length > 0 && saveName === null ? (
          <button type="button" onClick={() => { setSaveName(''); setSaveMessage(null); }}>
            Save queue as playlist
          </button>
        ) : null}
        {saveName !== null ? (
          <form className="lib-browse-controls" onSubmit={(event) => { event.preventDefault(); void saveQueue(); }}>
            <label>Playlist name{' '}
              <input value={saveName} maxLength={120} disabled={saving}
                onChange={(event) => setSaveName(event.target.value)} />
            </label>
            <button type="submit" disabled={saving || items.length === 0 || normalizePlaylistName(saveName) === null}>Save</button>
            <button type="button" disabled={saving} onClick={() => setSaveName(null)}>Cancel</button>
          </form>
        ) : null}
        {saveMessage !== null ? <p role="status">{saveMessage}</p> : null}
        {items.length === 0 ? (
          <p className="queue-empty" role="status">
            Queue is empty — play something from your library.
          </p>
        ) : (
          <ul className="queue-list" aria-label="Playback queue">
            {items.map((item, index) => (
              <li
                key={item.id}
                className={`queue-row${item.is_current ? ' queue-row-current' : ''}${
                  item.missing ? ' queue-row-missing' : ''
                }`}
              >
                {item.album_art !== null && item.album_art.length > 0 ? (
                  <img
                    src={artworkUrlFor(item) ?? undefined}
                    alt=""
                    width={36}
                    height={36}
                    className="queue-art"
                  />
                ) : (
                  <span className="queue-art queue-art-fallback" aria-hidden="true">
                    ♪
                  </span>
                )}
                <span className="queue-row-meta">
                  <span className="queue-row-title">
                    {item.title}
                    {item.is_current ? (
                      <span className="queue-now-badge">
                        {' '}
                        {status?.state === 'Playing' ? '· playing' : '· paused'}
                      </span>
                    ) : null}
                  </span>
                  <span className="queue-row-artists">{item.artists}</span>
                </span>
                <span className="queue-row-duration">
                  {item.duration_sec !== null ? formatMs(item.duration_sec * 1000) : ''}
                </span>
                <span className="queue-row-actions">
                  <span
                    role="img"
                    aria-label={`segment ${item.source}`}
                    className="queue-badge"
                    title={item.source === 'manual' ? 'Queued manually' : 'From context'}
                  >
                    {item.source === 'manual' ? 'M' : 'C'}
                  </span>
                  <button
                    type="button"
                    aria-label={`Move ${item.title} up`}
                    disabled={index === 0}
                    onClick={() => moveRow(index, -1)}
                  >
                    ↑
                  </button>
                  <button
                    type="button"
                    aria-label={`Move ${item.title} down`}
                    disabled={index === items.length - 1}
                    onClick={() => moveRow(index, 1)}
                  >
                    ↓
                  </button>
                  <button
                    type="button"
                    aria-label={`Remove ${item.title}`}
                    disabled={item.is_current}
                    onClick={() => actions.removeQueued(item.id)}
                  >
                    ✕
                  </button>
                  <button
                    type="button"
                    aria-expanded={pickerFor === item.track_id}
                    aria-label={`Add ${item.title} to a playlist`}
                    onClick={() => openPicker(item.track_id)}
                  >
                    ☰＋
                  </button>
                </span>
                {pickerFor === item.track_id ? (
                  <span className="queue-playlist-picker" role="group" aria-label="Add to playlist">
                    {playlistPickerOptions(playlists).map((option) => (
                      <span key={option.id} className="queue-picker-row">
                      <button
                        type="button"
                        disabled={adding}
                        onClick={() => addToPlaylist(item.track_id, option.id)}
                      >
                          {option.name}
                        </button>
                        {option.id === NEW_PLAYLIST_ID ? (
                          <input
                            type="text"
                            value={newName}
                            onChange={(event) => setNewName(event.target.value)}
                            placeholder="New playlist name"
                            aria-label="New playlist name"
                            maxLength={120}
                          />
                        ) : null}
                      </span>
                    ))}
                    <button
                      type="button"
                      onClick={() => {
                        setPickerFor(null);
                        setNewName('');
                      }}
                    >
                      Cancel
                    </button>
                  </span>
                ) : null}
              </li>
            ))}
          </ul>
        )}
        {actionError !== null ? (
          <p role="alert" className="np-error">
            {actionError}
          </p>
        ) : null}
        {pickerError !== null ? (
          <p role="alert" className="np-error">
            {pickerError}
          </p>
        ) : null}
      </div>
      <footer className="queue-footer">
        <button
          type="button"
          aria-pressed={queue?.shuffle ?? false}
          onClick={() => actions.setShuffle(!(queue?.shuffle ?? false))}
        >
          Shuffle {queue?.shuffle ? 'on' : 'off'}
        </button>
        <button type="button" onClick={actions.cycleRepeat}>
          Repeat: {repeatLabel}
        </button>
        <button type="button" onClick={actions.clearManual}>
          Clear manual
        </button>
        <button type="button" onClick={actions.clearAll}>
          Clear queue
        </button>
      </footer>
    </aside>
  );
}
