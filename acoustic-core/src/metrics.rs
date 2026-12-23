//! Acoustic metrics: reverberation time (RT60 via T20/T30), Early Decay Time
//! (EDT), clarity (C50/C80), Initial Time Delay Gap (ITDG), and per-band decay
//! rates derived from a ray-tracing energy histogram.

/// Linear regression `y = a + b·x`; returns `(slope b, intercept a)`.
pub fn linear_regression(x: &[f64], y: &[f64]) -> (f64, f64) {
    let n = x.len().min(y.len());
    if n < 2 {
        return (0.0, 0.0);
    }
    let sx: f64 = x.iter().sum();
    let sy: f64 = y.iter().sum();
    let sxx: f64 = x.iter().map(|v| v * v).sum();
    let sxy: f64 = x.iter().zip(y.iter()).map(|(a, b)| a * b).sum();
    let denom = n as f64 * sxx - sx * sx;
    if denom.abs() < 1e-12 {
        return (0.0, 0.0);
    }
    let slope = (n as f64 * sxy - sx * sy) / denom;
    let intercept = (sy - slope * sx) / n as f64;
    (slope, intercept)
}

/// Schroeder backward-integrated energy decay curve in dB (0 dB at the peak).
pub fn schroeder_edc_db(h: &[f64]) -> Vec<f64> {
    let n = h.len();
    let mut edc = vec![0.0_f64; n];
    let mut acc = 0.0_f64;
    for i in (0..n).rev() {
        acc += h[i] * h[i];
        edc[i] = acc;
    }
    let peak = edc.first().copied().unwrap_or(1.0).max(1e-20);
    edc.iter()
        .map(|&e| 10.0 * (e / peak).max(1e-12).log10())
        .collect()
}

/// RT60 from an energy decay curve using the `-5 … -35 dB` (T30) and
/// `-5 … -25 dB` (T20) segments, plus EDT from `0 … -10 dB`.
/// Returns `(rt60_t30, rt60_t20, edt)` in seconds (or `∞` if the decay is too
/// short to measure).
pub fn rt60_t20_t30_edt(edc_db: &[f64], sample_rate: f64) -> (f64, f64, f64) {
    let n = edc_db.len();
    let to_t = |idx: usize| idx as f64 / sample_rate;

    let first_below = |db: f64| -> Option<usize> { edc_db.iter().position(|&v| v <= db) };

    let fit_segment = |lo: f64, hi: f64| -> Option<f64> {
        let start = first_below(lo)?;
        let end = first_below(hi)?;
        if end <= start {
            return None;
        }
        let xs: Vec<f64> = (start..=end).map(to_t).collect();
        let ys: Vec<f64> = (start..=end).map(|i| edc_db[i]).collect();
        let (slope, _) = linear_regression(&xs, &ys);
        if slope >= 0.0 {
            None
        } else {
            Some(-60.0 / slope)
        }
    };

    // EDT: 0 … -10 dB → extrapolate to 60 dB (×6).
    let edt = {
        let start = first_below(0.0).unwrap_or(0);
        let end = first_below(-10.0);
        match end {
            Some(e) if e > start => {
                let xs: Vec<f64> = (start..=e).map(to_t).collect();
                let ys: Vec<f64> = (start..=e).map(|i| edc_db[i]).collect();
                let (slope, _) = linear_regression(&xs, &ys);
                if slope < 0.0 {
                    -60.0 / slope
                } else {
                    f64::INFINITY
                }
            }
            _ => f64::INFINITY,
        }
    };

    let t20 = fit_segment(-5.0, -25.0).unwrap_or(f64::INFINITY);
    let t30 = fit_segment(-5.0, -35.0).unwrap_or(f64::INFINITY);
    let _ = n;
    (t30, t20, edt)
}

/// Index of the direct-sound arrival: the first sample whose energy is within
/// 20 dB of the impulse response's peak (ISO 3382-1, Annex A). Returns `0` for
/// an empty or all-zero response.
pub fn direct_sound_onset(h: &[f64]) -> usize {
    let peak = h.iter().fold(0.0_f64, |m, v| m.max(v * v));
    if peak <= 0.0 || !peak.is_finite() {
        return 0;
    }
    let threshold = peak * 0.01;
    h.iter().position(|v| v * v >= threshold).unwrap_or(0)
}

/// Clarity indices C50 and C80 (dB) from an impulse response. The early/late
/// split is measured from the direct-sound arrival ([`direct_sound_onset`]),
/// as ISO 3382-1 defines it, so the source–listener propagation delay does not
/// eat into the 50/80 ms early window. Responses shorter than the window are
/// handled (all energy is early).
pub fn clarity(h: &[f64], sample_rate: f64) -> (f64, f64) {
    let h = &h[direct_sound_onset(h)..];
    let energy = |t0: usize, t1: usize| -> f64 {
        let t1 = t1.min(h.len());
        let t0 = t0.min(t1);
        h[t0..t1].iter().map(|v| v * v).sum()
    };
    let tail = truncated_tail(h, sample_rate);
    let index = |window_s: f64| -> f64 {
        let split = (window_s * sample_rate).round() as usize;
        let early = energy(0, split);
        let late = energy(split, h.len()) + tail;
        if early <= 0.0 {
            f64::NEG_INFINITY
        } else if late <= 0.0 {
            f64::INFINITY
        } else {
            10.0 * (early / late).log10()
        }
    };
    (index(0.050), index(0.080))
}

