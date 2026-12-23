//! Sonophile acoustic core — WebAssembly API surface and orchestration.
//!
//! The crate is split into pure-Rust physics/DSP modules (compilable and
//! testable natively) and this thin `#[wasm_bindgen]` façade that exchanges
//! JSON strings and `Float32Array`s with the browser. All heavy work stays in
//! the engine (called from a Web Worker), never on the audio/UI thread.

// `Vec3::add`/`sub`/`neg` and `RoomSpec::default` are
// the established inherent API, and the image-source builder takes its full
// parameter set explicitly; renaming or bundling them would be API churn.
#![allow(
    clippy::should_implement_trait,
    clippy::too_many_arguments,
    clippy::type_complexity
)]

pub mod fdtd;
pub mod fft;
pub mod filters;
pub mod geom;
pub mod image_source;
pub mod material;
pub mod metrics;
pub mod modes;
pub mod prng;
pub mod ray_tracer;
pub mod rir;
pub mod room;
pub mod wav;

use std::cell::RefCell;

use serde_json::{json, Value};
use wasm_bindgen::prelude::*;

use fdtd::{Fdtd2D, FdtdConfig};
use geom::Vec3;
use material::{Material, N_BANDS, OCTAVE_BANDS_HZ};
use metrics::{band_rt60_from_histogram, clarity, decay_times};
use modes::room_modes;
use ray_tracer::{RayOptions, RayTraceResult};
use rir::{synthesize_rir, RirBuffers, RirOptions, SPEED_OF_SOUND};
use room::{air_absorption_db_per_m, footprint_area, sabine_rt60, RoomGeometry, RoomSpec};
use wav::{write_wav, WavFormat};

// ---------------------------------------------------------------- JSON helpers

fn jf(v: &Value, key: &str, d: f64) -> f64 {
    v.get(key).and_then(|x| x.as_f64()).unwrap_or(d)
}
fn ju(v: &Value, key: &str, d: usize) -> usize {
    v.get(key).and_then(|x| x.as_u64()).unwrap_or(d as u64) as usize
}
fn js(v: &Value, key: &str, d: &str) -> String {
    v.get(key).and_then(|x| x.as_str()).unwrap_or(d).to_string()
}
fn jvec3(v: &Value, key: &str) -> Vec3 {
    let o = v.get(key).and_then(|x| x.as_object());
    match o {
        Some(o) => Vec3::new(
            o.get("x").and_then(|x| x.as_f64()).unwrap_or(0.0),
            o.get("y").and_then(|x| x.as_f64()).unwrap_or(0.0),
            o.get("z").and_then(|x| x.as_f64()).unwrap_or(1.2),
        ),
        None => Vec3::new(0.0, 0.0, 1.2),
    }
}

// -------------------------------------------------------------- engine state

/// Excitation mode for the live FDTD heatmap.
enum Excitation {
    Off,
    Impulse,
    Sine,
    Sweep,
}

struct FdtdState {
    grid: Fdtd2D,
    excitation: Excitation,
    freq: f64,
    src: (f64, f64),
    sweep_t: f64,
    sweep_duration: f64,
}

impl Default for FdtdState {
    fn default() -> Self {
        FdtdState {
            grid: Fdtd2D::new(&FdtdConfig::default()),
            excitation: Excitation::Off,
            freq: 55.0,
            src: (0.0, 0.0),
            sweep_t: 0.0,
            sweep_duration: 4.0,
        }
    }
}

struct Engine {
    room: Option<RoomGeometry>,
    materials: Vec<Material>,
    source: Vec3,
    listener: Vec3,
    fdtd: FdtdState,
    rir: Option<RirBuffers>,
    metrics: Option<String>,
}

impl Default for Engine {
    fn default() -> Self {
        Engine {
            room: None,
            materials: vec![],
            source: Vec3::new(0.0, 0.0, 1.2),
            listener: Vec3::new(2.0, 1.0, 1.2),
            fdtd: FdtdState::default(),
            rir: None,
            metrics: None,
        }
    }
}

thread_local! {
    static ENGINE: RefCell<Engine> = RefCell::new(Engine::default());
}

fn with_engine<T>(f: impl FnOnce(&mut Engine) -> T) -> T {
    ENGINE.with(|e| f(&mut e.borrow_mut()))
}

