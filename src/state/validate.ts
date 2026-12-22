// Validation for project files and share links. Both are untrusted input: a
// link can carry any JSON, so nothing reaches the store (or the WASM core)
// until it has been checked against the shape and ranges the editor itself
// produces. Out-of-range numbers are rejected, not clamped, so a damaged file
// fails loudly instead of loading as a different room.

import type { ApertureSpec, Material, RoomSpec, Vec3 } from '../physics/client';
import type { ConvState, ProjectState } from './store';

/** Longest project JSON accepted from a file or link (characters). */
export const MAX_PROJECT_CHARS = 256 * 1024;
export const MAX_FLOORPLAN_POINTS = 64;
export const MAX_MATERIALS = 64;
export const MAX_APERTURES = 64;
export const MAX_FURNITURE = 64;
export const N_BANDS = 7;
export const DIRECTIVITIES = ['omnidirectional', 'cardioid', 'supercardioid', 'cone'] as const;

/** Coordinates are metres; the editor works on rooms a few metres across. */
const COORD_LIMIT = 100;

type Obj = Record<string, unknown>;

class Invalid extends Error {}

function fail(path: string, why: string): never {
  throw new Invalid(`${path}: ${why}`);
}

function obj(v: unknown, path: string): Obj {
  if (typeof v !== 'object' || v === null || Array.isArray(v)) fail(path, 'expected an object');
  return v as Obj;
}

function arr(v: unknown, path: string, min: number, max: number): unknown[] {
  if (!Array.isArray(v)) fail(path, 'expected an array');
  if (v.length < min || v.length > max) fail(path, `expected ${min}..${max} items, got ${v.length}`);
  return v;
}

function num(v: unknown, path: string, lo: number, hi: number): number {
  if (typeof v !== 'number' || !Number.isFinite(v)) fail(path, 'expected a finite number');
  if (v < lo || v > hi) fail(path, `${v} is outside ${lo}..${hi}`);
  return v;
}

function index(v: unknown, path: string, len: number): number {
  const n = num(v, path, 0, len - 1);
  if (!Number.isInteger(n)) fail(path, 'expected an integer index');
  return n;
}

function vec3(v: unknown, path: string): Vec3 {
  const o = obj(v, path);
  return {
    x: num(o.x, `${path}.x`, -COORD_LIMIT, COORD_LIMIT),
    y: num(o.y, `${path}.y`, -COORD_LIMIT, COORD_LIMIT),
    z: num(o.z, `${path}.z`, -COORD_LIMIT, COORD_LIMIT),
  };
}

function bands(v: unknown, path: string): number[] {
  return arr(v, path, N_BANDS, N_BANDS).map((b, i) => num(b, `${path}[${i}]`, 0, 1));
}

function material(v: unknown, path: string): Material {
  const o = obj(v, path);
  if (typeof o.name !== 'string' || o.name.length === 0 || o.name.length > 64) {
    fail(`${path}.name`, 'expected a name of 1..64 characters');
  }
  return {
    name: o.name,
    absorption: bands(o.absorption, `${path}.absorption`),
    scattering: bands(o.scattering, `${path}.scattering`),
    transmission: bands(o.transmission, `${path}.transmission`),
  };
}

function aperture(v: unknown, path: string, walls: number, mats: number, height: number): ApertureSpec {
  const o = obj(v, path);
  const a: ApertureSpec = {
    wall_index: index(o.wall_index, `${path}.wall_index`, walls),
    start: num(o.start, `${path}.start`, 0, 1),
    end: num(o.end, `${path}.end`, 0, 1),
    bottom: num(o.bottom, `${path}.bottom`, 0, height),
    top: num(o.top, `${path}.top`, 0, height),
    material: index(o.material, `${path}.material`, mats),
  };
  if (a.start >= a.end) fail(path, 'start must be below end');
  if (a.bottom >= a.top) fail(path, 'bottom must be below top');
  return a;
}

function furniture(v: unknown, path: string, mats: number, height: number): Obj {
  const o = obj(v, path);
  return {
    cx: num(o.cx, `${path}.cx`, -COORD_LIMIT, COORD_LIMIT),
    cy: num(o.cy, `${path}.cy`, -COORD_LIMIT, COORD_LIMIT),
    w: num(o.w, `${path}.w`, 0.01, COORD_LIMIT),
    d: num(o.d, `${path}.d`, 0.01, COORD_LIMIT),
    h: num(o.h, `${path}.h`, 0.01, height),
    rot: num(o.rot, `${path}.rot`, -2 * Math.PI, 2 * Math.PI),
    material: index(o.material, `${path}.material`, mats),
  };
}