/// Energy that a decaying record would still have received after it ends,
/// from an exponential fit to its last third (ISO 3382-1, 5.3.3: without this
/// correction a cut-off response always looks like a short reverberation).
/// `level[i]` is the energy in block `i`. Returns 0 when nothing is decaying.
fn tail_after(level: &[f64]) -> f64 {
    let peak = level.iter().fold(0.0_f64, |m, &v| m.max(v));
    let from = level.len() - level.len() / 3;
    let (xs, ys): (Vec<f64>, Vec<f64>) = level
        .iter()
        .enumerate()
        .skip(from)
        .filter(|(_, &e)| e > peak * 1e-12)
        .map(|(i, &e)| (i as f64, e.ln()))
        .unzip();
    if xs.len() < 4 {
        return 0.0;
    }
    let (slope, at0) = linear_regression(&xs, &ys);
    if slope >= -1e-9 {
        return 0.0;
    }
    // Sum of exp(at0 + slope i) for i = len, len + 1, ...
    (at0 + slope * level.len() as f64).exp() / (1.0 - slope.exp())
}

/// [`tail_after`] for the squared samples of an impulse response.
fn truncated_tail(h: &[f64], sample_rate: f64) -> f64 {
    let block = ((0.01 * sample_rate) as usize).max(1);
    let level: Vec<f64> = h
        .chunks_exact(block)
        .map(|c| c.iter().map(|v| v * v).sum())
        .collect();
    tail_after(&level)
}

/// `(rt60_t30, rt60_t20, edt)` of an impulse response, with the Schroeder
/// curve integrated from the direct-sound arrival so that the propagation
/// pre-delay (a flat 0 dB stretch of the curve) does not inflate the EDT fit.
/// A value is infinite when the response ends before its decay range does.
pub fn decay_times(h: &[f64], sample_rate: f64) -> (f64, f64, f64) {
    let h = &h[direct_sound_onset(h)..];
    let energy: Vec<f64> = h.iter().map(|v| v * v).collect();
    let edc = energy_decay_db(&energy, truncated_tail(h, sample_rate));
    rt60_t20_t30_edt(&edc, sample_rate)
}

/// Backward-integrated decay curve in dB of `energy`, plus the energy `tail`
/// that arrives after its end.
fn energy_decay_db(energy: &[f64], tail: f64) -> Vec<f64> {
    let mut acc = tail;
    let mut edc: Vec<f64> = energy
        .iter()
        .rev()
        .map(|e| {
            acc += e;
            acc
        })
        .collect();
    edc.reverse();
    let peak = edc.first().copied().unwrap_or(1.0).max(1e-20);
    edc.iter()
        .map(|&e| 10.0 * (e / peak).max(1e-12).log10())
        .collect()
}

/// Per-band RT60 from the energy decay of a ray trace. The fit covers
/// -5 .. -35 dB; if the rays were followed for less than that, it covers what
/// there is below -5 dB, and below 10 dB of range the whole curve. Infinite
/// when the energy does not decay or there is none.
pub fn band_rt60_from_histogram(hist: &[[f64; 7]], bin_duration: f64) -> [f64; 7] {
    let mut out = [f64::INFINITY; 7];
    for (b, rt) in out.iter_mut().enumerate() {
        let energy: Vec<f64> = hist.iter().map(|bin| bin[b]).collect();
        if energy.iter().sum::<f64>() <= 0.0 {
            continue;
        }
        let edc = energy_decay_db(&energy, tail_after(&energy));
        let first_below = |db: f64| edc.iter().position(|&v| v <= db);
        let last = edc.len() - 1;
        let (start, end) = match (first_below(-5.0), first_below(-35.0)) {
            (Some(s), Some(e)) => (s, e),
            (Some(s), None) if edc[last] < -15.0 => (s, last),
            _ => (0, last),
        };
        if end <= start {
            continue;
        }
        let xs: Vec<f64> = (start..=end).map(|i| i as f64 * bin_duration).collect();
        let (slope, _) = linear_regression(&xs, &edc[start..=end]);
        // Slower than 60 dB in 1000 s is no decay at all.
        if slope < -0.06 {
            *rt = -60.0 / slope;
        }
    }
    out
}