/// Parse a `{ "room": RoomSpec, "materials": [Material] }` object and build the
/// geometry. Anything that would need a guess is an error.
fn build_from_value(v: &Value) -> Result<(RoomGeometry, Vec<Material>), String> {
    let spec: RoomSpec = serde_json::from_value(v.get("room").cloned().unwrap_or(Value::Null))
        .map_err(|e| format!("invalid room: {e}"))?;
    if spec.floorplan.len() < 3 {
        return Err("room must have at least 3 floorplan vertices".into());
    }
    if footprint_area(&spec.floorplan).abs() < 0.01 {
        return Err("the room footprint has no area".into());
    }
    if spec.height <= 0.0 {
        return Err("the room height must be positive".into());
    }
    let materials: Vec<Material> =
        serde_json::from_value(v.get("materials").cloned().unwrap_or(Value::Null))
            .map_err(|e| format!("invalid materials: {e}"))?;
    let used = [
        spec.wall_material,
        spec.floor_material,
        spec.ceiling_material,
    ]
    .into_iter()
    .chain(spec.apertures.iter().map(|a| a.material))
    .chain(spec.furniture.iter().map(|f| f.material));
    for i in used {
        if i >= materials.len() {
            return Err(format!(
                "material {i} is not in the list of {}",
                materials.len()
            ));
        }
    }
    let materials = materials.into_iter().map(Material::clamped).collect();
    Ok((RoomGeometry::build(&spec), materials))
}

/// Air absorption per band (dB/m) for the request's `temp_c` and `humidity`.
fn air_from(v: &Value) -> [f64; N_BANDS] {
    let (t, h) = (jf(v, "temp_c", 20.0), jf(v, "humidity", 50.0));
    std::array::from_fn(|b| air_absorption_db_per_m(t, h, b))
}

/// Ray-tracer settings of a request.
fn ray_options(v: &Value, early_order: u32, max_viz_rays: usize) -> Result<RayOptions, String> {
    let max_time = jf(v, "max_time", 2.0);
    if !(max_time > 0.0 && max_time <= 20.0) {
        return Err(format!("max_time {max_time} s is outside 0..20"));
    }
    Ok(RayOptions {
        ray_count: ju(v, "ray_count", 20000).clamp(64, 1_000_000),
        max_bounces: ju(v, "max_bounces", 200).clamp(1, 1000),
        max_time,
        n_bins: ju(v, "n_bins", 2048).clamp(16, 16384),
        temp_c: jf(v, "temp_c", 20.0),
        humidity: jf(v, "humidity", 50.0),
        seed: ju(v, "seed", 0x5eed_5eed) as u64,
        max_viz_rays,
        directivity: js(v, "directivity", "omnidirectional"),
        early_order,
    })
}

// ------------------------------------------------------------------- WASM API

#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Build the room and material library; returns a summary (surface count, area,
/// volume, Sabine RT60 per band with air absorption at 20 C and 50 % humidity
/// unless the request has `temp_c` and `humidity`).
#[wasm_bindgen]
pub fn build_room(spec_json: &str) -> String {
    let v: Value = match serde_json::from_str(spec_json) {
        Ok(v) => v,
        Err(e) => return json!({ "error": format!("bad JSON: {e}") }).to_string(),
    };
    let (geo, mats) = match build_from_value(&v) {
        Ok(x) => x,
        Err(e) => return json!({ "error": e }).to_string(),
    };
    let air = air_from(&v);
    let sabine: Vec<f64> = (0..N_BANDS)
        .map(|b| sabine_rt60(&geo, &mats, b, air[b]))
        .collect();
    let summary = json!({
        "surfaces": geo.surfaces.len(),
        "area": geo.total_area(),
        "volume": geo.volume(),
        "sabine_rt60": sabine,
        "bounds": {
            "min": [geo.bounds.min.x, geo.bounds.min.y, geo.bounds.min.z],
            "max": [geo.bounds.max.x, geo.bounds.max.y, geo.bounds.max.z],
        }
    });
    with_engine(|e| {
        e.room = Some(geo);
        e.materials = mats;
    });
    summary.to_string()
}

/// Compute early specular reflections (image-source). Request:
/// `{ "source": {x,y,z}, "listener": {x,y,z}, "max_order": 3 }`.
#[wasm_bindgen]
pub fn early_reflections(req_json: &str) -> String {
    let v: Value = serde_json::from_str(req_json).unwrap_or(Value::Null);
    let source = jvec3(&v, "source");
    let listener = jvec3(&v, "listener");
    let max_order = ju(&v, "max_order", 3).clamp(1, 4) as u32;
    with_engine(|e| {
        let Some(room) = &e.room else {
            return json!({ "error": "call build_room first" }).to_string();
        };
        let dv = js(&v, "directivity", "omnidirectional");
        let refl = image_source::early_reflections(
            room,
            source,
            listener,
            &e.materials,
            max_order,
            SPEED_OF_SOUND,
            &dv,
            &air_from(&v),
        );
        let list: Vec<Value> = refl
            .iter()
            .map(|r| {
                let points: Vec<[f64; 3]> = r
                    .reflection_points
                    .iter()
                    .map(|p| [p.x, p.y, p.z])
                    .collect();
                json!({
                    "time": r.time,
                    "distance": r.distance,
                    "order": r.order,
                    "direction": [r.direction.x, r.direction.y, r.direction.z],
                    "amplitude": r.amplitude,
                    "surface_path": r.surface_path,
                    "points": points,
                })
            })
            .collect();
        e.source = source;
        e.listener = listener;
        json!({ "reflections": list }).to_string()
    })
}