/** Twice the signed area of the polygon (shoelace formula). */
function signedArea2(pts: { x: number; y: number }[]): number {
  let a = 0;
  for (let i = 0; i < pts.length; i++) {
    const p = pts[i];
    const q = pts[(i + 1) % pts.length];
    a += p.x * q.y - q.x * p.y;
  }
  return a;
}

function room(v: unknown, mats: number): RoomSpec {
  const o = obj(v, 'room');
  const floorplan = arr(o.floorplan, 'room.floorplan', 3, MAX_FLOORPLAN_POINTS).map((p, i) => {
    const q = obj(p, `room.floorplan[${i}]`);
    return {
      x: num(q.x, `room.floorplan[${i}].x`, -COORD_LIMIT, COORD_LIMIT),
      y: num(q.y, `room.floorplan[${i}].y`, -COORD_LIMIT, COORD_LIMIT),
    };
  });
  if (Math.abs(signedArea2(floorplan)) < 0.02) fail('room.floorplan', 'the footprint has no area');
  const height = num(o.height, 'room.height', 1, 50);
  return {
    floorplan,
    height,
    wall_material: index(o.wall_material, 'room.wall_material', mats),
    floor_material: index(o.floor_material, 'room.floor_material', mats),
    ceiling_material: index(o.ceiling_material, 'room.ceiling_material', mats),
    apertures: arr(o.apertures ?? [], 'room.apertures', 0, MAX_APERTURES).map((a, i) =>
      aperture(a, `room.apertures[${i}]`, floorplan.length, mats, height),
    ),
    furniture: arr(o.furniture ?? [], 'room.furniture', 0, MAX_FURNITURE).map((f, i) =>
      furniture(f, `room.furniture[${i}]`, mats, height),
    ),
  };
}

function conv(v: unknown, fallback: ConvState): ConvState {
  if (v === undefined) return { ...fallback };
  const o = obj(v, 'conv');
  return {
    dry: num(o.dry, 'conv.dry', 0, 1),
    wet: num(o.wet, 'conv.wet', 0, 1),
    predelayMs: num(o.predelayMs, 'conv.predelayMs', 0, 200),
    damping: num(o.damping, 'conv.damping', 0, 1),
    width: num(o.width, 'conv.width', 0, 2),
  };
}

export type ValidationResult = { ok: true; state: ProjectState } | { ok: false; error: string };

/**
 * Check an untrusted, already-parsed project and return a fresh copy that
 * holds only the known fields. `fallbackConv` fills in a missing `conv`
 * block (older exports did not carry one).
 */
export function validateProject(raw: unknown, fallbackConv: ConvState): ValidationResult {
  try {
    const o = obj(raw, 'project');
    const materials = arr(o.materials, 'materials', 1, MAX_MATERIALS).map((m, i) => material(m, `materials[${i}]`));
    const directivity = o.directivity ?? 'omnidirectional';
    if (typeof directivity !== 'string' || !(DIRECTIVITIES as readonly string[]).includes(directivity)) {
      fail('directivity', `expected one of ${DIRECTIVITIES.join(', ')}`);
    }
    const state: ProjectState = {
      room: room(o.room, materials.length),
      materials,
      source: vec3(o.source, 'source'),
      listener: vec3(o.listener, 'listener'),
      directivity,
      conv: conv(o.conv, fallbackConv),
    };
    return { ok: true, state };
  } catch (e) {
    if (e instanceof Invalid) return { ok: false, error: e.message };
    throw e;
  }
}

/** Parse and validate project JSON text (a file or a decoded link). */
export function parseProject(text: string, fallbackConv: ConvState): ValidationResult {
  if (text.length > MAX_PROJECT_CHARS) {
    return { ok: false, error: `project: larger than ${MAX_PROJECT_CHARS} characters` };
  }
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch {
    return { ok: false, error: 'project: not valid JSON' };
  }
  return validateProject(raw, fallbackConv);
}

/** UTF-8 safe base64url encoding of project JSON for a share link. */
export function encodeShare(json: string): string {
  const bytes = new TextEncoder().encode(json);
  let bin = '';
  for (let i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]);
  return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

/** Inverse of {@link encodeShare}; also accepts standard base64. */
export function decodeShare(b64: string): string | null {
  if (b64.length > (MAX_PROJECT_CHARS * 4) / 3 + 4 || !/^[A-Za-z0-9+/_-]*={0,2}$/.test(b64)) return null;
  try {
    const bin = atob(b64.replace(/-/g, '+').replace(/_/g, '/'));
    const bytes = Uint8Array.from(bin, (c) => c.charCodeAt(0));
    return new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  } catch {
    return null;
  }
}
