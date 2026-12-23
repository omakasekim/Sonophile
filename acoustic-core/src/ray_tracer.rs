//! Stochastic ray tracer with per-octave-band energy tracking, scattering,
//! transmission leakage and air absorption.

use crate::geom::{reflect, Ray, Surface, Vec3};
use crate::material::Material;
use crate::prng::{fibonacci_sphere, Rng};
use crate::room::{air_absorption_db_per_m, RoomGeometry};

/// Ray-tracing configuration.
#[derive(Clone, Debug)]
pub struct RayOptions {
    pub ray_count: usize,
    pub max_bounces: usize,
    pub max_time: f64,
    pub n_bins: usize,
    pub temp_c: f64,
    pub humidity: f64,
    pub seed: u64,
    /// Maximum number of ray polylines returned for visualization.
    pub max_viz_rays: usize,
    /// Source directivity pattern (omnidirectional | cardioid | supercardioid | cone).
    pub directivity: String,
    /// Reflections up to this order are left out of `late` because the
    /// image-source solver provides them.
    pub early_order: u32,
}

impl Default for RayOptions {
    fn default() -> Self {
        RayOptions {
            ray_count: 20_000,
            max_bounces: 40,
            max_time: 2.0,
            n_bins: 2048,
            temp_c: 20.0,
            humidity: 50.0,
            seed: 0x5eed_5eed,
            max_viz_rays: 400,
            directivity: "omnidirectional".into(),
            early_order: 3,
        }
    }
}

/// Result of a stochastic ray trace.
#[derive(Clone, Debug)]
pub struct RayTraceResult {
    /// Mean energy per ray still in the room during each bin, per band. An
    /// omnidirectional source starts at 1. Ends early if more than 0.5 % of
    /// the rays used up `max_bounces` before `max_time`: later bins would be
    /// too low.
    pub histogram: Vec<[f64; 7]>,
    /// The part of `histogram` that has been reflected more than
    /// `early_order` times.
    pub late: Vec<[f64; 7]>,
    pub bin_duration: f64,
    pub ray_count: usize,
    /// Ray polylines (origin followed by hit points) for the visualizer.
    pub ray_paths: Vec<Vec<Vec3>>,
}

fn nearest_hit(ray: &Ray, surfaces: &[Surface]) -> Option<(usize, crate::geom::Hit)> {
    let mut best: Option<(usize, crate::geom::Hit)> = None;
    for (i, s) in surfaces.iter().enumerate() {
        if let Some(h) = s.intersect(ray, false) {
            if best.is_none_or(|(_, b)| h.t < b.t) {
                best = Some((i, h));
            }
        }
    }
    best
}

/// `exp(-x)`; three terms of the series are exact to 2e-9 for the short steps
/// that make up nearly all of the work.
#[inline]
fn air_loss(x: f64) -> f64 {
    if x < 0.01 {
        1.0 - x * (1.0 - x * (0.5 - x / 6.0))
    } else {
        (-x).exp()
    }
}

