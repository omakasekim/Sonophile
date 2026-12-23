// Sample-rate conversion of an impulse response.

/** Zero crossings of the sinc on each side. */
const HALF_WIDTH = 32;

/**
 * Convert an impulse response between sample rates with a Hann-windowed sinc
 * (cut off at the lower Nyquist frequency). The samples are scaled by
 * `from / to`, so that convolving with the result has the same gain as before.
 */
export function resampleResponse(h: Float32Array, from: number, to: number): Float32Array {
  if (!(from > 0 && to > 0)) throw new RangeError(`bad sample rates ${from}, ${to}`);
  if (from === to) return h.slice();
  const cutoff = Math.min(1, to / from);
  const reach = HALF_WIDTH / cutoff;
  const out = new Float32Array(Math.ceil((h.length * to) / from));
  for (let i = 0; i < out.length; i++) {
    const pos = (i * from) / to;
    let sum = 0;
    const last = Math.min(h.length - 1, Math.floor(pos + reach));
    for (let k = Math.max(0, Math.ceil(pos - reach)); k <= last; k++) {
      const x = pos - k;
      const a = Math.PI * x * cutoff;
      const sinc = a === 0 ? 1 : Math.sin(a) / a;
      sum += h[k] * sinc * (0.5 + 0.5 * Math.cos((Math.PI * x) / reach));
    }
    out[i] = (sum * cutoff * from) / to;
  }
  return out;
}
