//! Building blocks for the standalone recorder (plan 54). This is not yet wired to capture.

/// Continuous mono resampling to 16 kHz. Phase is retained between callback blocks;
/// the input must contain complete interleaved frames.
#[derive(Debug, Clone)]
pub struct Resampler {
    source_rate: u32,
    channels: usize,
    frames_seen: u64,
    next_output: u64,
    previous: Option<f32>,
}

impl Resampler {
    pub fn new(source_rate: u32, channels: usize) -> Option<Self> {
        (source_rate > 0 && channels > 0).then_some(Self {
            source_rate, channels, frames_seen: 0, next_output: 0, previous: None,
        })
    }

    /// Reject partial frames rather than silently losing samples at a block boundary.
    pub fn push(&mut self, input: &[f32]) -> Result<Vec<f32>, &'static str> {
        if input.len() % self.channels != 0 { return Err("incomplete audio frame"); }
        let mono: Vec<f32> = input.chunks_exact(self.channels)
            .map(|frame| (frame.iter().sum::<f32>() / self.channels as f32).clamp(-1.0, 1.0))
            .collect();
        if mono.is_empty() { return Ok(Vec::new()); }
        let start = self.frames_seen;
        let end = start + mono.len() as u64 - 1;
        let mut output = Vec::new();
        loop {
            let numerator = self.next_output * u64::from(self.source_rate);
            let base = numerator / 16_000;
            let remainder = numerator % 16_000;
            if base > end || (base == end && remainder > 0) { break; }
            let fraction = remainder as f32 / 16_000.0;
            let value = if base < start {
                let previous = self.previous.expect("previous frame at block boundary");
                previous + (mono[0] - previous) * fraction
            } else {
                let index = (base - start) as usize;
                if index + 1 < mono.len() {
                    mono[index] + (mono[index + 1] - mono[index]) * fraction
                } else { mono[index] }
            };
            output.push(value.clamp(-1.0, 1.0));
            self.next_output += 1;
        }
        self.frames_seen += mono.len() as u64;
        self.previous = mono.last().copied();
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arbitrary_blocks_match_one_continuous_stream() {
        for rate in [8_000, 44_100, 48_000] {
            let input: Vec<f32> = (0..rate * 2).map(|i| ((i % 100) as f32 / 100.0) - 0.5).collect();
            let expected = Resampler::new(rate, 1).unwrap().push(&input).unwrap();
            let mut converter = Resampler::new(rate, 1).unwrap();
            let actual: Vec<f32> = input.chunks(137).flat_map(|block| converter.push(block).unwrap()).collect();
            assert_eq!(actual, expected);
            assert!((actual.len() as i64 - 32_000).abs() <= 2);
        }
    }

    #[test]
    fn downmix_and_reject_partial_frames_without_advancing() {
        assert!(Resampler::new(0, 1).is_none());
        assert!(Resampler::new(48_000, 0).is_none());
        let mut converter = Resampler::new(16_000, 2).unwrap();
        assert!(converter.push(&[1.0]).is_err());
        assert_eq!(converter.push(&[1.0, -1.0, 0.5, 0.5]).unwrap(), vec![0.0, 0.5]);
    }
}
