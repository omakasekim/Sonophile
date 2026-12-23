//! Checks against results that can be worked out by hand or read from a
//! published table: image lattices, Eyring/Barron levels, ISO 9613 air
//! absorption, wall reflection coefficients and the WAV format.

use acoustic_core::fdtd::{Fdtd2D, FdtdConfig};
use acoustic_core::modes::{room_modes, ModeKind};
use acoustic_core::room::air_absorption_db_per_m;
use acoustic_core::wav::{write_wav, WavFormat};
use acoustic_core::{build_room, early_reflections, fdtd_new, synthesize};
use serde_json::{json, Value};

const C: f64 = 343.0;

fn material(alpha: f64, scatter: f64, trans: f64) -> Value {
    json!({ "name": "m", "absorption": vec![alpha; 7], "scattering": vec![scatter; 7], "transmission": vec![trans; 7] })
}

/// A 5 x 4 x 2.7 m room with one material everywhere.
fn shoebox(mat: Value) -> Value {
    json!({
        "room": {
            "floorplan": [{"x":-2.5,"y":-2.0},{"x":2.5,"y":-2.0},{"x":2.5,"y":2.0},{"x":-2.5,"y":2.0}],
            "height": 2.7, "wall_material": 0, "floor_material": 0, "ceiling_material": 0,
            "apertures": [], "furniture": []
        },
        "materials": [mat],
        "source": {"x": -0.7, "y": 0.4, "z": 1.1},
        "listener": {"x": 1.2, "y": -0.5, "z": 1.5},
        "image_order": 3, "ray_count": 2000, "max_bounces": 200, "max_time": 1.5, "n_bins": 1024,
        "sample_rate": 48000.0, "decay_length": 2.0, "modal_duration": 0.35
    })
}

fn run(req: &Value) -> Value {
    let v: Value = serde_json::from_str(&synthesize(&req.to_string())).unwrap();
    assert!(v.get("error").is_none(), "{v}");
    v
}

fn energy(h: &[f32]) -> f64 {
    h.iter().map(|&v| v as f64 * v as f64).sum()
}

// ------------------------------------------------------------ image sources

