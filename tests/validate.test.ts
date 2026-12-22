// Run with `npm test` (Node 22.18+ strips the TypeScript types natively).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { defaultState } from '../src/state/store.ts';
import { decodeShare, encodeShare, parseProject, validateProject } from '../src/state/validate.ts';

const conv = defaultState().conv;
const valid = () => JSON.parse(JSON.stringify(defaultState()));

test('the default project round-trips through a share link', () => {
  const json = JSON.stringify(defaultState());
  const link = encodeShare(json);
  assert.match(link, /^[A-Za-z0-9_-]+$/);
  assert.equal(decodeShare(link), json);
  const res = parseProject(decodeShare(link)!, conv);
  assert.ok(res.ok);
  assert.deepEqual(res.ok && res.state, defaultState());
});

test('non-ASCII material names survive encoding', () => {
  const s = valid();
  s.materials[0].name = 'béton 콘크리트';
  const res = parseProject(decodeShare(encodeShare(JSON.stringify(s)))!, conv);
  assert.ok(res.ok && res.state.materials[0].name === 'béton 콘크리트');
});

test('a missing conv block falls back, unknown fields are dropped', () => {
  const s = valid();
  delete s.conv;
  s.extra = '<script>';
  s.room.extra = 1;
  const res = validateProject(s, conv);
  assert.ok(res.ok);
  if (res.ok) {
    assert.deepEqual(res.state.conv, conv);
    assert.equal('extra' in res.state, false);
    assert.equal('extra' in res.state.room, false);
  }
});

const rejects: [string, (s: any) => void][] = [
  ['array room', (s) => (s.room = [s.room])],
  ['two-point floorplan', (s) => (s.room.floorplan = s.room.floorplan.slice(0, 2))],
  ['huge floorplan', (s) => (s.room.floorplan = Array.from({ length: 65 }, (_, i) => ({ x: Math.cos(i), y: Math.sin(i) })))],
  ['zero-area floorplan', (s) => (s.room.floorplan = [{ x: 0, y: 0 }, { x: 1, y: 0 }, { x: 2, y: 0 }])],
  ['NaN coordinate', (s) => (s.room.floorplan[0].x = 'NaN')],
  ['string height', (s) => (s.room.height = '2.7')],
  ['infinite-ish height', (s) => (s.room.height = 1e308)],
  ['wall material out of range', (s) => (s.room.wall_material = 99)],
  ['fractional material index', (s) => (s.room.floor_material = 1.5)],
  ['negative material index', (s) => (s.room.ceiling_material = -1)],
  ['absorption above 1', (s) => (s.materials[0].absorption[0] = 1.5)],
  ['six bands', (s) => s.materials[0].scattering.pop()],
  ['empty material list', (s) => (s.materials = [])],
  ['long material name', (s) => (s.materials[0].name = 'x'.repeat(65))],
  ['unknown directivity', (s) => (s.directivity = 'hypercardioid<img>')],
  ['source far away', (s) => (s.source.x = 1e6)],
  ['listener missing z', (s) => delete s.listener.z],
  ['aperture on a missing wall', (s) => (s.room.apertures = [{ wall_index: 9, start: 0.1, end: 0.5, bottom: 0, top: 2, material: 0 }])],
  ['reversed aperture', (s) => (s.room.apertures = [{ wall_index: 0, start: 0.6, end: 0.5, bottom: 0, top: 2, material: 0 }])],
  ['furniture with bad material', (s) => (s.room.furniture = [{ cx: 0, cy: 0, w: 1, d: 1, h: 1, rot: 0, material: 50 }])],
  ['wet above 1', (s) => (s.conv.wet = 2)],
];

for (const [name, mutate] of rejects) {
  test(`rejects ${name}`, () => {
    const s = valid();
    mutate(s);
    const res = validateProject(s, conv);
    assert.equal(res.ok, false, name);
  });
}

test('rejects oversized, malformed and non-UTF-8 input', () => {
  assert.equal(parseProject('x'.repeat(300 * 1024), conv).ok, false);
  assert.equal(parseProject('{"room":', conv).ok, false);
  assert.equal(parseProject('null', conv).ok, false);
  assert.equal(parseProject('[]', conv).ok, false);
  assert.equal(decodeShare('not base64!'), null);
  assert.equal(decodeShare(btoa('\xff\xfe')), null);
});

test('a valid aperture and furniture block are kept', () => {
  const s = valid();
  s.room.apertures = [{ wall_index: 0, start: 0.2, end: 0.4, bottom: 0, top: 2.1, material: 9 }];
  s.room.furniture = [{ cx: 0.5, cy: 0.5, w: 1, d: 0.6, h: 0.8, rot: 0.3, material: 4 }];
  const res = validateProject(s, conv);
  assert.ok(res.ok);
  if (res.ok) {
    assert.deepEqual(res.state.room.apertures, s.room.apertures);
    assert.deepEqual(res.state.room.furniture, s.room.furniture);
  }
});
