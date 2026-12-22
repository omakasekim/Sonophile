// Room footprint sizing for rectangles and arbitrary polygons.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { footprintBounds, resizeFootprint } from '../src/state/geometry.ts';

const rect = [{ x: -2.5, y: -2 }, { x: 2.5, y: -2 }, { x: 2.5, y: 2 }, { x: -2.5, y: 2 }];
// L-shaped room, vertices deliberately not starting at the bottom-left corner.
const ell = [
  { x: 6, y: 0 }, { x: 6, y: 3 }, { x: 2, y: 3 }, { x: 2, y: 5 }, { x: 0, y: 5 }, { x: 0, y: 0 },
];

test('bounds of a rectangle', () => {
  assert.deepEqual(footprintBounds(rect), { minX: -2.5, maxX: 2.5, minY: -2, maxY: 2, width: 5, depth: 4 });
});

test('bounds of a polygon use every vertex, not the first three', () => {
  const b = footprintBounds(ell);
  assert.equal(b.width, 6);
  assert.equal(b.depth, 5);
});

test('resizing a rectangle matches the old centred rectangle', () => {
  assert.deepEqual(resizeFootprint(rect, 'width', 8), [
    { x: -4, y: -2 }, { x: 4, y: -2 }, { x: 4, y: 2 }, { x: -4, y: 2 },
  ]);
});

test('resizing a polygon keeps its shape and vertex count', () => {
  const out = resizeFootprint(ell, 'width', 9);
  assert.equal(out.length, ell.length);
  const b = footprintBounds(out);
  assert.ok(Math.abs(b.width - 9) < 1e-9);
  assert.equal(b.depth, 5);
  // Scaled about the bounding-box centre (x = 3): 6 -> 7.5, 2 -> 1.5, 0 -> -1.5.
  assert.deepEqual(out.map((p) => p.x), [7.5, 7.5, 1.5, 1.5, -1.5, -1.5]);
  assert.deepEqual(out.map((p) => p.y), ell.map((p) => p.y));
});

test('depth resizes only y', () => {
  const out = resizeFootprint(ell, 'depth', 2.5);
  assert.deepEqual(out.map((p) => p.x), ell.map((p) => p.x));
  assert.deepEqual(footprintBounds(out).depth, 2.5);
});

test('degenerate or invalid sizes leave the footprint unchanged', () => {
  assert.deepEqual(resizeFootprint(ell, 'width', 0), ell);
  assert.deepEqual(resizeFootprint(ell, 'width', Number.NaN), ell);
  const flat = [{ x: 0, y: 0 }, { x: 0, y: 1 }, { x: 0, y: 2 }];
  assert.deepEqual(resizeFootprint(flat, 'width', 4), flat);
});

test('the input is not mutated', () => {
  const copy = structuredClone(ell);
  resizeFootprint(copy, 'depth', 10);
  assert.deepEqual(copy, ell);
});
