//! Evens out the loudness of what the other side says: a compressor with make-up gain for
//! speech, a gate that keeps noise in the pauses from being lifted, and a soft limiter.

/// Above this level (peak, dBFS) the sound is turned down.
const THRESHOLD_DB: f32 = -30.0;
/// How much: 3 dB more input above the threshold give 1 dB more output.
const RATIO: f32 = 3.0;
/// Everything above the gate is lifted by this much afterwards, so quiet callers get louder.
const MAKEUP_DB: f32 = 12.0;
/// Below this level the sound is taken for noise and gets no make-up gain ...
const GATE_DB: f32 = -55.0;
/// ... with a smooth transition over this range above it.
const GATE_RANGE_DB: f32 = 10.0;
/// How fast the level follows a rise and a fall.
const ATTACK_MS: f32 = 5.0;
const RELEASE_MS: f32 = 150.0;
/// The output never goes above this (-1 dBFS); from `KNEE` of it on, it bends softly.
const CEILING: f32 = 0.891;
const KNEE: f32 = 0.75;

/// One instance per output stream, fed with every sample at the rate of the device.
pub(crate) struct Compressor {
    attack: f32,
    release: f32,
    /// Peak level, linear.
    level: f32,
}

impl Compressor {
    pub(crate) fn new(rate: u32) -> Compressor {
        let coefficient = |ms: f32| (-1.0 / (ms / 1000.0 * rate.max(1) as f32)).exp();
        Compressor { attack: coefficient(ATTACK_MS), release: coefficient(RELEASE_MS), level: 0.0 }
    }

    /// The next sample (-1.0 to 1.0) with the gain for the level so far.
    pub(crate) fn process(&mut self, sample: f32) -> f32 {
        let magnitude = sample.abs();
        let coefficient = if magnitude > self.level { self.attack } else { self.release };
        self.level = coefficient * self.level + (1.0 - coefficient) * magnitude;
        let level_db = 20.0 * self.level.max(1e-9).log10();
        let reduction = if level_db > THRESHOLD_DB { (level_db - THRESHOLD_DB) * (1.0 - 1.0 / RATIO) } else { 0.0 };
        let lift = MAKEUP_DB * ((level_db - GATE_DB) / GATE_RANGE_DB).clamp(0.0, 1.0);
        limit(sample * 10f32.powf((lift - reduction) / 20.0))
    }
}

/// Bends the peaks softly below `CEILING` instead of cutting them off.
pub(crate) fn limit(sample: f32) -> f32 {
    let knee = KNEE * CEILING;
    let magnitude = sample.abs();
    if magnitude <= knee {
        return sample;
    }
    let bent = knee + (CEILING - knee) * ((magnitude - knee) / (CEILING - knee)).tanh();
    bent.copysign(sample)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// One second of a 1 kHz tone at the given peak level, through a compressor; returns
    /// the peak level (dBFS) of the last half second.
    fn tone_through(peak_db: f32, compressor: &mut Compressor) -> f32 {
        let amplitude = 10f32.powf(peak_db / 20.0);
        let out: Vec<f32> = (0..RATE).map(|i| compressor.process(amplitude * (i as f32 * 2.0 * std::f32::consts::PI * 1000.0 / RATE as f32).sin())).collect();
        let peak = out[RATE as usize / 2..].iter().fold(0f32, |m, s| m.max(s.abs()));
        20.0 * peak.log10()
    }

    #[test]
    fn brings_quiet_and_loud_closer() {
        let quiet = tone_through(-36.0, &mut Compressor::new(RATE));
        let loud = tone_through(-6.0, &mut Compressor::new(RATE));
        // 30 dB apart before, well under 20 after; the quiet one got louder, the loud one softer.
        assert!(loud - quiet < 20.0, "quiet {quiet:.1} dB, loud {loud:.1} dB");
        assert!(quiet > -30.0 && loud < -6.0, "quiet {quiet:.1} dB, loud {loud:.1} dB");
    }

    #[test]
    fn never_goes_above_the_ceiling() {
        let mut compressor = Compressor::new(RATE);
        // A loud click on silence: the level has not caught up yet, the limiter holds it.
        let first = compressor.process(1.0);
        assert!(first.abs() <= CEILING, "{first}");
        assert!(tone_through(0.0, &mut compressor) <= 20.0 * CEILING.log10() + 0.01);
        assert!(limit(-5.0) >= -CEILING && limit(0.3) == 0.3);
    }

    #[test]
    fn does_not_lift_noise_in_the_pauses() {
        let noise = tone_through(-70.0, &mut Compressor::new(RATE));
        assert!(noise < -69.0, "noise came out at {noise:.1} dB");
    }
}