/// Run the stochastic ray tracer. Returns `{ histogram, bin_duration, n_bins,
/// ray_count, ray_paths }`; `histogram` is the energy left in the room
/// (`n_bins x 7`) and stops early when `max_bounces` runs out.
#[wasm_bindgen]
pub fn trace_rays(req_json: &str) -> String {
    let v: Value = serde_json::from_str(req_json).unwrap_or(Value::Null);
    let opts = match ray_options(&v, 3, ju(&v, "max_viz_rays", 400)) {
        Ok(o) => o,
        Err(e) => return json!({ "error": e }).to_string(),
    };
    with_engine(|e| {
        let Some(room) = &e.room else {
            return json!({ "error": "call build_room first" }).to_string();
        };
        let src = jvec3(&v, "source");
        let res = ray_tracer::trace_rays(room, src, &e.materials, &opts);
        let flat: Vec<f64> = res.histogram.iter().flat_map(|b| b.to_vec()).collect();
        let paths: Vec<Value> = res
            .ray_paths
            .iter()
            .map(|p| {
                let pts: Vec<[f64; 3]> = p.iter().map(|q| [q.x, q.y, q.z]).collect();
                json!(pts)
            })
            .collect();
        json!({
            "histogram": flat,
            "bin_duration": res.bin_duration,
            "ray_count": res.ray_count,
            "n_bins": res.histogram.len(),
            "ray_paths": paths,
        })
        .to_string()
    })
}

/// A grid over the room's bounding box with cells of about `max_dx` or
/// smaller, at least 64 across. `admittance` is left, right, bottom, top.
fn fdtd_config_for_room(geo: &RoomGeometry, max_dx: f64, admittance: [f64; 4]) -> FdtdConfig {
    let w = (geo.bounds.max.x - geo.bounds.min.x).max(0.1);
    let h = (geo.bounds.max.y - geo.bounds.min.y).max(0.1);
    // Whole cells across the shorter side, so that both sides fit closely.
    let target = (w / 64.0).min(max_dx).max(w.max(h) / 512.0);
    let short = w.min(h);
    let dx = short / (short / target).round().max(4.0);
    FdtdConfig {
        nx: ((w / dx).round() as usize).max(2),
        ny: ((h / dx).round() as usize).max(2),
        dx,
        c: SPEED_OF_SOUND,
        cfl: 0.9,
        admittance,
        origin_x: geo.bounds.min.x,
        origin_y: geo.bounds.min.y,
    }
}

/// Wall admittance of each side of the grid from the 125/250 Hz absorption of
/// the walls that face it (area-weighted).
fn wall_admittances(geo: &RoomGeometry, materials: &[Material]) -> [f64; 4] {
    let inward = [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)];
    inward.map(|(x, y)| {
        let (mut absorbed, mut area) = (0.0, 0.0);
        for s in &geo.surfaces {
            let facing = s.normal.x * x + s.normal.y * y;
            if facing > 0.7 {
                if let Some(m) = materials.get(s.material) {
                    let r = 0.5 * (m.reflected_energy(0) + m.reflected_energy(1));
                    absorbed += s.area() * (1.0 - r);
                    area += s.area();
                }
            }
        }
        fdtd::admittance_from_absorption(if area > 0.0 { absorbed / area } else { 0.0 })
    })
}

/// Pressure at the listener from an impulse at the source until `duration`
/// seconds after its arrival, on a rigid grid fine enough (ten cells per
/// wavelength) for `max_freq`: `(samples, dt)`.
fn record_modes(
    geo: &RoomGeometry,
    source: Vec3,
    listener: Vec3,
    duration: f64,
    max_freq: f64,
) -> (Vec<f64>, f64) {
    let cfg = fdtd_config_for_room(geo, SPEED_OF_SOUND / (10.0 * max_freq), [0.0; 4]);
    let mut grid = Fdtd2D::new(&cfg);
    let travel = (source.x - listener.x).hypot(source.y - listener.y) / SPEED_OF_SOUND;
    let steps = (((travel + duration) / grid.dt) as usize).clamp(1, 200_000);
    grid.inject(source.x, source.y, 1.0);
    let mut rec = Vec::with_capacity(steps);
    for _ in 0..steps {
        rec.push(grid.probe(listener.x, listener.y));
        grid.step();
    }
    (rec, grid.dt)
}

