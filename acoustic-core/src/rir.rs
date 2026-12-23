//! Hybrid room impulse response (RIR) synthesis, in pressure relative to the
//! source at 1 m in the free field:
//!
//! * direct sound and image-source reflections, with per-band amplitudes,
//! * a late tail of noise whose level in every band follows the energy the ray
//!   tracer finds in the room for reflections beyond the image-source order,
//! * a 2-D FDTD recording for the modal structure below the crossover, joined
//!   by a 4th-order Linkwitz-Riley crossover.
//!
//! Produces mono, stereo and a simplified binaural (spherical-head ITD, level
//! difference) pair. The listener faces +x; +y is on their left.

use std::f64::consts::PI;

use crate::filters::{lr4_highpass_apply, lr4_lowpass_apply, octave_band_apply};
use crate::geom::{directivity_gain, Vec3};
use crate::image_source::EarlyReflection;
use crate::metrics::band_rt60_from_histogram;
use crate::prng::Rng;
use crate::ray_tracer::RayTraceResult;
use crate::room::RoomGeometry;

pub const SPEED_OF_SOUND: f64 = 343.0;

/// RIR synthesis options.
#[derive(Clone, Debug)]
pub struct RirOptions {
    pub sample_rate: f64,
    pub decay_length: f64,
    pub crossover_freq: f64,
    pub seed: u64,
    pub normalize: bool,
    /// Source direction for the binaural pair in degrees, clockwise from the
    /// front. `None` takes it from the source and listener positions.
    pub source_azimuth_deg: Option<f64>,
    /// Source directivity pattern; the source faces +x.
    pub directivity: String,
    /// Air absorption per band (dB/m).
    pub air_db_per_m: [f64; 7],
    /// Is there a clear line from source to listener?
    pub direct_visible: bool,
}

impl Default for RirOptions {
    fn default() -> Self {
        RirOptions {
            sample_rate: 48000.0,
            decay_length: 3.0,
            crossover_freq: 300.0,
            seed: 0xc0ffee,
            normalize: true,
            source_azimuth_deg: None,
            directivity: "omnidirectional".into(),
            air_db_per_m: [0.0; 7],
            direct_visible: true,
        }
    }
}

/// Synthesized multi-channel RIR.
#[derive(Clone, Debug)]
pub struct RirBuffers {
    pub sample_rate: f64,
    pub length: usize,
    /// Factor the samples were multiplied by for the 0.98 peak; divide by it
    /// to get pressure relative to the source at 1 m.
    pub gain: f64,
    pub mono: Vec<f32>,
    pub stereo_l: Vec<f32>,
    pub stereo_r: Vec<f32>,
    pub binaural_l: Vec<f32>,
    pub binaural_r: Vec<f32>,
}

/// Equal-power stereo pan gains `(left, right)` from a unit arrival
/// direction. Only the sideways part counts, so a source behind the listener
/// sounds like its mirror image in front.
fn pan_gains(dir: Vec3) -> (f64, f64) {
    let lateral = (-dir.y).clamp(-1.0, 1.0).asin(); // positive = right
    let phi = (lateral + PI / 2.0) * 0.5;
    (phi.cos(), phi.sin())
}

/// Spherical-head binaural parameters: `(delay_l, delay_r, gain_l, gain_r)`
/// (delays in samples) for a source `az_deg` clockwise from the front.
/// Woodworth's delay `a/c (theta + sin theta)` with the lateral angle, so the
/// back mirrors the front.
fn binaural_params(az_deg: f64, sr: f64) -> (f64, f64, f64, f64) {
    let az = az_deg.to_radians().sin().clamp(-1.0, 1.0).asin();
    let head_r = 0.0875; // m
    let itd = head_r / SPEED_OF_SOUND * (az + az.sin()); // s
    let g_contra = 0.5 + 0.5 * az.cos();
    if az >= 0.0 {
        // Source to the right: right ear ipsilateral.
        (itd * sr, 0.0, g_contra, 1.0)
    } else {
        (0.0, -itd * sr, 1.0, g_contra)
    }
}

