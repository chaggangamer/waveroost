import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  addLibraryLocation,
  chooseAudioFiles,
  chooseLibraryFolder,
  favoriteList,
  favoriteToggle,
  libraryBrowse,
  libraryCount,
  libraryGroups,
  libraryImportFiles,
  libraryRemoveLocation,
  libraryRemoveTrack,
  libraryRemovedTracks,
  libraryRestoreRemovedTracks,
  libraryScan,
  libraryScanCancel,
  libraryScanStatus,
  libraryTrackDetails,
  linkList,
  linkOpenExternal,
  listLibraryLocations,
  onFileDrop,
  playlistAddTracks,
  playlistCreate,
  playlistList,
  queueAppend,
  queuePlayInContext,
  queuePlayLater,
  queuePlayNext,
  videoPlaylistAddLink,
  videoPlaylistCreate,
  videoPlaylistList,
  type BrowseOptions,
  type LibraryGroup,
  type LibraryGroupKind,
  type LibraryGroupPage,
  type LibraryLocation,
  type LibraryOrder,
  type LibraryPage,
  type Link,
  type Playlist,
  type RemovedTrack,
  type ScanEvent,
  type ScanStatus,
  type Track,
  type TrackDetails,
  type VideoPlaylist,
} from '../bridge';
import { formatMs } from '../playback/format';
import { artworkUrlFromRelPath } from './artworkUrl';
import {
  NEW_PLAYLIST_ID,
  buildPlayContext,
  displayAlbum,
  isPlayableTrack,
  mergeRootWarnings,
  missingTrackMessage,
  normalizePlaylistName,
  playlistPickerOptions,
  removalConfirmMessage,
  removeConfirmStep,
  toggleTrackSelection,
} from './libraryActions';
import {
  libraryContentState,
  matchesQuery,
  youtubeItem,
} from './libraryItems';
import { VideoRowMenu } from './VideoRowMenu';
import { useVideoDock } from './VideoDock';

const PAGE_SIZE = 100;
const EMPTY_PAGE: LibraryPage = { items: [], next_after: null };
const DEFAULT_BROWSE: BrowseOptions = {
  query: '', order: 'library', artist_id: null, album_id: null, year: null, unplayed_only: false,
};

/**
 * Library panel — proves the scan -> ingest -> query vertical
 * with the real backend: locations registered, scan runs with visible
 * progress, windowed track list (keyset pages, server-side cap), search
 * through the FTS seam, and click-to-play through the existing player seam.
 * NOT the final library experience (V1 plan spike scope).
 */
