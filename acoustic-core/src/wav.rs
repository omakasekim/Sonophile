//! Minimal WAV writer (32-bit IEEE float, 24-bit and 16-bit PCM) for exporting
//! synthesized RIRs to DAWs / game engines.

/// Sample format for WAV export.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WavFormat {
    Float32,
    Pcm24,
    Pcm16,
}

impl WavFormat {
    /// `float32`, `pcm24` or `pcm16`.
    pub fn from_name(s: &str) -> Option<WavFormat> {
        match s {
            "float32" => Some(WavFormat::Float32),
            "pcm24" => Some(WavFormat::Pcm24),
            "pcm16" => Some(WavFormat::Pcm16),
            _ => None,
        }
    }
    fn bits(self) -> u16 {
        match self {
            WavFormat::Float32 => 32,
            WavFormat::Pcm24 => 24,
            WavFormat::Pcm16 => 16,
        }
    }
    fn format_code(self) -> u16 {
        match self {
            WavFormat::Float32 => 3, // IEEE float
            _ => 1,                  // PCM
        }
    }
}

fn push_u16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn push_u32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

/// Write an interleaved multi-channel WAV.
///
/// * An incomplete last frame is dropped.
/// * Float files carry the extended `fmt ` chunk and the `fact` chunk that the
///   format asks for when the data is not PCM.
/// * PCM is clipped to full scale and rounded to the nearest step, no dither.
/// * NaN becomes 0 and infinities become full scale.
///
/// Returns an empty vector if the data does not fit the 4 GiB RIFF limit.
pub fn write_wav(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    format: WavFormat,
) -> Vec<u8> {
    let channels = channels.max(1);
    let ch = channels as usize;
    let frames = interleaved.len() / ch;
    let samples = &interleaved[..frames * ch];
    let bytes_per_sample = (format.bits() / 8) as usize;
    let block_align = ch * bytes_per_sample;
    let data_bytes = frames * block_align;
    let is_float = format == WavFormat::Float32;
    let fmt_len = if is_float { 18 } else { 16 };
    let fact_len = if is_float { 12 } else { 0 };
    let pad = data_bytes % 2;
    let riff_len = 4 + 8 + fmt_len + fact_len + 8 + data_bytes + pad;
    let (Ok(riff_len), Ok(block_align)) = (u32::try_from(riff_len), u16::try_from(block_align))
    else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(riff_len as usize + 8);
    out.extend_from_slice(b"RIFF");
    push_u32(&mut out, riff_len);
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    push_u32(&mut out, fmt_len as u32);
    push_u16(&mut out, format.format_code());
    push_u16(&mut out, channels);
    push_u32(&mut out, sample_rate);
    push_u32(&mut out, sample_rate.saturating_mul(block_align as u32));
    push_u16(&mut out, block_align);
    push_u16(&mut out, format.bits());
    if is_float {
        push_u16(&mut out, 0); // no extension bytes
        out.extend_from_slice(b"fact");
        push_u32(&mut out, 4);
        push_u32(&mut out, frames as u32);
    }
    out.extend_from_slice(b"data");
    push_u32(&mut out, data_bytes as u32);

    let clean = |s: f32| if s.is_nan() { 0.0 } else { s };
    match format {
        WavFormat::Float32 => {
            for &s in samples {
                let v = if s.is_infinite() {
                    s.signum()
                } else {
                    clean(s)
                };
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        WavFormat::Pcm16 => {
            for &s in samples {
                let v = (clean(s).clamp(-1.0, 1.0) * 32767.0).round() as i16;
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        WavFormat::Pcm24 => {
            for &s in samples {
                // f64: an f32 product cannot hold every 24-bit step exactly.
                let v = (clean(s).clamp(-1.0, 1.0) as f64 * 8_388_607.0).round() as i32;
                out.extend_from_slice(&v.to_le_bytes()[..3]);
            }
        }
    }
    if pad == 1 {
        out.push(0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_is_valid() {
        let data = vec![0.0_f32, 0.0, 0.0, 0.0]; // 2 frames mono
        let w = write_wav(&data, 48000, 2, WavFormat::Float32);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(&w[8..12], b"WAVE");
        assert_eq!(&w[12..16], b"fmt ");
        assert_eq!(&w[38..42], b"fact");
        assert_eq!(&w[50..54], b"data");
        // channels = 2 at offset 22.
        assert_eq!(u16::from_le_bytes([w[22], w[23]]), 2);
    }

    #[test]
    fn pcm24_roundtrip_size() {
        let data = vec![1.0_f32, -1.0, 0.5, 0.25]; // 2 frames stereo
        let w = write_wav(&data, 44100, 2, WavFormat::Pcm24);
        // 44-byte header + 4 samples × 3 bytes.
        assert_eq!(w.len(), 44 + 12);
    }
}