/// Linear-interpolation fractional delay: `out[k] = buf[k − delay]`, so with
/// `delay = i0 + frac` it blends `buf[k − i0]` and the *earlier* sample
/// `buf[k − i0 − 1]`.
fn apply_delay(buf: &[f64], delay_samples: f64) -> Vec<f64> {
    let n = buf.len();
    let i0 = delay_samples.floor() as isize;
    let frac = delay_samples - i0 as f64;
    let at = |idx: isize| {
        if idx >= 0 && (idx as usize) < n {
            buf[idx as usize]
        } else {
            0.0
        }
    };
    (0..n as isize)
        .map(|k| {
            let a = at(k - i0);
            let b = at(k - i0 - 1);
            a + (b - a) * frac
        })
        .collect()
}

/// Linear resampling.
fn resample_linear(src: &[f64], src_rate: f64, dst_rate: f64, dst_len: usize) -> Vec<f64> {
    let mut out = vec![0.0; dst_len];
    if src.is_empty() || src_rate <= 0.0 {
        return out;
    }
    let step = src_rate / dst_rate;
    for (i, o) in out.iter_mut().enumerate() {
        let pos = i as f64 * step;
        let i0 = pos.floor() as usize;
        let frac = pos - i0 as f64;
        let a = src.get(i0).copied().unwrap_or(0.0);
        let b = src.get(i0 + 1).copied().unwrap_or(a);
        *o = a + (b - a) * frac;
    }
    out
}

/// The late tail: noise whose expected power follows the energy that the ray
/// tracer finds in the room. A source of strength 1 (pressure at 1 m) fills a
/// room of volume `V` so that squared pressure arrives at `4 pi c / V` per
/// second times the share of its energy that is still in the room.
///
/// The ray tracer counts energy anywhere in the room. Near the source that
/// includes reflections of a high order before any sound can have reached the
/// listener, so the tail starts at sample `arrival`, that of the direct path.
#[allow(clippy::too_many_arguments)]
fn late_tail(
    trace: &RayTraceResult,
    band_rt: &[f64; 7],
    volume: f64,
    sr: f64,
    n: usize,
    arrival: usize,
    seed: u64,
) -> Vec<f64> {
    let mut rng = Rng::new(seed);
    let root3 = 3.0_f64.sqrt(); // unit variance from uniform noise
    let white: Vec<f64> = (0..n)
        .map(|_| (rng.next_f64() * 2.0 - 1.0) * root3)
        .collect();
    let per_sample = 4.0 * PI * SPEED_OF_SOUND / volume.max(1e-3) / sr;
    let bins = trace.late.len();
    let mut out = vec![0.0; n];
    for b in 0..7 {
        if bins == 0 || trace.late.iter().all(|e| e[b] <= 0.0) {
            continue;
        }
        let mut band = white.clone();
        octave_band_apply(&mut band, b, sr);
        // After the last traced bin the band goes on at its own decay rate.
        let k = (bins / 50).clamp(1, 16);
        let end = trace.late[bins - k..].iter().map(|e| e[b]).sum::<f64>() / k as f64;
        let end_pos = bins as f64 - k as f64 / 2.0 - 0.5;
        let decay = 13.815_510_558 * trace.bin_duration / band_rt[b]; // per bin; 0 if RT is infinite
        for (i, (o, w)) in out.iter_mut().zip(&band).enumerate().skip(arrival) {
            let pos = i as f64 / sr / trace.bin_duration - 0.5;
            let e = if pos >= end_pos {
                end * (-decay * (pos - end_pos)).exp()
            } else {
                let p = pos.max(0.0);
                let (i0, f) = (p as usize, p.fract());
                let (a, z) = (trace.late[i0][b], trace.late[(i0 + 1).min(bins - 1)][b]);
                a + (z - a) * f
            };
            *o += w * (per_sample * e).sqrt();
        }
    }
    out
}