export function LibraryPanel() {
  // The shared video dock (official embedded player) hands a single saved
  // link to playback; the dock re-validates the link id (linkVideoId) and
  // drops blank ids, so a malformed row can never reach the player.
  const dock = useVideoDock();
  const [count, setCount] = useState<number | null>(null);
  const [scan, setScan] = useState<ScanStatus | null>(null);
  const [page, setPage] = useState<LibraryPage>(EMPTY_PAGE);
  const [tracks, setTracks] = useState<Track[]>([]);
  const [links, setLinks] = useState<Link[]>([]);
  const [browse, setBrowse] = useState<BrowseOptions>(DEFAULT_BROWSE);
  const [groupView, setGroupView] = useState<LibraryGroupKind | null>(null);
  const [groupName, setGroupName] = useState<string | null>(null);
  const [detailsFor, setDetailsFor] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const browseRef = useRef(DEFAULT_BROWSE);
  const pageRequest = useRef(0);
  // Favorites (audit item 2): persisted in the settings table.
  const [favorites, setFavorites] = useState<Set<number>>(new Set());
  // Playlist picker (audit item 2): which row's picker is open + the
  // playlists it offers.
  const [pickerFor, setPickerFor] = useState<number | null>(null);
  const [playlists, setPlaylists] = useState<Playlist[]>([]);
  const [newPlaylistName, setNewPlaylistName] = useState('');
  // Two-step removal confirm for missing rows (audit item 7): which row is
  // armed; null = nothing armed.
  const [removeArmedFor, setRemoveArmedFor] = useState<number | null>(null);
  // Multi-select (request 4): the checked track ids + a pending removal
  // confirm for the "Remove selected (N)" action.
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [bulkRemoveArmed, setBulkRemoveArmed] = useState(false);
  // Library folders management (request 5): registered locations, the
  // armed folder id for its two-step confirm, and per-location busy state.
  const [locations, setLocations] = useState<LibraryLocation[]>([]);
  const [locationArmed, setLocationArmed] = useState<number | null>(null);
  // Removed-track restore control (request 2): guard rows, panel visibility,
  // and per-row busy state.
  const [removedTracks, setRemovedTracks] = useState<RemovedTrack[]>([]);
  const [restoreOpen, setRestoreOpen] = useState(false);
  // One in-flight add-to-playlist at a time: the shell deliberately allows
  // the same track twice in a playlist, so a rapid double-click on a choice
  // would otherwise create a duplicate row.
  const [pickerBusy, setPickerBusy] = useState(false);
  // Saved YouTube rows: the video playlists offered by each
  // row's add-to-playlist menu, and per-row inline feedback.
  const [videoPlaylists, setVideoPlaylists] = useState<VideoPlaylist[]>([]);
  const [ytFeedback, setYtFeedback] = useState<Record<number, { ok: boolean; text: string }>>({});
  // Empty-library hint: the folder-add flow is the primary recovery step.
  const [addingFolder, setAddingFolder] = useState(false);

  const refreshCount = useCallback(() => {
    libraryCount()
      .then(setCount)
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : String(err)),
      );
  }, []);

  // Favorites (migration 0006): ids come from the server-side table; the
  // toggle is a server transaction, so rapid clicks can never lose an
  // update. A failed read degrades to "no favorites", never an error
  // banner.
  useEffect(() => {
    favoriteList()
      .then((ids) => setFavorites(new Set(ids)))
      .catch(() => undefined);
  }, []);

  // Saved YouTube references: fetched on every panel mount —
  // navigating away and back re-fetches, so a link saved on the Links page
  // appears in the Library without any re-add or manual refresh.
  useEffect(() => {
    linkList()
      .then(setLinks)
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : String(err)),
      );
    // Best-effort: the add-to-playlist menus need the video playlists; a
    // failed read only hides the menu choices, never the rows.
    videoPlaylistList()
      .then(setVideoPlaylists)
      .catch(() => undefined);
    // Library folders management (request 5): registered roots. A failed
    // read only hides the manager, never the rows.
    listLibraryLocations()
      .then(setLocations)
      .catch(() => undefined);
    // Removed-track guard rows (request 2): fetched on mount so the
    // Restore control can show how many are pending without opening it.
    libraryRemovedTracks()
      .then(setRemovedTracks)
      .catch(() => undefined);
  }, []);

  const loadPage = useCallback((afterId: number, append: boolean, options: BrowseOptions) => {
    const request = ++pageRequest.current;
    libraryBrowse(options, afterId, PAGE_SIZE)
      .then((next) => {
        if (request !== pageRequest.current) return;
        setTracks((prev) => (append ? [...prev, ...next.items] : next.items));
        setPage(next);
      })
      .catch((err: unknown) => {
        if (request === pageRequest.current) setError(err instanceof Error ? err.message : String(err));
      });
  }, []);

  useEffect(() => {
    refreshCount();
    loadPage(0, false, browseRef.current);
    libraryScanStatus()
      .then(setScan)
      .catch(() => undefined); // first poll may race startup — non-fatal
  }, [loadPage, refreshCount]);

  // Recovery poll: after a webview reload the
  // typed channel is gone; while a scan is running, poll the one-shot
  // status at low frequency so progress/completion still surface.
  useEffect(() => {
    if (!scan?.running) return;
    const timer = window.setInterval(() => {
      libraryScanStatus()
        .then(setScan)
        .catch(() => undefined);
    }, 1000);
    return () => window.clearInterval(timer);
  }, [scan?.running]);

  const onScanEvent = useCallback((event: ScanEvent): void => {
    switch (event.type) {
      case 'started':
        setScan((prev) => ({
          running: true,
          files_seen: 0,
          ingested: 0,
          failed: 0,
          skipped_unsupported: 0,
          unchanged: 0,
          cancelled: false,
          elapsed_ms: null,
          root: event.root,
          error: null,
          missing_flagged: 0,
          relinked: 0,
          root_warnings: mergeRootWarnings(prev?.root_warnings, event.root_warnings),
        }));
        break;
      case 'progress':
        setScan((prev) =>
          prev === null
            ? prev
            : {
                ...prev,
                running: true,
                files_seen: event.files_seen,
                ingested: event.ingested,
                failed: event.failed,
                unchanged: event.unchanged,
              },
        );
        break;
      case 'completed':
        setScan((prev) =>
          prev === null
            ? prev
            : {
                ...prev,
                running: false,
                cancelled: event.cancelled,
                elapsed_ms: event.elapsed_ms,
                ingested: event.ingested,
                // FR-L11 reconciliation results, shown on completion.
                missing_flagged: event.missing_flagged,
                relinked: event.relinked,
              },
        );
        refreshCount();
        loadPage(0, false, browseRef.current);
        break;
      case 'failed':
        setScan((prev) =>
          prev === null ? prev : { ...prev, running: false, error: event.message },
        );
        libraryScanStatus().then(setScan).catch(() => setError(event.message));
        refreshCount();
        loadPage(0, false, browseRef.current);
        break;
    }
  }, [loadPage, refreshCount]);

  const runLibraryAction = useCallback((action: () => Promise<void>): void => {
    setError(null);
    action().catch((err: unknown) =>
      setError(err instanceof Error ? err.message : String(err)),
    );
  }, []);

  useEffect(() => {
    let disposed = false;
    let stopListening: (() => void) | undefined;
    onFileDrop((event) => {
      if (!disposed && event.type === 'drop' && event.paths.length > 0) {
        runLibraryAction(() => libraryImportFiles(event.paths, onScanEvent));
      }
    }).then((unlisten) => {
      if (disposed) unlisten();
      else stopListening = unlisten;
    }).catch((err: unknown) => {
      if (!disposed) setError(err instanceof Error ? err.message : String(err));
    });
    return () => {
      disposed = true;
      stopListening?.();
    };
  }, [onScanEvent, runLibraryAction]);

  function cancelScan(): void {
    libraryScanCancel().catch((err: unknown) =>
      setError(err instanceof Error ? err.message : String(err)),
    );
  }

  /** The empty-library recovery step: the same folder-add
   *  flow as the toolbar button, so the hint is actionable in place. */
  async function addMusicFolder(): Promise<void> {
    if (addingFolder) return;
    setAddingFolder(true);
    setError(null);
    try {
      const path = await chooseLibraryFolder();
      if (path !== null) {
        await addLibraryLocation(path);
        await libraryScan(onScanEvent);
      }
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setAddingFolder(false);
    }
  }

  /** Adds a saved YouTube reference to a video playlist from its Library
   *  row. The backend refuses duplicates; the refusal shows
   *  inline on the row. */
  function addLinkToPlaylist(link: Link, playlistId: number): void {
    const playlist = videoPlaylists.find((list) => list.id === playlistId);
    setYtFeedback((prev) => {
      const next = { ...prev };
      delete next[link.id];
      return next;
    });
    videoPlaylistAddLink(playlistId, link.id)
      .then(() => {
        setYtFeedback((prev) => ({
          ...prev,
          [link.id]: {
            ok: true,
            text: playlist !== undefined ? `Added to "${playlist.name}".` : 'Added to the playlist.',
          },
        }));
      })
      .catch((err: unknown) =>
        setYtFeedback((prev) => ({
          ...prev,
          [link.id]: {
            ok: false,
            text: err instanceof Error ? err.message : String(err),
          },
        })),
      );
  }

  function addLinkToNew(link: Link, name: string): void {    setYtFeedback((prev) => {
      const next = { ...prev };
      delete next[link.id];
      return next;
    });
    videoPlaylistCreate(name)
      .then((created) => videoPlaylistAddLink(created.id, link.id))
      .then(() => {
        setYtFeedback((prev) => ({
          ...prev,
          [link.id]: { ok: true, text: `Added to "${name}".` },
        }));
      })
      .catch((err: unknown) =>
        setYtFeedback((prev) => ({
          ...prev,
          [link.id]: {
            ok: false,
            text: err instanceof Error ? err.message : String(err),
          },
        })),
      );
  }

  /** "Play here" for a saved YouTube row: one entry handed to
   *  the shared dock — the same hand-off the video playlist manager uses;
   *  no extraction, no queueing into the audio engine.
   *
   *  Play-context capture: the currently visible YouTube rows (search-
   *  filtered, current order) become the context — Next/Previous walk the
   *  visible list starting at the clicked row. The dock caps the
   *  snapshot; later filter changes never reorder a running context. */
  function playLinkHere(link: Link): void {
    setError(null);
    const context = youtubeItems.map((item) => ({
      linkId: item.link.id,
      videoId: item.link.video_id,
      title: item.link.title,
    }));
    const startIndex = Math.max(
      0,
      context.findIndex((entry) => entry.linkId === link.id),
    );
    dock.playList(context, startIndex);
  }

  function playTrack(track: Track): void {
    // FR-Q1: playing a track plays it IN CONTEXT — the currently visible
    // (filtered) list is the context; the clicked track starts it.
    // Audit 2026-11-25 items 7 + 9: missing rows are excluded, the clicked
    // row is refused when missing, and the context is capped to the
    // backend limit so a large library still plays.
    setError(null);
    const context = buildPlayContext(tracks, track.id);
    if (context === null) {
      setError(
        isPlayableTrack(track)
          ? 'nothing to play in this view'
          : missingTrackMessage(track),
      );
      return;
    }
    queuePlayInContext(context.ids, context.startId).catch((err: unknown) =>
      setError(err instanceof Error ? err.message : String(err)),
    );
  }

  function queueAction(fn: () => Promise<void>): void {
    setError(null);
    fn().catch((err: unknown) =>
      setError(err instanceof Error ? err.message : String(err)),
    );
  }

  /** Queue one row, refusing missing rows silently-queued (item 7). */
  function queueOne(track: Track, op: (id: number) => Promise<void>): void {
    if (!isPlayableTrack(track)) {
      setError(missingTrackMessage(track));
      return;
    }
    queueAction(() => op(track.id));
  }

  function favorite(track: Track): void {
    // Server-side toggle (favorites table): the returned state is the
    // truth — optimistic local flips are not needed because the command
    // round-trip is fast and the transaction makes rapid toggles safe.
    favoriteToggle(track.id)
      .then((nowFavorite) => {
        setFavorites((prev) => {
          const next = new Set(prev);
          if (nowFavorite) {
            next.add(track.id);
          } else {
            next.delete(track.id);
          }
          return next;
        });
      })
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : String(err)),
      );
  }

  /**
   * Two-step removal of a row (audit item 7, generalized by requests 1-3):
   * the first click arms the row, the second click on the SAME row
   * executes after the owner-spec confirm copy is shown. Works for present
   * AND missing rows; the backend deletes only the DB row, guards the path
   * against re-ingest, and never touches the file on disk.
   */
  function removeMissing(track: Track): void {
    const step = removeConfirmStep(removeArmedFor, track.id);
    switch (step.kind) {
      case 'arm':
        setError(null);
        setRemoveArmedFor(track.id);
        return;
      case 'disarm':
        setRemoveArmedFor(null);
        return;
      case 'execute':
        setRemoveArmedFor(null);
        setError(null);
        // The generalized command handles both row kinds; the old
        // missing-only command stays registered for compatibility.
        libraryRemoveTrack(track.id)
          .then(() => {
            setSelected((prev) => {
              const next = new Set(prev);
              next.delete(track.id);
              return next;
            });
            refreshCount();
            loadPage(0, false, browseRef.current);
            // The path is now guarded; keep the restore list current.
            libraryRemovedTracks().then(setRemovedTracks).catch(() => undefined);
          })
          .catch((err: unknown) =>
            setError(err instanceof Error ? err.message : String(err)),
          );
        return;
    }
  }

  /** Multi-select checkbox (request 4): pure toggle from libraryActions. */
  function toggleSelect(trackId: number): void {
    setSelected((prev) => toggleTrackSelection(prev, trackId));
  }

  /**
   * "Remove selected (N)" (request 4): the same two-step confirm as a
   * single-row removal; execution fans out per track through the same
   * generalized command.
   */
  function removeSelected(): void {
    if (selected.size === 0) return;
    if (!bulkRemoveArmed) {
      setError(null);
      setBulkRemoveArmed(true);
      return;
    }
    setBulkRemoveArmed(false);
    setError(null);
    const ids = [...selected];
    Promise.all(ids.map((id) => libraryRemoveTrack(id)))
      .then(() => {
        setSelected(new Set());
        refreshCount();
        loadPage(0, false, browseRef.current);
        libraryRemovedTracks().then(setRemovedTracks).catch(() => undefined);
      })
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : String(err)),
      );
  }

  /**
   * Remove a registered library folder (request 5): the same two-step
   * confirm; the backend deletes the location row + the tracks' rows under
   * it (paths guarded), files on disk untouched.
   */
  function removeFolder(location: LibraryLocation): void {
    if (locationArmed !== location.id) {
      setError(null);
      setLocationArmed(location.id);
      return;
    }
    setLocationArmed(null);
    setError(null);
    libraryRemoveLocation(location.id)
      .then(() => {
        setLocations((prev) => prev.filter((l) => l.id !== location.id));
        refreshCount();
        loadPage(0, false, browseRef.current);
        libraryRemovedTracks().then(setRemovedTracks).catch(() => undefined);
      })
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : String(err)),
      );
  }

  /**
   * Restore (request 2): clears guard rows so the next scan re-ingests.
   * NO automatic scan is triggered here — the scan events flow through the
   * panel's single `onScanEvent` channel, so the user pressing Scan is the
   * simpler correct behavior (documented at the Rust seam too: the shell
   * has no scan-channel access to auto-start one safely).
   */
  function restore(path: string | null): void {
    setError(null);
    libraryRestoreRemovedTracks(path)
      .then(() => libraryRemovedTracks().then(setRemovedTracks))
      .then(() => {
        if (path === null) setRestoreOpen(false);
      })
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : String(err)),
      );
  }

  function openPicker(track: Track): void {
    setError(null);
    if (!isPlayableTrack(track)) {
      setError(missingTrackMessage(track));
      return;
    }
    setPickerFor(track.id);
    setNewPlaylistName('');
    playlistList()
      .then(setPlaylists)
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : String(err)),
      );
  }

  /** Add the pending row to `playlistId`, creating the playlist first when
   *  the create-new entry was chosen (item 2). One in-flight add at a
   *  time (duplicate-row guard). */
  function addToPlaylist(trackId: number, playlistId: number): void {
    if (pickerBusy) return;
    setError(null);
    const finish = (): void => {
      setPickerBusy(false);
      setPickerFor(null);
      setNewPlaylistName('');
    };
    if (playlistId === NEW_PLAYLIST_ID) {
      const name = normalizePlaylistName(newPlaylistName);
      if (name === null) {
        setError('enter a playlist name (1–120 characters)');
        return;
      }
      setPickerBusy(true);
      playlistCreate(name)
        .then((created) => playlistAddTracks(created.id, [trackId]))
        .then(finish)
        .catch((err: unknown) => {
          setPickerBusy(false);
          setError(err instanceof Error ? err.message : String(err));
        });
      return;
    }
    setPickerBusy(true);
    playlistAddTracks(playlistId, [trackId])
      .then(finish)
      .catch((err: unknown) => {
        setPickerBusy(false);
        setError(err instanceof Error ? err.message : String(err));
      });
  }

  function applyFilters(changes: Partial<BrowseOptions>): void {
    const options = { ...browseRef.current, ...changes };
    browseRef.current = options;
    setBrowse(options);
    setTracks([]);
    setPage(EMPTY_PAGE);
    setDetailsFor(null);
    setError(null);
    loadPage(0, false, options);
  }

  function chooseGroup(kind: LibraryGroupKind, group: LibraryGroup): void {
    setGroupName(group.name);
    setGroupView(null);
    applyFilters({
      artist_id: kind === 'artist' ? group.id : null,
      album_id: kind === 'album' ? group.id : null,
      query: '',
    });
  }

  const scanning = scan?.running ?? false;
  const localOnly = browse.artist_id !== null || browse.album_id !== null || browse.year !== null
    || browse.unplayed_only || browse.order === 'recently_played';
  // Local tracks first; saved YouTube references live in their
  // own section below (same query filter, separate list).
  const localItems = useMemo<{ source: 'local'; track: Track }[]>(
    () => tracks.map((track) => ({ source: 'local' as const, track })),
    [tracks],
  );
  const youtubeItems = useMemo(() => {
    if (localOnly) return [];
    return links
      .map(youtubeItem)
      .filter((item) => matchesQuery(item, browse.query)) as { source: 'youtube'; link: Link }[];
  }, [tracks, links, browse.query, localOnly]);
  const visibleCount = localItems.length + youtubeItems.length;
  const contentState = libraryContentState(
    count, localOnly ? 0 : links.length, browse.query || (localOnly ? 'active filter' : ''), visibleCount,
  );

  return (
    <section aria-labelledby="library-heading" style={{ marginTop: 'var(--space-6)' }}>
      <h2 id="library-heading">Library</h2>
      <div style={{ display: 'grid', gap: 'var(--space-2)', maxWidth: 640 }}>
        <p>
          tracks: <strong data-testid="library-count">{count ?? '…'}</strong>
          <span> · saved music references: <strong data-testid="library-link-count">{links.length}</strong></span>
          {scan !== null && scan.root !== null ? <span> — last root: {scan.root}</span> : null}
        </p>
        {count === 0 && links.length === 0 && !scanning ? (
          <div data-testid="library-empty" style={{ display: 'grid', gap: 'var(--space-2)', justifyItems: 'start' }}>
            <p style={{ color: 'var(--fg-muted)', margin: 0 }}>
              Your library is empty — add a music folder to scan, add
              individual audio files, or save a YouTube reference on the
              Links page.
            </p>
            <button
              type="button"
              disabled={addingFolder}
              style={{ minHeight: 'var(--target-min)' }}
              onClick={() => runLibraryAction(() => addMusicFolder())}
            >
              {addingFolder ? 'Working…' : 'Add music folder'}
            </button>
          </div>
        ) : null}
        <div style={{ display: 'flex', gap: 'var(--space-2)', flexWrap: 'wrap' }}>
          <button type="button" disabled={scanning} style={{ minHeight: 'var(--target-min)' }}
            onClick={() => runLibraryAction(async () => {
              const path = await chooseLibraryFolder();
              if (path === null) return;
              await addLibraryLocation(path);
              await libraryScan(onScanEvent);
            })}>
            Add music folder
          </button>
          <button type="button" disabled={scanning} style={{ minHeight: 'var(--target-min)' }}
            onClick={() => runLibraryAction(async () => {
              const paths = await chooseAudioFiles();
              if (paths?.length) await libraryImportFiles(paths, onScanEvent);
            })}>
            Add audio files
          </button>
          <button type="button" disabled={scanning} style={{ minHeight: 'var(--target-min)' }}
            onClick={() => runLibraryAction(() => libraryScan(onScanEvent))}>
            Scan library
          </button>
          {scanning ? (
            <button type="button" style={{ minHeight: 'var(--target-min)' }} onClick={cancelScan}>
              Cancel scan
            </button>
          ) : null}
        </div>
        {scanning ? (
          <p data-testid="scan-progress" role="status">
            scanning… seen {scan?.files_seen ?? 0} · ingested {scan?.ingested ?? 0} · failed{' '}
            {scan?.failed ?? 0} · skipped {scan?.skipped_unsupported ?? 0}
          </p>
        ) : null}
        {!scanning && scan !== null && (scan.relinked ?? 0) + (scan.missing_flagged ?? 0) > 0 ? (
          <p data-testid="scan-reconcile" role="status">
            reconciliation: {scan.relinked} moved re-linked, {scan.missing_flagged} missing
          </p>
        ) : null}
        {/* Audit item 3: invalid/offline roots are skipped, never fatal —
            the per-root warnings stay visible. */}
        {scan !== null && (scan.root_warnings ?? []).length > 0 ? (
          <div data-testid="scan-root-warnings" role="status">
            <p style={{ color: 'var(--fg-muted)', margin: 0 }}>
              Some music folders were skipped:
            </p>
            <ul style={{ margin: 'var(--space-1) 0 0', paddingLeft: 'var(--space-4)' }}>
              {(scan.root_warnings ?? []).map((warning) => (
                <li key={warning} style={{ color: 'var(--fg-muted)', fontSize: 'var(--font-size-sm)' }}>
                  {warning}
                </li>
              ))}
            </ul>
          </div>
        ) : null}
        {!scanning && scan !== null && (scan.cancelled || scan.error !== null) ? (
          <p role="alert" data-testid="scan-result">
            {scan.error !== null
              ? `scan error: ${scan.error}`
              : `scan cancelled after ${scan.files_seen} files (completed batches kept)`}
          </p>
        ) : null}
        {/* Request 2: the Restore control — visible only when guard rows
            exist. Restoring clears guards; the user presses Scan to
            re-ingest (no auto-scan: the scan event channel belongs to this
            panel's UI flow only). */}
        {removedTracks.length > 0 ? (
          <div data-testid="removed-tracks" style={{ display: 'grid', gap: 'var(--space-2)', justifyItems: 'start' }}>
            <div style={{ display: 'flex', gap: 'var(--space-2)', flexWrap: 'wrap', alignItems: 'center' }}>
              <span style={{ color: 'var(--fg-muted)' }}>
                {removedTracks.length} removed from the library {removedTracks.length === 1 ? 'track is' : 'tracks are'} kept off future scans
              </span>
              <button type="button" aria-expanded={restoreOpen}
                onClick={() => setRestoreOpen(!restoreOpen)}>
                {restoreOpen ? 'Hide' : 'Restore removed tracks'}
              </button>
            </div>
            {restoreOpen ? (
              <ul data-testid="removed-tracks-list" style={{ listStyle: 'none', padding: 0, margin: 0, display: 'grid', gap: 'var(--space-1)' }}>
                {removedTracks.map((removed) => (
                  <li key={removed.path} style={{ display: 'flex', gap: 'var(--space-2)', alignItems: 'center', flexWrap: 'wrap' }}>
                    <span className="lib-removed-path" title={removed.path} style={{ maxWidth: 420, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                      {removed.path}
                    </span>
                    <button type="button" aria-label={`Restore ${removed.path}`}
                      onClick={() => restore(removed.path)}>
                      Restore
                    </button>
                  </li>
                ))}
                <li>
                  <button type="button" data-testid="restore-all" onClick={() => restore(null)}>
                    Restore all
                  </button>
                  <span style={{ color: 'var(--fg-muted)', marginInlineStart: 'var(--space-2)' }}>
                    then press Scan library to bring them back
                  </span>
                </li>
              </ul>
            ) : null}
          </div>
        ) : null}
        {/* Request 5: registered folders management. */}
        {locations.length > 0 ? (
          <div data-testid="library-folders" style={{ display: 'grid', gap: 'var(--space-1)' }}>
            <h3 style={{ margin: 'var(--space-2) 0 0' }}>Library folders</h3>
            <ul style={{ listStyle: 'none', padding: 0, margin: 0, display: 'grid', gap: 'var(--space-1)' }}>
              {locations.map((location) => (
                <li key={location.id} style={{ display: 'flex', gap: 'var(--space-2)', alignItems: 'center', flexWrap: 'wrap' }}>
                  <span className="lib-removed-path" title={location.path} style={{ maxWidth: 420, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                    {location.path}
                  </span>
                  {locationArmed === location.id ? (
                    <>
                      <span className="lib-confirm-text" role="status">
                        {removalConfirmMessage(`this folder's tracks`)}
                      </span>
                      <button type="button" aria-label={`Confirm remove folder ${location.path}`}
                        onClick={() => removeFolder(location)}>
                        Remove
                      </button>
                      <button type="button" onClick={() => setLocationArmed(null)}>
                        Cancel
                      </button>
                    </>
                  ) : (
                    <button type="button" aria-label={`Remove folder ${location.path}`}
                      title="Removes the folder's tracks from the library; files on disk are untouched"
                      onClick={() => removeFolder(location)}>
                      Remove folder
                    </button>
                  )}
                </li>
              ))}
            </ul>
          </div>
        ) : null}
        <div className="lib-browse-controls" role="group" aria-label="Browse library">
          <button type="button" aria-pressed={groupView === null} onClick={() => setGroupView(null)}>Tracks</button>
          <button type="button" aria-pressed={groupView === 'album'} onClick={() => setGroupView('album')}>Albums</button>
          <button type="button" aria-pressed={groupView === 'artist'} onClick={() => setGroupView('artist')}>Artists</button>
        </div>
        {groupView !== null ? (
          <LibraryGroups key={groupView} kind={groupView} onChoose={(group) => chooseGroup(groupView, group)} />
        ) : (
          <>
            {groupName !== null ? (
              <p>Showing {groupName}{' '}
                <button type="button" onClick={() => {
                  setGroupName(null);
                  applyFilters({ artist_id: null, album_id: null });
                }}>Clear group</button>
              </p>
            ) : null}
        <div className="lib-browse-controls" role="group" aria-label="Track filters">
          <label>
            Sort tracks{' '}
            <select value={browse.order} onChange={(event) => {
              const order = event.target.value as LibraryOrder;
              applyFilters({ order, unplayed_only: order === 'recently_played' ? false : browse.unplayed_only });
            }}>
              <option value="library">Library order</option>
              <option value="artist">Artist</option>
              <option value="album">Album</option>
              <option value="year">Year</option>
              <option value="recently_added">Recently added</option>
              <option value="recently_played">Recently played</option>
            </select>
          </label>
          <label>Year{' '}
            <input type="number" min={1} max={9999} className="lib-year-filter" value={browse.year ?? ''}
              onChange={(event) => {
                const value = event.target.valueAsNumber;
                if (event.target.value === '' || (Number.isInteger(value) && value >= 1 && value <= 9999)) {
                  applyFilters({ year: event.target.value === '' ? null : value });
                }
              }} />
          </label>
          <label>
            <input type="checkbox" checked={browse.unplayed_only}
              disabled={browse.order === 'recently_played'}
              onChange={(event) => applyFilters({ unplayed_only: event.target.checked })} />
            Unplayed only
          </label>
        </div>
        <label style={{ display: 'grid', gap: 'var(--space-1)' }}>
          Search library
          <input
            type="search"
            value={browse.query}
            maxLength={256}
            onChange={(event) => applyFilters({ query: event.target.value })}
            placeholder="title, artist, album…"
            aria-label="Search library"
            style={{ minHeight: 'var(--target-min)' }}
          />
        </label>
        {/* Request 4: the multi-select action bar — visible only when a
            selection exists; the same two-step confirm as single removal. */}
        {selected.size > 0 ? (
          <div className="lib-bulk-bar" role="group" aria-label="Selected tracks">
            <span data-testid="bulk-count">{selected.size} selected</span>
            {bulkRemoveArmed ? (
              <>
                <span className="lib-confirm-text" role="status">
                  {removalConfirmMessage(`${selected.size} selected track${selected.size === 1 ? '' : 's'}`)}
                </span>
                <button type="button" data-testid="bulk-remove-confirm"
                  onClick={removeSelected}>
                  Remove
                </button>
                <button type="button" onClick={() => setBulkRemoveArmed(false)}>
                  Cancel
                </button>
              </>
            ) : (
              <button type="button" data-testid="bulk-remove-arm" onClick={removeSelected}>
                Remove selected ({selected.size})
              </button>
            )}
          </div>
        ) : null}
        <ul data-testid="track-list" style={{ listStyle: 'none', padding: 0, margin: 0 }}>
          {localItems.map((item) => (
              <li
                key={`t-${item.track.id}`}
                className={item.track.missing ? 'lib-row lib-row-missing' : 'lib-row'}
                data-missing={item.track.missing ? 'true' : undefined}
              >
                <div className="lib-track-row">
                  {/* Multi-select checkbox (request 4). */}
                  <input
                    type="checkbox"
                    className="lib-row-select"
                    aria-label={`Select ${item.track.title}`}
                    checked={selected.has(item.track.id)}
                    onChange={() => toggleSelect(item.track.id)}
                  />
                  {/* Album artwork thumbnail: served read-only via
                      the opart protocol from the app-owned cache. No
                      metadata path is ever rendered. */}
                  {item.track.album_art !== null ? (
                    <img
                      src={artworkUrlFromRelPath(item.track.album_art)}
                      alt=""
                      width={40}
                      height={40}
                      loading="lazy"
                      style={{ borderRadius: 4, objectFit: 'cover' }}
                    />
                  ) : (
                    <span
                      aria-hidden="true"
                      style={{
                        width: 40,
                        height: 40,
                        borderRadius: 4,
                        background: 'var(--fg-muted)',
                        opacity: 0.25,
                      }}
                    />
                  )}
                  <button
                    type="button"
                    onClick={() => playTrack(item.track)}
                    className="lib-track-title"
                    title={`${item.track.title} — ${item.track.artists.join('; ')}`}
                    style={{
                      textAlign: 'left',
                      minHeight: 'var(--target-min)',
                      background: 'none',
                      border: 'none',
                      cursor: 'pointer',
                      color: 'inherit',
                      padding: 0,
                    }}
                    aria-label={
                      item.track.missing
                        ? `${item.track.title} is missing from disk`
                        : `Play ${item.track.title} in context`
                    }
                  >
                    {item.track.title} — {item.track.artists.join('; ')}
                    {item.track.album !== null ? ` · ${displayAlbum(item.track.album, item.track.path)}` : ''}
                  </button>
                  <span style={{ color: 'var(--fg-muted)' }}>
                    {item.track.duration_sec !== null
                      ? formatMs(item.track.duration_sec * 1000)
                      : '—'}
                  </span>
                  <div className="lib-track-actions">
                    <button type="button" aria-label={`Details for ${item.track.title}`}
                      title={`Details for ${item.track.title}`}
                      aria-expanded={detailsFor === item.track.id}
                      onClick={() => setDetailsFor(detailsFor === item.track.id ? null : item.track.id)}>Details</button>
                    {item.track.missing ? (
                      // Item 7: a missing row offers locate/remove instead of
                      // silent queueing (the engine would fail with ER-3).
                      <>
                        <span className="lib-missing-badge" role="status">
                          missing
                        </span>
                        <button
                          type="button"
                          style={{ minHeight: 'var(--target-min)' }}
                          aria-label={`Locate ${item.track.title}`}
                          title="Re-scan the library to re-link this file, or remove the entry"
                          onClick={() =>
                            queueAction(() => libraryScan(onScanEvent))
                          }
                        >
                          Locate
                        </button>
                        <button
                          type="button"
                          style={{ minHeight: 'var(--target-min)' }}
                          aria-label={
                            removeArmedFor === item.track.id
                              ? `Confirm remove ${item.track.title} from the library`
                              : `Remove ${item.track.title} from the library`
                          }
                          title={
                            removeArmedFor === item.track.id
                              ? removalConfirmMessage(`"${item.track.title}"`)
                              : `Remove ${item.track.title} from the library (the file stays on your computer)`
                          }
                          onClick={() => removeMissing(item.track)}
                        >
                          {removeArmedFor === item.track.id ? 'Confirm' : 'Remove'}
                        </button>
                      </>
                    ) : (
                      <>
                        <button
                          type="button"
                          style={{ minHeight: 'var(--target-min)' }}
                          aria-pressed={favorites.has(item.track.id)}
                          aria-label={`${favorites.has(item.track.id) ? 'Unfavorite' : 'Favorite'} ${item.track.title}`}
                          title={favorites.has(item.track.id) ? 'Remove from favorites' : 'Add to favorites'}
                          onClick={() => favorite(item.track)}
                        >
                          {favorites.has(item.track.id) ? '★' : '☆'}
                        </button>
                        <button
                          type="button"
                          style={{ minHeight: 'var(--target-min)' }}
                          aria-label={`Play ${item.track.title} next`}
                          title="Play next"
                          onClick={() => queueOne(item.track, queuePlayNext)}
                        >
                          ⏭
                        </button>
                        <button
                          type="button"
                          style={{ minHeight: 'var(--target-min)' }}
                          aria-label={`Play ${item.track.title} later`}
                          title="Play later"
                          onClick={() => queueOne(item.track, queuePlayLater)}
                        >
                          ⤵
                        </button>
                        <button
                          type="button"
                          style={{ minHeight: 'var(--target-min)' }}
                          aria-label={`Add ${item.track.title} to the queue`}
                          title="Add to queue"
                          onClick={() => queueOne(item.track, queueAppend)}
                        >
                          ＋
                        </button>
                        <button
                          type="button"
                          style={{ minHeight: 'var(--target-min)' }}
                          aria-expanded={pickerFor === item.track.id}
                          aria-label={`Add ${item.track.title} to a playlist`}
                          title="Add to playlist"
                          onClick={() => openPicker(item.track)}
                        >
                          ☰＋
                        </button>
                        {/* Request 1: every row (present OR missing) offers
                            the two-step library removal — the file on disk
                            is never touched. */}
                        <button
                          type="button"
                          style={{ minHeight: 'var(--target-min)' }}
                          aria-label={
                            removeArmedFor === item.track.id
                              ? `Confirm remove ${item.track.title} from the library`
                              : `Remove ${item.track.title} from the library`
                          }
                          title={
                            removeArmedFor === item.track.id
                              ? removalConfirmMessage(`"${item.track.title}"`)
                              : `Remove from the library (the file stays on your computer)`
                          }
                          onClick={() => removeMissing(item.track)}
                        >
                          {removeArmedFor === item.track.id ? 'Confirm' : 'Remove'}
                        </button>
                      </>
                    )}
                  </div>
                </div>
                {removeArmedFor === item.track.id ? (
                  /* Request 1: the visible two-step confirm — the same
                     owner copy the bulk and folder flows show. Remove
                     executes, Cancel disarms. */
                  <div className="lib-bulk-bar" role="status" data-testid={`confirm-${item.track.id}`}>
                    <span className="lib-confirm-text">
                      {removalConfirmMessage(`"${item.track.title}"`)}
                    </span>
                    <button type="button" onClick={() => removeMissing(item.track)}>
                      Remove
                    </button>
                    <button type="button" onClick={() => setRemoveArmedFor(null)}>
                      Cancel
                    </button>
                  </div>
                ) : null}
                {detailsFor === item.track.id ? <TrackDetailsPanel key={item.track.id} track={item.track} /> : null}
                {pickerFor === item.track.id ? (
                  <PlaylistPicker
                    playlists={playlists}
                    newName={newPlaylistName}
                    busy={pickerBusy}
                    onNewName={setNewPlaylistName}
                    onChoose={(playlistId) => addToPlaylist(item.track.id, playlistId)}
                    onCancel={() => {
                      setPickerFor(null);
                      setNewPlaylistName('');
                    }}
                  />
                ) : null}
              </li>
          ))}
        </ul>
            {/* Saved YouTube references in their own section —
                same row actions as the Links page (Play here is wired by the
                Video panel through the dock's shared player). */}
            {youtubeItems.length > 0 ? (
              <section aria-labelledby="library-youtube-heading" data-testid="library-youtube" style={{ marginTop: 'var(--space-3)' }}>
                <h3 id="library-youtube-heading">Saved YouTube</h3>
                <ul data-testid="library-youtube-list" style={{ listStyle: 'none', padding: 0, margin: 0 }}>
                  {youtubeItems.map((item) => {
                    const feedback = ytFeedback[item.link.id];
                    return (
                      <li key={`l-${item.link.id}`}>
                        <span
                          style={{
                            display: 'flex',
                            flexWrap: 'wrap',
                            gap: 'var(--space-2)',
                            alignItems: 'center',
                            width: '100%',
                            padding: 'var(--space-1) 0',
                          }}
                        >
                          <span
                            aria-hidden="true"
                            className="lib-badge-youtube"
                            title="Saved YouTube music reference"
                          >
                            YT
                          </span>
                          <span style={{ display: 'grid', minWidth: 0, flex: '1 1 180px' }}>
                            <span
                              className="lib-link-title"
                              title={item.link.url}
                              style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}
                            >
                              {item.link.title}
                            </span>
                            <span style={{ fontSize: 'var(--font-size-xs)', color: 'var(--fg-muted)' }}>
                              Saved YouTube music reference
                            </span>
                          </span>
                          {/* The same row actions as the Links
                              page. Play here uses the dock's shared embedded
                              player through the video controller; Open on
                              YouTube stays the validated external open
                              (ADR 002). No extraction, ever. */}
                          <button
                            type="button"
                            // P1.5: never shrink or wrap the action text.
                            style={{ minHeight: 'var(--target-min)', whiteSpace: 'nowrap', flex: '0 0 auto' }}
                            aria-label={`Play ${item.link.title} in the app`}
                            onClick={() =>
                              playLinkHere(item.link)
                            }
                          >
                            Play here
                          </button>
                          <button
                            type="button"
                            style={{ minHeight: 'var(--target-min)', whiteSpace: 'nowrap', flex: '0 0 auto' }}
                            aria-label={`Open ${item.link.title} on YouTube`}
                            onClick={() =>
                              queueAction(() => linkOpenExternal(item.link.id))
                            }
                          >
                            Open on YouTube ↗
                          </button>
                          <VideoRowMenu
                            playlists={videoPlaylists}
                            label={item.link.title}
                            onAdd={(playlistId) => addLinkToPlaylist(item.link, playlistId)}
                            onCreateNew={(name) => addLinkToNew(item.link, name)}
                          />
                          {feedback !== undefined ? (
                            <span
                              role={feedback.ok ? 'status' : 'alert'}
                              style={{
                                color: feedback.ok
                                  ? 'var(--fg-accent, #4a7)'
                                  : 'var(--danger-text)',
                              }}
                            >
                              {feedback.text}
                            </span>
                          ) : null}
                        </span>
                      </li>
                    );
                  })}
                </ul>
              </section>
            ) : null}
            {contentState === 'no-results' ? (
              <p data-testid="library-no-results" style={{ color: 'var(--fg-muted)' }}>
                No tracks or saved references match the current filters.
              </p>
            ) : null}
            {page.next_after !== null ? (
              <button
                type="button"
                style={{ minHeight: 'var(--target-min)', alignSelf: 'start' }}
                onClick={() => loadPage(page.next_after ?? 0, true, browseRef.current)}
              >
                Load more
              </button>
            ) : null}
          </>
        )}
        {error !== null ? (
          <p role="alert" style={{ color: 'var(--danger-text)' }}>
            {error}
          </p>
        ) : null}
      </div>
    </section>
  );
}

function LibraryGroups({ kind, onChoose }: {
  kind: LibraryGroupKind;
  onChoose: (group: LibraryGroup) => void;
}) {
  const [request, setRequest] = useState({ afterId: 0 });
  const [page, setPage] = useState<LibraryGroupPage>({ items: [], next_after: null });
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let current = true;
    const { afterId } = request;
    libraryGroups(kind, afterId, PAGE_SIZE)
      .then((result) => {
        if (!current) return;
        setPage((previous) => ({
          items: afterId === 0 ? result.items : [...previous.items, ...result.items],
          next_after: result.next_after,
        }));
      })
      .catch((err: unknown) => {
        if (current) setError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (current) setLoading(false);
      });
    return () => { current = false; };
  }, [request, kind]);

  return (
    <section aria-label={kind === 'album' ? 'Albums' : 'Artists'}>
      {loading ? <p role="status">Loading…</p> : null}
      {error !== null ? <p role="alert">{error}</p> : null}
      {!loading && error === null && page.items.length === 0 ? <p>No {kind}s in your library.</p> : null}
      <ul className="lib-group-list">
        {page.items.map((group) => (
          <li key={group.id}>
            <button type="button" onClick={() => onChoose(group)}>
              {group.name} <span>{group.track_count} {group.track_count === 1 ? 'track' : 'tracks'}</span>
            </button>
          </li>
        ))}
      </ul>
      {page.next_after !== null ? (
        <button type="button" disabled={loading} onClick={() => {
          setLoading(true);
          setError(null);
          setRequest({ afterId: page.next_after ?? 0 });
        }}>Load more {kind}s</button>
      ) : null}
    </section>
  );
}

