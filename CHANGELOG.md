# Changelog

## 0.2.0 - 2026-12-22

Added

- **Save**, **Open** and **Share** in the toolbar. The store already had JSON
  and URL helpers, but nothing in the UI called them. Save downloads the
  project as JSON, Open loads one, and Share writes the project to
  `#state=<base64url>` and copies the link. Opening a link loads that project
  before the first compute. The convolution sliders are now stored in the
  project, so files and links carry them too.
- `src/state/validate.ts`: opened files and share links are untrusted. Before,
  `fromJSON` only checked that `room.floorplan` was an array. Now the shape,
  finite in-range numbers, integer material indices, 7-band material arrays,
  directivity names, aperture and furniture fields are all checked, with limits
  (3-64 floorplan points, 64 materials, 256 KB). Anything else is rejected with
  a reason and the current project is kept. Material names are inserted as
  text, not HTML.
- `npm test`: 26 Node tests for validation and share-link encoding. CI runs
  them on Node 24.

Fixed

- Binaural/stereo fractional delay interpolated toward the *next* sample, so
  a delay of `i + f` samples came out as `i + 1 - f`. A 2.25-sample delay of an
  impulse landed at 11.75 instead of 12.25. This affected interaural time
  differences.
- The LR4 crossover's Butterworth stages used Q = 0.7071 instead of exactly
  1/sqrt(2).

Changed

- vite 5.4 -> 8.4. `npm audit`: 2 advisories (1 critical) -> 0.
- `cargo clippy --all-targets -- -D warnings` is clean for `acoustic-core`.
- Rebuilt WASM: 377 KB -> 290 KB with the current stable toolchain.

## 0.1.0 - 2026-11-25

- Initial release.