/// Condition the FDTD probe recording for the crossover.
///
/// The grid's point source is added inside the leapfrog update, so it acts as
/// a volume-acceleration kick: in a closed room the uniform (0 Hz) mode then
/// ramps up for the whole recording. Raw, that ramp carried more energy than
/// the direct sound and reflections together and ended in a hard cut at
/// `modal_duration`. The grid also smears a sharp wavefront over a few cells,
/// partly ahead of `distance / c`. So the recording is
/// 0. aligned: delayed by the extra length of the direct path that comes from
///    the height difference the 2-D grid does not know, with the smear ahead of
///    the front summed onto the arrival sample `arrival` (this keeps its
///    low-frequency content; the crossover then rounds it off causally),
/// 1. high-passed at 20 Hz (LR4: four zeros at DC remove the ramp),
/// 2. given the room's low-band decay: the 2-D grid is rigid, so on its own it
///    rings for ever; it supplies the modal structure, the ray-traced
///    125/250 Hz RT60 supplies the decay rate,
/// 3. faded out over its last quarter with a raised cosine (no click), and
/// 4. scaled so its energy below the crossover equals that of the geometric
///    (image-source + tail) response below the crossover over the same
///    window, which the crossover then replaces with the wave-based band.
///
/// Returns the conditioned band and the complementary fade-in weight with
/// which the geometric response takes over the low band after the
/// recording ends (so the low end still decays at the room's RT60).
#[allow(clippy::too_many_arguments)]
fn modal_low_band(
    fdtd_low: &[f64],
    fdtd_dt: f64,
    early: &[f64],
    late: &[f64],
    crossover: f64,
    rt_low: f64,
    sr: f64,
    n: usize,
    arrival: usize,
    delay: usize,
) -> (Vec<f64>, Vec<f64>) {
    let src_rate = 1.0 / fdtd_dt.max(1e-9);
    let len = ((fdtd_low.len() as f64 / src_rate * sr).round() as usize + delay).min(n);
    if fdtd_low.is_empty() || len < arrival + 2 {
        return (vec![0.0; n], vec![1.0; n]);
    }
    let mut modal = vec![0.0; delay];
    modal.extend(resample_linear(fdtd_low, src_rate, sr, len - delay));
    modal.resize(n, 0.0);
    let ahead: f64 = modal[..arrival].iter().sum();
    modal[..arrival].fill(0.0);
    modal[arrival] += ahead;
    lr4_highpass_apply(&mut modal, 20.0, sr);
    let decay = 6.9078 / rt_low.max(0.05); // ln(1000): amplitude down 60 dB per RT60
    for (i, v) in modal[..len].iter_mut().enumerate() {
        *v *= (-decay * i as f64 / sr).exp();
    }
    let fade = ((len - arrival) / 4).max(1);
    let mut takeover = vec![0.0; n];
    for (k, v) in modal[len - fade..len].iter_mut().enumerate() {
        let x = (k as f64 + 0.5) / fade as f64;
        let w = 0.5 * (1.0 + (std::f64::consts::PI * x).cos());
        *v *= w;
        takeover[len - fade + k] = (1.0 - w * w).sqrt();
    }
    for t in takeover[len..].iter_mut() {
        *t = 1.0;
    }
    for v in modal[len..].iter_mut() {
        *v = 0.0;
    }
    // Compare like with like: low-band energy over the recording window only.
    let low_energy = |sig: &[f64]| -> f64 {
        let mut s = sig[..len].to_vec();
        lr4_lowpass_apply(&mut s, crossover, sr);
        s.iter().map(|v| v * v).sum()
    };
    let geo: Vec<f64> = early.iter().zip(late).map(|(a, b)| a + b).collect();
    let target = low_energy(&geo);
    let have = low_energy(&modal);
    let k = if have > 1e-30 && target.is_finite() {
        (target / have).sqrt()
    } else {
        0.0
    };
    for v in modal.iter_mut() {
        *v *= k;
    }
    (modal, takeover)
}