function TrackDetailsPanel({ track }: { track: Track }) {
  const [details, setDetails] = useState<TrackDetails | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let current = true;
    libraryTrackDetails(track.id)
      .then((loaded) => { if (current) setDetails(loaded); })
      .catch((err: unknown) => {
        if (current) setError(err instanceof Error ? err.message : String(err));
      });
    return () => { current = false; };
  }, [track.id]);

  return (
    <section className="lib-track-details" aria-label={`Details for ${track.title}`}>
      {error !== null ? <p role="alert">{error}</p> : null}
      {error === null && details === null ? <p role="status">Loading track details…</p> : null}
      {details !== null ? (
        <dl>
          <dt>File</dt><dd>{track.path}</dd>
          <dt>Year</dt><dd>{details.year ?? 'Unknown'}</dd>
          <dt>Genre</dt><dd>{details.genre ?? 'Unknown'}</dd>
          <dt>Sample rate</dt><dd>{details.sample_rate === null ? 'Unknown' : `${details.sample_rate} Hz`}</dd>
          <dt>Plays</dt><dd>{details.play_count}</dd>
          <dt>Last played</dt><dd>{details.last_played_at === null
            ? 'Never' : new Date(details.last_played_at * 1000).toLocaleString()}</dd>
          {details.attribution !== null ? <><dt>Attribution</dt><dd>{details.attribution}</dd></> : null}
          {details.license !== null ? <><dt>License</dt><dd>{details.license} {details.license_url}</dd></> : null}
          {details.source_url !== null ? <><dt>Source</dt><dd>{details.source_url}</dd></> : null}
        </dl>
      ) : null}
    </section>
  );
}