/// Create the persistent FDTD grid (heatmap) over the room's bounding box. The
/// walls absorb like the room's walls at 125/250 Hz unless the optional config
/// has `admittance: [left, right, bottom, top]`.
#[wasm_bindgen]
pub fn fdtd_new(cfg_json: &str) -> String {
    let v: Value = serde_json::from_str(cfg_json).unwrap_or(Value::Null);
    with_engine(|e| {
        let cfg = match &e.room {
            Some(geo) => {
                let walls = wall_admittances(geo, &e.materials);
                fdtd_config_for_room(geo, f64::INFINITY, jarr4(&v, "admittance", walls))
            }
            None => FdtdConfig {
                nx: ju(&v, "nx", 64).clamp(2, 1024),
                ny: ju(&v, "ny", 48).clamp(2, 1024),
                dx: jf(&v, "dx", 0.1).clamp(0.001, 10.0),
                cfl: jf(&v, "cfl", 0.9),
                admittance: jarr4(&v, "admittance", [0.02; 4]),
                ..Default::default()
            },
        };
        e.fdtd.grid = Fdtd2D::new(&cfg);
        json!({ "dt": e.fdtd.grid.dt, "nx": e.fdtd.grid.nx, "ny": e.fdtd.grid.ny, "dx": e.fdtd.grid.dx, "origin_x": cfg.origin_x, "origin_y": cfg.origin_y }).to_string()
    })
}

fn jarr4(v: &Value, key: &str, d: [f64; 4]) -> [f64; 4] {
    match v.get(key).and_then(|x| x.as_array()) {
        Some(a) => {
            let mut out = d;
            for (i, x) in a.iter().take(4).enumerate() {
                out[i] = x.as_f64().unwrap_or(d[i]).max(0.0);
            }
            out
        }
        None => d,
    }
}

/// Configure the live excitation: `{ "mode": "sine"|"sweep"|"impulse"|"off", "freq": 55, "x":.., "y":.. }`.
#[wasm_bindgen]
pub fn fdtd_excite(req_json: &str) -> String {
    let v: Value = serde_json::from_str(req_json).unwrap_or(Value::Null);
    let mode = js(&v, "mode", "sine");
    with_engine(|e| {
        e.fdtd.excitation = match mode.as_str() {
            "impulse" => Excitation::Impulse,
            "sweep" => Excitation::Sweep,
            "off" => Excitation::Off,
            _ => Excitation::Sine,
        };
        e.fdtd.freq = jf(&v, "freq", 55.0);
        e.fdtd.src = (jf(&v, "x", 0.0), jf(&v, "y", 0.0));
        e.fdtd.sweep_t = 0.0;
        json!({ "ok": true }).to_string()
    })
}

/// Advance the heatmap grid by `n` steps, applying the configured excitation,
/// and return the pressure field (row-major).
#[wasm_bindgen]
pub fn fdtd_step(n: usize) -> Vec<f32> {
    with_engine(|e| {
        let n = n.clamp(1, 4096);
        for _ in 0..n {
            let (src_x, src_y) = e.fdtd.src;
            let t = e.fdtd.grid.current_time();
            let val = match e.fdtd.excitation {
                Excitation::Off => 0.0,
                Excitation::Impulse => {
                    if e.fdtd.grid.current_time() == 0.0 {
                        1.0
                    } else {
                        0.0
                    }
                }
                Excitation::Sine => (2.0 * std::f64::consts::PI * e.fdtd.freq * t).sin(),
                Excitation::Sweep => {
                    // Logarithmic sweep, looped, from 20 Hz to the highest
                    // frequency the grid carries (ten cells per wavelength).
                    let f0 = 20.0_f64;
                    let f1 = (e.fdtd.grid.c / (10.0 * e.fdtd.grid.dx)).max(40.0);
                    let d = e.fdtd.sweep_duration;
                    let phase = 2.0 * std::f64::consts::PI * f0 * d / (f1 / f0).ln()
                        * (((f1 / f0).powf(e.fdtd.sweep_t / d)) - 1.0);
                    (phase).sin()
                }
            };
            if val != 0.0 {
                e.fdtd.grid.inject(src_x, src_y, val);
            }
            if let Excitation::Sweep = e.fdtd.excitation {
                e.fdtd.sweep_t += e.fdtd.grid.dt;
                if e.fdtd.sweep_t >= e.fdtd.sweep_duration {
                    e.fdtd.sweep_t = 0.0;
                }
            }
            e.fdtd.grid.step();
        }
        e.fdtd.grid.grid().iter().map(|&x| x as f32).collect()
    })
}

#[wasm_bindgen]
pub fn fdtd_reset() {
    with_engine(|e| e.fdtd.grid.reset());
}

/// Record the low-frequency modal response at the listener from an
/// impulse at the source until `duration` seconds after its arrival, on a temporary rigid grid. The
/// first value returned is the sample interval in seconds, the rest is the
/// recording. Empty without a room.
#[wasm_bindgen]
pub fn fdtd_record(req_json: &str) -> Vec<f32> {
    let v: Value = serde_json::from_str(req_json).unwrap_or(Value::Null);
    let duration = jf(&v, "duration", 1.2).clamp(0.0, 10.0);
    let (src, listener) = (jvec3(&v, "source"), jvec3(&v, "listener"));
    with_engine(|e| {
        let Some(geo) = &e.room else {
            return Vec::new();
        };
        let (rec, dt) = record_modes(geo, src, listener, duration, 300.0);
        std::iter::once(dt).chain(rec).map(|x| x as f32).collect()
    })
}

