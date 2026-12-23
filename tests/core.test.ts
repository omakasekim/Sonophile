// The compiled WebAssembly core with the project the app starts with.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { defaultState } from '../src/state/store.ts';
import { build_room, initSync, rir_wav, synthesize } from '../src/wasm/acoustic_core.js';

initSync({ module: readFileSync(new URL('../src/wasm/acoustic_core_bg.wasm', import.meta.url)) });

test('nothing can be exported before a response exists', () => {
  assert.throws(() => rir_wav('float32', 'stereo'), (e) => /no impulse response/.test(String(e)));
});

test('the default room: Sabine by hand, ray-traced decay close to it, WAV size', () => {
  const { room, materials, source, listener } = defaultState();
  const built = JSON.parse(build_room(JSON.stringify({ room, materials })));
  assert.ok(Math.abs(built.volume - 54) < 1e-9);
  // 500 Hz: drywall and hardwood absorb 0.10 of 88.6 m²; air adds 4mV = 0.136 m².
  assert.ok(Math.abs(built.sabine_rt60[2] - (0.161 * 54) / (8.86 + 0.136)) < 0.005, `${built.sabine_rt60[2]}`);

  const m = JSON.parse(synthesize(JSON.stringify({ room, materials, source, listener, ray_count: 4000, max_time: 1.5 })));
  m.band_rt60.forEach((rt: number, b: number) => {
    assert.ok(Math.abs(rt / m.sabine_rt60[b] - 1) < 0.1, `band ${b}: ${rt} s, Sabine ${m.sabine_rt60[b]} s`);
  });
  assert.equal(m.early_reflection_count, 6 + 18 + 38);
  assert.equal(rir_wav('pcm24', 'binaural').length, 44 + m.length * 2 * 3);
  assert.throws(() => rir_wav('16', 'stereo'), (e) => /unknown WAV format "16"/.test(String(e)));
});

test('a source outside the room is an error', () => {
  const s = defaultState();
  s.source.x = 4;
  assert.match(synthesize(JSON.stringify(s)), /^\{"error":"the source is outside the room"/);
});
