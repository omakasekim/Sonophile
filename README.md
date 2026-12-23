# Sonophile — Real-Time Spatial Audio & Room Acoustics Studio

A production-structured, GitHub-Pages-ready **3D/2.5D spatial audio + room
acoustic physics simulator, wave-field visualizer, and real-time convolution
auralization studio**. Hybrid physics (FDTD wave solver + image-source + ray
tracing), live AudioWorklet convolution, and an interactive editor — with zero
external runtime dependencies beyond the compiled WebAssembly core.

## Architecture

```
acoustic-core/            Rust → wasm32 (wasm-bindgen)
  material.rs             octave-band absorption/scattering/transmission + presets
  geom.rs                 polygon/ray/AABB intersections, directivity patterns
  room.rs                 floorplan→surfaces (walls/apertures/furniture), ISO 9613-1 air abs., Sabine
  image_source.rs         exact specular reflections (orders 1–3) + occlusion
  ray_tracer.rs           stochastic ray tracing (energy left in the room over time, per band)
  fdtd.rs                 2-D FDTD pressure solver (CFL, impedance BCs); a 3-D one is library-only
  rir.rs                  hybrid RIR synthesis (LR4 crossover, stereo/binaural)
  metrics.rs              RT60 (T20/T30), EDT, C50/C80, ITDG, per-band decay, truncation correction
  modes.rs / fft.rs / wav.rs / filters.rs / prng.rs
  lib.rs                  wasm-bindgen API + orchestration

src/
  physics/worker.ts       Web Worker owning the WASM core (heavy compute off-UI)
  physics/client.ts       promise proxy + typed models
  audio/convolution-processor.js   uniform partitioned FFT convolution worklet
  audio/engine.ts         AudioContext, worklet, mic, stem playback
  audio/resample.ts       RIR conversion to the audio device's sample rate
  audio/stems.ts          procedural test signals (impulse/sweep/noise/drum/chord/voice)
  state/store.ts          undo/redo (one step per drag), A/B snapshots, JSON + share-link persistence
  state/geometry.ts       footprint bounding box + proportional polygon resize
  state/validate.ts       validation of opened projects and share links
  render/viewport.ts      2-D floorplan + extruded 3-D + FDTD/ray/early overlays
  ui/app.ts               diagnostics UI + acoustic-treatment advisor
  coi.ts + public/coi-serviceworker.js   cross-origin isolation (safe fallback)

.github/workflows/deploy.yml   build Rust/WASM + frontend → GitHub Pages
```

## Build & run

```sh
# 1. Build the acoustic core → WASM (needs wasm-pack + wasm32 target)
cd acoustic-core
wasm-pack build --target web --out-dir ../src/wasm --release

# 2. Frontend
cd ..
npm install
npm run dev          # local dev server
npm run build        # production bundle → dist/
npm test             # worklet, resampler, WASM core, store and validation tests (Node 22.18+)

# 3. Core tests (native)
cargo test --manifest-path acoustic-core/Cargo.toml
```

## How to use

1. **Design the room**: Set the width, depth and height and pick wall, floor and ceiling materials (octave-band absorption/scattering). Polygon footprints and apertures come from project files or share links. For those, width and depth are the bounding box, and the sliders stretch the polygon proportionally. Every change can be undone (Ctrl/Cmd+Z, Ctrl/Cmd+Shift+Z), and one slider drag is one step.
2. **Place source & listener**: Drag the sound source and the listener in the 2-D floorplan (or use the sliders). Source and listener both face +x, to the right in the floorplan; +y is on the listener's left. The orientation is fixed.
3. **Simulate & inspect**: View the live FDTD wave-field, specular image-source reflections, stochastic rays, and room metrics (`RT60`, `EDT`, `C50`/`C80`, `ITDG`).
4. **Save and share**: **Save** downloads the project (room, materials, source,
   listener, directivity and convolution settings) as JSON, **Open** loads one
   back, and **Share** puts the project in the page URL after `#state=` and
   copies the link. The fragment never reaches a server. Opened files and links
   are validated first (shape, finite in-range numbers, valid material indices,
   at most 64 floorplan points, 256 KB); anything else is rejected with the
   reason and the current project is kept.
5. **Auralize**: Choose a test stem (impulse, sweep, drum, chord, voice) or live microphone input to hear real-time partitioned FFT convolution through the synthesized Room Impulse Response (RIR), or export the RIR as a mono, stereo or binaural WAV in 32-bit float, 24-bit or 16-bit PCM (no dither). The export is normalised to a peak of 0.98.

## GitHub Pages

The Vite config uses `base: './'`, so every asset (WASM, worklet, worker, shaders)
resolves relative to the document and works under `/<repo-name>/`, at the root,
or on a custom domain. `coi-serviceworker.js` injects `COOP`/`COEP` headers on the
document to enable cross-origin isolation, with a single guarded reload. The app
works without it as well: the core is single-threaded and runs in one worker. The
deploy workflow builds and publishes to Pages on every push to `main`.

## What the numbers mean

- **Level.** The response is pressure relative to the source at 1 m in the free
  field, before the 0.98 peak normalisation. The frequency plot undoes that
  normalisation, so 0 dB is the source at 1 m.
- **Late reverberation** follows the energy the ray tracer finds in the room
  after the image-source orders, at `4 pi c / V` per second. No level or decay
  time is assumed. Nothing arrives before the direct path could.
- **RT60, EDT, C50, C80** follow ISO 3382-1: measured from the direct sound,
  with a correction for the end of the response. When the response is too short
  for a value, the app says "not measurable". Responses are 0.5 to 5 s long, so
  T30 needs an RT60 below about 8 s.
- **Sabine RT60** includes air absorption (`4mV`) and counts energy that leaves
  through openings as absorbed.
- **ITDG** is the gap between the direct sound and the first reflection.

Limits: no diffraction (behind a corner or a box there are only reflections),
the speed of sound is 343 m/s at any temperature, and the bands below 125 Hz and
above 8 kHz use the nearest band's coefficients. The wave field is a 2-D grid over
the room's bounding box, so it does not follow polygon walls or furniture.
Binaural output is a spherical-head delay and level difference, not a measured
HRTF.

## How it is checked

`cargo test` (72 tests) and `npm test` (51 tests) work on buffers and never open
an audio device. The reference values come from outside the code:

- image sources against the Allen-Berkley lattice of a shoebox (62 reflections up
  to order 3, distances equal to 1e-9 m);
- no energy before `distance / c` (below -60 dB of the direct sound) in six
  rooms, four absorptions, with and without the wave-based band;
- reverberant-to-direct level against diffuse-field theory within 2.5 dB for
  absorption 0.1, 0.3 and 0.6, and decay against Eyring within 15 %;
- in the app's default room, the ray-traced RT60 is within 10 % of Sabine in all
  seven bands;
- air absorption against ISO 9613-2 table 2 (four climates, seven bands);
- FDTD wall reflection against `R = (1 - G) / (1 + G)` within 0.03, and no
  growth over long runs: `dt = cfl dx / (c sqrt 2)` with `cfl` limited to 1;
- the convolution worklet against a convolution written out directly, within
  0.001;
- WAV chunks, sizes and sample bytes against values worked out by hand.

`synthesize` returns an error, not an estimate, for a source or listener outside
the room, a footprint without area, a missing material or a bad sample rate.
The WASM file is about 324 KB.
