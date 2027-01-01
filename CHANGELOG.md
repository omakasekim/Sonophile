# Changelog

## 0.4.1 - 2027-01-02

Fixed

- Comparing A and B, or loading a snapshot, replaced the room being edited for
  good. It is now an undo step like every other change.
- Two clicks on **Mic** while the browser asked for permission opened the
  microphone twice, and one of them kept recording after it was switched off.
  A refused microphone is now reported instead of doing nothing.

## 0.4.0 - 2026-12-24

Fixed

- **Live convolution produced no usable sound.** The worklet read one sample
  past its output buffer before the first block was ready. The resulting NaN
  stayed in its damping filter, so every later sample, dry signal included, was
  NaN. It also ran the new response twice per block instead of fading from the
  old one.
- The response had noise before the direct sound, and its late level was a fixed
  2:1 ratio to the early sound with a made-up 0.8 s decay when none was
  measured. C50, C80 and the reverb level hardly depended on the room. The tail
  now follows the energy left in the ray-traced room beyond the image-source
  orders, and nothing arrives before `distance / c`, in the wave-based band
  either.
- Reflections were filtered by a low-pass that raised their bass by up to 15 dB.
  Each octave band now has its own amplitude.
- About a third of the third-order reflections could be missing, because a blocked
  path also stopped all longer ones (50 instead of 62 in a shoebox), and
  reflections could appear from behind a box. Openings reflected like walls.
- The direct sound ignored the source directivity and anything in its way. The
  ray tracer used the directivity gain as energy instead of its square, and the
  supercardioid had no rear lobe.
- Left and right were swapped, and a source behind the listener came out with
  opposite polarity in the two stereo channels.
- RT60 of live rooms was far too short, because the end of the simulated window
  was taken for the end of the decay. Values that cannot be measured are now
  shown as such; before, they made the metrics panel fail.
- Two of the four FDTD walls added energy instead of absorbing it. The grid also
  covered only part of rooms more than twice as deep as wide, was half a cell
  off, and became unstable for `cfl` above 1. The sweep went far beyond what the
  grid can carry.
- The frequency response was taken through a Hann window, which removed the
  direct sound, and then showed every 128th bin. It is now unwindowed, averaged
  over 1/12 octave, on a logarithmic axis, with 0 dB = the source at 1 m.
- Clockwise footprints lost all rays. Room modes stopped at the 40th order.
- Sabine RT60 left out air absorption (8 kHz: about twice too long in the test
  room) and openings.
- WAV: 24-bit mono files with an odd length lacked the pad byte, float files
  lacked the `fact` chunk, incomplete frames were written past the declared
  size, and NaN reached the file.
- `modal_duration` was silently raised to 0.3 s. It now counts from the direct
  sound, 0 leaves the wave-based band out, and values outside 0..2 s are errors.
- `rir_wav` wrote 32-bit float or mono for a format or channel name it did not
  know. It now returns an error.
- A failed simulation showed the previous result as if it were new. Invalid
  materials were silently replaced by drywall. Exporting before a simulation
  saved an empty file.
- The response is converted when the audio device does not run at 48 kHz.
  Before, it played at the wrong speed.
- The ray and reflection overlays ignored the source directivity.
- README: removed the claims of threaded WASM and head orientation.

Added

- Export as mono, stereo or binaural WAV, in 32-bit float, 24-bit or 16-bit PCM.
- The response length follows the room's decay (0.5 to 5 s, was always 2 s).
- A hint when the direct sound is blocked. Reflections and the direct sound
  include air absorption.
- The wave field's walls absorb like the room's walls.
- The worklet allocates nothing while it runs, loads a new response in small
  steps, and smooths parameter changes.
- 23 reference tests for the core and 11 Node tests for the worklet, the
  resampler and the WASM file.

Changed

- `fdtd_record` returns the sample interval as its first value. The
  `late_energy_ratio` option is gone, and `source_azimuth_deg` is clockwise from
  the front and worked out from the positions when left out.
- `acoustic-core` is formatted with rustfmt.

## 0.3.0 - 2026-12-22

Fixed

- Undo, redo and A/B snapshot loads did not reach the audio engine. The
  convolution sliders wrote into the store without an undo step and pushed
  to the engine directly, so undoing restored the sliders' stored values but
  the engine kept playing the old ones. Now every change goes through the
  store, and one listener forwards the convolution params to the engine
  whenever they change. That covers sliders, undo/redo, snapshots, opened
  files and share links. The convolution sliders are now undoable too.
- One slider drag or canvas drag is one undo step. Before, every input tick
  pushed an entry, so a single drag filled the 100-step history.
- Room width/depth assumed a 4-point rectangle (vertex 1 minus vertex 0), so
  polygon rooms from files or links showed wrong sizes, and moving a slider
  replaced the polygon with a rectangle. The sliders now show the bounding
  box and stretch any footprint about its centre, keeping its shape and
  vertex count (which wall apertures refer to). A readout shows the size and
  says when the room is a polygon. Slider ranges widen to fit loaded rooms.
- Ray-traced band RT60s were about 2-3x too short. The energy histogram
  multiplied every deposit by an extra `1/(ct)^2` on top of the ray-energy
  decay. The default room's 500 Hz RT60 went 0.33 s -> 0.94 s (Sabine
  0.98 s). A uniform shoebox now matches Eyring within 15% (it was 0.22 s vs
  0.44 s). This sets the decay of the synthesized late tail.
- The FDTD low band dominated the RIR. Its point source acts as a
  volume-acceleration kick, so the room's 0 Hz mode ramped up for the whole
  recording. That raw ramp was mixed in unscaled and ended in a hard cut at
  `modal_duration`. The default room reported EDT 3.38 s against T30 0.19 s
  and C50 -24 dB, and the convolution reverb carried a rising rumble and a
  click. The modal band is now high-passed at 20 Hz, given the room's
  ray-traced 125/250 Hz decay, faded out, and level-matched to the geometric
  low band over its window. The geometric late tail then takes over below the
  crossover. Default room now: EDT 1.14 s, T30 1.31 s, C50 +2.0 dB.
- The ray tracer's bounce cap in the app was 24, which ends rays after about
  0.17 s in the default room. It is now 200, enough for the 1.5 s histogram.
  Compute RIR now takes about 0.70 s instead of 0.27 s (headless Chrome,
  same machine and load). WASM 289.5 KB -> 293.4 KB.

Added

- Ctrl/Cmd+Z undoes, Ctrl/Cmd+Shift+Z and Ctrl+Y redo. The Undo and Redo
  buttons are disabled when there is nothing to undo or redo.
- Inline favicon (it used to request a missing `/favicon.ico`).
- Tests, written before the fixes: 14 Node tests (store history, engine
  sync, footprint sizing; 26 -> 40) and 5 Rust tests (Eyring decay, RIR
  metric consistency, DC ramp, modal-duration level, low-band handover; 44
  -> 49). The Eyring, consistency, DC and modal-duration tests failed on
  0.2.0.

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
