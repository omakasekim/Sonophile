// Undo/redo history and how state changes reach the audio engine.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { Store, convSync } from '../src/state/store.ts';
import type { ConvState } from '../src/state/store.ts';

function engineSpy(store: Store): ConvState[] {
  const pushed: ConvState[] = [];
  store.subscribe(convSync((c) => pushed.push(c)));
  return pushed;
}

test('undo and redo of a convolution change reach the engine', () => {
  const store = new Store();
  const pushed = engineSpy(store);
  assert.equal(pushed.length, 1, 'initial params are pushed on subscribe');
  const before = structuredClone(store.state.conv);

  store.commit((s) => { s.conv.wet = 0.9; s.conv.dry = 0.1; });
  assert.equal(pushed.at(-1)!.wet, 0.9);

  store.undo();
  assert.deepEqual(store.state.conv, before);
  assert.deepEqual(pushed.at(-1), before, 'undo pushes the restored params');

  store.redo();
  assert.equal(pushed.at(-1)!.wet, 0.9, 'redo pushes the params again');
});

test('undoing a room change across a convolution change restores both', () => {
  const store = new Store();
  const pushed = engineSpy(store);
  const before = structuredClone(store.state);
  store.commit((s) => { s.source.x = 1; });
  store.commit((s) => { s.conv.predelayMs = 40; });
  store.undo();
  store.undo();
  assert.deepEqual(store.state, before);
  assert.equal(pushed.at(-1)!.predelayMs, before.conv.predelayMs);
});

test('A/B snapshot loads and file opens reach the engine', () => {
  const store = new Store();
  const pushed = engineSpy(store);
  store.captureSnapshot('A');
  store.commit((s) => { s.conv.damping = 0.9; });
  store.loadSnapshot('A');
  assert.equal(pushed.at(-1)!.damping, 0.5);

  const proj = structuredClone(store.state);
  proj.conv.width = 1.9;
  assert.ok(store.fromJSON(JSON.stringify(proj)).ok);
  assert.equal(pushed.at(-1)!.width, 1.9);
});

test('loading a snapshot can be undone', () => {
  const store = new Store();
  store.captureSnapshot('A');
  store.commit((s) => { s.source.x = 1; });
  const unsaved = structuredClone(store.state);
  store.loadSnapshot('A');
  assert.equal(store.state.source.x, 0);
  store.undo();
  assert.deepEqual(store.state, unsaved, 'the room from before the comparison comes back');
  store.redo();
  assert.equal(store.state.source.x, 0);
});

test('a snapshot does not change with later edits', () => {
  const store = new Store();
  store.captureSnapshot('A');
  store.loadSnapshot('A');
  store.commit((s) => { s.source.x = 1; s.room.floorplan[0].x = -3; });
  store.loadSnapshot('A');
  assert.equal(store.state.source.x, 0);
  assert.equal(store.state.room.floorplan[0].x, -2.5);
});

test('changes that leave the params alone do not re-post them', () => {
  const store = new Store();
  const pushed = engineSpy(store);
  store.commit((s) => { s.source.x = 1; });
  store.commit((s) => { s.room.height = 3; });
  assert.equal(pushed.length, 1);
});

test('one slider drag is one undo step', () => {
  const store = new Store();
  const start = store.state.conv.wet;
  for (const v of [0.6, 0.7, 0.8, 0.9]) {
    store.commit((s) => { s.conv.wet = v; }, { coalesce: 'drywet' });
  }
  store.endGesture();
  store.commit((s) => { s.conv.wet = 0.2; }, { coalesce: 'drywet' });
  store.endGesture();
  store.undo();
  assert.equal(store.state.conv.wet, 0.9);
  store.undo();
  assert.equal(store.state.conv.wet, start);
  assert.equal(store.canUndo(), false);
});

test('a different control starts a new undo step even mid-gesture', () => {
  const store = new Store();
  store.commit((s) => { s.source.x = 1; }, { coalesce: 'src-x' });
  store.commit((s) => { s.source.y = 1; }, { coalesce: 'src-y' });
  store.undo();
  assert.equal(store.state.source.y, 0);
  assert.equal(store.state.source.x, 1);
});

test('undo closes an open gesture so the next tick is its own step', () => {
  const store = new Store();
  store.commit((s) => { s.source.x = 1; }, { coalesce: 'src-x' });
  store.undo();
  store.commit((s) => { s.source.x = 2; }, { coalesce: 'src-x' });
  assert.ok(store.canUndo());
  store.undo();
  assert.equal(store.state.source.x, 0);
  assert.ok(store.canRedo());
});
