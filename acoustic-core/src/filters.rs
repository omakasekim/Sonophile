//! Lightweight IIR filters (biquads) used by the RIR synthesiser: octave-band
//! band-passes for the late-reverb tail, and 4th-order Linkwitz–Riley crossover
//! filters for the low-frequency modal / high-frequency geometric blend.

/// Transposed direct-form-II biquad.
#[derive(Clone, Debug)]
pub struct Biquad {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    pub fn new(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Self {
        Biquad {
            b0,
            b1,
            b2,
            a1,
            a2,
            z1: 0.0,
            z2: 0.0,
        }
    }

    /// RBJ-cookbook coefficients.
    fn rbj(f: f64, sr: f64, q: f64, kind: &str) -> Self {
        let w0 = 2.0 * std::f64::consts::PI * (f.clamp(1.0, sr / 2.0 - 1.0)) / sr;
        let cw = w0.cos();
        let sw = w0.sin();
        let alpha = sw / (2.0 * q.max(1e-3));
        match kind {
            "lowpass" => {
                let b0 = (1.0 - cw) / 2.0;
                let b1 = 1.0 - cw;
                let b2 = (1.0 - cw) / 2.0;
                let a0 = 1.0 + alpha;
                Biquad::new(
                    b0 / a0,
                    b1 / a0,
                    b2 / a0,
                    -2.0 * cw / a0,
                    (1.0 - alpha) / a0,
                )
            }
            "highpass" => {
                let b0 = (1.0 + cw) / 2.0;
                let b1 = -(1.0 + cw);
                let b2 = (1.0 + cw) / 2.0;
                let a0 = 1.0 + alpha;
                Biquad::new(
                    b0 / a0,
                    b1 / a0,
                    b2 / a0,
                    -2.0 * cw / a0,
                    (1.0 - alpha) / a0,
                )
            }
            _ => {
                // bandpass (constant 0 dB peak gain)
                let b0 = alpha;
                let b1 = 0.0;
                let b2 = -alpha;
                let a0 = 1.0 + alpha;
                Biquad::new(
                    b0 / a0,
                    b1 / a0,
                    b2 / a0,
                    -2.0 * cw / a0,
                    (1.0 - alpha) / a0,
                )
            }
        }
    }

    pub fn lowpass(f: f64, sr: f64, q: f64) -> Self {
        Self::rbj(f, sr, q, "lowpass")
    }
    pub fn highpass(f: f64, sr: f64, q: f64) -> Self {
        Self::rbj(f, sr, q, "highpass")
    }
    pub fn bandpass(f: f64, sr: f64, q: f64) -> Self {
        Self::rbj(f, sr, q, "bandpass")
    }

    /// Second-order all-pass: the sum of the LR4 low-pass and high-pass at `f`.
    pub fn allpass(f: f64, sr: f64) -> Self {
        let lp = Self::rbj(f, sr, std::f64::consts::FRAC_1_SQRT_2, "lowpass");
        Biquad::new(lp.a2, lp.a1, 1.0, lp.a1, lp.a2)
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline]
    pub fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// 4th-order Linkwitz–Riley low-pass (two cascaded 2nd-order Butterworth).
pub fn lr4_lowpass_apply(buf: &mut [f64], fc: f64, sr: f64) {
    let mut f1 = Biquad::lowpass(fc, sr, std::f64::consts::FRAC_1_SQRT_2);
    let mut f2 = Biquad::lowpass(fc, sr, std::f64::consts::FRAC_1_SQRT_2);
    for s in buf.iter_mut() {
        *s = f2.process(f1.process(*s));
    }
}

/// 4th-order Linkwitz–Riley high-pass.
pub fn lr4_highpass_apply(buf: &mut [f64], fc: f64, sr: f64) {
    let mut f1 = Biquad::highpass(fc, sr, std::f64::consts::FRAC_1_SQRT_2);
    let mut f2 = Biquad::highpass(fc, sr, std::f64::consts::FRAC_1_SQRT_2);
    for s in buf.iter_mut() {
        *s = f2.process(f1.process(*s));
    }
}

/// Crossover frequencies between the seven octave bands: the band edges
/// `centre x sqrt(2)`.
fn band_edges(sr: f64) -> impl Iterator<Item = (usize, f64)> {
    crate::material::OCTAVE_BANDS_HZ[..6]
        .iter()
        .map(|c| c * std::f64::consts::SQRT_2)
        .enumerate()
        .filter(move |(_, f)| *f < 0.45 * sr)
}

/// Keep only octave band `band` of `buf`. The lowest band reaches down to DC
/// and the highest up to Nyquist, and the seven outputs add up to an all-pass
/// version of the input: equal band gains give an exactly flat response.
pub fn octave_band_apply(buf: &mut [f64], band: usize, sr: f64) {
    let mut top = 0;
    for (k, fc) in band_edges(sr) {
        top = k + 1;
        match k.cmp(&band) {
            std::cmp::Ordering::Less => lr4_highpass_apply(buf, fc, sr),
            std::cmp::Ordering::Equal => lr4_lowpass_apply(buf, fc, sr),
            std::cmp::Ordering::Greater => {
                // Phase of the crossovers this band does not pass through.
                let mut ap = Biquad::allpass(fc, sr);
                for s in buf.iter_mut() {
                    *s = ap.process(*s);
                }
            }
        }
    }
    if band > top {
        buf.fill(0.0); // the band lies above Nyquist
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowpass_attenuates_high_freq() {
        let sr = 48000.0;
        let mut dc = vec![1.0; 1000];
        lr4_lowpass_apply(&mut dc, 200.0, sr);
        // DC passes essentially unchanged.
        assert!((dc[999] - 1.0).abs() < 0.01);
        let mut hf = vec![0.0; 1000];
        for (i, s) in hf.iter_mut().enumerate() {
            *s = (2.0 * std::f64::consts::PI * 10000.0 * i as f64 / sr).sin();
        }
        lr4_lowpass_apply(&mut hf, 200.0, sr);
        let rms: f64 = (hf.iter().map(|&v| v * v).sum::<f64>() / 1000.0).sqrt();
        assert!(rms < 0.1, "high frequency leaked: {rms}");
    }

    #[test]
    fn octave_bands_add_up_to_a_flat_response_and_separate() {
        for sr in [48_000.0, 44_100.0, 8_000.0] {
            let n = 1 << 14;
            let mut sum = vec![0.0; n];
            for b in 0..7 {
                let mut x = vec![0.0; n];
                x[0] = 1.0;
                octave_band_apply(&mut x, b, sr);
                sum.iter_mut().zip(&x).for_each(|(s, v)| *s += v);
                // -4 dB at its own centre (two LR4 edges half an octave
                // away), below -20 dB two octaves lower.
                let gain = |f: f64| {
                    let w = 2.0 * std::f64::consts::PI * f / sr;
                    let (re, im) = x.iter().enumerate().fold((0.0, 0.0), |(re, im), (i, v)| {
                        (re + v * (w * i as f64).cos(), im + v * (w * i as f64).sin())
                    });
                    20.0 * f64::hypot(re, im).max(1e-9).log10()
                };
                let c = crate::material::OCTAVE_BANDS_HZ[b];
                if c < 0.4 * sr {
                    assert!(
                        gain(c) > -4.5 && gain(c) < 0.1,
                        "sr {sr} band {b}: {}",
                        gain(c)
                    );
                    assert!(b == 0 || gain(c / 4.0) < -20.0);
                }
            }
            let (f, db) = crate::fft::impulse_response_db(&sum, sr, 200);
            for (f, db) in f.iter().zip(&db) {
                assert!(db.abs() < 0.01, "sr {sr}, {f} Hz: {db} dB");
            }
        }
    }
}