/// Run the stochastic ray tracer.
pub fn trace_rays(
    room: &RoomGeometry,
    source: Vec3,
    materials: &[Material],
    opts: &RayOptions,
) -> RayTraceResult {
    let surfaces = &room.surfaces;
    let bin_duration = opts.max_time / opts.n_bins.max(1) as f64;
    let n_bins = opts.n_bins.max(1);
    let mut hist = vec![[0.0_f64; 7]; n_bins];
    let mut late = vec![[0.0_f64; 7]; n_bins];
    let mut cut_at: Vec<f64> = Vec::new();
    let mut ray_paths: Vec<Vec<Vec3>> = Vec::new();
    // Air absorption over one bin, in nepers of energy.
    let air_per_bin: [f64; 7] = std::array::from_fn(|b| {
        air_absorption_db_per_m(opts.temp_c, opts.humidity, b) * 343.0 * bin_duration
            / (10.0 * std::f64::consts::E.log10())
    });
    let default_material = Material::default();

    let mut rng = Rng::new(opts.seed);
    let base_dirs = fibonacci_sphere(opts.ray_count);

    for (_r, &base) in base_dirs.iter().enumerate().take(opts.ray_count) {
        // Stratified: jitter each Fibonacci direction slightly.
        let jitter = Vec3::new(
            rng.range(-0.02, 0.02),
            rng.range(-0.02, 0.02),
            rng.range(-0.02, 0.02),
        );
        let dir = base.add(jitter).normalized();

        // Source directivity weights the initial energy per ray.
        let forward = Vec3::new(1.0, 0.0, 0.0);
        let dg = crate::geom::directivity_gain(&opts.directivity, dir, forward);
        let mut energy = [dg * dg; 7]; // the pattern is a pressure gain
        let mut finished = false;
        let mut time = 0.0;
        let mut origin = source;
        let mut dir = dir;
        let mut path: Vec<Vec3> = vec![source];

        for bounce in 0..opts.max_bounces {
            if energy.iter().sum::<f64>() < 1e-7 || time >= opts.max_time {
                finished = true;
                break;
            }
            let ray = Ray { origin, dir };
            let hit = match nearest_hit(&ray, surfaces) {
                Some(h) => h,
                None => {
                    finished = true;
                    break;
                }
            };
            let (_si, h) = hit;
            let d = h.t;
            let start = time;
            time += d / 343.0; // speed of sound (metres/s)

            // Energy in the room over time: spread this leg over the bins it
            // passes through, losing energy to the air on the way.
            let end = time.min(opts.max_time);
            let mut t = start;
            let mut bin = (start / bin_duration) as usize;
            while t < end && bin < n_bins {
                let next = ((bin + 1) as f64 * bin_duration).min(end);
                let share = (next - t).max(0.0) / bin_duration;
                for b in 0..7 {
                    let x = air_per_bin[b] * share;
                    let half = air_loss(0.5 * x);
                    let e = energy[b] * half * share;
                    energy[b] *= half * half;
                    hist[bin][b] += e;
                    if bounce > opts.early_order as usize {
                        late[bin][b] += e;
                    }
                }
                t = next;
                bin += 1;
            }
            if time >= opts.max_time {
                finished = true;
                break;
            }

            // Path recording (for visualization).
            path.push(h.point);

            let m = materials.get(h.material).unwrap_or(&default_material);
            // Surface absorption + transmission leakage.
            for (b, e) in energy.iter_mut().enumerate() {
                *e *= m.reflected_energy(b);
            }
            // Scattering: blend specular ↔ Lambertian.
            let mean_s = m.mean_scattering();
            let new_dir = if rng.next_f64() < mean_s {
                rng.cosine_hemisphere(h.normal)
            } else {
                reflect(dir, h.normal)
            };
            origin = h.point.add(h.normal.scale(1e-4)); // nudge off the surface
            dir = new_dir.normalized();
        }

        if !finished {
            cut_at.push(time);
        }
        if ray_paths.len() < opts.max_viz_rays {
            ray_paths.push(path);
        }
    }

    // Drop the bins that are missing rays because of the bounce limit.
    cut_at.sort_by(f64::total_cmp);
    if let Some(t) = cut_at.get(opts.ray_count / 200) {
        let valid = ((t / bin_duration) as usize).clamp(1, n_bins);
        hist.truncate(valid);
        late.truncate(valid);
    }

    // Normalise by ray count.
    let n = opts.ray_count.max(1) as f64;
    for bin in hist.iter_mut().chain(late.iter_mut()) {
        for v in bin.iter_mut() {
            *v /= n;
        }
    }

    RayTraceResult {
        histogram: hist,
        late,
        bin_duration,
        ray_count: opts.ray_count,
        ray_paths,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::RoomSpec;

    #[test]
    fn trace_produces_decaying_histogram() {
        let spec = RoomSpec::default();
        let room = RoomGeometry::build(&spec);
        let mats = vec![crate::material::preset("drywall"); 16];
        let opts = RayOptions {
            ray_count: 2000,
            max_bounces: 400,
            max_time: 1.0,
            n_bins: 100,
            ..Default::default()
        };
        let res = trace_rays(&room, Vec3::new(0.0, 0.0, 1.5), &mats, &opts);
        assert_eq!(res.histogram.len(), 100);
        // Energy should exist and be non-negative.
        assert!(res.histogram.iter().all(|b| b.iter().all(|&e| e >= 0.0)));
        // Early bins should generally have more energy than late bins.
        let early: f64 = res.histogram[..20].iter().map(|b| b[3]).sum();
        let late: f64 = res.histogram[80..].iter().map(|b| b[3]).sum();
        assert!(early > late);
    }

    #[test]
    fn histogram_decay_matches_eyring_in_a_uniform_shoebox() {
        // 5 x 4 x 2.7 m, every surface alpha = 0.2, half diffuse: the diffuse
        // field decays at Eyring's rate, RT = 0.161 V / (-S ln(1 - alpha)).
        let spec = RoomSpec::default();
        let room = RoomGeometry::build(&spec);
        let m = Material {
            name: "uniform".into(),
            absorption: [0.2; 7],
            scattering: [0.5; 7],
            transmission: [0.0; 7],
        };
        let mats = vec![m; 16];
        let opts = RayOptions {
            ray_count: 4000,
            max_bounces: 200,
            max_time: 1.5,
            n_bins: 750,
            ..Default::default()
        };
        let res = trace_rays(&room, Vec3::new(0.3, -0.2, 1.2), &mats, &opts);
        let rt = crate::metrics::band_rt60_from_histogram(&res.histogram, res.bin_duration);
        let (v, s) = (5.0 * 4.0 * 2.7, 2.0 * (5.0 * 4.0 + 5.0 * 2.7 + 4.0 * 2.7));
        let eyring = 0.161 * v / (-s * (1.0_f64 - 0.2).ln());
        assert!(
            (rt[0] - eyring).abs() < 0.15 * eyring,
            "125 Hz RT {} vs Eyring {eyring}",
            rt[0]
        );
    }
}
