import type { Page } from '@playwright/test';

/**
 * A faithful FAKE of the YouTube IFrame API surface the app uses
 * (T2): reproduces the real event ordering — onReady after construction,
 * UNSTARTED/BUFFERING/PLAYING/PAUSED/ENDED state transitions,
 * loadVideoById resetting position to 0, seekTo semantics, and the
 * end-screen state where getPlayerState() stays 0 after ENDED.
 *
 * Injected with page.addInitScript BEFORE the app bundle loads.
 */

interface FakeVideo {
  id: string;
  title: string;
  durationSec: number;
}

const FAKE_VIDEOS: FakeVideo[] = [
  { id: 'oAVhUAaVCVQ', title: 'Test video', durationSec: 20 },
  { id: 'bXgP8z1KgQw', title: 'Second video', durationSec: 15 },
];

/** Installs the fake YT global + a stub iframe the "widget" swaps in. */
export async function installFakeYouTube(page: Page): Promise<void> {
  // The app injects the REAL iframe_api script; without a route it hangs
  // (network-blocked sandbox) and the player stays on Loading forever.
  await page.route(/iframe_api/, (route) =>
    route.fulfill({
      status: 200,
      contentType: 'text/javascript',
      body: '/* fake: the YT global is preinstalled by the init script */',
    }),
  );
  await page.addInitScript((videos: FakeVideo[]) => {
    const PLAYING = 1;
    const PAUSED = 2;
    const ENDED = 0;
    const BUFFERING = 3;
    const CUED = 5;
    const UNSTARTED = -1;

    class FakePlayer {
      private videoIndex = 0;
      private currentTime = 0;
      private state = UNSTARTED;
      private ticker: number | null = null;
      private events: {
        onReady?: () => void;
        onStateChange?: (event: { data: number }) => void;
        onError?: (event: { data: number }) => void;
      };

      constructor(elementId: string, config: { events: typeof this.events }) {
        this.events = config.events ?? {};
        // The real widget REPLACES the iframe element with its own; the
        // fake just marks the host-managed iframe.
        const host = document.getElementById(elementId);
        if (host instanceof HTMLIFrameElement) {
          host.dataset.fakePlayer = 'true';
        }
        // Real timing: onReady arrives asynchronously after construction.
        window.setTimeout(() => this.events.onReady?.(), 30);
      }

      private video(): FakeVideo {
        return videos[this.videoIndex] ?? videos[0];
      }

      private setState(next: number): void {
        this.state = next;
        this.events.onStateChange?.({ data: next });
      }

      private startTicking(): void {
        this.stopTicking();
        this.ticker = window.setInterval(() => {
          this.currentTime += 1;
          if (this.currentTime >= this.video().durationSec) {
            this.currentTime = this.video().durationSec;
            this.stopTicking();
            this.state = ENDED;
            this.events.onStateChange?.({ data: ENDED });
          }
        }, 500);
      }

      private stopTicking(): void {
        if (this.ticker !== null) {
          window.clearInterval(this.ticker);
          this.ticker = null;
        }
      }

      playVideo(): void {
        this.startTicking();
        this.setState(PLAYING);
      }

      pauseVideo(): void {
        this.stopTicking();
        this.setState(PAUSED);
      }

      seekTo(seconds: number, _allowSeekAhead: boolean): void {
        this.currentTime = seconds;
      }

      loadVideoById(videoId: string): void {
        // Real semantics: load resets position to 0 and starts playing.
        const index = videos.findIndex((v) => v.id === videoId);
        if (index >= 0) this.videoIndex = index;
        this.currentTime = 0;
        this.stopTicking();
        this.setState(BUFFERING);
        this.startTicking();
        this.setState(PLAYING);
      }

      cueVideoById(videoId: string): void {
        const index = videos.findIndex((v) => v.id === videoId);
        if (index >= 0) this.videoIndex = index;
        this.currentTime = 0;
        this.stopTicking();
        this.setState(CUED);
      }

      getCurrentTime(): number {
        return this.currentTime;
      }

      getDuration(): number {
        return this.video().durationSec;
      }

      getPlayerState(): number {
        return this.state;
      }

      getVideoData(): { video_id: string } {
        return { video_id: this.video().id };
      }

      setVolume(_volume: number): void {}

      mute(): void {}

      unMute(): void {}

      isMuted(): boolean {
        return false;
      }

      setPlaybackRate(_rate: number): void {}

      getAvailablePlaybackRates(): number[] {
        return [0.5, 0.75, 1, 1.25, 1.5, 1.75, 2];
      }

      destroy(): void {
        this.stopTicking();
      }
    }

    // ready() is the documented hook the loader waits on.
    (window as unknown as { YT: unknown }).YT = {
      Player: FakePlayer,
      ready: (callback: () => void) => callback(),
    };
  }, FAKE_VIDEOS);
}

/** Installs a mocked Tauri IPC bridge (T2): enough commands for the video
 *  surfaces, including link_video_id, so the app believes it runs inside
 *  the shell. */
export async function installTauriMock(page: Page): Promise<void> {
  await page.addInitScript((videos: FakeVideo[]) => {
    let callbackSeq = 0;
    const invoke = (cmd: string, args: Record<string, unknown> = {}): unknown => {
      switch (cmd) {
        case 'app_info':
          return { name: 'Waveroost', version: '0.1.0' };
        case 'get_db_status':
          return { ready: true, safe_mode: false, message: null, audio_output_error: null };
        case 'player_status':
          return { state: 'Stopped', track: null, position_ms: 0, duration_ms: 0, volume: 1, error: null };
        case 'queue_snapshot':
          return { items: [], repeat: 'off', shuffle: false };
        case 'player_events':
          return null; // no engine events in the fake
        case 'link_list':
          return videos.map((video, index) => ({
            id: 42 + index,
            url: `https://www.youtube.com/watch?v=${video.id}`,
            video_id: video.id,
            title: video.title,
            date_added: index + 1,
          }));
        case 'link_video_id': {
          const index = Number(args.id) - 42;
          return videos[index]?.id ?? '';
        }
        case 'video_playlist_list':
          // One list with both videos so the Play-list flow can build a
          // real queue (Next/position behaviour is exercised against it).
          return [
            {
              id: 1,
              name: 'E2E list',
              date_added: 1,
              entries: videos.map((video, index) => ({
                link_id: 42 + index,
                position: index,
                date_added: index + 1,
                url: 'https://www.youtube.com/watch?v=' + video.id,
                video_id: video.id,
                title: video.title,
              })),
            },
          ];
        case 'video_list':
          return [];
        case 'link_open_external':
        case 'link_delete':
          return null;
        // The Library panel (default view) reads paged shapes; a null here
        // crashes the whole tree with 'reading items of null'.
        case 'library_tracks_page':
        case 'library_groups':
        case 'library_browse':
        case 'library_search':
          return { items: [], next_after: null };
        default:
          return null;
      }
    };
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      invoke: (cmd: string, args?: Record<string, unknown>): Promise<unknown> =>
        Promise.resolve(invoke(cmd, args)),
      transformCallback: (): number => ++callbackSeq,
      callbacks: {},
    };
  }, FAKE_VIDEOS);
}
