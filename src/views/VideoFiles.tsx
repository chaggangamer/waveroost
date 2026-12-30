import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { usePlayback } from '../playback/PlaybackProvider';
import { useOwnVideoRegistration } from '../playback/ActiveSource';
import {
  videoAdd,
  videoChooseFile,
  videoList,
  videoOpenExternal,
  type VideoFileRow,
} from '../bridge';
import { useVideoDock, RepeatMenu } from './VideoDock';
import { videoPlaylistList, videoPlaylistAddManyLocals, videoPlaylistAddLocal, videoPlaylistCreate } from '../bridge';
import type { VideoPlaylist } from '../bridge';
import { nextLoopMode, type LoopMode } from './videoControls';
import { endedWithRepeat } from './queueDecisions';
import { VideoRowMenu } from './VideoRowMenu';

/**
 * The user's own video files (V4): local, picker-added clips served
 * through the restricted opvid:// protocol and played in a plain <video>
 * element. These are the user's OWN files, so an audio-only mode is
 * allowed here (LEGAL_BOUNDARIES §8 reserves that prohibition for the
 * YouTube player). The mutual-exclusion gate works both ways: starting a
 * clip pauses local audio AND the YouTube player; starting either of
 * those pauses the clip. Playback failures show a plain error with an
 * "open in system player" fallback.
 */

