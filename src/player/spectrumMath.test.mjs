import { test } from 'node:test';
import assert from 'node:assert/strict';
import { decayPeaks } from './spectrumMath.ts';

test('peaks hold then fall', () => {
  let p = decayPeaks([], [0.5, 0.2], 0.1);
  assert.deepEqual(p, [0.5, 0.2]);
  p = decayPeaks(p, [0.1, 0.4], 0.1);
  assert.deepEqual(p.map((v) => Math.round(v * 10) / 10), [0.4, 0.4]);
  assert.equal(decayPeaks(p, [0, 0, 0], 0.1).length, 3);
});
