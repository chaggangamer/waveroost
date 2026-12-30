import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  playlistCreate,
  playlistDelete,
  playlistDuplicate,
  playlistExportM3u,
  playlistImportM3u,
  playlistList,
  playlistMoveTrack,
  playlistRemoveTrack,
  playlistRename,
  playlistTracks,
  queueAppendBatch,
  queuePlayInContext,
  queuePlayNext,
  videoPlaylistCreate,
  videoPlaylistDelete,
  videoPlaylistList,
  videoPlaylistRename,
  type Playlist,
  type PlaylistTrackRow,
  type VideoPlaylist,
} from '../bridge';
import { firstPlayableTrackId } from './libraryActions';
import { useVideoDock } from './VideoDock';

/** One unified card, either kind. The two id spaces (music `playlists`
 *  and `video_playlists`) are independent, so every card state is keyed
 *  by `${kind}-${id}`. */
interface PlaylistCard {
  key: string;
  kind: 'music' | 'video';
  id: number;
  name: string;
  count: number;
}

function cardKey(kind: PlaylistCard['kind'], id: number): string {
  return `${kind}-${id}`;
}

export function PlaylistsPanel({ onOpenVideo }: { onOpenVideo?: () => void }) {
  const dock = useVideoDock();
  const [videoPlaylists, setVideoPlaylists] = useState<VideoPlaylist[]>([]);
  const [playlists, setPlaylists] = useState<Playlist[]>([]);
  // The open card (expanded music entries); one at a time.
  const [openKey, setOpenKey] = useState<string | null>(null);
  const [entries, setEntries] = useState<PlaylistTrackRow[]>([]);
  const [newName, setNewName] = useState('');
  const [newKind, setNewKind] = useState<'music' | 'video'>('music');
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const openRef = useRef<number | null>(null);
  const entriesRequest = useRef(0);
  // Two-step delete: the first click arms the card ("Really delete?"),
  // the second confirms. One armed card at a time; success disarms.
  const [confirmKey, setConfirmKey] = useState<string | null>(null);

  const refreshLists = useCallback(() => {
    playlistList()
      .then(setPlaylists)
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : String(err)),
      );
    videoPlaylistList()
      .then(setVideoPlaylists)
      .catch(() => undefined);
  }, []);

  const refreshEntries = useCallback((id: number) => {
    const request = ++entriesRequest.current;
    return playlistTracks(id)
      .then((rows) => {
        if (openRef.current === id && request === entriesRequest.current) setEntries(rows);
      })
      .catch((err: unknown) => {
        if (openRef.current === id && request === entriesRequest.current) {
          setError(err instanceof Error ? err.message : String(err));
        }
      });
  }, []);

  useEffect(() => {
    refreshLists();
  }, [refreshLists]);

  function act(fn: () => Promise<void>): void {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setError(null);
    setNotice(null);
    fn()
      .then(async () => {
        refreshLists();
        if (openRef.current !== null) await refreshEntries(openRef.current);
      })
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : String(err)),
      )
      .finally(() => {
        busyRef.current = false;
        setBusy(false);
      });
  }

  function deleteCard(card: PlaylistCard): void {
    const key = card.key;
    if (confirmKey !== key) {
      setConfirmKey(key);
      setError(null);
      return;
    }
    setConfirmKey(null);
    act(async () => {
      if (card.kind === 'video') {
        await videoPlaylistDelete(card.id);
      } else {
        await playlistDelete(card.id);
        if (openRef.current === card.id) {
          openRef.current = null;
          setOpenKey(null);
          setEntries([]);
        }
      }
    });
  }

  /** Play a music playlist in context without opening it first: the
   *  entries are fetched fresh and the first PLAYABLE one starts (the
   *  missing entries are dropped, a missing head must not
   *  fail the whole action). */
  function playMusic(card: PlaylistCard): void {
    act(async () => {
      const rows = await playlistTracks(card.id);
      const start = firstPlayableTrackId(rows);
      if (start === null) {
        setError('this playlist has no playable (non-missing) tracks');
        return;
      }
      const ids = rows.filter((row) => !row.missing).map((row) => row.track_id);
      await queuePlayInContext(ids, start);
    });
  }

  function playVideo(playlist: VideoPlaylist): void {
    dock.playList(
      playlist.entries.map((entry) => ({
        linkId: entry.link_id,
        videoFileId: entry.video_file_id ?? undefined,
        videoId: entry.video_id,
        title: entry.title,
      })),
      0,
    );
    onOpenVideo?.();
  }

  function toggleEntries(card: PlaylistCard): void {
    if (openKey === card.key) {
      openRef.current = null;
      setOpenKey(null);
      return;
    }
    openRef.current = card.id;
    setEntries([]);
    setOpenKey(card.key);
    refreshEntries(card.id);
  }

  const cards = useMemo<PlaylistCard[]>(() => {
    const music: PlaylistCard[] = playlists.map((playlist) => ({
      key: cardKey('music', playlist.id),
      kind: 'music' as const,
      id: playlist.id,
      name: playlist.name,
      count: playlist.track_count,
    }));
    const video: PlaylistCard[] = videoPlaylists.map((playlist) => ({
      key: cardKey('video', playlist.id),
      kind: 'video' as const,
      id: playlist.id,
      name: playlist.name,
      count: playlist.entries.length,
    }));
    return [...music, ...video];
  }, [playlists, videoPlaylists]);

  return (
    <section aria-labelledby="playlists-heading" style={{ marginTop: 'var(--space-6)' }}>
      <h2 id="playlists-heading">Playlists</h2>
      <div style={{ display: 'grid', gap: 'var(--space-2)', maxWidth: 640 }}>
        {/* One list for BOTH kinds — nothing hidden behind a collapsed
            section; the badge says which table a card belongs to. */}
        <form
          style={{ display: 'flex', gap: 'var(--space-2)', flexWrap: 'wrap' }}
          onSubmit={(event) => {
            event.preventDefault();
            if (newName.trim().length === 0) return;
            const kind = newKind;
            act(async () => {
              if (kind === 'video') {
                await videoPlaylistCreate(newName.trim());
              } else {
                await playlistCreate(newName.trim());
              }
              setNewName('');
            });
          }}
        >
          <label style={{ flex: '2 1 220px', display: 'grid', gap: 'var(--space-1)' }}>
            New playlist name
            <input
              type="text"
              value={newName}
              onChange={(event) => setNewName(event.target.value)}
              aria-label="New playlist name"
              style={{ minHeight: 'var(--target-min)' }}
            />
          </label>
          <label style={{ display: 'grid', gap: 'var(--space-1)' }}>
            Playlist type
            <select
              aria-label="Playlist type"
              value={newKind}
              onChange={(event) => setNewKind(event.target.value === 'video' ? 'video' : 'music')}
              style={{ minHeight: 'var(--target-min)' }}
            >
              <option value="music">Music</option>
              <option value="video">Video</option>
            </select>
          </label>
          <button type="submit" style={{ minHeight: 'var(--target-min)', alignSelf: 'end' }}>
            Create
          </button>
        </form>
        <button type="button" disabled={busy} style={{ justifySelf: 'start' }} onClick={() => act(async () => {
          const imported = await playlistImportM3u();
          if (imported === null) return;
          setNotice(imported.message);
        })}>Import M3U…</button>
        <ul aria-label="Playlists" style={{ listStyle: 'none', padding: 0, margin: 0, display: 'grid', gap: 'var(--space-2)' }}>
          {cards.map((card) => {
            const videoSource =
              card.kind === 'video'
                ? videoPlaylists.find((list) => list.id === card.id)
                : undefined;
            const armed = confirmKey === card.key;
            return (
              <li
                key={card.key}
                data-testid={`playlist-card-${card.key}`}
                style={{
                  border: '1px solid var(--border-subtle, #ccc)',
                  borderRadius: 8,
                  padding: 'var(--space-2)',
                  display: 'grid',
                  gap: 'var(--space-2)',
                }}
              >
                <div style={{ display: 'flex', gap: 'var(--space-2)', alignItems: 'center', flexWrap: 'wrap' }}>
                  <span
                    style={{
                      fontSize: 'var(--font-size-sm, 0.85rem)',
                      padding: '0 var(--space-1)',
                      border: '1px solid var(--border-subtle, #ccc)',
                      borderRadius: 4,
                      color: 'var(--fg-muted)',
                    }}
                  >
                    {card.kind === 'video' ? 'VIDEO' : 'MUSIC'}
                  </span>
                  {card.kind === 'music' ? (
                    <button
                      type="button"
                      style={{ minHeight: 'var(--target-min)', textAlign: 'left', background: 'none', border: 'none', cursor: 'pointer', color: 'inherit', padding: 0, flex: '1 1 160px' }}
                      aria-expanded={openKey === card.key}
                      onClick={() => toggleEntries(card)}
                    >
                      {card.name}
                    </button>
                  ) : (
                    <strong style={{ flex: '1 1 160px' }}>{card.name}</strong>
                  )}
                  <span style={{ color: 'var(--fg-muted)' }}>
                    {card.count} {card.count === 1 ? 'item' : 'items'}
                  </span>
                  <button
                    type="button"
                    style={{ minHeight: 'var(--target-min)' }}
                    aria-label={`Play ${card.kind === 'video' ? 'video' : 'music'} playlist ${card.name}`}
                    onClick={() => {
                      if (card.kind === 'video' && videoSource !== undefined) {
                        playVideo(videoSource);
                      } else if (card.kind === 'music') {
                        playMusic(card);
                      }
                    }}
                  >
                    Play
                  </button>
                  <button
                    type="button"
                    style={{ minHeight: 'var(--target-min)' }}
                    aria-label={
                      card.kind === 'video'
                        ? `Open video playlist ${card.name} in the Video view`
                        : `Open ${card.name} entries`
                    }
                    onClick={() => (card.kind === 'video' ? onOpenVideo?.() : toggleEntries(card))}
                  >
                    Open
                  </button>
                  <RenameControl
                    current={card.name}
                    onRename={(name) =>
                      act(() =>
                        card.kind === 'video'
                          ? videoPlaylistRename(card.id, name)
                          : playlistRename(card.id, name),
                      )
                    }
                  />
                  {card.kind === 'music' ? (
                    <button
                      type="button"
                      disabled={busy}
                      aria-label={`Duplicate ${card.name}`}
                      onClick={() => act(async () => {
                        const copy = await playlistDuplicate(card.id);
                        setNotice(`Created ${copy.name}.`);
                      })}
                    >
                      Duplicate
                    </button>
                  ) : null}
                  {card.kind === 'music' ? (
                    <button
                      type="button"
                      disabled={busy}
                      aria-label={`Export ${card.name} as M3U`}
                      onClick={() => act(async () => {
                        const exported = await playlistExportM3u(card.id);
                        if (exported !== null) setNotice(exported.message);
                      })}
                    >
                      Export…
                    </button>
                  ) : null}
                  <button
                    type="button"
                    style={{ minHeight: 'var(--target-min)' }}
                    aria-label={
                      armed
                        ? `Confirm delete ${card.kind === 'video' ? 'video playlist' : 'playlist'} ${card.name}`
                        : `Delete ${card.kind === 'video' ? 'video playlist' : 'playlist'} ${card.name}`
                    }
                    title={armed ? 'Click again to delete permanently' : undefined}
                    onClick={() => deleteCard(card)}
                  >
                    {armed ? 'Really delete?' : 'Delete'}
                  </button>
                </div>
                {card.kind === 'music' && openKey === card.key ? (
                  <PlaylistEntries
                    entries={entries}
                    busy={busy}
                    playableCount={entries.filter((entry) => !entry.missing).length}
                    onMove={(from, to) => act(() => playlistMoveTrack(card.id, from, to))}
                    onRemove={(position) => act(() => playlistRemoveTrack(card.id, position))}
                    onPlay={() => {
                      // Start on the first PLAYABLE entry — entries[0]
                      // being missing made the whole action fail with ER-3.
                      // Missing entries are dropped from the context (the
                      // shell refuses missing targets; a batch with one would
                      // fail wholesale).
                      const start = firstPlayableTrackId(entries);
                      if (start === null) {
                        setError('this playlist has no playable (non-missing) tracks');
                        return;
                      }
                      const ids = entries.filter((entry) => !entry.missing).map((entry) => entry.track_id);
                      act(() => queuePlayInContext(ids, start));
                    }}
                    onQueue={() => {
                      const ids = entries.filter((entry) => !entry.missing).map((entry) => entry.track_id);
                      if (ids.length === 0) {
                        setError('this playlist has no playable (non-missing) tracks');
                        return;
                      }
                      act(() => queueAppendBatch(ids));
                    }}
                    onNext={(trackId) => act(() => queuePlayNext(trackId))}
                  />
                ) : null}
              </li>
            );
          })}
        </ul>
        {cards.length === 0 ? (
          <p data-testid="playlists-empty" style={{ color: 'var(--fg-muted)' }}>
            No playlists yet — name one above, pick Music or Video, and press
            Create.
          </p>
        ) : null}
        {error !== null ? (
          <p role="alert" style={{ color: 'var(--danger-text)' }}>
            {error}
          </p>
        ) : null}
        {notice !== null ? <p role="status">{notice}</p> : null}
      </div>
    </section>
  );
}

