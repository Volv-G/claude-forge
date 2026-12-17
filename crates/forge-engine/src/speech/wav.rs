//! Validation of the clip a browser posts: 16 kHz, mono, 16-bit PCM WAV (docs/design/page-speech-local.md).
//! Pure: it only looks at the header and sizes, never keeps the samples.

pub const SAMPLE_RATE: u32 = 16_000;
/// The shortest clip worth transcribing, in milliseconds.
pub const MIN_MS: u64 = 300;
/// The longest clip, in milliseconds.
pub const MAX_MS: u64 = 120_000;
/// The largest request body: 120 s of 16 kHz mono 16-bit audio is 3.84 MB, plus slack.
pub const MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WavError {
    /// Not the expected format (the text says what is wrong).
    Invalid(String),
    /// Shorter than [`MIN_MS`] or longer than [`MAX_MS`], or bigger than [`MAX_BYTES`].
    Size(String),
}

impl std::fmt::Display for WavError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WavError::Invalid(m) | WavError::Size(m) => f.write_str(m),
        }
    }
}

/// What a valid clip is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavInfo {
    pub duration_ms: u64,
}

fn bad(msg: &str) -> WavError {
    WavError::Invalid(msg.to_string())
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// Check `bytes` is a canonical 16 kHz mono 16-bit PCM WAV of 0.3-120 s whose sizes match its header.
pub fn validate(bytes: &[u8]) -> Result<WavInfo, WavError> {
    if bytes.len() > MAX_BYTES {
        return Err(WavError::Size(format!(
            "the clip is larger than {} bytes",
            MAX_BYTES
        )));
    }
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(bad("not a WAV file"));
    }
    if u32_at(bytes, 4) as usize + 8 != bytes.len() {
        return Err(bad("the WAV size does not match its header"));
    }
    let mut pos = 12;
    let mut fmt_ok = false;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32_at(bytes, pos + 4) as usize;
        let body = pos + 8;
        if id == b"fmt " {
            if size < 16 || body + size > bytes.len() {
                return Err(bad("bad fmt chunk"));
            }
            let (format, channels, rate, bits) = (
                u16_at(bytes, body),
                u16_at(bytes, body + 2),
                u32_at(bytes, body + 4),
                u16_at(bytes, body + 14),
            );
            if format != 1 {
                return Err(bad("the WAV must be PCM (not float or compressed)"));
            }
            if channels != 1 {
                return Err(bad("the WAV must be mono"));
            }
            if rate != SAMPLE_RATE {
                return Err(bad("the WAV must have a 16000 Hz sample rate"));
            }
            if bits != 16 {
                return Err(bad("the WAV must be 16-bit"));
            }
            fmt_ok = true;
        } else if id == b"data" {
            if !fmt_ok {
                return Err(bad("the data chunk comes before the fmt chunk"));
            }
            if body + size > bytes.len() {
                return Err(bad("the WAV data is truncated"));
            }
            if size % 2 != 0 {
                return Err(bad("the WAV data is not whole 16-bit samples"));
            }
            let duration_ms = (size as u64 / 2) * 1000 / SAMPLE_RATE as u64;
            if duration_ms < MIN_MS {
                return Err(WavError::Size(format!(
                    "the clip is shorter than {MIN_MS} ms"
                )));
            }
            if duration_ms > MAX_MS {
                return Err(WavError::Size(format!(
                    "the clip is longer than {} s",
                    MAX_MS / 1000
                )));
            }
            return Ok(WavInfo { duration_ms });
        }
        // Chunks are padded to an even size.
        pos = body + size + (size & 1);
    }
    Err(bad("the WAV has no data chunk"))
}

/// A canonical WAV around `samples` (used by tests and the settings dialog's fake clips).
pub fn encode(samples: &[i16], rate: u32, channels: u16, bits: u16) -> Vec<u8> {
    let data_len = samples.len() * 2;
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * channels as u32 * bits as u32 / 8).to_le_bytes());
    out.extend_from_slice(&(channels * bits / 8).to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}
