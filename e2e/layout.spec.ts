import { expect, test } from '@playwright/test';
import { installFakeYouTube, installTauriMock } from './fakeYouTube';

/**
 * T2 browser E2E: the fake YT API + mocked Tauri IPC drive the real app
 * bundle; the assertions cover the B1/B2/B5 layout and behaviour rules.
 * "150% zoom" is simulated with a viewport shrunk by 1/1.5 (the standard
 * trick: CSS px layout at the zoomed size).
 */

async function openApp(page: Parameters<typeof expect>[0] extends never ? never : import('@playwright/test').Page): Promise<void> {
  await installTauriMock(page);
  await installFakeYouTube(page);
  // domcontentloaded: the app boots from the module script; waiting for
  // 'load' would also wait for the favicon, which on a cloud-synced
  // workspace can take seconds and made every test time out.
  await page.goto('/', { waitUntil: 'domcontentloaded' });
  await page.getByTestId('ready').waitFor();
}

/** Play the first link from the Links page → Video view, and wait for the
 *  fake player to report ready (Play button enabled). */
async function playFirstVideo(page: import('@playwright/test').Page): Promise<void> {
  await page.getByRole('button', { name: 'Links', exact: true }).click();
  await page.getByRole('button', { name: /Play Test video/ }).click();
  await page.getByTestId('video-frame').waitFor();
  // Scoped: the mini player also has a Play button once something is
  // cued, and an exact-name locator would match both.
  const videoControls = page.getByRole('group', {
    name: 'Video playback controls',
  });
  const play = videoControls.getByRole('button', { name: 'Play' });
  await expect(play).toBeEnabled({ timeout: 10_000 });
  await play.click();
}

interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

async function rectOf(page: import('@playwright/test').Page, testId: string): Promise<Rect> {
  return page.getByTestId(testId).evaluate((el) => {
    const r = el.getBoundingClientRect();
    return { x: r.x, y: r.y, width: r.width, height: r.height };
  });
}

function intersects(a: Rect, b: Rect): boolean {
  return (
    a.x < b.x + b.width &&
    b.x < a.x + a.width &&
    a.y < b.y + b.height &&
    b.y < a.y + a.height
  );
}

const SIZES: Array<[number, number]> = [
  [800, 600],
  [1280, 720],
  [1920, 1080],
];

test.describe('B5 dock layout', () => {
  for (const [width, height] of SIZES) {
    test(`dock never intersects the transport bar at ${width}x${height}`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      await openApp(page);
      await playFirstVideo(page);
      // Navigate away → the dock auto-minimises into the corner.
      await page.getByRole('button', { name: 'Library', exact: true }).click();
      await page.getByTestId('video-dock').waitFor();
      const dock = await rectOf(page, 'video-dock');
      const bar = await rectOf(page, 'mini-player');
      expect(intersects(dock, bar)).toBe(false);
      // Compliance floor: the player is never below 200x200.
      expect(dock.width).toBeGreaterThanOrEqual(200);
      expect(dock.height).toBeGreaterThanOrEqual(200);
    });

    test(`dock never intersects the transport bar at ${width}x${height} (150% zoom equivalent)`, async ({ page }) => {
      await page.setViewportSize({
        width: Math.round(width / 1.5),
        height: Math.round(height / 1.5),
      });
      await openApp(page);
      await playFirstVideo(page);
      await page.getByRole('button', { name: 'Library', exact: true }).click();
      await page.getByTestId('video-dock').waitFor();
      const dock = await rectOf(page, 'video-dock');
      const bar = await rectOf(page, 'mini-player');
      expect(intersects(dock, bar)).toBe(false);
      expect(dock.width).toBeGreaterThanOrEqual(200);
      expect(dock.height).toBeGreaterThanOrEqual(200);
    });
  }

  for (const [width, height] of SIZES) {
    test(`mini dock never covers the open queue drawer at ${width}x${height}`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      await openApp(page);
      // The transport bar only offers the drawer toggle while the active
      // source is audio/none, so the drawer opens BEFORE playback starts
      // and stays open across it (that is the overlap scenario).
      await page.getByRole(`button`, { name: `Toggle queue drawer` }).click();
      await expect(page.getByTestId(`queue-drawer`)).toHaveClass(/queue-drawer-open/);
      // Play through the Links page: without a selection the Video view
      // shows no player controls, and the drawer only overlays the right
      // side of the content.
      await page.getByRole(`button`, { name: `Links`, exact: true }).click();
      await page.getByRole(`button`, { name: /Play Test video/ }).click();
      // Navigate away: the dock auto-minimises into the corner.
      await page.getByRole(`button`, { name: `Library`, exact: true }).click();
      await page.getByTestId(`video-dock`).waitFor();
      const dock = await rectOf(page, `video-dock`);
      const drawer = await rectOf(page, `queue-drawer`);
      expect(intersects(dock, drawer)).toBe(false);
      // Compliance floor holds with the drawer open too.
      expect(dock.width).toBeGreaterThanOrEqual(200);
      expect(dock.height).toBeGreaterThanOrEqual(200);
    });
  }
});

test.describe('B1 playlists discoverable', () => {
  test('playlists are visible without scrolling at 1280x720', async ({ page }) => {
    await openApp(page);
    await page.getByRole('button', { name: 'Video', exact: true }).click();
    // The tab bar renders WITHOUT any selection (the review Bug-3 rule):
    // only the player area depends on a selection.
    await page.getByRole('tab', { name: 'Playlists' }).waitFor();
    // Switch to the Playlists tab and create a list via the mocked IPC —
    // no error may appear (B1 reproduction: the created list is visible).
    await page.getByRole('tab', { name: 'Playlists' }).click();
    const tabs = await rectOf(page, 'video-playlists');
    expect(tabs.y).toBeLessThan(720);
    await page.getByLabel('New playlist name').fill('Chill');
    await page.getByRole('button', { name: 'Create list' }).click();
    await expect(page.getByTestId('video-playlists-error')).toHaveCount(0);
  });
});

test.describe('B2 unified bottom bar', () => {
  test('the transport bar shows the video title and controls while the video plays', async ({ page }) => {
    await openApp(page);
    await playFirstVideo(page);
    const bar = page.getByTestId('mini-player');
    await expect(bar).toBeVisible();
    await expect(bar).toContainText('Test video');
    await expect(bar).toContainText('YouTube');
    // Unified play/pause for the active source.
    await bar.getByRole('button', { name: 'Pause' }).click();
    await expect(bar.getByRole('button', { name: 'Play', exact: true })).toBeVisible();
  });
});

test.describe('B4 skip never lands on a stale position', () => {
  test('next resets the position to 0 in the bottom bar', async ({ page }) => {
    await openApp(page);
    // A directly played link drops the queue by design, so the skip
    // behaviour is exercised against a real 2-entry list.
    await page.getByRole('button', { name: 'Video', exact: true }).click();
    await page.getByRole('tab', { name: 'Playlists' }).click();
    await page.getByRole('button', { name: 'Play list' }).click();
    const bar = page.getByTestId('mini-player');
    await expect(bar).toContainText('Test video', { timeout: 20_000 });
    await page.waitForTimeout(1_200); // the fake player is at ~1s
    await bar.getByRole('button', { name: 'Next track' }).click();
    // The unified bar shows seconds — after a load it must read 0:00.
    await expect(bar).toContainText('Second video');
    await expect(bar).toContainText('0:00');
  });
});
