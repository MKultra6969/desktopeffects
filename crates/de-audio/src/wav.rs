//! Minimal RIFF/WAVE reader for the embedded 16-bit PCM sound bank.

use std::fmt;

/// Decoded mono/stereo 16-bit PCM clip, normalised to `f32` in `[-1.0, 1.0)`.
#[derive(Debug, Clone, PartialEq)]
pub struct WavClip {
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

impl WavClip {
    pub fn frame_count(&self) -> usize {
        self.samples.len() / self.channels.max(1) as usize
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WavError {
    BadHeader,
    Truncated,
    MissingFmt,
    MissingData,
    UnsupportedFormat {
        format: u16,
        bits: u16,
        channels: u16,
    },
    EmptyData,
}

impl fmt::Display for WavError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadHeader => write!(f, "not a RIFF/WAVE file"),
            Self::Truncated => write!(f, "truncated RIFF chunk"),
            Self::MissingFmt => write!(f, "missing fmt chunk"),
            Self::MissingData => write!(f, "missing data chunk"),
            Self::UnsupportedFormat {
                format,
                bits,
                channels,
            } => write!(
                f,
                "unsupported WAVE format {format}, {bits} bits, {channels} channels"
            ),
            Self::EmptyData => write!(f, "empty data chunk"),
        }
    }
}

impl std::error::Error for WavError {}

fn read_u16_le(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn read_u32_le(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// Parses PCM 16-bit mono/stereo WAVE bytes. Other chunk types are skipped.
pub fn parse_wav(bytes: &[u8]) -> Result<WavClip, WavError> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(WavError::BadHeader);
    }

    let mut fmt = None;
    let mut pcm = None;
    let mut pos = 12;

    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = read_u32_le(&bytes[pos + 4..pos + 8]) as usize;
        let body = pos + 8;
        if body + size > bytes.len() {
            return Err(WavError::Truncated);
        }

        if id == b"fmt " && size >= 16 {
            fmt = Some((
                read_u16_le(&bytes[body..]),
                read_u16_le(&bytes[body + 2..]),
                read_u32_le(&bytes[body + 4..]),
                read_u16_le(&bytes[body + 14..]),
            ));
        } else if id == b"data" {
            pcm = Some(&bytes[body..body + size]);
        }

        pos = body + size + (size & 1);
    }

    let (format, channels, sample_rate, bits) = fmt.ok_or(WavError::MissingFmt)?;
    let pcm = pcm.ok_or(WavError::MissingData)?;
    if format != 1 || bits != 16 || !(channels == 1 || channels == 2) || sample_rate == 0 {
        return Err(WavError::UnsupportedFormat {
            format,
            bits,
            channels,
        });
    }

    let total_samples = pcm.len() / 2;
    if total_samples == 0 {
        return Err(WavError::EmptyData);
    }

    let samples = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|s| i16::from_le_bytes(*s) as f32 / 32768.0)
        .collect();

    Ok(WavClip {
        sample_rate,
        channels,
        samples,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a valid WAV with an odd-sized `JUNK` chunk before `fmt ` to exercise
    /// RIFF padding handling.
    fn wav_with_padded_chunk(channels: u16, sample_rate: u32, samples: &[i16]) -> Vec<u8> {
        let data_len = (samples.len() * 2) as u32;
        let junk = [0xAB_u8; 3];
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"JUNK");
        out.extend_from_slice(&(junk.len() as u32).to_le_bytes());
        out.extend_from_slice(&junk);
        out.push(0);
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * channels as u32 * 2).to_le_bytes());
        out.extend_from_slice(&(channels * 2).to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        let riff_len = (out.len() - 8) as u32;
        out[4..8].copy_from_slice(&riff_len.to_le_bytes());
        out
    }

    #[test]
    fn parses_odd_chunk_padding_and_normalises() {
        let clip = parse_wav(&wav_with_padded_chunk(1, 44100, &[0, 16384, -32768])).unwrap();
        assert_eq!(clip.sample_rate, 44100);
        assert_eq!(clip.channels, 1);
        assert_eq!(clip.frame_count(), 3);
        assert_eq!(clip.samples[0], 0.0);
        assert_eq!(clip.samples[1], 0.5);
        assert_eq!(clip.samples[2], -1.0);
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(parse_wav(b""), Err(WavError::BadHeader));
        assert_eq!(parse_wav(b"RIFF\0\0\0\0NOPE"), Err(WavError::BadHeader));
        assert_eq!(
            parse_wav(b"RIFF\x10\0\0\0WAVEdata\0\0\0\0"),
            Err(WavError::MissingFmt)
        );
    }

    #[test]
    fn rejects_unsupported_sample_width() {
        let mut wav = wav_with_padded_chunk(1, 8000, &[1, 2]);
        // Patch the fmt bits-per-sample field: 12 (RIFF) + 8 (JUNK hdr) + 4 (JUNK+pad)
        // + 8 (fmt hdr) + 14 = 46.
        wav[46..48].copy_from_slice(&8u16.to_le_bytes());
        assert!(matches!(
            parse_wav(&wav),
            Err(WavError::UnsupportedFormat { bits: 8, .. })
        ));
    }
}