#[test]
fn shoebox_reflections_match_the_image_lattice() {
    let req = shoebox(material(0.1, 0.1, 0.0));
    build_room(&req.to_string());
    let out = early_reflections(
        &json!({"source": req["source"], "listener": req["listener"], "max_order": 3}).to_string(),
    );
    let v: Value = serde_json::from_str(&out).unwrap();
    let mut got: Vec<f64> = v["reflections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["distance"].as_f64().unwrap())
        .collect();
    // Allen & Berkley: per axis the images sit at 2nL + s (|2n| walls hit) and
    // 2nL - s (|2n - 1| walls hit), measured from a corner of the room.
    let axis = |s: f64, l: f64| -> Vec<(f64, i32)> {
        (-3..=3)
            .flat_map(|n: i32| {
                let o = 2.0 * n as f64 * l;
                [(o + s, (2 * n).abs()), (o - s, (2 * n - 1).abs())]
            })
            .collect()
    };
    let (s, r, l) = ([1.8, 2.4, 1.1], [3.7, 1.5, 1.5], [5.0, 4.0, 2.7]);
    let mut want = Vec::new();
    for (x, i) in axis(s[0], l[0]) {
        for (y, j) in axis(s[1], l[1]) {
            for (z, k) in axis(s[2], l[2]) {
                if (1..=3).contains(&(i + j + k)) {
                    want.push(
                        ((x - r[0]).powi(2) + (y - r[1]).powi(2) + (z - r[2]).powi(2)).sqrt(),
                    );
                }
            }
        }
    }
    got.sort_by(f64::total_cmp);
    want.sort_by(f64::total_cmp);
    assert_eq!(want.len(), 6 + 18 + 38);
    assert_eq!(got.len(), want.len());
    for (g, w) in got.iter().zip(&want) {
        assert!((g - w).abs() < 1e-9, "{g} vs {w}");
    }
}

#[test]
fn reflections_that_meet_an_edge_are_counted_once() {
    // At one shared position every corner path runs exactly into its edge.
    let mut req = shoebox(material(0.1, 0.1, 0.0));
    req["listener"] = req["source"].clone();
    assert_eq!(run(&req)["early_reflection_count"], json!(62));
}

#[test]
fn sound_that_leaves_through_an_opening_is_not_reflected() {
    // Every surface fully open (transmission 1): nothing comes back, and
    // Sabine counts the opening as absorbing.
    let req = shoebox(material(0.0, 0.0, 1.0));
    let b: Value = serde_json::from_str(&build_room(&req.to_string())).unwrap();
    let out = early_reflections(
        &json!({"source": req["source"], "listener": req["listener"], "max_order": 1}).to_string(),
    );
    let v: Value = serde_json::from_str(&out).unwrap();
    for r in v["reflections"].as_array().unwrap() {
        assert!(r["amplitude"][3].as_f64().unwrap() < 1e-9, "{r}");
    }
    let want = 0.161 * 54.0 / 88.6;
    assert!(
        (b["sabine_rt60"][0].as_f64().unwrap() - want).abs() < 0.01 * want,
        "{b}"
    );
}

#[test]
fn no_reflection_is_invented_behind_a_box() {
    // The room walls are open, so only the box can reflect. Source and
    // listener are on opposite sides of it: no first-order path exists.
    let mut req = shoebox(material(0.0, 0.0, 1.0));
    req["materials"] = json!([material(0.0, 0.0, 1.0), material(0.0, 0.0, 0.0)]);
    req["room"]["furniture"] =
        json!([{"cx": 0.0, "cy": 0.0, "w": 0.4, "d": 3.8, "h": 2.6, "rot": 0.0, "material": 1}]);
    req["source"] = json!({"x": -1.5, "y": 0.0, "z": 1.0});
    req["listener"] = json!({"x": 1.5, "y": 0.0, "z": 1.0});
    build_room(&req.to_string());
    let out = early_reflections(
        &json!({"source": req["source"], "listener": req["listener"], "max_order": 1}).to_string(),
    );
    let v: Value = serde_json::from_str(&out).unwrap();
    let loud: Vec<&Value> = v["reflections"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["amplitude"][3].as_f64().unwrap() > 1e-6)
        .collect();
    assert!(loud.is_empty(), "{loud:?}");
    // The direct sound is blocked as well.
    let m = run(&req);
    assert_eq!(m["direct_sound_visible"], json!(false));
}

// --------------------------------------------------------- decay and levels

#[test]
fn long_reverberation_is_not_cut_short_by_the_simulated_window() {
    // alpha = 0.02: Eyring RT = 0.161 V / (-S ln(1 - alpha)) = 4.86 s, far
    // beyond the 1.5 s of traced rays.
    let m = run(&shoebox(material(0.02, 0.5, 0.0)));
    let eyring = 0.161 * 54.0 / (-88.6 * 0.98_f64.ln());
    let rt = m["band_rt60"][0].as_f64().unwrap();
    assert!(
        (rt - eyring).abs() < 0.15 * eyring,
        "125 Hz: {rt} s, Eyring {eyring} s"
    );
    // A 2 s response cannot show 35 dB of a 4.9 s decay: say so, do not guess.
    assert!(m["rt60_t30"].is_null(), "T30 {}", m["rt60_t30"]);
}

#[test]
fn winding_of_the_footprint_does_not_matter() {
    let req = shoebox(material(0.2, 0.5, 0.0));
    let a = run(&req);
    let mut cw = req.clone();
    cw["room"]["floorplan"].as_array_mut().unwrap().reverse();
    let b = run(&cw);
    let (x, y) = (
        a["band_rt60"][3].as_f64().unwrap(),
        b["band_rt60"][3].as_f64(),
    );
    assert!(
        (x - y.expect("measurable")).abs() < 0.05 * x,
        "{x} vs {y:?}"
    );
    assert_eq!(a["early_reflection_count"], b["early_reflection_count"]);
}

#[test]
fn reverberant_level_matches_diffuse_field_theory() {
    // Reflected over direct energy = 16 pi r^2 (1 - alpha) / (alpha S).
    // It must follow the room, not a fixed ratio.
    for alpha in [0.1, 0.3, 0.6] {
        let mut req = shoebox(material(alpha, 0.6, 0.0));
        req["humidity"] = json!(50.0);
        run(&req);
        let h = acoustic_core::rir_mono();
        let r = (1.9_f64.powi(2) + 0.9_f64.powi(2) + 0.4_f64.powi(2)).sqrt();
        // Direct sound: everything before the first reflection arrives.
        let first = 48_000.0 * (r / C) + 60.0;
        let hp = |x: &[f32]| -> Vec<f32> {
            let mut v: Vec<f64> = x.iter().map(|&s| s as f64).collect();
            acoustic_core::filters::lr4_highpass_apply(&mut v, 1000.0, 48_000.0);
            v.iter().map(|&s| s as f32).collect()
        };
        let h = hp(&h);
        let split = first as usize;
        let ratio = 10.0 * (energy(&h[split..]) / energy(&h[..split])).log10();
        let area = 88.6;
        // Air absorption at 1-8 kHz shortens the live room a little.
        let want =
            10.0 * (16.0 * std::f64::consts::PI * r * r * (1.0 - alpha) / (alpha * area)).log10();
        assert!(
            (ratio - want).abs() < 2.5,
            "alpha {alpha}: {ratio:.1} dB, theory {want:.1} dB"
        );
    }
}

#[test]
fn a_room_without_reflections_has_only_the_direct_sound() {
    let m = run(&shoebox(material(1.0, 0.0, 0.0)));
    let h = acoustic_core::rir_mono();
    let onset =
        (48_000.0 * (1.9_f64.powi(2) + 0.9_f64.powi(2) + 0.4_f64.powi(2)).sqrt() / C) as usize;
    let mut v: Vec<f64> = h.iter().map(|&s| s as f64).collect();
    acoustic_core::filters::lr4_highpass_apply(&mut v, 1000.0, 48_000.0);
    let late: f64 = v[onset + 480..].iter().map(|x| x * x).sum();
    let all: f64 = v.iter().map(|x| x * x).sum();
    assert!(late < 1e-6 * all, "late/all = {}", late / all);
    // ... and its frequency response is flat: 1/r at every frequency.
    let r = (1.9_f64.powi(2) + 0.9_f64.powi(2) + 0.4_f64.powi(2)).sqrt();
    let want = -20.0 * r.log10();
    let (f, db) = (
        m["freq_hz"].as_array().unwrap(),
        m["mag_db"].as_array().unwrap(),
    );
    let mut seen = 0;
    for (f, db) in f.iter().zip(db) {
        let (f, db) = (f.as_f64().unwrap(), db.as_f64().unwrap());
        if (1000.0..4000.0).contains(&f) {
            seen += 1;
            assert!((db - want).abs() < 1.0, "{f} Hz: {db} dB, want {want}");
        }
    }
    assert!(seen > 20);
}

#[test]
fn nothing_is_heard_before_the_direct_sound() {
    run(&shoebox(material(0.1, 0.2, 0.0)));
    let h = acoustic_core::rir_mono();
    let onset =
        (48_000.0 * (1.9_f64.powi(2) + 0.9_f64.powi(2) + 0.4_f64.powi(2)).sqrt() / C) as usize;
    let mut v: Vec<f64> = h.iter().map(|&s| s as f64).collect();
    acoustic_core::filters::lr4_highpass_apply(&mut v, 1000.0, 48_000.0);
    let before: f64 = v[..onset - 2].iter().map(|x| x * x).sum();
    let all: f64 = v.iter().map(|x| x * x).sum();
    assert!(before < 1e-8 * all, "before/all = {}", before / all);
}

#[test]
fn a_cardioid_source_is_silent_behind() {
    let mut req = shoebox(material(1.0, 0.0, 0.0));
    req["source"] = json!({"x": 1.0, "y": 0.0, "z": 1.2});
    req["listener"] = json!({"x": -1.0, "y": 0.0, "z": 1.2}); // behind (+x is the front)
    req["directivity"] = json!("cardioid");
    let m = run(&req);
    let db: f64 = m["mag_db"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_f64)
        .fold(-999.0, f64::max);
    assert!(db < -60.0, "peak response {db} dB");
}

#[test]
fn left_is_left_and_behind_is_in_phase() {
    // The listener faces +x; seen from above, +y is on their left.
    let mut req = shoebox(material(1.0, 0.0, 0.0));
    req["listener"] = json!({"x": 0.0, "y": 0.0, "z": 1.2});
    req["source"] = json!({"x": 0.0, "y": 1.5, "z": 1.2});
    run(&req);
    let (l, r) = (
        energy(&acoustic_core::rir_stereo_l()),
        energy(&acoustic_core::rir_stereo_r()),
    );
    assert!(l > 4.0 * r, "stereo: L {l}, R {r}");
    let (l, r) = (
        energy(&acoustic_core::rir_binaural_l()),
        energy(&acoustic_core::rir_binaural_r()),
    );
    assert!(l > 2.0 * r, "binaural: L {l}, R {r}");
    // Straight behind: equal and with the same polarity.
    req["source"] = json!({"x": -1.5, "y": 0.0, "z": 1.2});
    run(&req);
    let (l, r) = (acoustic_core::rir_stereo_l(), acoustic_core::rir_stereo_r());
    let dot: f64 = l.iter().zip(&r).map(|(a, b)| *a as f64 * *b as f64).sum();
    assert!(dot > 0.99 * energy(&l), "correlation {}", dot / energy(&l));
}

#[test]
fn air_absorption_matches_the_iso_9613_2_table() {
    // ISO 9613-2, table 2, dB/km for 125 Hz .. 8 kHz.
    for (t, h, row) in [
        (10.0, 70.0, [0.4, 1.0, 1.9, 3.7, 9.7, 32.8, 117.0]),
        (20.0, 70.0, [0.3, 1.1, 2.8, 5.0, 9.0, 22.9, 76.6]),
        (30.0, 70.0, [0.3, 1.0, 3.1, 7.4, 12.7, 23.1, 59.3]),
        (15.0, 50.0, [0.5, 1.2, 2.2, 4.2, 10.8, 36.2, 129.0]),
    ] {
        for (b, want) in row.into_iter().enumerate() {
            let got = 1000.0 * air_absorption_db_per_m(t, h, b);
            assert!(
                (got - want).abs() < 0.06 + 0.02 * want,
                "{t} C {h} % band {b}: {got} vs {want}"
            );
        }
    }
}

#[test]
fn sabine_includes_air_absorption() {
    // ISO 354: T = 55.3 V / (c (A + 4 m V)), m = dB/m / (10 lg e).
    let b: Value =
        serde_json::from_str(&build_room(&shoebox(material(0.05, 0.1, 0.0)).to_string())).unwrap();
    let m = air_absorption_db_per_m(20.0, 50.0, 6) / (10.0 * std::f64::consts::E.log10());
    let want = 0.161 * 54.0 / (0.05 * 88.6 + 4.0 * m * 54.0);
    let got = b["sabine_rt60"][6].as_f64().unwrap();
    assert!((got - want).abs() < 0.01 * want, "8 kHz {got} vs {want}");
}

#[test]
fn axial_modes_of_a_long_hall_are_complete() {
    // f = n * 343 / 120 <= 300 Hz: n = 1 ..= 104.
    let n = room_modes((60.0, 0.5, 0.5), C, 300.0)
        .iter()
        .filter(|m| m.kind == ModeKind::Axial && m.nx > 0)
        .count();
    assert_eq!(n, 104);
}

// -------------------------------------------------------------------- FDTD

/// Reflection coefficient of one end wall of a rigid duct, for a smooth pulse.
fn wall_reflection(g: f64, right: bool) -> f64 {
    let nx = 600;
    let admittance = if right {
        [0.0, g, 0.0, 0.0]
    } else {
        [g, 0.0, 0.0, 0.0]
    };
    let cfg = FdtdConfig {
        nx,
        ny: 2,
        dx: 0.05,
        admittance,
        ..Default::default()
    };
    let mut f = Fdtd2D::new(&cfg);
    let at = |i: usize| (i as f64 + 0.5) * 0.05;
    let (src, probe) = (300, if right { 450 } else { 149 });
    let mut rec = Vec::new();
    for k in 0..1000 {
        // Derivative of a Gaussian: the plane pressure pulse is the Gaussian.
        let u = (k as f64 - 60.0) / 15.0;
        for y in [at(0), at(1)] {
            f.inject(at(src), y, -u * (-0.5 * u * u).exp());
        }
        f.step();
        rec.push(f.probe(at(probe), at(0)));
    }
    let peak = |s: &[f64]| {
        s.iter()
            .fold(0.0_f64, |m, &v| if v.abs() > m.abs() { v } else { m })
    };
    // The pulse passes after ~150 cells and returns after ~450 (0.636 cell/step).
    peak(&rec[550..900]) / peak(&rec[..450])
}

#[test]
fn every_wall_absorbs_with_r_equal_1_minus_g_over_1_plus_g() {
    for right in [false, true] {
        for g in [0.0, 0.1, 0.5, 0.9] {
            let (r, want) = (wall_reflection(g, right), (1.0 - g) / (1.0 + g));
            assert!(
                (r - want).abs() < 0.03,
                "right {right}, G {g}: R = {r}, want {want}"
            );
        }
    }
}

#[test]
fn an_unstable_time_step_is_refused() {
    let cfg = FdtdConfig {
        nx: 30,
        ny: 30,
        cfl: 1.4,
        ..Default::default()
    };
    let mut f = Fdtd2D::new(&cfg);
    f.inject(1.0, 1.0, 1.0);
    f.step_many(2000);
    assert!(f.grid().iter().all(|v| v.is_finite()), "field blew up");
    let m = f.grid().iter().fold(0.0_f64, |m, v| m.max(v.abs()));
    assert!(m < 100.0, "field blew up: {m}");
}

#[test]
fn the_wave_grid_covers_the_whole_room() {
    let mut req = shoebox(material(0.1, 0.1, 0.0));
    req["room"]["floorplan"] = json!([{"x":0,"y":0},{"x":3,"y":0},{"x":3,"y":12},{"x":0,"y":12}]);
    build_room(&req.to_string());
    let g: Value = serde_json::from_str(&fdtd_new("{}")).unwrap();
    let dx = g["dx"].as_f64().unwrap();
    let (w, d) = (
        g["nx"].as_f64().unwrap() * dx,
        g["ny"].as_f64().unwrap() * dx,
    );
    assert!(
        (w - 3.0).abs() < 0.06 && (d - 12.0).abs() < 0.06,
        "{w} x {d} m"
    );
}

// ---------------------------------------------------------------- bad input

#[test]
fn bad_requests_are_errors_not_guesses() {
    let ok = shoebox(material(0.1, 0.1, 0.0));
    type Edit = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(&str, Edit)> = vec![
        (
            "zero sample rate",
            Box::new(|r| r["sample_rate"] = json!(0.0)),
        ),
        (
            "huge sample rate",
            Box::new(|r| r["sample_rate"] = json!(1e12)),
        ),
        ("negative time", Box::new(|r| r["max_time"] = json!(-1.0))),
        (
            "six bands",
            Box::new(|r| r["materials"][0]["absorption"] = json!([0.1, 0.1, 0.1, 0.1, 0.1, 0.1])),
        ),
        (
            "no such material",
            Box::new(|r| r["room"]["wall_material"] = json!(7)),
        ),
        (
            "source outside",
            Box::new(|r| r["source"]["x"] = json!(9.0)),
        ),
        (
            "listener above",
            Box::new(|r| r["listener"]["z"] = json!(3.0)),
        ),
        (
            "no area",
            Box::new(|r| {
                r["room"]["floorplan"] = json!([{"x":0,"y":0},{"x":1,"y":0},{"x":2,"y":0}])
            }),
        ),
    ];
    for (name, edit) in cases {
        let mut r = ok.clone();
        edit(&mut r);
        let v: Value = serde_json::from_str(&synthesize(&r.to_string())).unwrap();
        assert!(v["error"].is_string(), "{name}: accepted");
    }
}

// --------------------------------------------------------------------- WAV

/// Minimal independent RIFF walk: `(id, payload)` of every chunk.
fn chunks(w: &[u8]) -> Vec<(String, Vec<u8>)> {
    let u32_at = |i: usize| u32::from_le_bytes(w[i..i + 4].try_into().unwrap()) as usize;
    assert_eq!(&w[..4], b"RIFF");
    assert_eq!(u32_at(4), w.len() - 8, "RIFF size");
    let (mut i, mut out) = (12, Vec::new());
    while i < w.len() {
        let n = u32_at(i + 4);
        out.push((
            String::from_utf8_lossy(&w[i..i + 4]).into(),
            w[i + 8..i + 8 + n].to_vec(),
        ));
        i += 8 + n + n % 2; // chunks are padded to an even length
    }
    assert_eq!(i, w.len(), "the last chunk is padded");
    out
}

#[test]
fn wav_chunks_follow_the_format() {
    // Three 24-bit mono samples are 9 bytes: a pad byte must follow.
    let c = chunks(&write_wav(&[1.0, -1.0, 0.5], 44_100, 1, WavFormat::Pcm24));
    let data = &c.iter().find(|c| c.0 == "data").unwrap().1;
    assert_eq!(
        data[..],
        [0xff, 0xff, 0x7f, 0x01, 0x00, 0x80, 0x00, 0x00, 0x40]
    );
    // Non-PCM needs the extended fmt chunk and a fact chunk with the frames.
    let c = chunks(&write_wav(&[0.0; 6], 48_000, 2, WavFormat::Float32));
    assert_eq!(c[0].1.len(), 18);
    assert_eq!(c[1], ("fact".to_string(), 3u32.to_le_bytes().to_vec()));
    // Half a frame is dropped, not written past the declared size.
    let c = chunks(&write_wav(&[0.5; 5], 48_000, 2, WavFormat::Pcm16));
    assert_eq!(c.last().unwrap().1.len(), 8);
}

#[test]
fn wav_never_contains_a_nan() {
    let c = chunks(&write_wav(
        &[f32::NAN, f32::INFINITY],
        48_000,
        1,
        WavFormat::Float32,
    ));
    let d = &c.last().unwrap().1;
    for s in d.chunks(4) {
        assert!(f32::from_le_bytes(s.try_into().unwrap()).is_finite());
    }
}

// --------------------------------------------------------------- causality

#[test]
fn nothing_arrives_before_the_direct_sound_in_any_band() {
    // (width, depth, height), source, listener; one corner of the room is 0,0.
    let rooms: [([f64; 3], [f64; 3], [f64; 3]); 6] = [
        ([7.0, 5.0, 3.0], [2.1, 1.7, 1.2], [5.3, 3.9, 1.6]),
        ([5.0, 4.0, 2.7], [0.4, 0.4, 0.4], [4.6, 3.5, 1.7]),
        ([3.0, 12.0, 2.5], [1.5, 1.0, 1.2], [1.4, 11.0, 1.2]),
        ([20.0, 30.0, 10.0], [4.0, 3.0, 1.5], [15.0, 24.0, 1.2]),
        ([5.0, 4.0, 2.7], [2.0, 2.0, 1.2], [2.6, 2.0, 1.2]),
        ([6.0, 6.0, 3.0], [1.0, 1.0, 1.2], [5.0, 5.0, 1.2]),
    ];
    let mut bad = Vec::new();
    for (size, s, l) in rooms {
        for alpha in [0.05, 0.2, 0.4, 0.9] {
            for modal in [0.0, 0.35] {
                let mut req = shoebox(material(alpha, 0.3, 0.0));
                let [w, d, h] = size;
                req["room"]["floorplan"] =
                    json!([{"x":0,"y":0},{"x":w,"y":0},{"x":w,"y":d},{"x":0,"y":d}]);
                req["room"]["height"] = json!(h);
                req["source"] = json!({"x": s[0], "y": s[1], "z": s[2]});
                req["listener"] = json!({"x": l[0], "y": l[1], "z": l[2]});
                req["ray_count"] = json!(500);
                req["decay_length"] = json!(0.5);
                req["modal_duration"] = json!(modal);
                run(&req);
                let r = (0..3).map(|i| (s[i] - l[i]).powi(2)).sum::<f64>().sqrt();
                let at = (48_000.0 * r / C).round() as usize;
                let h = acoustic_core::rir_mono();
                // The direct sound itself: the first 10 ms (its
                // energy below the crossover takes that long).
                let direct = energy(&h[at..at + 480]);
                let db = 10.0 * (energy(&h[..at]) / direct).max(1e-30).log10();
                let first = h.iter().position(|v| *v != 0.0);
                if db > -60.0 {
                    bad.push(format!(
                        "{size:?} alpha {alpha} modal {modal}: {db:.1} dB, first {first:?} of {at}"
                    ));
                }
            }
        }
    }
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}

/// Magnitude of the response at one frequency.
fn at_freq(h: &[f32], f: f64) -> f64 {
    let w = 2.0 * std::f64::consts::PI * f / 48_000.0;
    let (re, im) = h.iter().enumerate().fold((0.0, 0.0), |(re, im), (i, v)| {
        (
            re + *v as f64 * (w * i as f64).cos(),
            im + *v as f64 * (w * i as f64).sin(),
        )
    });
    re.hypot(im)
}

#[test]
fn modal_duration_switches_the_wave_band_and_its_modes() {
    // Source and listener in opposite corners excite every horizontal mode of
    // the 5 x 4 m room: 34.3, 42.9 and 54.9 Hz are the first three.
    let mut req = shoebox(material(0.05, 0.3, 0.0));
    req["source"] = json!({"x": -2.4, "y": -1.9, "z": 1.2});
    req["listener"] = json!({"x": 2.4, "y": 1.9, "z": 1.2});
    let mut response = |d: f64| {
        req["modal_duration"] = json!(d);
        run(&req);
        acoustic_core::rir_mono()
    };
    let (off, short, long) = (response(0.0), response(0.05), response(1.5));
    assert!(off != short && short != long);
    for want in [C / 10.0, C / 8.0, (C / 10.0).hypot(C / 8.0)] {
        let peak = (-30..=30)
            .map(|k| want + 0.1 * k as f64)
            .max_by(|a, b| at_freq(&long, *a).total_cmp(&at_freq(&long, *b)))
            .unwrap();
        assert!(
            (peak - want).abs() < 0.02 * want,
            "mode at {peak} Hz, want {want}"
        );
    }
    // The band replaces the geometric one at the same level (30-250 Hz).
    let level = |h: &[f32]| (30..250).map(|f| at_freq(h, f as f64).powi(2)).sum::<f64>();
    let db = 10.0 * (level(&long) / level(&off)).log10();
    assert!(db.abs() < 3.0, "level changes by {db} dB");
    for bad in [-0.1, 2.5] {
        req["modal_duration"] = json!(bad);
        assert!(synthesize(&req.to_string()).contains("error"));
    }
}

#[test]
fn unknown_export_names_are_errors() {
    assert!(
        acoustic_core::rir_wav("pcm16", "mono").is_err(),
        "nothing to export yet"
    );
    run(&shoebox(material(0.5, 0.3, 0.0)));
    for (format, channels) in [
        ("16", "mono"),
        ("", "mono"),
        ("PCM16", "stereo"),
        ("pcm16", "surround"),
    ] {
        assert!(
            acoustic_core::rir_wav(format, channels).is_err(),
            "{format}/{channels}"
        );
    }
    for format in ["float32", "pcm24", "pcm16"] {
        for channels in ["mono", "stereo", "binaural"] {
            assert!(acoustic_core::rir_wav(format, channels).unwrap().len() > 1000);
        }
    }
}