/**
 * Inline playlist picker for one library row (audit item 2). Offers the
 * existing playlists plus a create-new entry; creation happens in
 * `addToPlaylist` so the picker stays a pure view.
 */
function PlaylistPicker(props: {
  playlists: Playlist[];
  newName: string;
  /** True while an add is in flight — choices are disabled so a rapid
   *  double-click cannot queue a duplicate row. */
  busy: boolean;
  onNewName: (name: string) => void;
  onChoose: (playlistId: number) => void;
  onCancel: () => void;
}) {
  const options = playlistPickerOptions(props.playlists);
  return (
    <div
      className="lib-playlist-picker"
      role="group"
      aria-label="Add to playlist"
      style={{
        display: 'grid',
        gap: 'var(--space-1)',
        padding: 'var(--space-2)',
        margin: 'var(--space-1) 0 var(--space-2)',
        border: '1px solid var(--border-subtle)',
        borderRadius: 6,
        background: 'var(--bg-surface)',
      }}
    >
      {options.map((option) => (
        <span key={option.id} style={{ display: 'flex', gap: 'var(--space-2)', alignItems: 'center' }}>
          <button
            type="button"
            style={{ minHeight: 'var(--target-min)' }}
            disabled={props.busy}
            onClick={() => props.onChoose(option.id)}
          >
            {option.name}
          </button>
          {option.id === NEW_PLAYLIST_ID ? (
            <input
              type="text"
              value={props.newName}
              onChange={(event) => props.onNewName(event.target.value)}
              placeholder="New playlist name"
              aria-label="New playlist name"
              maxLength={120}
              style={{ minHeight: 'var(--target-min)', flex: 1 }}
            />
          ) : null}
        </span>
      ))}
      <button
        type="button"
        style={{ minHeight: 'var(--target-min)', justifySelf: 'start' }}
        onClick={props.onCancel}
      >
        Cancel
      </button>
    </div>
  );
}
