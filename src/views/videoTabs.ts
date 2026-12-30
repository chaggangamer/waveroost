/**
 * Which lower-section tab the Video view shows (F1): Player (up next),
 * Playlists, Own videos. Remembered per app session so returning to the
 * view restores the last tab (module state — the same honest scope as the
 * video prefs store; nothing is written to disk).
 */

export type VideoTab = 'player' | 'playlists' | 'files';

export interface VideoTabStore {
  load(): VideoTab;
  save(tab: VideoTab): void;
}

export function createVideoTabStore(): VideoTabStore {
  let saved: VideoTab = 'player';
  return {
    load() {
      return saved;
    },
    save(tab) {
      saved = tab;
    },
  };
}

export const videoTabStore = createVideoTabStore();
