import { describe, expect, it } from 'vitest';
import {
  audioErrorShouldRefresh,
  engineErrorFrom,
  isRebuildableOutputError,
} from './audioBanner';

describe('audioErrorShouldRefresh', () => {
  it('refreshes when the engine LEAVES the Error state', () => {
    expect(audioErrorShouldRefresh('Error', 'Idle')).toBe(true);
    expect(audioErrorShouldRefresh('Error', 'Playing')).toBe(true);
    expect(audioErrorShouldRefresh('Error', null)).toBe(true);
  });

  it('does not refresh while the state stays Error or before an Error', () => {
    expect(audioErrorShouldRefresh('Error', 'Error')).toBe(false);
    expect(audioErrorShouldRefresh('Idle', 'Error').valueOf()).toBe(false);
    expect(audioErrorShouldRefresh(null, 'Idle')).toBe(false);
    expect(audioErrorShouldRefresh(undefined, 'Playing')).toBe(false);
  });
});

describe('engineErrorFrom', () => {
  it('exposes the error only from the Error state', () => {
    expect(engineErrorFrom({ state: 'Error', error: 'boom' })).toBe('boom');
    expect(engineErrorFrom({ state: 'Error', error: null })).toBe('playback error');
    expect(engineErrorFrom({ state: 'Playing', error: 'stale' })).toBeNull();
    expect(engineErrorFrom(null)).toBeNull();
    expect(engineErrorFrom(undefined)).toBeNull();
  });
});

describe('isRebuildableOutputError', () => {
  it('matches the Rust decision-fn wording', () => {
    expect(isRebuildableOutputError('audio output error: device stream failed')).toBe(true);
    expect(isRebuildableOutputError('audio output unavailable')).toBe(true);
    expect(isRebuildableOutputError('failed to init cpal stream')).toBe(true);
    expect(isRebuildableOutputError('rodio stream error')).toBe(true);
  });

  it('refuses decode-class wording', () => {
    expect(isRebuildableOutputError('cannot decode: bad frame')).toBe(false);
    expect(isRebuildableOutputError('stream reset mid-decode')).toBe(false);
    expect(isRebuildableOutputError(null)).toBe(false);
  });
});
