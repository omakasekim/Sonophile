import assert from 'node:assert/strict';
import { test } from 'node:test';

import { resampleResponse } from '../src/audio/resample.ts';

const response = (h: Float32Array, f: number, sr: number): number => {
  let re = 0, im = 0;
  h.forEach((v, i) => {
    re += v * Math.cos((2 * Math.PI * f * i) / sr);
    im -= v * Math.sin((2 * Math.PI * f * i) / sr);
  });
  return Math.hypot(re, im);
};

test('a response keeps its gain, timing and length at another sample rate', () => {
  for (const [from, to] of [[48000, 44100], [48000, 96000], [44100, 48000]]) {
    const h = new Float32Array(from / 10);
    h[from / 100] = 0.5; // 10 ms
    const r = resampleResponse(h, from, to);
    assert.equal(r.length, to / 10);
    assert.equal(r.indexOf(Math.max(...r)), to / 100);
    for (const f of [100, 1000, 10000, 18000]) {
      assert.ok(Math.abs(response(r, f, to) - 0.5) < 0.005, `${from}->${to} at ${f} Hz: ${response(r, f, to)}`);
    }
  }
});

test('content above the new Nyquist frequency does not alias', () => {
  const h = Float32Array.from({ length: 9600 }, (_, i) => Math.sin((2 * Math.PI * 23900 * i) / 96000));
  const r = resampleResponse(h, 96000, 32000).slice(100, -100);
  assert.ok(Math.max(...r) < 0.01, `${Math.max(...r)}`);
});

test('the same rate is a copy', () => {
  const h = Float32Array.of(1, 2, 3);
  const r = resampleResponse(h, 48000, 48000);
  assert.deepEqual([...r], [1, 2, 3]);
  assert.notEqual(r.buffer, h.buffer);
});
