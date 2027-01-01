// The audio engine with stand-ins for the browser's audio graph and microphone.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { AudioEngine } from '../src/audio/engine.ts';

/** An audio node, parameter or context on which every call is allowed. */
function stub(): any {
  return new Proxy(function () {}, {
    get: (t: any, key) => {
      if (key === 'then' || key === Symbol.toPrimitive) return undefined;
      if (key === 'sampleRate') return 48000;
      if (key === 'frequencyBinCount') return 128;
      if (!(key in t) || key === 'length') t[key] = stub();
      return t[key];
    },
    apply: () => stub(),
    construct: () => stub(),
  });
}

const globals = globalThis as any;
globals.AudioContext = stub();
globals.AudioWorkletNode = stub();

function microphone(grant: () => Promise<void>): { live: number } {
  const state = { live: 0 };
  Object.defineProperty(globalThis, 'navigator', {
    configurable: true,
    value: {
      mediaDevices: {
        getUserMedia: async () => {
          await grant();
          state.live++;
          let on = true;
          return { getTracks: () => [{ stop: () => { if (on) state.live--; on = false; } }] };
        },
      },
    },
  });
  return state;
}

test('two clicks while the browser asks for permission open one microphone', async () => {
  const mic = microphone(() => new Promise((r) => setTimeout(r, 20)));
  const engine = new AudioEngine();
  assert.deepEqual(await Promise.all([engine.toggleMic(), engine.toggleMic()]), [true, true]);
  assert.equal(mic.live, 1);
  assert.equal(await engine.toggleMic(), false);
  assert.equal(mic.live, 0, 'off means that nothing is recording');
  assert.equal(await engine.toggleMic(), true);
  assert.equal(mic.live, 1);
});

test('a refused microphone is an error, and can be asked for again', async () => {
  let refuse = true;
  const mic = microphone(async () => { if (refuse) throw new Error('Permission denied'); });
  const engine = new AudioEngine();
  await assert.rejects(engine.toggleMic(), /Permission denied/);
  refuse = false;
  assert.equal(await engine.toggleMic(), true);
  assert.equal(mic.live, 1);
});
