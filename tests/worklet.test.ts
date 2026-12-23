// Runs the real AudioWorklet processor on buffers (no audio device) and
// compares it with a convolution written out by hand.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import vm from 'node:vm';

const SR = 48000;
const Q = 128;

interface Processor {
  port: { onmessage: (e: { data: unknown }) => void };
  process(inputs: Float32Array[][], outputs: Float32Array[][]): boolean;
}

function load(): Processor {
  let Ctor: (new () => Processor) | null = null;
  const src = readFileSync(new URL('../src/audio/convolution-processor.js', import.meta.url), 'utf8');
  vm.runInNewContext(src, {
    sampleRate: SR,
    Float32Array, Float64Array, Math,
    AudioWorkletProcessor: class { port = { onmessage: null }; },
    registerProcessor: (_: string, c: new () => Processor) => { Ctor = c; },
  });
  return new Ctor!();
}

const send = (p: Processor, data: unknown) => p.port.onmessage({ data });
const wetOnly = { type: 'param', dry: 0, wet: 1, predelay: 0, damping: 0, width: 1 };

/** Run quanta over a mono or stereo input; `at` runs before the given quantum. */
function run(p: Processor, input: Float32Array[], at: Record<number, () => void> = {}): Float32Array[] {
  const n = input[0].length;
  const out = [new Float32Array(n), new Float32Array(n)];
  for (let i = 0; i + Q <= n; i += Q) {
    at[i / Q]?.();
    const o = [new Float32Array(Q), new Float32Array(Q)];
    p.process([input.map((c) => c.slice(i, i + Q))], [o]);
    out[0].set(o[0], i);
    out[1].set(o[1], i);
  }
  return out;
}

/** Deterministic noise in -1..1. */
function noise(n: number, seed: number): Float32Array {
  let s = seed;
  return Float32Array.from({ length: n }, () => {
    s = (Math.imul(s, 1664525) + 1013904223) >>> 0;
    return s / 2 ** 31 - 1;
  });
}

function convolve(x: Float32Array, h: Float32Array, n: number): Float64Array {
  const y = new Float64Array(n);
  for (let i = 0; i < n; i++) {
    let a = 0;
    for (let k = Math.max(0, i - x.length + 1); k < h.length && k <= i; k++) a += h[k] * x[i - k];
    y[i] = a;
  }
  return y;
}

/** Wet latency: one 512-sample block, less the sample that completes it. */
const LATENCY = 511;

test('the output is finite from the first sample on', () => {
  const p = load();
  const out = run(p, [noise(Q * 40, 1)]);
  assert.ok(out[0].every(Number.isFinite) && out[1].every(Number.isFinite));
});

test('the wet signal is the convolution of input and response', () => {
  const p = load();
  send(p, wetOnly);
  const hl = noise(1500, 2), hr = noise(1337, 3);
  const n = Q * 48;
  const xl = noise(n, 4), xr = noise(n, 5);
  send(p, { type: 'set-ir', left: hl, right: hr });
  // Parameters are smoothed and a response fades in: compare after 100 ms.
  const lead = Q * 40;
  const inL = new Float32Array(lead + n), inR = new Float32Array(lead + n);
  inL.set(xl, lead); inR.set(xr, lead);
  const [l, r] = run(p, [inL, inR]);
  const wl = convolve(xl, hl, n), wr = convolve(xr, hr, n);
  for (let i = 0; i < n - LATENCY; i++) {
    assert.ok(Math.abs(l[lead + i + LATENCY] - wl[i]) < 1e-3, `L[${i}] ${l[lead + i + LATENCY]} vs ${wl[i]}`);
    assert.ok(Math.abs(r[lead + i + LATENCY] - wr[i]) < 1e-3, `R[${i}] ${r[lead + i + LATENCY]} vs ${wr[i]}`);
  }
});

test('changing the response fades from the old one to the new one without a click', () => {
  const p = load();
  send(p, wetOnly);
  const ir = (g: number) => Float32Array.of(g);
  send(p, { type: 'set-ir', left: ir(1), right: ir(1) });
  const n = Q * 200;
  const dc = new Float32Array(n).fill(0.5);
  const [l] = run(p, [dc], {
    100: () => send(p, { type: 'set-ir', left: ir(-1), right: ir(-1) }),
    // A second change during the fade must not click either.
    110: () => send(p, { type: 'set-ir', left: ir(0.5), right: ir(0.5) }),
  });
  assert.ok(Math.abs(l[Q * 99] - 0.5) < 1e-4, `before: ${l[Q * 99]}`);
  assert.ok(Math.abs(l[n - 1] - 0.25) < 1e-4, `after: ${l[n - 1]}`);
  let step = 0;
  for (let i = Q * 90; i < n; i++) step = Math.max(step, Math.abs(l[i] - l[i - 1]));
  // 1.0 over a 50 ms fade is 0.0004 a sample.
  assert.ok(step < 0.002, `largest step ${step}`);
});

test('pre-delay shifts the wet signal by the given time', () => {
  const p = load();
  send(p, { ...wetOnly, predelay: 200 });
  send(p, { type: 'set-ir', left: Float32Array.of(1), right: Float32Array.of(1) });
  const n = Q * 160;
  const x = new Float32Array(n);
  x[Q * 60] = 1;
  const [l] = run(p, [x]);
  const peak = l.indexOf(Math.max(...l));
  assert.equal(peak, Q * 60 + LATENCY + 9600);
});

test('no input channel is silence, not an error', () => {
  const p = load();
  const o = [new Float32Array(Q), new Float32Array(Q)];
  assert.equal(p.process([[]], [o]), true);
  assert.ok(o[0].every((v) => v === 0));
});