/// Full simulation: build room (or reuse), compute early + ray + FDTD modal,
/// synthesize the RIR and metrics. `modal_duration` (0..2 s) is how long after
/// the direct sound the wave-based low band lasts; 0 leaves it out. Returns a JSON summary; buffers are fetched
/// via the `rir_*` accessors.
#[wasm_bindgen]
pub fn synthesize(req_json: &str) -> String {
    let v: Value = match serde_json::from_str(req_json) {
        Ok(v) => v,
        Err(e) => return json!({ "error": format!("bad JSON: {e}") }).to_string(),
    };

    // Build room if provided.
    if v.get("room").is_some() {
        if let Err(e) = build_from_value(&v).map(|(geo, mats)| {
            with_engine(|eng| {
                eng.room = Some(geo);
                eng.materials = mats;
            });
        }) {
            return json!({ "error": e }).to_string();
        }
    }

    let source = jvec3(&v, "source");
    let listener = jvec3(&v, "listener");
    let image_order = ju(&v, "image_order", 3).clamp(1, 4) as u32;

    let ray_opts = match ray_options(&v, image_order, 0) {
        Ok(o) => o,
        Err(e) => return json!({ "error": e }).to_string(),
    };
    let sample_rate = jf(&v, "sample_rate", 48000.0);
    if !(8_000.0..=192_000.0).contains(&sample_rate) || sample_rate.fract() != 0.0 {
        return json!({ "error": format!("sample_rate {sample_rate} is not a whole number in 8000..192000") })
            .to_string();
    }
    let crossover_freq = jf(&v, "crossover_freq", 300.0).clamp(100.0, 500.0);
    let modal_duration = jf(&v, "modal_duration", 1.2);
    if !(0.0..=2.0).contains(&modal_duration) {
        return json!({ "error": format!("modal_duration {modal_duration} s is outside 0..2") })
            .to_string();
    }

    with_engine(|e| {
        let Some(room) = &e.room else {
            return json!({ "error": "call build_room first" }).to_string();
        };
        let materials = e.materials.clone();
        for (name, p) in [("source", source), ("listener", listener)] {
            if !room.contains(p) {
                return json!({ "error": format!("the {name} is outside the room") }).to_string();
            }
        }
        let dv = js(&v, "directivity", "omnidirectional");
        let refl = image_source::early_reflections(
            room,
            source,
            listener,
            &materials,
            image_order,
            SPEED_OF_SOUND,
            &dv,
            &air_from(&v),
        );
        let ray = ray_tracer::trace_rays(room, source, &materials, &ray_opts);

        let (modal, fdtd_dt) = if modal_duration > 0.0 {
            record_modes(room, source, listener, modal_duration, crossover_freq)
        } else {
            (Vec::new(), 1.0) // geometric response only
        };

        // Long enough for the slowest band to die away, unless given.
        let longest = band_rt60_from_histogram(&ray.histogram, ray.bin_duration)
            .into_iter()
            .map(|t| t.min(5.0))
            .fold(0.0, f64::max);
        let rir_opts = RirOptions {
            sample_rate,
            decay_length: jf(&v, "decay_length", 1.2 * longest).clamp(0.5, 5.0),
            crossover_freq,
            seed: ju(&v, "rir_seed", 0xc0ffee) as u64,
            normalize: true,
            source_azimuth_deg: v.get("source_azimuth_deg").and_then(Value::as_f64),
            directivity: dv,
            air_db_per_m: air_from(&v),
            direct_visible: image_source::line_of_sight(room, source, listener),
        };
        let rir = synthesize_rir(
            room, source, listener, &refl, &ray, &modal, fdtd_dt, &rir_opts,
        );
        let metrics = compute_metrics_json(
            &rir, &refl, &ray, room, &materials, source, listener, &rir_opts,
        );
        e.source = source;
        e.listener = listener;
        e.rir = Some(rir);
        e.metrics = Some(metrics.to_string());
        metrics.to_string()
    })
}