/// Synthesize the RIR from the three hybrid components.
///
/// * `early`: exact specular arrivals from the image-source solver.
/// * `trace`: ray-traced energy decay (late field).
/// * `fdtd_low`: recorded low-frequency pressure at the listener (one sample
///   per FDTD step, at rate `1/fdtd_dt`); empty = no wave-based band.
#[allow(clippy::too_many_arguments)]
pub fn synthesize_rir(
    room: &RoomGeometry,
    source: Vec3,
    listener: Vec3,
    early: &[EarlyReflection],
    trace: &RayTraceResult,
    fdtd_low: &[f64],
    fdtd_dt: f64,
    opts: &RirOptions,
) -> RirBuffers {
    let sr = opts.sample_rate;
    let n = ((sr * opts.decay_length).round() as usize).max(1);

    // --- Direct sound + reflections: one impulse train per octave band ---
    let to_source = source.sub(listener);
    let arrival = (to_source.len() / SPEED_OF_SOUND * sr).round() as usize;
    let mut arrivals: Vec<(f64, [f64; 7], Vec3)> = Vec::with_capacity(early.len() + 1);
    if opts.direct_visible {
        let r = to_source.len();
        let gain = directivity_gain(
            &opts.directivity,
            to_source.neg().normalized(),
            Vec3::new(1.0, 0.0, 0.0),
        );
        // Closer than 10 cm the 1/r law is not followed any further.
        let mut amp = [gain / r.max(0.1); 7];
        for (a, db) in amp.iter_mut().zip(&opts.air_db_per_m) {
            *a *= 10.0_f64.powf(-db * r / 20.0);
        }
        arrivals.push((r / SPEED_OF_SOUND, amp, to_source.normalized()));
    }
    arrivals.extend(early.iter().map(|e| (e.time, e.amplitude, e.direction)));

    let mut early_mono = vec![0.0; n];
    let mut early_l = vec![0.0; n];
    let mut early_r = vec![0.0; n];
    for b in 0..7 {
        let mut trains = [vec![0.0; n], vec![0.0; n], vec![0.0; n]];
        for (time, amp, dir) in &arrivals {
            let at = (time * sr).round() as usize;
            if at < n {
                let (gl, gr) = pan_gains(*dir);
                for (t, g) in trains.iter_mut().zip([1.0, gl, gr]) {
                    t[at] += amp[b] * g;
                }
            }
        }
        for (t, out) in trains
            .iter_mut()
            .zip([&mut early_mono, &mut early_l, &mut early_r])
        {
            octave_band_apply(t, b, sr);
            out.iter_mut().zip(t.iter()).for_each(|(o, v)| *o += v);
        }
    }

    // --- Late tail (decorrelated stereo noise, per-band level and decay) ---
    let band_rt = band_rt60_from_histogram(&trace.histogram, trace.bin_duration);
    let volume = room.volume();
    let late_a = late_tail(trace, &band_rt, volume, sr, n, arrival, opts.seed);
    let late_b = late_tail(
        trace,
        &band_rt,
        volume,
        sr,
        n,
        arrival,
        opts.seed ^ 0xbf58_476d,
    );

    // --- Modal (FDTD) low band ---
    let rt_low = {
        let rts: Vec<f64> = band_rt[..2]
            .iter()
            .copied()
            .filter(|r| r.is_finite())
            .collect();
        if rts.is_empty() {
            f64::INFINITY
        } else {
            rts.iter().sum::<f64>() / rts.len() as f64
        }
    };
    let on_grid = (to_source.x.hypot(to_source.y) / SPEED_OF_SOUND * sr).round() as usize;
    let (modal, takeover) = modal_low_band(
        fdtd_low,
        fdtd_dt,
        &early_mono,
        &late_a,
        opts.crossover_freq,
        rt_low,
        sr,
        n,
        arrival,
        arrival - on_grid.min(arrival),
    );

    // --- Crossover combine ---
    // The tail and the modal band reach the listener from all sides: each of
    // two channels gets half their energy, as the equal-power pan does.
    let combine = |early: &[f64], late: &[f64], diffuse: f64| -> Vec<f64> {
        let mut high: Vec<f64> = early
            .iter()
            .zip(late)
            .map(|(e, l)| e + l * diffuse)
            .collect();
        // Wave-based band first, then the geometric response's low end.
        let mut low: Vec<f64> = (0..n)
            .map(|i| modal[i] * diffuse + high[i] * takeover[i])
            .collect();
        lr4_highpass_apply(&mut high, opts.crossover_freq, sr);
        lr4_lowpass_apply(&mut low, opts.crossover_freq, sr);
        high.iter().zip(&low).map(|(h, l)| h + l).collect()
    };
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let mono = combine(&early_mono, &late_a, 1.0);
    let stereo_l = combine(&early_l, &late_a, half);
    let stereo_r = combine(&early_r, &late_b, half);

    // --- Binaural (spherical-head ITD/ILD applied to mono) ---
    let azimuth = opts
        .source_azimuth_deg
        .unwrap_or_else(|| (-to_source.y).atan2(to_source.x).to_degrees());
    let (dl_s, dr_s, gl, gr) = binaural_params(azimuth, sr);
    let mut bin_l = apply_delay(&mono, dl_s);
    let mut bin_r = apply_delay(&mono, dr_s);
    for v in bin_l.iter_mut() {
        *v *= gl;
    }
    for v in bin_r.iter_mut() {
        *v *= gr;
    }

    // --- Normalize ---
    let mut mono = mono;
    let mut sl = stereo_l;
    let mut sr_b = stereo_r;
    let mut bl = bin_l;
    let mut br = bin_r;
    let mut gain = 1.0;
    if opts.normalize {
        let peak = mono
            .iter()
            .chain(sl.iter())
            .chain(sr_b.iter())
            .chain(bl.iter())
            .chain(br.iter())
            .fold(0.0_f64, |a, &v| a.max(v.abs()));
        // Silence stays silence.
        let k = if peak > 1e-9 { 0.98 / peak } else { 1.0 };
        gain = k;
        for buf in [&mut mono, &mut sl, &mut sr_b, &mut bl, &mut br] {
            for v in buf.iter_mut() {
                *v *= k;
            }
        }
    }

    RirBuffers {
        sample_rate: sr,
        length: n,
        gain,
        mono: mono.iter().map(|&v| v as f32).collect(),
        stereo_l: sl.iter().map(|&v| v as f32).collect(),
        stereo_r: sr_b.iter().map(|&v| v as f32).collect(),
        binaural_l: bl.iter().map(|&v| v as f32).collect(),
        binaural_r: br.iter().map(|&v| v as f32).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pan_gains_center_and_sides() {
        let (l, r) = pan_gains(Vec3::new(1.0, 0.0, 0.0));
        assert!((l - r).abs() < 1e-9); // front = center
                                       // Facing +x with z up, -y is on the right and +y on the left.
        let (l, r) = pan_gains(Vec3::new(0.0, -1.0, 0.0));
        assert!(l < 0.01 && r > 0.99); // right
        let (l, r) = pan_gains(Vec3::new(-1.0, 0.0, 0.0));
        assert!((l - r).abs() < 1e-9 && l > 0.7); // behind = center, in phase
    }

    #[test]
    fn delay_is_lossless_shift() {
        let sig = vec![1.0, 2.0, 3.0, 4.0, 5.0];
        let d = apply_delay(&sig, 1.0);
        assert!((d[1] - 1.0).abs() < 1e-12);
        assert!((d[4] - 4.0).abs() < 1e-12);
    }

    #[test]
    fn fractional_delay_moves_later_not_earlier() {
        // A unit impulse at 10 delayed by 2.25 samples lands at 12.25: 0.75 at
        // index 12 and 0.25 at index 13, centroid 12.25.
        let mut sig = vec![0.0; 32];
        sig[10] = 1.0;
        let d = apply_delay(&sig, 2.25);
        assert!((d[12] - 0.75).abs() < 1e-12, "d[12] = {}", d[12]);
        assert!((d[13] - 0.25).abs() < 1e-12, "d[13] = {}", d[13]);
        assert!(d[11].abs() < 1e-12, "d[11] = {}", d[11]);
        let centroid: f64 =
            d.iter().enumerate().map(|(i, v)| i as f64 * v).sum::<f64>() / d.iter().sum::<f64>();
        assert!((centroid - 12.25).abs() < 1e-12, "centroid {centroid}");
    }

    #[test]
    fn resample_preserves_dc() {
        let src = vec![1.0; 100];
        let out = resample_linear(&src, 100.0, 200.0, 200);
        assert!(out.iter().all(|&v| (v - 1.0).abs() < 1e-12));
    }

    #[test]
    fn binaural_places_right_source_right() {
        let (dl, dr, gl, gr) = binaural_params(90.0, 48000.0);
        assert!(dl > dr); // right source → left ear delayed
        assert!(gl < gr); // left (contralateral) ear attenuated
    }
}