/// ITDG in seconds (0 when there is no measurable first reflection).
pub fn itdg(direct_time: f64, first_reflection_time: f64) -> f64 {
    (first_reflection_time - direct_time).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_regression_perfect_fit() {
        let x = [0.0, 1.0, 2.0, 3.0];
        let y = [1.0, 3.0, 5.0, 7.0]; // y = 1 + 2x
        let (s, i) = linear_regression(&x, &y);
        assert!((s - 2.0).abs() < 1e-12);
        assert!((i - 1.0).abs() < 1e-12);
    }

    #[test]
    fn exponential_decay_gives_rt60() {
        // Synthetic exponentially decaying noise, RT60 = 0.5 s.
        let sr = 48000.0;
        let rt60 = 0.5;
        let decay = 6.9078 / rt60;
        let n = (sr * 1.0) as usize;
        let h: Vec<f64> = (0..n)
            .map(|i| {
                let t = i as f64 / sr;
                (-decay * t).exp() * ((i as f64 * 0.7).sin() * 0.5 + 0.5)
            })
            .collect();
        let edc = schroeder_edc_db(&h);
        let (t30, _t20, _edt) = rt60_t20_t30_edt(&edc, sr);
        assert!(t30.is_finite());
        assert!((t30 - rt60).abs() < 0.08, "t30 = {t30}, expected ~{rt60}");
    }

    /// Exponentially decaying noise-like IR with `pre` zero samples before it.
    fn decaying_ir(sr: f64, rt60: f64, pre: usize) -> Vec<f64> {
        let decay = 6.9078 / rt60;
        let n = (sr * 1.0) as usize;
        let mut h = vec![0.0; pre];
        h.extend((0..n).map(|i| {
            let t = i as f64 / sr;
            (-decay * t).exp() * ((i as f64 * 0.7).sin() * 0.5 + 0.5)
        }));
        h
    }

    #[test]
    fn clarity_handles_responses_shorter_than_the_window() {
        // 10 ms at 48 kHz: shorter than both the 50 and 80 ms windows. This
        // used to panic with a slice index out of range.
        let h = vec![0.5_f64; 480];
        let (c50, c80) = clarity(&h, 48_000.0);
        assert!(
            c50 > 100.0 && c80 > 100.0,
            "all energy is early: {c50}, {c80}"
        );
        // An empty response does not panic either (no energy at all: -inf dB).
        let (e50, e80) = clarity(&[], 48_000.0);
        assert!(!e50.is_nan() && !e80.is_nan());
    }

    #[test]
    fn clarity_and_edt_are_measured_from_the_direct_sound() {
        // The same room response heard 10 m away (~29 ms of propagation
        // delay) must give the same C50/C80 and EDT as with no delay.
        let sr = 48_000.0;
        let near = decaying_ir(sr, 0.5, 0);
        let far = decaying_ir(sr, 0.5, (0.029 * sr) as usize);
        let (c50_near, c80_near) = clarity(&near, sr);
        let (c50_far, c80_far) = clarity(&far, sr);
        assert!(
            (c50_near - c50_far).abs() < 0.05,
            "C50 {c50_near} vs {c50_far}"
        );
        assert!(
            (c80_near - c80_far).abs() < 0.05,
            "C80 {c80_near} vs {c80_far}"
        );

        let (t30_near, _, edt_near) = decay_times(&near, sr);
        let (t30_far, _, edt_far) = decay_times(&far, sr);
        assert!(
            (edt_near - edt_far).abs() < 0.01,
            "EDT {edt_near} vs {edt_far}"
        );
        assert!(
            (t30_near - t30_far).abs() < 0.01,
            "T30 {t30_near} vs {t30_far}"
        );
        assert!(
            (edt_near - 0.5).abs() < 0.08,
            "EDT {edt_near}, expected ~0.5"
        );
    }

    #[test]
    fn direct_sound_onset_finds_first_arrival() {
        assert_eq!(direct_sound_onset(&[]), 0);
        assert_eq!(direct_sound_onset(&[0.0; 16]), 0);
        // Low-level noise (−40 dB) before the arrival is skipped.
        let mut h = vec![0.01; 100];
        h.push(1.0);
        h.extend(vec![0.3; 50]);
        assert_eq!(direct_sound_onset(&h), 100);
    }

    #[test]
    fn band_rt60_from_histogram_decays() {
        let n = 1000;
        let mut hist = vec![[0.0_f64; 7]; n];
        for b in 0..7 {
            let rt = 0.3 + b as f64 * 0.2;
            // The histogram stores *energy*, so a 60 dB energy decay over `rt`
            // seconds needs decay constant 60/10·ln(10) / rt ≈ 13.816 / rt.
            let decay = 13.8156 / rt;
            for (i, bin) in hist.iter_mut().enumerate() {
                bin[b] = (-decay * i as f64 * 0.002).exp();
            }
        }
        let rt = band_rt60_from_histogram(&hist, 0.002);
        for (b, &got) in rt.iter().enumerate().take(7) {
            let expect = 0.3 + b as f64 * 0.2;
            assert!((got - expect).abs() < 0.12, "band {b}: {got} vs {expect}");
        }
    }
}
