import { describe, expect, it } from 'vitest';
import { createVideoTabStore } from './videoTabs';

describe('videoTabStore (F1: remember last tab)', () => {
  it('defaults to the player tab and remembers the last save', () => {
    const store = createVideoTabStore();
    expect(store.load()).toBe('player');
    store.save('playlists');
    expect(store.load()).toBe('playlists');
    store.save('files');
    expect(store.load()).toBe('files');
  });

  it('separate stores are independent', () => {
    const a = createVideoTabStore();
    const b = createVideoTabStore();
    a.save('playlists');
    expect(b.load()).toBe('player');
  });
});
