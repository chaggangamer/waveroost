import { useCallback, useEffect, useState } from 'react';
import {
  linkAdd,
  linkDelete,
  linkList,
  linkOpenExternal,
  linksAddBulk,
  videoPlaylistAddLink,
  videoPlaylistCreate,
  videoPlaylistList,
  type Link,
  type LinkBulkAddResult,
  type VideoPlaylist,
} from '../bridge';
import { VideoRowMenu } from './VideoRowMenu';

/** What the panel needs to hand a chosen link to the Video panel.
 *  `onPlayHereAll` (optional) receives the WHOLE visible list in its
 *  current order plus the clicked row's index — the play-context capture
 *  that makes Next/Previous useful; the app forwards it to the dock. When
 *  it is absent the panel falls back to the plain `onPlayHere` hand-off. */
export interface LinksPanelProps {
  onPlayHere?: (link: Link) => void;
  onPlayHereAll?: (links: Link[], index: number) => void;
}

/**
 * The Links collection — saved YouTube references, kept as a SEPARATE
 * collection and never mixed with the local music library.
 *
 * A link stores only its canonical URL and a title. It is consumed two
 * ways, and neither extracts media: "Play here" shows it in YouTube's
 * official embedded player on the Video panel, and "Open on YouTube"
 * hands the canonical URL to the system browser (LEGAL_BOUNDARIES §8,
 * ADR 004). Nothing is downloaded, ripped or proxied by the app.
 *
 * The per-row select+Add pair is replaced by the shared
 * add-to-playlist menu, per-row checkboxes feed one toolbar action, and
 * Remove uses the two-step confirm.
 */
