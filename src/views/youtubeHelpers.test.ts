import { describe, expect, it } from 'vitest';
import {
  EMBED_HOST,
  IFRAME_API_URL,
  YOUTUBE_ERROR,
  embedUrl,
  isAudibleState,
  isValidEmbedOrigin,
  isValidVideoId,
  youtubeErrorMessage,
} from './youtubeHelpers';

describe('isValidVideoId', () => {
  it('accepts the official 11-character id alphabet', () => {
    expect(isValidVideoId('oAVhUAaVCVQ')).toBe(true);
    expect(isValidVideoId('dQw4w9WgXcQ')).toBe(true);
    expect(isValidVideoId('abcdefghij_')).toBe(true);
    expect(isValidVideoId('abcdefghij-')).toBe(true);
  });

  it('rejects everything that is not exactly that shape', () => {
    for (const bad of [
      '',
      'short',
      'twelvecharss',
      'javascript:x',
      'abc/defghij',
      'abc defghij',
      'abcdefghij?',
      'abcdefghij#',
      'abcdefghij.',
      'аbcdefghijk', // Cyrillic "a": not ASCII
    ]) {
      expect(isValidVideoId(bad), JSON.stringify(bad)).toBe(false);
    }
  });
});

describe('isValidEmbedOrigin', () => {
  it('accepts plain http(s) origins with no path, query or credentials', () => {
    expect(isValidEmbedOrigin('http://tauri.localhost')).toBe(true);
    expect(isValidEmbedOrigin('http://localhost:1420')).toBe(true);
    expect(isValidEmbedOrigin('https://example.com')).toBe(true);
  });

  it('rejects non-origin values', () => {
    for (const bad of [
      '',
      'tauri.localhost',
      'file://',
      'javascript:alert(1)',
      'http://a/b',
      'http://a?x=1',
      'http://user@a',
      'blob:http://a',
    ]) {
      expect(isValidEmbedOrigin(bad), JSON.stringify(bad)).toBe(false);
    }
  });
});

describe('embedUrl', () => {
  it('builds the privacy-enhanced embed URL with the host origin', () => {
    expect(embedUrl('oAVhUAaVCVQ', 'http://tauri.localhost')).toBe(
      'https://www.youtube-nocookie.com/embed/oAVhUAaVCVQ' +
        '?enablejsapi=1&origin=http%3A%2F%2Ftauri.localhost&playsinline=1&rel=0' +
        '&widget_referrer=http%3A%2F%2Ftauri.localhost',
    );
  });

  it('refuses to build a URL from anything but a validated id and origin', () => {
    expect(embedUrl('javascript:alert(1)', 'http://tauri.localhost')).toBeNull();
    expect(embedUrl('short', 'http://tauri.localhost')).toBeNull();
    expect(embedUrl('oAVhUAaVCVQ', 'tauri.localhost')).toBeNull();
    expect(embedUrl('oAVhUAaVCVQ', 'file://')).toBeNull();
  });

  it('never targets the cookie-setting host or changes scheme', () => {
    const url = embedUrl('oAVhUAaVCVQ', 'http://localhost:1420');
    expect(url).not.toBeNull();
    expect(url!.startsWith('https://www.youtube-nocookie.com/embed/')).toBe(true);
    expect(url).not.toContain('://www.youtube.com/');
  });

  it('names the official API script origin and nothing wider', () => {
    expect(IFRAME_API_URL).toBe('https://www.youtube.com/iframe_api');
  });

  it('names one embed host and every embed URL is built on it', () => {
    expect(EMBED_HOST).toBe('https://www.youtube-nocookie.com');
    const url = embedUrl('oAVhUAaVCVQ', 'http://tauri.localhost');
    expect(url!.startsWith(`${EMBED_HOST}/embed/`)).toBe(true);
  });
});

describe('youtubeErrorMessage', () => {
  it('has a plain-language message for every documented error code', () => {
    for (const code of [2, 5, 100, 101, 150, 152, 153]) {
      const message = youtubeErrorMessage(code);
      expect(message.length, `code ${code}`).toBeGreaterThan(20);
      expect(message).not.toMatch(/error|code|\bundefined\b|\bnull\b/i);
    }
  });

  it('gives distinct messages and points at the fallback where it helps', () => {
    const messages = [2, 5, 100, 101, 150, 152, 153].map(youtubeErrorMessage);
    expect(new Set(messages).size).toBe(messages.length);
    expect(youtubeErrorMessage(YOUTUBE_ERROR.EMBED_NOT_ALLOWED)).toMatch(/YouTube/i);
    expect(youtubeErrorMessage(YOUTUBE_ERROR.REFERER_MISSING)).toMatch(/YouTube/i);
  });

  it('covers undocumented codes with a generic message', () => {
    expect(youtubeErrorMessage(999)).toBe(youtubeErrorMessage(999));
    expect(youtubeErrorMessage(999).length).toBeGreaterThan(20);
  });
});

describe('player state helpers', () => {
  it('treats only the playing state as audible', () => {
    expect(isAudibleState(1)).toBe(true);
    for (const state of [-1, 0, 2, 3, 5]) {
      expect(isAudibleState(state)).toBe(false);
    }
  });
});
