import { useCallback, useEffect, useRef, useState } from 'react';
import {
  LINK_TITLE_FALLBACK_PREFIX,
  linkList,
  linkRefreshTitle,
  linkRename,
  videoPlaylistAddLink,
  videoPlaylistCreate,
  videoPlaylistDelete,
  videoPlaylistList,
  videoPlaylistMoveEntry,
  videoPlaylistRemoveEntry,
  videoRecentlyPlayed,
  type Link,
  type VideoPlayEventRow,
  type VideoPlaylist,
} from '../bridge';
import { usePlayback } from '../playback/PlaybackProvider';
import { useVideoDock } from './VideoDock';
import { resolveLastPlaylistCue, videoSessionPrefs, type LastPlaylistCue } from './videoControls';
import { startSleepTimer, type SleepTimer } from './sleepTimer';
import { videoGate } from './youtubeController';

/**
 * The video playlist manager (V3): create lists of saved links, add
 * entries, reorder, and hand a whole list to the persistent player
 * (auto-advance, next/previous, shuffle and loop-list live in the dock).
 * Storage-only — this UI moves rows that reference saved links and never
 * fetches anything (LEGAL_BOUNDARIES §8).
 *
 * Restart restore (Package C): playing a list stores the cue under the
 * `video.lastPlaylist` setting; on the next start the stored cue resolves
 * against the playlists as they exist NOW and a Resume button hands the
 * saved entry to the dock (clamped to a real entry, gone when the list or
 * its entries are gone).
 */

// Recently played (Package C): the dock records a play event per saved-link
// video; this surface only READS the newest few (storage-only, no fetching).
const RECENTLY_PLAYED_LIMIT = 8;

/** How long ago a play event happened, in words. Seconds in, words out —
 *  pure so the labels are testable. Clock skew clamps to "just now". */
export function recencyLabel(playedAtSecs: number, nowSecs: number): string {
  const delta = Math.max(0, nowSecs - playedAtSecs);
  if (delta < 60) return 'just now';
  if (delta < 3600) {
    const minutes = Math.floor(delta / 60);
    return minutes === 1 ? '1 min ago' : `${minutes} min ago`;
  }
  if (delta < 86400) {
    const hours = Math.floor(delta / 3600);
    return hours === 1 ? '1 hour ago' : `${hours} hours ago`;
  }
  const days = Math.floor(delta / 86400);
  if (days < 30) return days === 1 ? '1 day ago' : `${days} days ago`;
  return 'a while ago';
}