function RenameControl(props: { current: string; onRename: (name: string) => void }) {
  const [editing, setEditing] = useState(false);
  const [name, setName] = useState(props.current);
  if (!editing) {
    return (
      <button
        type="button"
        style={{ minHeight: 'var(--target-min)' }}
        aria-label={`Rename playlist ${props.current}`}
        onClick={() => setEditing(true)}
      >
        Rename
      </button>
    );
  }
  return (
    <form
      style={{ display: 'flex', gap: 'var(--space-1)' }}
      onSubmit={(event) => {
        event.preventDefault();
        if (name.trim().length > 0) props.onRename(name.trim());
        setEditing(false);
      }}
    >
      <input
        type="text"
        value={name}
        onChange={(event) => setName(event.target.value)}
        aria-label="Playlist name"
        style={{ minHeight: 'var(--target-min)' }}
      />
      <button type="submit" style={{ minHeight: 'var(--target-min)' }}>
        Save
      </button>
    </form>
  );
}

function PlaylistEntries(props: {
  entries: PlaylistTrackRow[];
  busy: boolean;
  playableCount: number;
  onMove: (from: number, to: number) => void;
  onRemove: (position: number) => void;
  onPlay: () => void;
  onQueue: () => void;
  onNext: (trackId: number) => void;
}) {
  const nothingPlayable = props.playableCount === 0;
  const dragFrom = useRef<number | null>(null);
  return (
    <div style={{ margin: 'var(--space-2) 0' }}>
      <div style={{ display: 'flex', gap: 'var(--space-2)', flexWrap: 'wrap' }}>
        <button
          type="button"
          style={{ minHeight: 'var(--target-min)' }}
          disabled={nothingPlayable}
          title={nothingPlayable ? 'No playable (non-missing) tracks in this playlist' : undefined}
          onClick={props.onPlay}
        >
          Play playlist
        </button>
        <button
          type="button"
          style={{ minHeight: 'var(--target-min)' }}
          disabled={nothingPlayable}
          title={nothingPlayable ? 'No playable (non-missing) tracks in this playlist' : undefined}
          onClick={props.onQueue}
        >
          Add all to queue
        </button>
      </div>
      <ol aria-label="Playlist entries" style={{ padding: 0, margin: 'var(--space-1) 0 0' }}>
        {props.entries.map((entry, index) => (
          <li
            key={`${entry.position}-${entry.track_id}`}
            draggable={!props.busy}
            onDragStart={(event) => {
              dragFrom.current = index;
              event.dataTransfer.effectAllowed = 'move';
              event.dataTransfer.setData('text/plain', String(index));
            }}
            onDragEnd={() => { dragFrom.current = null; }}
            onDragOver={(event) => {
              if (dragFrom.current === null || props.busy) return;
              event.preventDefault();
              event.dataTransfer.dropEffect = 'move';
            }}
            onDrop={(event) => {
              const from = dragFrom.current;
              dragFrom.current = null;
              if (from === null || props.busy) return;
              event.preventDefault();
              if (from !== index) props.onMove(from, index);
            }}
            style={{ display: 'flex', gap: 'var(--space-2)', alignItems: 'center', padding: 'var(--space-1) 0', flexWrap: 'wrap' }}
          >
            <span>
              {entry.position + 1}. {entry.title} — {entry.artists}
              {entry.missing ? ' (missing)' : ''}
            </span>
            <button
              type="button"
              style={{ minHeight: 'var(--target-min)' }}
              aria-label={`Move ${entry.title} up`}
              disabled={props.busy || index === 0}
              onClick={() => props.onMove(index, index - 1)}
            >
              ↑
            </button>
            <button
              type="button"
              style={{ minHeight: 'var(--target-min)' }}
              aria-label={`Move ${entry.title} down`}
              disabled={props.busy || index === props.entries.length - 1}
              onClick={() => props.onMove(index, index + 1)}
            >
              ↓
            </button>
            <button
              type="button"
              style={{ minHeight: 'var(--target-min)' }}
              aria-label={`Remove ${entry.title} from playlist`}
              onClick={() => props.onRemove(index)}
            >
              Remove
            </button>
            <button
              type="button"
              style={{ minHeight: 'var(--target-min)' }}
              aria-label={`Play ${entry.title} next`}
              disabled={entry.missing}
              onClick={() => props.onNext(entry.track_id)}
            >
              Next
            </button>
          </li>
        ))}
      </ol>
    </div>
  );
}