export function LinksPanel({ onPlayHere, onPlayHereAll }: LinksPanelProps) {
  const [links, setLinks] = useState<Link[]>([]);
  const [url, setUrl] = useState('');
  const [title, setTitle] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // Two-step delete: the first click arms the row, the second confirms.
  // One armed row at a time; a successful delete disarms.
  const [confirmId, setConfirmId] = useState<number | null>(null);
  // Bulk add (V3): several pasted URLs, one saved link per line, with
  // per-line results from Rust (cap 50 there).
  const [bulkText, setBulkText] = useState('');
  const [bulkResults, setBulkResults] = useState<LinkBulkAddResult[] | null>(null);
  const [bulkBusy, setBulkBusy] = useState(false);
  // Add-to-playlist (F4): the video playlists offered by each
  // row's menu, the per-row checkboxes for the toolbar, and per-row
  // inline feedback (success notice or the backend's refusal, e.g. the
  // duplicate-add error).
  const [playlists, setPlaylists] = useState<VideoPlaylist[]>([]);
  const [checked, setChecked] = useState<Record<number, boolean>>({});
  const [toolbarNote, setToolbarNote] = useState<string | null>(null);
  const [rowFeedback, setRowFeedback] = useState<Record<number, { ok: boolean; text: string }>>({});

  const refresh = useCallback(() => {
    linkList()
      .then(setLinks)
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : String(err)),
      );
    videoPlaylistList()
      .then(setPlaylists)
      .catch(() => undefined);
  }, []);

  useEffect(() => {
    refresh();
  }, [refresh]);

  const checkedIds = links
    .filter((link) => checked[link.id] === true)
    .map((link) => link.id);

  function addLink(): void {
    // Same guards as the submit button — form submit (Enter key) must
    // respect the identical disabled conditions.
    if (busy || url.trim() === '') return;
    setBusy(true);
    setError(null);
    linkAdd(url, title)
      .then(() => {
        setUrl('');
        setTitle('');
        setConfirmId(null);
        refresh();
      })
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : String(err)),
      )
      .finally(() => setBusy(false));
  }

  function deleteLink(id: number): void {
    if (confirmId !== id) {
      setConfirmId(id);
      setError(null);
      return;
    }
    setError(null);
    linkDelete(id)
      .then(() => {
        setConfirmId(null);
        setChecked((prev) => {
          const next = { ...prev };
          delete next[id];
          return next;
        });
        refresh();
      })
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : String(err)),
      );
  }

  function openExternal(id: number): void {
    setError(null);
    linkOpenExternal(id).catch((err: unknown) =>
      setError(err instanceof Error ? err.message : String(err)),
    );
  }

  function addBulk(): void {
    if (bulkBusy || bulkText.trim() === '') return;
    setBulkBusy(true);
    setError(null);
    setBulkResults(null);
    linksAddBulk(bulkText)
      .then((results) => {
        setBulkResults(results);
        setBulkText('');
        setConfirmId(null);
        refresh();
      })
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : String(err)),
      )
      .finally(() => setBulkBusy(false));
  }

  /** Adds the link to the picked video playlist (F4). The backend refuses
   *  duplicates; the refusal shows inline on the row and the row itself is
   *  never removed. */
  function addToPlaylist(link: Link, playlistId: number): void {
    const playlist = playlists.find((list) => list.id === playlistId);
    setRowFeedback((prev) => {
      const next = { ...prev };
      delete next[link.id];
      return next;
    });
    videoPlaylistAddLink(playlistId, link.id)
      .then(() => {
        setRowFeedback((prev) => ({
          ...prev,
          [link.id]: {
            ok: true,
            text:
              playlist !== undefined
                ? `Added to "${playlist.name}".`
                : 'Added to the playlist.',
          },
        }));
      })
      .catch((err: unknown) =>
        setRowFeedback((prev) => ({
          ...prev,
          [link.id]: {
            ok: false,
            text: err instanceof Error ? err.message : String(err),
          },
        })),
      );
  }

  /** Creates a list from a row menu and adds the link to it (the backend
   *  refuses duplicates; feedback is the same inline seam). */
  function addToNew(link: Link, name: string): void {
    setRowFeedback((prev) => {
      const next = { ...prev };
      delete next[link.id];
      return next;
    });
    videoPlaylistCreate(name)
      .then((created) => videoPlaylistAddLink(created.id, link.id))
      .then(() => {
        refresh();
        setRowFeedback((prev) => ({
          ...prev,
          [link.id]: { ok: true, text: `Added to "${name}".` },
        }));
      })
      .catch((err: unknown) =>
        setRowFeedback((prev) => ({
          ...prev,
          [link.id]: {
            ok: false,
            text: err instanceof Error ? err.message : String(err),
          },
        })),
      );
  }

  /** Toolbar action: add every checked link to one playlist. The bridge
   *  has no batch-add-links command, so the single add runs per link and
   *  the success count is reported; duplicates are skipped by the backend
   *  and surface in the failure count. */
  function addCheckedTo(playlistId: number): void {
    const ids = checkedIds;
    if (ids.length === 0) return;
    setToolbarNote(null);
    let ok = 0;
    let failed = 0;
    const playlist = playlists.find((list) => list.id === playlistId);
    Promise.all(
      ids.map((id) =>
        videoPlaylistAddLink(playlistId, id)
          .then(() => {
            ok += 1;
          })
          .catch(() => {
            failed += 1;
          }),
      ),
    ).then(() => {
      setChecked({});
      setToolbarNote(
        `Added ${ok} of ${ids.length} selected to "${playlist?.name ?? 'the list'}"` +
          (failed > 0 ? ` (${failed} skipped — already in the list)` : '.'),
      );
    });
  }

  function addCheckedToNew(name: string): void {
    const ids = checkedIds;
    if (ids.length === 0) return;
    setToolbarNote(null);
    videoPlaylistCreate(name)
      .then((created) => {
        let ok = 0;
        let failed = 0;
        return Promise.all(
          ids.map((id) =>
            videoPlaylistAddLink(created.id, id)
              .then(() => {
                ok += 1;
              })
              .catch(() => {
                failed += 1;
              }),
          ),
        ).then(() => {
          setChecked({});
          refresh();
          setToolbarNote(
            `Added ${ok} of ${ids.length} selected to "${name}"` +
              (failed > 0 ? ` (${failed} skipped)` : '.'),
          );
        });
      })
      .catch((err: unknown) =>
        setToolbarNote(err instanceof Error ? err.message : String(err)),
      );
  }

  return (
    <section aria-labelledby="links-heading" style={{ marginTop: 'var(--space-6)' }}>
      <h2 id="links-heading">Links (YouTube — saved references)</h2>
      <div style={{ display: 'grid', gap: 'var(--space-2)', maxWidth: 640 }}>
        <p style={{ color: 'var(--fg-muted)' }}>
          A separate collection, distinct from your local library. “Play
          here” shows the video in YouTube&apos;s own player inside the app;
          “Open on YouTube” hands the canonical URL to your system browser.
          Nothing is downloaded or stored beyond the saved reference itself.
        </p>

        <form
          style={{ display: 'flex', gap: 'var(--space-2)', flexWrap: 'wrap' }}
          onSubmit={(event) => {
            event.preventDefault();
            addLink();
          }}
        >
          <label style={{ display: 'grid', flex: '2 1 280px', gap: 'var(--space-1)' }}>
            YouTube URL
            <input
              type="url"
              value={url}
              onChange={(event) => setUrl(event.target.value)}
              placeholder="https://www.youtube.com/watch?v=…"
              aria-label="YouTube URL"
              style={{ minHeight: 'var(--target-min)' }}
            />
          </label>
          <label style={{ display: 'grid', flex: '1 1 160px', gap: 'var(--space-1)' }}>
            Title (optional)
            <input
              type="text"
              value={title}
              onChange={(event) => setTitle(event.target.value)}
              placeholder="leave empty to auto-name"
              aria-label="Link title"
              maxLength={200}
              style={{ minHeight: 'var(--target-min)' }}
            />
          </label>
          <button
            type="submit"
            disabled={busy || url.trim() === ''}
            style={{ minHeight: 'var(--target-min)', alignSelf: 'end' }}
          >
            Save link
          </button>
        </form>

        {error !== null ? (
          <p role="alert" style={{ color: 'var(--danger-text)' }}>
            {error}
          </p>
        ) : null}

        <details>
          <summary style={{ cursor: 'pointer', minHeight: 'var(--target-min)' }}>
            Add several links at once
          </summary>
          <div style={{ display: 'grid', gap: 'var(--space-2)', paddingTop: 'var(--space-2)' }}>
            <label style={{ display: 'grid', gap: 'var(--space-1)' }}>
              One YouTube URL per line (up to 50)
              <textarea
                value={bulkText}
                onChange={(event) => setBulkText(event.target.value)}
                aria-label="Bulk add URLs, one per line"
                rows={4}
                spellCheck={false}
                style={{ fontFamily: 'inherit' }}
              />
            </label>
            <button
              type="button"
              disabled={bulkBusy || bulkText.trim() === ''}
              onClick={addBulk}
              style={{ minHeight: 'var(--target-min)', justifySelf: 'start' }}
            >
              {bulkBusy ? 'Adding…' : 'Add all'}
            </button>
            {bulkResults !== null ? (
              <ul
                data-testid="bulk-results"
                style={{ listStyle: 'none', padding: 0, margin: 0, display: 'grid', gap: 'var(--space-1)' }}
              >
                {bulkResults.map((result) => (
                  <li
                    key={result.url}
                    style={{ color: result.ok ? 'var(--fg-muted)' : 'var(--danger-text)' }}
                  >
                    {result.ok
                      ? `Added ${result.url}`
                      : `Skipped ${result.url}: ${result.error ?? 'invalid URL'}`}
                  </li>
                ))}
              </ul>
            ) : null}
          </div>
        </details>

        {toolbarNote !== null ? (
          <p role="status" data-testid="links-toolbar-note" style={{ color: 'var(--fg-accent, #4a7)' }}>
            {toolbarNote}
          </p>
        ) : null}

        {links.length === 0 ? (
          <p data-testid="links-empty" style={{ color: 'var(--fg-muted)' }}>
            No saved links yet — paste a YouTube watch, youtu.be or shorts
            URL above.
          </p>
        ) : (
          <ul data-testid="links-list" style={{ listStyle: 'none', padding: 0, margin: 0 }}>
            {links.map((link) => {
              const feedback = rowFeedback[link.id];
              const armed = confirmId === link.id;
              return (
                <li key={link.id}>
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
                    <input
                      type="checkbox"
                      aria-label={`Select link ${link.title}`}
                      checked={checked[link.id] === true}
                      onChange={(event) =>
                        setChecked((prev) => ({ ...prev, [link.id]: event.target.checked }))
                      }
                      style={{ minHeight: 'var(--target-min)' }}
                    />
                    <button
                      type="button"
                      title={link.url}
                      onClick={() => openExternal(link.id)}
                      style={{
                        textAlign: 'left',
                        // P1.5: the title shrinks and ellipsizes instead of
                        // being cut without indication (minWidth 0 lets it
                        // shrink inside the flex row).
                        flex: '1 1 160px',
                        minWidth: 0,
                        overflow: 'hidden',
                        textOverflow: 'ellipsis',
                        whiteSpace: 'nowrap',
                        minHeight: 'var(--target-min)',
                        background: 'none',
                        border: 'none',
                        cursor: 'pointer',
                        color: 'inherit',
                        padding: 0,
                      }}
                      aria-label={`Open ${link.title} in the system browser`}
                    >
                      {link.title}
                    </button>
                    {onPlayHere !== undefined || onPlayHereAll !== undefined ? (
                      <button
                        type="button"
                        // P1.5: never shrink or wrap the action text.
                        style={{ minHeight: 'var(--target-min)', whiteSpace: 'nowrap', flex: '0 0 auto' }}
                        aria-label={`Play ${link.title} in the app`}
                        onClick={() =>
                          // Play-context capture: the whole visible list
                          // (current order) starts at the clicked row;
                          // the plain hand-off stays as the fallback.
                          onPlayHereAll !== undefined
                            ? onPlayHereAll(links, links.findIndex((l) => l.id === link.id))
                            : onPlayHere?.(link)
                        }
                      >
                        Play here
                      </button>
                    ) : null}
                    <button
                      type="button"
                      style={{ minHeight: 'var(--target-min)', whiteSpace: 'nowrap', flex: '0 0 auto' }}
                      aria-label={`Open ${link.title} on YouTube in the system browser`}
                      onClick={() => openExternal(link.id)}
                    >
                      Open on YouTube
                    </button>
                    <VideoRowMenu
                      playlists={playlists}
                      label={link.title}
                      onAdd={(playlistId) => addToPlaylist(link, playlistId)}
                      onCreateNew={(name) => addToNew(link, name)}
                    />
                    <button
                      type="button"
                      style={{ minHeight: 'var(--target-min)', whiteSpace: 'nowrap', flex: '0 0 auto' }}
                      aria-label={
                        armed
                          ? `Confirm remove ${link.title}`
                          : `Remove ${link.title}`
                      }
                      title={armed ? 'Click again to remove permanently' : undefined}
                      onClick={() => deleteLink(link.id)}
                    >
                      {armed ? 'Really delete?' : 'Remove'}
                    </button>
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
        )}

        {checkedIds.length > 0 ? (
          <div
            data-testid="links-toolbar"
            role="group"
            aria-label="Add selected links to playlist"
            style={{
              display: 'flex',
              flexWrap: 'wrap',
              gap: 'var(--space-2)',
              alignItems: 'center',
              padding: 'var(--space-2)',
              border: '1px solid var(--border-subtle, #ccc)',
              borderRadius: 8,
            }}
          >
            <span>Add {checkedIds.length} selected to playlist</span>
            <VideoRowMenu
              playlists={playlists}
              label={`${checkedIds.length} selected links`}
              onAdd={addCheckedTo}
              onCreateNew={addCheckedToNew}
            />
          </div>
        ) : null}
      </div>
    </section>
  );
}