function messageOf(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export function VideoPlaylists() {
  const dock = useVideoDock();
  // Sleep timer (Package C): the fire ACTION pauses both sources through
  // the same two seams VideoFiles uses (videoGate.pauseActive() and the
  // playback provider's pause), read through a ref so the armed timer
  // never fires with a stale pause.
  const { actions } = usePlayback();
  const pauseSleepRef = useRef(actions.pause);
  pauseSleepRef.current = actions.pause;
  const [playlists, setPlaylists] = useState<VideoPlaylist[]>([]);
  const [links, setLinks] = useState<Link[]>([]);
  // Recently played: newest play events, read once per refresh.
  const [recent, setRecent] = useState<VideoPlayEventRow[]>([]);
  const [name, setName] = useState('');
  const [error, setError] = useState<string | null>(null);
  // Creation feedback (F4): the disabled button explains itself and a
  // created list confirms itself and receives focus.
  const [notice, setNotice] = useState<string | null>(null);
  const [focusListId, setFocusListId] = useState<number | null>(null);
  const focusListRef = useRef<HTMLLIElement | null>(null);
  // Two-step delete, one armed row at a time (same pattern as Links).
  const [confirmId, setConfirmId] = useState<number | null>(null);
  // The link picked in each playlist's own "add" select.
  const [picks, setPicks] = useState<Record<number, string>>({});
  // The entry currently being renamed (inline input) and titles in
  // the middle of an oEmbed retry.
  const [editing, setEditing] = useState<{ playlistId: number; linkId: number } | null>(null);
  const [editValue, setEditValue] = useState('');
  const [retrying, setRetrying] = useState<Record<number, boolean>>({});
  // Restart restore (Package C): a stored `video.lastPlaylist` cue that
  // still resolves to a real list + entry.
  const [resume, setResume] = useState<{ playlistId: number; name: string; index: number } | null>(
    null,
  );
  // Sleep timer state: the armed timer lives in a ref (imperative handle);
  // the select choice, armed flag and remaining minutes drive the UI.
  const sleepTimerRef = useRef<SleepTimer | null>(null);
  const sleepIntervalRef = useRef<number | null>(null);
  const [sleepChoice, setSleepChoice] = useState(0);
  const [sleepArmed, setSleepArmed] = useState(false);
  const [sleepRemainingMin, setSleepRemainingMin] = useState(0);

  /** Entries whose title is still the "YouTube video <id>" fallback. */
  function needsTitle(entry: { title: string }): boolean {
    return entry.title.startsWith(LINK_TITLE_FALLBACK_PREFIX);
  }

  function retryTitle(linkId: number): void {
    setError(null);
    setRetrying((prev) => ({ ...prev, [linkId]: true }));
    linkRefreshTitle(linkId)
      .then(refresh)
      .catch((err: unknown) => setError(messageOf(err)))
      .finally(() =>
        setRetrying((prev) => {
          const next = { ...prev };
          delete next[linkId];
          return next;
        }),
      );
  }

  function saveRename(linkId: number): void {
    if (editValue.trim() === '') {
      setEditing(null);
      return;
    }
    setError(null);
    linkRename(linkId, editValue)
      .then(() => {
        setEditing(null);
        refresh();
      })
      .catch((err: unknown) => setError(messageOf(err)));
  }

  const refresh = useCallback(() => {
    videoPlaylistList()
      .then(setPlaylists)
      .catch((err: unknown) => setError(messageOf(err)));
    linkList()
      .then(setLinks)
      .catch(() => undefined);
    // Read-only play history. The read is optional by design: an older
    // backend without the command (or any transient failure) simply hides
    // the section — this panel must keep working without it.
    Promise.resolve()
      .then(() => videoRecentlyPlayed(RECENTLY_PLAYED_LIMIT))
      .then(setRecent)
      .catch(() => undefined);
  }, []);

  useEffect(() => {
    if (focusListId !== null && focusListRef.current !== null) {
      focusListRef.current.focus();
      setFocusListId(null);
    }
  }, [focusListId, playlists]);

  useEffect(() => {
    refresh();
  }, [refresh]);

  // Re-resolve the stored restart cue whenever the playlists change (also
  // covers the first load); a cue that no longer resolves simply offers
  // nothing.
  useEffect(() => {
    if (playlists.length === 0) {
      setResume(null);
      return;
    }
    let cancelled = false;
    videoSessionPrefs
      .loadLastPlaylist()
      .then((cue: LastPlaylistCue | null) => {
        if (cancelled || cue === null) return;
        const resolved = resolveLastPlaylistCue(playlists, cue);
        if (resolved === null) {
          setResume(null);
          return;
        }
        const playlist = playlists.find((list) => list.id === resolved.playlist.id);
        if (playlist === undefined) {
          setResume(null);
          return;
        }
        setResume({ playlistId: playlist.id, name: playlist.name, index: resolved.index });
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [playlists]);

  function create(): void {
    if (name.trim() === '') return;
    setError(null);
    const createdName = name.trim();
    videoPlaylistCreate(name)
      .then((created) => {
        setName('');
        setNotice(`Created "${createdName}" — add saved links below.`);
        setFocusListId(created.id);
        refresh();
      })
      .catch((err: unknown) => setError(messageOf(err)));
  }

  function remove(id: number): void {
    if (confirmId !== id) {
      setConfirmId(id);
      setError(null);
      return;
    }
    setError(null);
    videoPlaylistDelete(id)
      .then(() => {
        setConfirmId(null);
        refresh();
      })
      .catch((err: unknown) => setError(messageOf(err)));
  }

  function addLink(playlistId: number): void {
    const picked = picks[playlistId];
    if (picked === undefined || picked === '') return;
    setError(null);
    videoPlaylistAddLink(playlistId, Number(picked))
      .then(refresh)
      .catch((err: unknown) => setError(messageOf(err)));
  }

  function move(playlistId: number, from: number, to: number): void {
    setError(null);
    videoPlaylistMoveEntry(playlistId, from, to)
      .then(refresh)
      .catch((err: unknown) => setError(messageOf(err)));
  }

  function removeEntry(playlistId: number, position: number): void {
    setError(null);
    videoPlaylistRemoveEntry(playlistId, position)
      .then(refresh)
      .catch((err: unknown) => setError(messageOf(err)));
  }

  function playList(playlist: VideoPlaylist, startIndex = 0): void {
    setError(null);
    // Persist the restart cue (Package C): the same writeIfChanged rule
    // that drives the other video prefs means an unchanged cue is never
    // rewritten.
    videoSessionPrefs.saveLastPlaylist({ id: playlist.id, index: startIndex });
    dock.playList(
      playlist.entries.map((entry) => ({
        linkId: entry.link_id,
        videoFileId: entry.video_file_id ?? undefined,
        videoId: entry.video_id,
        title: entry.title,
      })),
      startIndex,
    );
    // Playing (from the Resume button or a fresh Play list) clears the
    // pending resume offer.
    setResume(null);
  }

  /** A recently-played row hands its single (already validated) entry to
   *  the dock — the same hand-off "Play list" uses, without the playlist
   *  restart cue (a lone row is not a list). */
  function playRecent(row: VideoPlayEventRow): void {
    setError(null);
    dock.playList([{ linkId: row.link_id, videoId: row.video_id, title: row.title }], 0);
  }

  function stopSleepCountdown(): void {
    if (sleepIntervalRef.current !== null) {
      window.clearInterval(sleepIntervalRef.current);
      sleepIntervalRef.current = null;
    }
  }

  function disarmSleepTimer(): void {
    stopSleepCountdown();
    sleepTimerRef.current = null;
    setSleepArmed(false);
  }

  function changeSleepTimer(minutes: number): void {
    setSleepChoice(minutes);
    // Cancel any armed timer first (idempotent), then arm the new choice.
    sleepTimerRef.current?.cancel();
    stopSleepCountdown();
    if (minutes <= 0) {
      sleepTimerRef.current = null;
      setSleepArmed(false);
      return;
    }
    const timer = startSleepTimer(minutes, () => {
      // The same two seams the own-video player uses to keep sources from
      // playing over each other.
      videoGate.pauseActive();
      pauseSleepRef.current();
      disarmSleepTimer();
    });
    if (timer === null) {
      setSleepArmed(false);
      return;
    }
    sleepTimerRef.current = timer;
    setSleepArmed(true);
    const update = (): void => {
      const ms = sleepTimerRef.current?.remainingMs() ?? 0;
      setSleepRemainingMin(Math.ceil(ms / 60_000));
      if (ms <= 0) disarmSleepTimer();
    };
    update();
    sleepIntervalRef.current = window.setInterval(update, 1000);
  }

  // Unmount: an armed sleep timer must never outlive the surface.
  useEffect(() => {
    return () => {
      sleepTimerRef.current?.cancel();
      stopSleepCountdown();
    };
  }, []);

  const nowSecs = Math.floor(Date.now() / 1000);

  return (
    <section
      aria-labelledby="video-playlists-heading"
      data-testid="video-playlists"
      style={{ marginTop: 'var(--space-6)' }}
    >
      <h3 id="video-playlists-heading">Video playlists</h3>
      <div style={{ display: 'grid', gap: 'var(--space-2)', maxWidth: 640 }}>
        <form
          style={{ display: 'flex', gap: 'var(--space-2)', flexWrap: 'wrap' }}
          onSubmit={(event) => {
            event.preventDefault();
            create();
          }}
        >
          <label style={{ display: 'grid', flex: '2 1 240px', gap: 'var(--space-1)' }}>
            New playlist name
            <input
              type="text"
              value={name}
              onChange={(event) => setName(event.target.value)}
              aria-label="New playlist name"
              maxLength={200}
              style={{ minHeight: 'var(--target-min)' }}
            />
          </label>
          <button
            type="submit"
            disabled={name.trim() === ''}
            style={{ minHeight: 'var(--target-min)', alignSelf: 'end' }}
          >
            Create list
          </button>
        </form>

        {name.trim() === '' ? (
          <p data-testid="create-hint" style={{ color: 'var(--fg-muted)', margin: 0 }}>
            Enter a name to enable Create list.
          </p>
        ) : null}

        {/* Sleep timer (Package C): pauses both video and local audio when
            it fires; the remaining time is plain text (no live region — it
            changes every second, so it must not be announced). */}
        <div style={{ display: 'flex', flexWrap: 'wrap', gap: 'var(--space-2)', alignItems: 'end' }}>
          <label style={{ display: 'grid', gap: 'var(--space-1)' }}>
            Sleep timer
            <select
              aria-label="Sleep timer"
              value={String(sleepChoice)}
              onChange={(event) => changeSleepTimer(Number(event.target.value))}
              style={{ minHeight: 'var(--target-min)' }}
            >
              <option value="0">Off</option>
              <option value="15">15 min</option>
              <option value="30">30 min</option>
              <option value="60">60 min</option>
            </select>
          </label>
          {sleepArmed ? (
            <span data-testid="sleep-timer-remaining" style={{ color: 'var(--fg-muted)', paddingBottom: 'var(--space-2)' }}>
              {sleepRemainingMin} min left
            </span>
          ) : null}
        </div>

        {notice !== null ? (
          <p role="status" style={{ color: 'var(--fg-accent, #4a7)' }}>
            {notice}
          </p>
        ) : null}

        {error !== null ? (
          <p role="alert" style={{ color: 'var(--danger-text)' }}>
            {error}
          </p>
        ) : null}

        {resume !== null ? (
          <button
            type="button"
            data-testid="resume-last-list"
            onClick={() => {
              const playlist = playlists.find((list) => list.id === resume.playlistId);
              if (playlist !== undefined) {
                playList(playlist, resume.index);
              }
            }}
            style={{ minHeight: 'var(--target-min)', justifySelf: 'start' }}
          >
            {`Resume "${resume.name}"`}
          </button>
        ) : null}

        {playlists.length === 0 ? (
          <p data-testid="video-playlists-empty" style={{ color: 'var(--fg-muted)' }}>
            No video playlists yet — name one above, then add saved links to
            it.
          </p>
        ) : (
          <ul
            data-testid="video-playlists-list"
            style={{ listStyle: 'none', padding: 0, margin: 0, display: 'grid', gap: 'var(--space-3)' }}
          >
            {playlists.map((playlist) => (
              <li
                key={playlist.id}
                ref={focusListId === playlist.id ? focusListRef : undefined}
                tabIndex={-1}
                data-playlist-row={playlist.id}
                style={{
                  border: '1px solid var(--border-subtle, #ccc)',
                  borderRadius: 8,
                  padding: 'var(--space-2)',
                }}
              >
                <div style={{ display: 'flex', flexWrap: 'wrap', gap: 'var(--space-2)', alignItems: 'center' }}>
                  <strong style={{ flex: '1 1 160px' }}>{playlist.name}</strong>
                  <span style={{ color: 'var(--fg-muted)' }}>
                    {playlist.entries.length === 1
                      ? '1 video'
                      : `${playlist.entries.length} videos`}
                  </span>
                  <button
                    type="button"
                    onClick={() => playList(playlist)}
                    style={{ minHeight: 'var(--target-min)' }}
                  >
                    Play list
                  </button>
                  <button
                    type="button"
                    aria-label={
                      confirmId === playlist.id
                        ? `Confirm delete ${playlist.name}`
                        : `Delete ${playlist.name}`
                    }
                    title={
                      confirmId === playlist.id
                        ? 'Click again to delete permanently'
                        : undefined
                    }
                    onClick={() => remove(playlist.id)}
                    style={{ minHeight: 'var(--target-min)' }}
                  >
                    {confirmId === playlist.id ? 'Confirm' : '✕'}
                  </button>
                </div>
                <div
                  style={{
                    display: 'flex',
                    flexWrap: 'wrap',
                    gap: 'var(--space-2)',
                    alignItems: 'center',
                    margin: 'var(--space-2) 0',
                  }}
                >
                  <select
                    aria-label={`Link to add to ${playlist.name}`}
                    value={picks[playlist.id] ?? ''}
                    onChange={(event) =>
                      setPicks((prev) => ({ ...prev, [playlist.id]: event.target.value }))
                    }
                    style={{ minHeight: 'var(--target-min)', flex: '2 1 220px' }}
                  >
                    <option value="">Add a saved link…</option>
                    {links.map((link) => (
                      <option key={link.id} value={link.id}>
                        {link.title}
                      </option>
                    ))}
                  </select>
                  <button
                    type="button"
                    disabled={(picks[playlist.id] ?? '') === ''}
                    onClick={() => addLink(playlist.id)}
                    style={{ minHeight: 'var(--target-min)' }}
                  >
                    Add
                  </button>
                </div>
                {playlist.entries.length === 0 ? (
                  <p style={{ color: 'var(--fg-muted)', margin: 0 }}>Empty list.</p>
                ) : (
                  <ol
                    style={{
                      margin: 0,
                      paddingLeft: 'var(--space-5)',
                      display: 'grid',
                      gap: 'var(--space-1)',
                    }}
                  >
                    {playlist.entries.map((entry) => (
                      <li
                        key={`${entry.position}-${entry.link_id}`}
                        style={{ display: 'flex', gap: 'var(--space-2)', alignItems: 'center', flexWrap: 'wrap' }}
                      >
                        {editing !== null &&
                        editing.playlistId === playlist.id &&
                        entry.kind === 'youtube' &&
                        editing.linkId === entry.link_id ? (
                          <form
                            style={{ display: 'flex', gap: 'var(--space-1)', flex: '1 1 180px' }}
                            onSubmit={(event) => {
                              event.preventDefault();
                              saveRename(entry.link_id as number);
                            }}
                          >
                            <input
                              value={editValue}
                              onChange={(event) => setEditValue(event.target.value)}
                              aria-label="New entry title"
                              autoFocus
                              maxLength={200}
                              style={{ minHeight: 'var(--target-min)', flex: '1 1 120px' }}
                            />
                            <button type="submit" style={{ minHeight: 'var(--target-min)' }}>
                              Save
                            </button>
                            <button
                              type="button"
                              onClick={() => setEditing(null)}
                              style={{ minHeight: 'var(--target-min)' }}
                            >
                              Cancel
                            </button>
                          </form>
                        ) : (
                          <>
                            {/* Type icon + duration (P2): a small mark so a
                                mixed list reads at a glance. The local
                                "missing" state is display-only; opvid
                                re-validates at play time. */}
                            <span aria-hidden="true">
                              {entry.kind === 'local' ? '🎞' : '▶'}
                            </span>
                            <span style={{ flex: '1 1 180px' }}>{entry.title}</span>
                            {/* An id-fallback title means oEmbed never
                                succeeded — offer retry + edit. */}
                            {entry.kind === 'youtube' && needsTitle(entry) ? (
                              <>
                                <button
                                  type="button"
                                  disabled={retrying[entry.link_id as number] === true}
                                  aria-label={`Retry title for ${entry.title}`}
                                  onClick={() => retryTitle(entry.link_id as number)}
                                  style={{ minHeight: 'var(--target-min)' }}
                                >
                                  {retrying[entry.link_id as number] === true ? '…' : 'Retry title'}
                                </button>
                                <button
                                  type="button"
                                  aria-label={`Rename ${entry.title}`}
                                  onClick={() => {
                                    setEditing({
                                      playlistId: playlist.id,
                                      linkId: entry.link_id as number,
                                    });
                                    setEditValue(entry.title);
                                  }}
                                  style={{ minHeight: 'var(--target-min)' }}
                                >
                                  ✎
                                </button>
                              </>
                            ) : null}
                          </>
                        )}
                        <button
                          type="button"
                          aria-label={`Move ${entry.title} up`}
                          disabled={entry.position === 0}
                          onClick={() => move(playlist.id, entry.position, entry.position - 1)}
                          style={{ minHeight: 'var(--target-min)' }}
                        >
                          ↑
                        </button>
                        <button
                          type="button"
                          aria-label={`Move ${entry.title} down`}
                          disabled={entry.position === playlist.entries.length - 1}
                          onClick={() => move(playlist.id, entry.position, entry.position + 1)}
                          style={{ minHeight: 'var(--target-min)' }}
                        >
                          ↓
                        </button>
                        <button
                          type="button"
                          aria-label={`Remove ${entry.title} from the list`}
                          onClick={() => removeEntry(playlist.id, entry.position)}
                          style={{ minHeight: 'var(--target-min)' }}
                        >
                          ✕
                        </button>
                      </li>
                    ))}
                  </ol>
                )}
              </li>
            ))}
          </ul>
        )}

        {/* Recently played (Package C): newest play events for saved-link
            videos, newest first. A row whose video_id was blanked
            (malformed link) renders title-only and is not playable — the
            dock drops such entries anyway. */}
        {recent.length > 0 ? (
          <section
            aria-labelledby="recently-played-heading"
            data-testid="recently-played"
            style={{ marginTop: 'var(--space-4)' }}
          >
            <h4 id="recently-played-heading">Recently played</h4>
            <ul
              aria-labelledby="recently-played-heading"
              style={{
                listStyle: 'none',
                padding: 0,
                margin: 0,
                display: 'grid',
                gap: 'var(--space-1)',
              }}
            >
              {recent.map((row) => {
                const recency = recencyLabel(row.played_at, nowSecs);
                return (
                  <li key={`${row.link_id}-${row.played_at}`}>
                    {row.video_id === '' ? (
                      <span style={{ color: 'var(--fg-muted)' }}>
                        {row.title} — {recency}
                      </span>
                    ) : (
                      <button
                        type="button"
                        aria-label={`Play ${row.title} (played ${recency})`}
                        onClick={() => playRecent(row)}
                        style={{ minHeight: 'var(--target-min)' }}
                      >
                        {row.title} — {recency}
                      </button>
                    )}
                  </li>
                );
              })}
            </ul>
          </section>
        ) : null}
      </div>
    </section>
  );
}
