//! Image-source early-reflection solver (exact specular reflections up to a
//! configurable order, with occlusion checks).

use crate::geom::{Ray, Surface, Vec3};
use crate::material::Material;
use crate::room::RoomGeometry;

/// One early specular reflection arrival.
#[derive(Clone, Debug)]
pub struct EarlyReflection {
    /// Arrival time (s).
    pub time: f64,
    /// Total path length (m).
    pub distance: f64,
    /// Unit arrival direction at the listener (from listener toward the
    /// apparent image source).
    pub direction: Vec3,
    /// Per-band pressure amplitude (already includes distance attenuation and
    /// reflection coefficients).
    pub amplitude: [f64; 7],
    /// Reflection order.
    pub order: u32,
    /// The reflecting surface indices (for visualization).
    pub surface_path: Vec<usize>,
    /// The bounce points `r₁ … r_k` (for visualization).
    pub reflection_points: Vec<Vec3>,
}

/// Reflect a point across a surface's plane.
fn reflect_point(p: Vec3, surf: &Surface) -> Vec3 {
    let d = p.sub(surf.vertices[0]).dot(surf.normal);
    p.sub(surf.normal.scale(2.0 * d))
}

/// Is the open segment `a → b` blocked by any surface (other than those whose
/// indices are in `skip`)?
fn occluded(a: Vec3, b: Vec3, surfaces: &[Surface], skip: &[usize]) -> bool {
    let dir = b.sub(a);
    let len = dir.len();
    if len <= 1e-9 {
        return false;
    }
    let ray = Ray {
        origin: a,
        dir: dir.scale(1.0 / len),
    };
    for (i, s) in surfaces.iter().enumerate() {
        if skip.contains(&i) {
            continue;
        }
        if let Some(h) = s.intersect(&ray, true) {
            if h.t < len - 1e-6 {
                return true;
            }
        }
    }
    false
}

/// Compute early reflections between `source` and `listener` up to `max_order`
/// (≥ 1). Returns arrivals sorted by time.
pub fn early_reflections(
    room: &RoomGeometry,
    source: Vec3,
    listener: Vec3,
    materials: &[Material],
    max_order: u32,
    speed_of_sound: f64,
    directivity: &str,
    air_db_per_m: &[f64; 7],
) -> Vec<EarlyReflection> {
    let surfaces = &room.surfaces;
    let mut out: Vec<EarlyReflection> = Vec::new();

    // Enumerate all non-repeating surface sequences of length 1..=max_order.
    fn recurse(
        room: &RoomGeometry,
        source: Vec3,
        listener: Vec3,
        materials: &[Material],
        order: u32,
        max_order: u32,
        path: &mut Vec<usize>,
        out: &mut Vec<EarlyReflection>,
        speed: f64,
        directivity: &str,
        air: &[f64; 7],
    ) {
        let surfaces = &room.surfaces;
        // Build the image chain. Each surface can only mirror an image that
        // lies in front of it; otherwise no longer path can start this way.
        let mut img = source;
        let mut images: Vec<Vec3> = Vec::with_capacity(path.len());
        for &si in path.iter() {
            let s = &surfaces[si];
            if img.sub(s.vertices[0]).dot(s.normal) <= 1e-9 {
                return;
            }
            img = reflect_point(img, s);
            images.push(img);
        }
        // This path may be blocked while a longer one through the same images
        // is not, so always go on to the next order.
        if order < max_order {
            for next in 0..surfaces.len() {
                if path.last() != Some(&next) {
                    path.push(next);
                    recurse(
                        room,
                        source,
                        listener,
                        materials,
                        order + 1,
                        max_order,
                        path,
                        out,
                        speed,
                        directivity,
                        air,
                    );
                    path.pop();
                }
            }
        }
        // Unwind from the listener, moved by about a micrometre: a path that
        // meets an edge exactly would otherwise be lost, or found once for
        // each order of its walls. Distances use the true position.
        let aim = listener.add(Vec3::new(1.37e-6, 0.71e-6, 1.13e-6));
        let mut target = aim;
        let mut reflection_points: Vec<Vec3> = Vec::with_capacity(path.len());
        let mut valid = true;
        for j in (0..path.len()).rev() {
            let si = path[j];
            let ray = Ray {
                origin: images[j],
                dir: target.sub(images[j]),
            };
            match surfaces[si].intersect(&ray, true) {
                // The bounce lies between the image and the target (t < 1).
                Some(h) if h.t < 1.0 => {
                    reflection_points.push(h.point);
                    target = h.point;
                }
                _ => {
                    valid = false;
                    break;
                }
            }
        }
        if !valid {
            return;
        }
        // Full path: source → r1 → r2 → … → rk → listener (r_k is first pushed).
        reflection_points.reverse(); // now r1, r2, ..., rk
                                     // Occlusion: each leg must be unobstructed.
        let mut prev = source;
        for (idx, &rp) in reflection_points.iter().enumerate() {
            if occluded(prev, rp, surfaces, &path[idx.saturating_sub(1)..=idx]) {
                return;
            }
            prev = rp;
        }
        if occluded(prev, aim, surfaces, &path[path.len() - 1..]) {
            return;
        }
        let total_distance = images[images.len() - 1].sub(listener).len();
        if total_distance <= 1e-9 {
            return;
        }

        // Per-band amplitude: distance and air attenuation × the
        // square root of the energy each bounce leaves in the room,
        // weighted by the source directivity on the outgoing first leg.
        let mut amp = [1.0 / total_distance; 7];
        for &si in path.iter() {
            let m = materials
                .get(surfaces[si].material)
                .cloned()
                .unwrap_or_default();
            for (b, a) in amp.iter_mut().enumerate() {
                *a *= m.reflected_energy(b).sqrt();
            }
        }
        let first_leg_dir = reflection_points[0].sub(source).normalized();
        let dg =
            crate::geom::directivity_gain(directivity, first_leg_dir, Vec3::new(1.0, 0.0, 0.0));
        for (a, db) in amp.iter_mut().zip(air) {
            *a *= dg * 10.0_f64.powf(-db * total_distance / 20.0);
        }
        let dir = images[images.len() - 1].sub(listener).normalized();
        out.push(EarlyReflection {
            time: total_distance / speed,
            distance: total_distance,
            direction: dir,
            amplitude: amp,
            order,
            surface_path: path.clone(),
            reflection_points: reflection_points.clone(),
        });
    }

    let mut path = Vec::new();
    for first in 0..surfaces.len() {
        path.push(first);
        recurse(
            room,
            source,
            listener,
            materials,
            1,
            max_order,
            &mut path,
            &mut out,
            speed_of_sound,
            directivity,
            air_db_per_m,
        );
        path.pop();
    }

    out.sort_by(|a, b| {
        a.time
            .partial_cmp(&b.time)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// Is there an unobstructed straight line between the two points?
pub fn line_of_sight(room: &RoomGeometry, a: Vec3, b: Vec3) -> bool {
    !occluded(a, b, &room.surfaces, &[])
}