/// Build the metrics JSON from the RIR and the solvers' outputs.
#[allow(clippy::too_many_arguments)]
fn compute_metrics_json(
    rir: &RirBuffers,
    refl: &[image_source::EarlyReflection],
    ray: &RayTraceResult,
    room: &RoomGeometry,
    materials: &[Material],
    source: Vec3,
    listener: Vec3,
    opts: &RirOptions,
) -> Value {
    let sample_rate = opts.sample_rate;
    let mono: Vec<f64> = rir.mono.iter().map(|&v| v as f64).collect();
    let (rt60_t30, rt60_t20, edt) = decay_times(&mono, sample_rate);
    let (c50, c80) = clarity(&mono, sample_rate);
    let direct_t = source.sub(listener).len() / SPEED_OF_SOUND;
    // Undefined without a direct sound or without a reflection.
    let itdg = match refl.first() {
        Some(r) if opts.direct_visible => Some((r.time - direct_t).max(0.0)),
        _ => None,
    };

    let band_rt = band_rt60_from_histogram(&ray.histogram, ray.bin_duration);
    let sabine: Vec<f64> = (0..N_BANDS)
        .map(|b| sabine_rt60(room, materials, b, opts.air_db_per_m[b]))
        .collect();

    // Magnitude frequency response; 0 dB = the source at 1 m, free field.
    let (freq_hz, mut mag_db) = fft::impulse_response_db(&mono, sample_rate, 512);
    let gain_db = 20.0 * rir.gain.log10();
    mag_db.iter_mut().for_each(|v| *v -= gain_db);

    // Room modes (bounding-box approximation).
    let lx = room.bounds.max.x - room.bounds.min.x;
    let ly = room.bounds.max.y - room.bounds.min.y;
    let lz = room.bounds.max.z - room.bounds.min.z;
    let modes = room_modes(
        (lx.max(0.1), ly.max(0.1), lz.max(0.1)),
        SPEED_OF_SOUND,
        300.0,
    );

    // SBIR dips from first-order reflections.
    let direct_dist = source.sub(listener).len();
    let mut sbir: Vec<Value> = Vec::new();
    for r in refl
        .iter()
        .filter(|r| r.order == 1 && opts.direct_visible)
        .take(4)
    {
        let path_diff = (r.distance - direct_dist).abs();
        if path_diff > 0.05 {
            for n in 1..=4 {
                let f = (2 * n - 1) as f64 * SPEED_OF_SOUND / (2.0 * path_diff);
                if f <= 1000.0 {
                    sbir.push(json!({ "freq": f, "path_diff": path_diff, "order": r.order }));
                }
            }
        }
    }

    // Comb / flutter-echo warning: near-uniform reflection spacing.
    let mut intervals: Vec<f64> = Vec::new();
    for w in refl.windows(2) {
        intervals.push((w[1].time - w[0].time) * 1000.0);
    }
    let comb_warning = intervals.len() >= 3
        && intervals
            .windows(3)
            .any(|w| (w[0] - w[1]).abs() < w[0] * 0.08 && (w[1] - w[2]).abs() < w[1] * 0.08);

    json!({
        "sample_rate": sample_rate,
        "length": rir.length,
        "rt60_t30": rt60_t30,
        "rt60_t20": rt60_t20,
        "edt": edt,
        "c50": c50,
        "c80": c80,
        "itdg": itdg,
        "direct_sound_visible": opts.direct_visible,
        "normalization_gain_db": gain_db,
        "band_rt60": band_rt,
        "sabine_rt60": sabine,
        "band_centers": OCTAVE_BANDS_HZ,
        "freq_hz": freq_hz,
        "mag_db": mag_db,
        "modes": modes,
        "sbir": sbir,
        "comb_filter_warning": comb_warning,
        "early_reflection_count": refl.len(),
        "ray_count": ray.ray_count,
    })
}

// -------------------------------------------------------- RIR buffer accessors

fn rir_with<T>(f: impl FnOnce(&RirBuffers) -> T) -> Option<T> {
    ENGINE.with(|e| e.borrow().rir.as_ref().map(f))
}

#[wasm_bindgen]
pub fn rir_mono() -> Vec<f32> {
    rir_with(|r| r.mono.clone()).unwrap_or_default()
}
#[wasm_bindgen]
pub fn rir_stereo_l() -> Vec<f32> {
    rir_with(|r| r.stereo_l.clone()).unwrap_or_default()
}
#[wasm_bindgen]
pub fn rir_stereo_r() -> Vec<f32> {
    rir_with(|r| r.stereo_r.clone()).unwrap_or_default()
}
#[wasm_bindgen]
pub fn rir_binaural_l() -> Vec<f32> {
    rir_with(|r| r.binaural_l.clone()).unwrap_or_default()
}
#[wasm_bindgen]
pub fn rir_binaural_r() -> Vec<f32> {
    rir_with(|r| r.binaural_r.clone()).unwrap_or_default()
}

/// Export the active RIR as a WAV. `format` is `float32`, `pcm24` or `pcm16`;
/// `channels` is `mono`, `stereo` or `binaural`. Any other name is an error, as
/// is exporting before `synthesize`.
#[wasm_bindgen]
pub fn rir_wav(format: &str, channels: &str) -> Result<Vec<u8>, String> {
    let fmt = WavFormat::from_name(format)
        .ok_or_else(|| format!("unknown WAV format \"{format}\": use float32, pcm24 or pcm16"))?;
    rir_with(|r| {
        let interleave = |l: &[f32], r: &[f32]| -> Vec<f32> {
            l.iter().zip(r).flat_map(|(a, b)| [*a, *b]).collect()
        };
        let (samples, count) = match channels {
            "mono" => (r.mono.clone(), 1),
            "stereo" => (interleave(&r.stereo_l, &r.stereo_r), 2),
            "binaural" => (interleave(&r.binaural_l, &r.binaural_r), 2),
            _ => {
                return Err(format!(
                    "unknown channels \"{channels}\": use mono, stereo or binaural"
                ))
            }
        };
        Ok(write_wav(&samples, r.sample_rate as u32, count, fmt))
    })
    .unwrap_or_else(|| Err("there is no impulse response to export yet".into()))
}

