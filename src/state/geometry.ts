// Footprint sizing that works for any simple polygon, not only rectangles.

export interface Point2 { x: number; y: number }

export interface FootprintBounds {
  minX: number;
  maxX: number;
  minY: number;
  maxY: number;
  width: number;
  depth: number;
}

/** Axis-aligned bounding box of a footprint. */
export function footprintBounds(points: readonly Point2[]): FootprintBounds {
  let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
  for (const p of points) {
    if (p.x < minX) minX = p.x;
    if (p.x > maxX) maxX = p.x;
    if (p.y < minY) minY = p.y;
    if (p.y > maxY) maxY = p.y;
  }
  return { minX, maxX, minY, maxY, width: maxX - minX, depth: maxY - minY };
}

const round = (v: number) => Math.round(v * 1e6) / 1e6;

/**
 * Scale a footprint along one axis so its bounding box has the given size.
 * The polygon is stretched about the centre of its bounding box, so its shape,
 * vertex order and vertex count (which wall apertures refer to) are kept.
 * Returns a copy of the input when the size or the footprint is degenerate.
 */
export function resizeFootprint(points: readonly Point2[], axis: 'width' | 'depth', size: number): Point2[] {
  const copy = points.map((p) => ({ x: p.x, y: p.y }));
  const b = footprintBounds(points);
  const current = axis === 'width' ? b.width : b.depth;
  if (!Number.isFinite(size) || size <= 0 || !(current > 1e-9)) return copy;
  const k = size / current;
  if (axis === 'width') {
    const c = (b.minX + b.maxX) / 2;
    for (const p of copy) p.x = round(c + (p.x - c) * k);
  } else {
    const c = (b.minY + b.maxY) / 2;
    for (const p of copy) p.y = round(c + (p.y - c) * k);
  }
  return copy;
}