function messageOf(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

function formatSize(bytes: number): string {
  if (bytes >= 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024 / 1024).toFixed(1)} GiB`;
  if (bytes >= 1024 * 1024) return `${Math.round(bytes / 1024 / 1024)} MiB`;
  return `${Math.max(1, Math.round(bytes / 1024))} KiB`;
}

export function VideoFiles() {
  const dock = useVideoDock();
  const { actions, status } = usePlayback();
  const pauseLocal = useRef(actions.pause);
  pauseLocal.current = actions.pause;

  const [videos, setVideos] = useState<VideoFileRow[]>([]);
  const [current, setCurrent] = useState<VideoFileRow | null>(null);
  const [audioOnly, setAudioOnly] = useState(false);
  // Counted repeat (P1): the same core as the dock; the native loop
  // attribute is never set, replays go through the ended event.
  const [loop, setLoop] = useState<LoopMode>({ kind: 'off' });
  const [repeatsUsed, setRepeatsUsed] = useState(0);
  const loopRef = useRef<LoopMode>({ kind: 'off' });
  loopRef.current = loop;
  const repeatsUsedRef = useRef(0);
  repeatsUsedRef.current = repeatsUsed;
  const [rate, setRate] = useState(1);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const videoRef = useRef<HTMLVideoElement | null>(null);
  const [playing, setPlayingState] = useState(false);
  const [positionSec, setPositionSec] = useState(0);
  const [durationSec, setDurationSec] = useState(0);
  // P2: playlist picker state (multi-select + per-row add).
  const [playlists, setPlaylists] = useState<VideoPlaylist[]>([]);
  const [selected, setSelected] = useState<Record<number, boolean>>({});
  const [addNote, setAddNote] = useState<string | null>(null);

  // Register the clip with the unified active-source model so the bottom
  // bar and Now Playing show it (F2). Re-pushed on every state change.
  const ownSource = useMemo(
    () =>
      current === null
        ? null
        : {
            title: current.title,
            playing,
            positionSec,
            durationSec,
            loop,
            repeatsUsed: repeatsUsedRef.current,
            togglePlay: () => {
              const el = videoRef.current;
              if (el === null) return;
              if (el.paused) {
                void el.play();
              } else {
                el.pause();
              }
            },
            seek: (sec: number) => {
              if (videoRef.current !== null) {
                videoRef.current.currentTime = sec;
                setPositionSec(sec);
              }
            },
            cycleLoop: () => setLoop((m) => nextLoopMode(m)),
            next: () => playNeighbor(1),
            previous: () => playNeighbor(-1),
          },
    [current, playing, positionSec, durationSec, loop, repeatsUsedRef.current],
  );
  useOwnVideoRegistration(ownSource);

  const selectedIds = Object.entries(selected)
    .filter(([, on]) => on)
    .map(([id]) => Number(id));

  async function addSelectedTo(playlistId: number): Promise<void> {
    setAddNote(null);
    try {
      const added = await videoPlaylistAddManyLocals(playlistId, selectedIds);
      setSelected({});
      setAddNote(`Added ${added} clip${added === 1 ? '' : 's'} to the list`);
    } catch (err: unknown) {
      setAddNote(err instanceof Error ? err.message : String(err));
    }
  }

  async function addSelectedToNew(): Promise<void> {
    const name = window.prompt('New list name');
    if (name === null || name.trim() === '') return;
    try {
      const created = await videoPlaylistCreate(name);
      await addSelectedTo(created.id);
    } catch (err: unknown) {
      setAddNote(err instanceof Error ? err.message : String(err));
    }
  }

  /** Single-row add through the shared menu: one clip into
   *  one list, with the same note seam the batch bar uses. */
  async function addOneTo(playlistId: number, videoFileId: number): Promise<void> {
    setAddNote(null);
    try {
      await videoPlaylistAddLocal(playlistId, videoFileId);
      const list = playlists.find((playlist) => playlist.id === playlistId);
      setAddNote(`Added to ${list !== undefined ? `"${list.name}"` : 'the list'}`);
    } catch (err: unknown) {
      setAddNote(err instanceof Error ? err.message : String(err));
    }
  }

  async function addOneToNew(videoFileId: number, name: string): Promise<void> {
    setAddNote(null);
    try {
      const created = await videoPlaylistCreate(name);
      await videoPlaylistAddLocal(created.id, videoFileId);
      setAddNote(`Added to "${name}"`);
    } catch (err: unknown) {
      setAddNote(err instanceof Error ? err.message : String(err));
    }
  }

  const refresh = useCallback(() => {
    videoList()
      .then(setVideos)
      .catch((err: unknown) => setError(messageOf(err)));
    videoPlaylistList()
      .then(setPlaylists)
      .catch(() => undefined); // playlist loading is best-effort
  }, []);

  useEffect(() => {
    refresh();
  }, [refresh]);

  // Starting a clip pauses the YouTube player and local audio.
  function handlePlay(): void {
    dock.getPlayer()?.pauseVideo();
    pauseLocal.current();
  }

  // The YouTube player starting pauses the clip.
  useEffect(() => {
    if (dock.playing) {
      videoRef.current?.pause();
    }
  }, [dock.playing]);

  // LOCAL audio starting pauses the clip too (the other half of the
  // documented both-ways exclusion): the shared gate only holds the dock's
  // YouTube pauser, so an audio auto-advance while a clip plays would
  // otherwise leave both audible. Mirror of the dock.playing effect —
  // pause on the transition to Playing, not on every render.
  const audioPlaying = status?.state === 'Playing';
  const prevAudioPlaying = useRef(false);
  useEffect(() => {
    if (audioPlaying && !prevAudioPlaying.current) {
      videoRef.current?.pause();
    }
    prevAudioPlaying.current = audioPlaying;
  }, [audioPlaying]);

  // Clip playback state → the unified model + the local playing flag.
  useEffect(() => {
    const el = videoRef.current;
    if (el === null) return;
    const onPlay = (): void => {
      setPlayingState(true);
      handlePlay();
    };
    const onPause = (): void => setPlayingState(false);
    const onEnded = (): void => {
      setPlayingState(false);
      // Counted repeat: replay while replays remain (the element is
      // seeked to 0 and played again); otherwise nothing plays on.
      const step = endedWithRepeat(loopRef.current, repeatsUsedRef.current, 1, 0, 10_000);
      repeatsUsedRef.current = step.repeatsUsed;
      setRepeatsUsed(step.repeatsUsed);
      if (step.effect.kind === 'restart' && videoRef.current !== null) {
        videoRef.current.currentTime = 0;
        void videoRef.current.play();
      }
    };
    const onTime = (): void => {
      setPositionSec(el.currentTime);
      if (Number.isFinite(el.duration) && el.duration > 0) {
        setDurationSec(el.duration);
      }
    };
    el.addEventListener('play', onPlay);
    el.addEventListener('pause', onPause);
    el.addEventListener('ended', onEnded);
    el.addEventListener('timeupdate', onTime);
    return () => {
      el.removeEventListener('play', onPlay);
      el.removeEventListener('pause', onPause);
      el.removeEventListener('ended', onEnded);
      el.removeEventListener('timeupdate', onTime);
    };
  });

  function chooseAndAdd(): void {
    if (busy) return;
    setBusy(true);
    setError(null);
    videoChooseFile()
      .then((path) => {
        if (path === null) return; // the user cancelled the dialog
        return videoAdd(path).then(() => refresh());
      })
      .catch((err: unknown) => setError(messageOf(err)))
      .finally(() => setBusy(false));
  }

  function play(row: VideoFileRow): void {
    setError(null);
    setCurrent(row);
  }

  /** Play the neighbor clip in the VISIBLE list (Part 1B play context):
   *  Next/Previous walk the clips in the order the user sees, wrapping.
   *  A click still lands exactly on the clicked row. */
  function playNeighbor(direction: 1 | -1): void {
    if (current === null || videos.length < 2) return;
    const index = videos.findIndex((video) => video.id === current.id);
    if (index === -1) return;
    const nextIndex = (index + direction + videos.length) % videos.length;
    const neighbor = videos[nextIndex];
    if (neighbor !== undefined) play(neighbor);
  }

  function onVideoError(): void {
    setError('This file could not be played in the app.');
  }

  function openInSystemPlayer(): void {
    if (current === null) return;
    setError(null);
    videoOpenExternal(current.id).catch((err: unknown) =>
      setError(messageOf(err)),
    );
  }

  function changeRate(value: number): void {
    setRate(value);
    if (videoRef.current !== null) {
      videoRef.current.playbackRate = value;
    }
  }

  return (
    <section
      aria-labelledby="video-files-heading"
      data-testid="video-files"
      style={{ marginTop: 'var(--space-6)' }}
    >
      <h3 id="video-files-heading">Your own videos</h3>
      <div style={{ display: 'grid', gap: 'var(--space-2)', maxWidth: 640 }}>
        <p style={{ color: 'var(--fg-muted)' }}>
          Local clips you add yourself (mp4, webm, m4v). They stay on your
          disk and are never part of your music library.
        </p>
        <button
          type="button"
          disabled={busy}
          onClick={chooseAndAdd}
          style={{ minHeight: 'var(--target-min)', justifySelf: 'start' }}
        >
          {busy ? 'Working…' : 'Choose a video file…'}
        </button>

        {error !== null ? (
          <div role="alert" data-testid="video-files-error">
            <p style={{ color: 'var(--danger-text)', margin: 0 }}>{error}</p>
            {current !== null ? (
              <button
                type="button"
                onClick={openInSystemPlayer}
                style={{ minHeight: 'var(--target-min)' }}
              >
                Open in system player
              </button>
            ) : null}
          </div>
        ) : null}

        {current !== null ? (
          <>
            {/* Native controls give play/pause, seek, volume and
                fullscreen; loop, speed and audio-only sit below. */}
            <video
              ref={videoRef}
              data-testid="own-video"
              src={`http://opvid.localhost/v/${current.id}`}
              controls
              onError={onVideoError}
              onPlay={handlePlay}
              aria-label={current.title}
              style={{
                width: '100%',
                aspectRatio: '16 / 9',
                background: '#000',
                display: audioOnly ? 'none' : undefined,
              }}
            />
            <div
              role="group"
              aria-label="Own video controls"
              style={{ display: 'flex', flexWrap: 'wrap', gap: 'var(--space-2)', alignItems: 'center' }}
            >
              <RepeatMenu
                repeat={loop}
                repeatsUsed={repeatsUsedRef.current}
                onSelect={(next) => {
                  // A mode change starts a fresh counted-repeat run.
                  repeatsUsedRef.current = 0;
                  setRepeatsUsed(0);
                  setLoop(next);
                }}
              />
              <label style={{ display: 'flex', alignItems: 'center', gap: 'var(--space-1)' }}>
                <span style={{ color: 'var(--fg-muted)' }}>Speed</span>
                <select
                  value={rate}
                  /* The wrapping <label> names this select "Speed" — the
                     same words the user sees (WCAG 2.5.3 Label in Name).
                     No aria-label here: it would override the visible
                     label with a different string. */
                  onChange={(event) => changeRate(Number(event.target.value))}
                  style={{ minHeight: 'var(--target-min)' }}
                >
                  {[0.5, 0.75, 1, 1.25, 1.5, 1.75, 2].map((choice) => (
                    <option key={choice} value={choice}>
                      {choice}x
                    </option>
                  ))}
                </select>
              </label>
              <button
                type="button"
                aria-pressed={audioOnly}
                onClick={() => setAudioOnly((only) => !only)}
                style={{ minHeight: 'var(--target-min)' }}
              >
                {audioOnly ? 'Show video' : 'Audio only'}
              </button>
            </div>
            {audioOnly ? (
              <p role="status" style={{ color: 'var(--fg-muted)', margin: 0 }}>
                Audio-only mode (your own file): sound keeps playing while the
                picture is hidden.
              </p>
            ) : null}
          </>
        ) : null}

        {videos.length === 0 ? (
          <p data-testid="video-files-empty" style={{ color: 'var(--fg-muted)' }}>
            No videos added yet — use "Add videos" above to pick your own
            files; they stay on this machine.
          </p>
        ) : (
          <ul
            data-testid="video-files-list"
            style={{ listStyle: 'none', padding: 0, margin: 0, display: 'grid', gap: 'var(--space-1)' }}
          >
            {selectedIds.length > 0 ? (
              <li style={{ display: 'flex', gap: 'var(--space-2)', alignItems: 'center', flexWrap: 'wrap' }}>
                <span>Add {selectedIds.length} selected to playlist</span>
                <select
                  aria-label="Playlist to add the selected clips to"
                  defaultValue=""
                  onChange={(event) => {
                    const value = event.target.value;
                    if (value === 'new') void addSelectedToNew();
                    else if (value !== '') void addSelectedTo(Number(value));
                  }}
                  style={{ minHeight: 'var(--target-min)' }}
                >
                  <option value="" disabled>
                    Choose a list…
                  </option>
                  {playlists.map((playlist) => (
                    <option key={playlist.id} value={playlist.id}>
                      {playlist.name}
                    </option>
                  ))}
                  <option value="new">New list…</option>
                </select>
              </li>
            ) : null}
            {addNote !== null ? (
              <li role="status" data-testid="video-files-add-note" style={{ color: 'var(--fg-muted)' }}>
                {addNote}
              </li>
            ) : null}
            {videos.map((video) => (
              <li
                key={video.id}
                style={{ display: 'flex', gap: 'var(--space-2)', alignItems: 'center', flexWrap: 'wrap' }}
              >
                <input
                  type="checkbox"
                  aria-label={`Select clip ${video.title}`}
                  checked={selected[video.id] === true}
                  onChange={(event) =>
                    setSelected((prev) => ({ ...prev, [video.id]: event.target.checked }))
                  }
                  style={{ minHeight: 'var(--target-min)' }}
                />
                <button
                  type="button"
                  onClick={() => play(video)}
                  aria-label={`Play ${video.title}`}
                  style={{
                    minHeight: 'var(--target-min)',
                    flex: '1 1 180px',
                    textAlign: 'left',
                    background: 'none',
                    border: 'none',
                    cursor: 'pointer',
                    color: 'inherit',
                    padding: 0,
                  }}
                >
                  {video.title}
                  {video.duration_ms !== null
                    ? ` · ${Math.round(video.duration_ms / 1000)} s`
                    : ''}
                  {` · ${formatSize(video.size_bytes)}`}
                </button>
                <VideoRowMenu
                  playlists={playlists}
                  label={video.title}
                  onAdd={(playlistId) => void addOneTo(playlistId, video.id)}
                  onCreateNew={(name) => void addOneToNew(video.id, name)}
                />
              </li>
            ))}
          </ul>
        )}
      </div>
    </section>
  );
}