/// Latest metrics JSON (set by `synthesize`).
#[wasm_bindgen]
pub fn metrics_json() -> String {
    ENGINE.with(|e| e.borrow().metrics.clone().unwrap_or_else(|| "{}".into()))
}

/// Room mode frequencies for arbitrary dimensions: `{ "dims": [lx,ly,lz], "c": 343 }`.
#[wasm_bindgen]
pub fn room_modes_json(req_json: &str) -> String {
    let v: Value = serde_json::from_str(req_json).unwrap_or(Value::Null);
    let dims = v.get("dims").and_then(|x| x.as_array());
    let (lx, ly, lz) = match dims {
        Some(a) => (
            a.first().and_then(|x| x.as_f64()).unwrap_or(5.0),
            a.get(1).and_then(|x| x.as_f64()).unwrap_or(4.0),
            a.get(2).and_then(|x| x.as_f64()).unwrap_or(2.7),
        ),
        None => (5.0, 4.0, 2.7),
    };
    let c = jf(&v, "c", SPEED_OF_SOUND);
    let modes = room_modes((lx, ly, lz), c, jf(&v, "max_freq", 300.0));
    serde_json::to_string(&modes).unwrap_or_else(|_| "[]".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_materials() -> Vec<Material> {
        (0..16).map(|_| material::preset("drywall")).collect()
    }

    #[test]
    fn version_works() {
        assert!(!version().is_empty());
    }

    #[test]
    fn build_room_returns_summary() {
        let spec = RoomSpec::default();
        let req = json!({ "room": spec, "materials": default_materials() });
        let out = build_room(&req.to_string());
        let v: Value = serde_json::from_str(&out).unwrap();
        assert!(v.get("surfaces").unwrap().as_u64().unwrap() >= 6);
        assert!(v.get("volume").unwrap().as_f64().unwrap() > 0.0);
    }

    #[test]
    fn build_room_rejects_degenerate() {
        let spec = RoomSpec {
            floorplan: vec![],
            ..RoomSpec::default()
        };
        let req = json!({ "room": spec });
        let out = build_room(&req.to_string());
        assert!(out.contains("error"));
    }

    #[test]
    fn full_synthesize_pipeline() {
        let spec = RoomSpec::default();
        let req = json!({
            "room": spec,
            "materials": default_materials(),
            "source": {"x": 0.0, "y": 0.0, "z": 1.2},
            "listener": {"x": 2.0, "y": 1.0, "z": 1.2},
            "image_order": 2,
            "ray_count": 2000,
            "max_bounces": 15,
            "max_time": 1.0,
            "n_bins": 256,
            "sample_rate": 48000.0,
            "decay_length": 0.6,
            "crossover_freq": 300.0,
            "modal_duration": 0.4,
        });
        let out = synthesize(&req.to_string());
        assert!(!out.contains("error"), "synthesize failed: {out}");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert!(v.get("rt60_t30").is_some());
        assert!(v.get("c50").is_some());
        // RIR buffers must be non-empty.
        let m = rir_mono();
        assert!(m.len() > 1000);
        // WAV export produces a valid header.
        let w = rir_wav("float32", "mono").unwrap();
        assert_eq!(&w[0..4], b"RIFF");
    }

    #[test]
    fn early_and_ray_stages() {
        let spec = RoomSpec::default();
        let req = json!({ "room": spec, "materials": default_materials() });
        build_room(&req.to_string());
        let er = early_reflections(
            r#"{"source":{"x":0,"y":0,"z":1.2},"listener":{"x":2,"y":1,"z":1.2},"max_order":2}"#,
        );
        let er_v: Value = serde_json::from_str(&er).unwrap();
        assert!(!er_v["reflections"].as_array().unwrap().is_empty());
        let tr = trace_rays(r#"{"ray_count":500,"max_bounces":5,"max_time":0.5,"n_bins":64}"#);
        let tr_v: Value = serde_json::from_str(&tr).unwrap();
        assert!(!tr_v["histogram"].as_array().unwrap().is_empty());
    }

    #[test]
    fn fdtd_step_produces_field() {
        fdtd_new("{}");
        fdtd_excite(r#"{"mode":"impulse"}"#);
        let g = fdtd_step(10);
        assert!(!g.is_empty());
        assert!(g.iter().any(|&v| v != 0.0));
        fdtd_reset();
    }
}
#[cfg(test)]
mod rir_balance_tests {
    use super::*;
    use std::sync::Mutex;

    /// The engine is global; keep these tests from interleaving.
    static ENGINE: Mutex<()> = Mutex::new(());

    /// The web app's default project: 5 x 4 x 2.7 m, drywall walls and
    /// ceiling, hardwood floor, source at the centre, listener 2.24 m away.
    fn app_default(modal_duration: f64) -> (Value, Vec<f32>) {
        let _guard = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
        let mats = vec![material::preset("drywall"), material::preset("hardwood")];
        let mut room = RoomSpec::default();
        room.wall_material = 0;
        room.ceiling_material = 0;
        room.floor_material = 1;
        let req = json!({
            "room": room, "materials": mats,
            "source": {"x": 0.0, "y": 0.0, "z": 1.2}, "listener": {"x": 2.0, "y": 1.0, "z": 1.2},
            "image_order": 3, "ray_count": 4000, "max_bounces": 200, "max_time": 1.5, "n_bins": 1024,
            "seed": 0x5eed5eed_u64, "sample_rate": 48000.0, "decay_length": 2.0,
            "crossover_freq": 300.0, "modal_duration": modal_duration,
        });
        build_room(&json!({"room": req["room"], "materials": req["materials"]}).to_string());
        let out = synthesize(&req.to_string());
        (serde_json::from_str(&out).unwrap(), rir_mono())
    }

    fn window_db(h: &[f32], t0: f64, t1: f64) -> f64 {
        let (a, b) = (
            (t0 * 48_000.0) as usize,
            ((t1 * 48_000.0) as usize).min(h.len()),
        );
        10.0 * h[a..b]
            .iter()
            .map(|&v| (v as f64) * (v as f64))
            .sum::<f64>()
            .max(1e-30)
            .log10()
    }

    #[test]
    fn default_room_metrics_agree_with_each_other_and_with_sabine() {
        let (m, _) = app_default(0.35);
        let f = |k: &str| m[k].as_f64().unwrap();
        let (t30, edt, c50) = (f("rt60_t30"), f("edt"), f("c50"));
        let band = |k: &str, i: usize| m[k][i].as_f64().unwrap();
        // Ray-traced 500 Hz / 1 kHz decay vs Sabine (air absorption is small there).
        for i in [2, 3] {
            let (rt, sab) = (band("band_rt60", i), band("sabine_rt60", i));
            assert!(
                (rt - sab).abs() < 0.25 * sab,
                "band {i}: ray RT {rt} vs Sabine {sab}"
            );
        }
        // The broadband RIR decays consistently: EDT and T30 within a factor of
        // two (it was EDT 3.38 s vs T30 0.19 s), T30 near the band values, and
        // the clarity of a ~1 s room at 2 m is a few dB either side of zero.
        assert!(edt < 2.0 * t30 && edt > 0.5 * t30, "EDT {edt} vs T30 {t30}");
        assert!((t30 - band("band_rt60", 3)).abs() < 0.5 * t30, "T30 {t30}");
        assert!(c50 > -10.0 && c50 < 15.0, "C50 {c50} dB");
    }

    #[test]
    fn rir_has_no_dc_ramp_or_cut_off_at_the_end_of_the_modal_recording() {
        let (_, h) = app_default(0.35);
        let peak = h.iter().fold(0.0_f32, |a, &v| a.max(v.abs())) as f64;
        let mean = h.iter().map(|&v| v as f64).sum::<f64>() / h.len() as f64;
        assert!(mean.abs() < 1e-3 * peak, "DC offset {mean} (peak {peak})");
        // Energy decays monotonically across the modal window: each 50 ms
        // block after the first 100 ms is quieter than the one before.
        let blocks: Vec<f64> = (2..9)
            .map(|k| window_db(&h, k as f64 * 0.05, (k + 1) as f64 * 0.05))
            .collect();
        for w in blocks.windows(2) {
            assert!(w[1] < w[0] + 1.0, "energy rises: {blocks:?}");
        }
    }

    #[test]
    fn low_band_keeps_ringing_after_the_modal_recording_ends() {
        let (_, h) = app_default(0.35);
        let mut low: Vec<f64> = h.iter().map(|&v| v as f64).collect();
        crate::filters::lr4_lowpass_apply(&mut low, 200.0, 48_000.0);
        let e = |t0: f64, t1: f64| -> f64 {
            low[(t0 * 48_000.0) as usize..(t1 * 48_000.0) as usize]
                .iter()
                .map(|v| v * v)
                .sum::<f64>()
                .max(1e-30)
        };
        // ~1 s low-frequency RT: 60 dB / s, so 0.2 s later is ~12 dB down, not silent.
        let drop = 10.0 * (e(0.25, 0.3) / e(0.45, 0.5)).log10();
        assert!(
            drop > 3.0 && drop < 30.0,
            "low band drops {drop} dB from 0.25 s to 0.45 s"
        );
    }

    #[test]
    fn modal_duration_does_not_change_the_level_of_the_response() {
        let (a, _) = app_default(0.2);
        let (b, _) = app_default(0.5);
        let (ca, cb) = (a["c50"].as_f64().unwrap(), b["c50"].as_f64().unwrap());
        assert!((ca - cb).abs() < 3.0, "C50 {ca} vs {cb}");
    }
}
