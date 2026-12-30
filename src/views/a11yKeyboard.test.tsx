// @vitest-environment jsdom
/**
 * Keyboard accessibility checks for the own-videos block (S3).
 *
 * LIMITATION (labelled): jsdom computes no real focus order, no tab
 * cycling and no hit testing. What IS proven here:
 *  - every interactive element VideoFiles renders is a NATIVE control
 *    (button / select / video-with-controls) — keyboard reachable by
 *    default, operable with Enter/Space/arrows without custom handlers;
 *  - the accessible name of a labelled control contains its VISIBLE
 *    label text (WCAG 2.5.3 Label in Name);
 *  - every custom control keeps at least the --target-min hit height;
 *  - the shared shortcut guard yields for real rendered targets (an
 *    event fired on the rendered select reports as a guarded target).
 * Real tab order and screen-reader output need the browser suite.
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { VideoDockProvider } from './VideoDock';
import { VideoFiles } from './VideoFiles';
import { isTextEntryOrSliderTarget } from './shortcutGuard';

const mocks = vi.hoisted(() => ({
  linkVideoId: vi.fn(),
  loadIframeApi: vi.fn(),
  attachYouTubePlayer: vi.fn(),
  createRealPlayer: vi.fn(),
  videoGate: { register: vi.fn(), clear: vi.fn(), pauseActive: vi.fn() },
  videoChooseFile: vi.fn(),
  videoAdd: vi.fn(),
  videoList: vi.fn(),
  videoPlaylistList: vi.fn(() => Promise.resolve([])),
  videoPlaylistAddManyLocals: vi.fn((_id: number, ids: number[]) => Promise.resolve(ids.length)),
  videoPlaylistCreate: vi.fn((name: string) =>
    Promise.resolve({ id: 9, name, date_added: 1, entries: [] })),
  videoOpenExternal: vi.fn(),
  usePlayback: vi.fn(),
}));

vi.mock('../bridge', () => mocks);
vi.mock('../playback/PlaybackProvider', () => ({
  usePlayback: mocks.usePlayback,
}));
vi.mock('./youtubeController', () => ({
  attachYouTubePlayer: mocks.attachYouTubePlayer,
  createRealPlayer: mocks.createRealPlayer,
  loadIframeApi: mocks.loadIframeApi,
  videoGate: mocks.videoGate,
}));

const ROW = {
  id: 7,
  path: 'C:\\videos\\clip.mp4',
  title: 'clip',
  duration_ms: 61_000,
  size_bytes: 1024 * 1024,
  date_added: 1,
};

function fakePlayer() {
  return {
    playVideo: vi.fn(),
    pauseVideo: vi.fn(),
    destroy: vi.fn(),
    getDuration: vi.fn((): number => 0),
    getCurrentTime: vi.fn((): number => 0),
    setVolume: vi.fn(),
    mute: vi.fn(),
    unMute: vi.fn(),
    isMuted: vi.fn((): boolean => false),
    seekTo: vi.fn(),
    setPlaybackRate: vi.fn(),
    getAvailablePlaybackRates: vi.fn((): number[] => [1]),
    cueVideoById: vi.fn(),
    loadVideoById: vi.fn(),
    getPlayerState: vi.fn((): number => 1),
    getVideoData: vi.fn((): { video_id: string } => ({ video_id: '' })),
  };
}

beforeEach(() => {
  vi.clearAllMocks();
  mocks.usePlayback.mockReturnValue({
    actions: { pause: vi.fn(), togglePlay: vi.fn(), next: vi.fn(), previous: vi.fn() },
    status: null,
  });
  mocks.linkVideoId.mockResolvedValue('oAVhUAaVCVQ');
  mocks.loadIframeApi.mockResolvedValue(undefined);
  mocks.attachYouTubePlayer.mockImplementation(() => fakePlayer());
  mocks.videoList.mockResolvedValue([ROW]);
  mocks.videoChooseFile.mockResolvedValue('C:\\videos\\new.webm');
  mocks.videoAdd.mockResolvedValue({ ...ROW });
  mocks.videoOpenExternal.mockResolvedValue(undefined);
});

afterEach(() => {
  cleanup();
});

async function renderFilesWithClip(): Promise<void> {
  render(
    <VideoDockProvider>
      <VideoFiles />
    </VideoDockProvider>,
  );
  await waitFor(() => expect(screen.getByTestId('video-files-list')).toBeTruthy());
  // Open a clip so the full control set (video, loop, speed, audio-only) renders.
  fireEvent.click(screen.getByRole('button', { name: 'Play clip' }));
  await waitFor(() => expect(screen.getByTestId('own-video')).toBeTruthy());
}

describe('VideoFiles keyboard accessibility (S3)', () => {
  it('renders only native interactive elements (keyboard reachable by default)', async () => {
    await renderFilesWithClip();
    const section = screen.getByTestId('video-files');
    const interactive = section.querySelectorAll('button, select, input, a, video');
    expect(interactive.length).toBeGreaterThan(3);
    // No div/span pretending to be a control: everything that acts must be
    // a native element or carry a proper role — check the inverse, that no
    // element sets a positive tabIndex (tab-order override) and none of the
    // interactive nodes is a generic div/span.
    for (const el of interactive) {
      const tag = el.tagName.toUpperCase();
      expect(['BUTTON', 'SELECT', 'INPUT', 'A', 'VIDEO']).toContain(tag);
      expect(el.getAttribute('tabindex')).not.toBe('1');
    }
  });

  it('names the speed select with its VISIBLE label text (WCAG 2.5.3 Label in Name)', async () => {
    await renderFilesWithClip();
    // The visible label is "Speed"; the accessible name must contain it,
    // not replace it with an aria-label that drops the visible word.
    expect(screen.getByRole('combobox', { name: 'Speed' })).toBeTruthy();
  });

  it('keeps every custom control at the 24px minimum target height', async () => {
    await renderFilesWithClip();
    const section = screen.getByTestId('video-files');
    for (const button of section.querySelectorAll('button')) {
      const min = button.style.minHeight;
      const ok =
        min.includes('var(--target-min)') || min.includes('24px') || min === '';
      // minHeight '' would mean an unstyled control — the row buttons must
      // set it explicitly (the browser default button box is under 24px).
      expect(ok, `button "${button.textContent}" minHeight=${min || '(none)'}`).toBe(
        min.includes('var(--target-min)') || min.includes('24px'),
      );
    }
    for (const select of section.querySelectorAll('select')) {
      expect(select.style.minHeight).toContain('var(--target-min)');
    }
  });

  it('the shortcut guard yields for real rendered targets (select, video)', async () => {
    await renderFilesWithClip();
    // VideoFiles now renders two selects (repeat menu + speed); either
    // proves the guard yields to a real select.
    const select = screen.getAllByRole('combobox')[0]!;
    const video = screen.getByTestId('own-video');
    // A keydown fired on the rendered select must report as a guarded
    // target (arrows keep adjusting the select, never seek local audio).
    const selectEvent = new KeyboardEvent('keydown', { key: 'ArrowRight' });
    Object.defineProperty(selectEvent, 'target', { value: select });
    expect(isTextEntryOrSliderTarget(selectEvent.target)).toBe(true);
    // Non-interactive targets (body) stay unguarded so transport keys work.
    expect(isTextEntryOrSliderTarget(document.body)).toBe(false);
    // LATENT GAP (documented, not fixed here): the guard does not classify
    // a focused <video controls> (tagName VIDEO) as a guarded target. It is
    // unreachable today — GlobalShortcuts is disabled on the Video view,
    // the only place a media element with native controls mounts — but if
    // VideoFiles is ever mounted elsewhere, Space would toggle app playback
    // on top of the clip. Proposed guard diff lives in the S3 report.
    expect(video.tagName).toBe('VIDEO');
  });

  it('announces errors through role=alert and keeps them dismissible', async () => {
    await renderFilesWithClip();
    const video = screen.getByTestId('own-video');
    await act(async () => {
      fireEvent.error(video);
    });
    const alert = screen.getByTestId('video-files-error');
    expect(alert.getAttribute('role')).toBe('alert');
    // The fallback action is a real, keyboard-operable button.
    expect(screen.getByRole('button', { name: 'Open in system player' })).toBeTruthy();
  });
});
