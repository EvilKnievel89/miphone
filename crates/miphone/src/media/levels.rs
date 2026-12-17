//! How loud the two sides of a call are, measured for the display.

use std::sync::atomic::{AtomicU32, Ordering};

/// What is shown as silence, in dB below full scale. Speech lies between -35 and -10.
const FLOOR_DB: f32 = -60.0;
/// Levels are kept as whole numbers up to this.
const FULL: f32 = 1000.0;

/// The loudness of one side. All values go from 0 (silence) to 1 (as loud as can be), evenly
/// in decibels, which is how the ear judges it.
#[derive(Debug, Default)]
pub struct Meter {
    recent: AtomicU32,
    loudest: AtomicU32,
}

impl Meter {
    /// Takes in the next piece of sound.
    pub fn feed(&self, pcm: &[i16]) {
        let level = (level_of(pcm) * FULL).round() as u32;
        self.recent.fetch_max(level, Ordering::Relaxed);
        self.loudest.fetch_max(level, Ordering::Relaxed);
    }

    /// The loudest moment since this was last asked; silence if no sound came since.
    pub fn take(&self) -> f32 {
        self.recent.swap(0, Ordering::Relaxed) as f32 / FULL
    }

    /// The loudest moment of the call.
    pub fn loudest(&self) -> f32 {
        self.loudest.load(Ordering::Relaxed) as f32 / FULL
    }

    fn start_over(&self) {
        self.recent.store(0, Ordering::Relaxed);
        self.loudest.store(0, Ordering::Relaxed);
    }
}

/// Both sides of a call: what arrives from the other one, and what we send.
#[derive(Debug, Default)]
pub struct Levels {
    pub peer: Meter,
    pub own: Meter,
}

impl Levels {
    /// Forgets what was before, such as the ringback tone when the call is answered.
    pub fn start_over(&self) {
        self.peer.start_over();
        self.own.start_over();
    }
}

/// The values change all the time; two are the same if they belong to the same call.
impl PartialEq for Levels {
    fn eq(&self, other: &Levels) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Eq for Levels {}

fn level_of(pcm: &[i16]) -> f32 {
    if pcm.is_empty() {
        return 0.0;
    }
    let power = pcm.iter().map(|s| (*s as f32 / 32768.0).powi(2)).sum::<f32>() / pcm.len() as f32;
    // Silence has minus infinity decibels, which becomes 0 as well.
    (1.0 - 10.0 * power.log10() / FLOOR_DB).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_in_decibels() {
        assert_eq!(level_of(&[]), 0.0);
        assert_eq!(level_of(&[0; 160]), 0.0);
        assert_eq!(level_of(&[i16::MIN; 160]), 1.0);
        // A tenth of the amplitude is 20 dB less, a third of the way down.
        assert!((level_of(&[3277; 160]) - 2.0 / 3.0).abs() < 0.001);
        assert_eq!(level_of(&[10; 160]), 0.0, "noise below what is shown");
    }

    #[test]
    fn remembers_the_loudest_moment() {
        let meter = Meter::default();
        meter.feed(&[3277; 160]);
        meter.feed(&[328; 160]);
        let loud = meter.take();
        assert!((loud - 0.667).abs() < 0.001, "also if it was over before anybody looked");
        assert_eq!(meter.take(), 0.0, "nothing came since");
        meter.feed(&[328; 160]);
        assert!((meter.take() - 0.333).abs() < 0.001);
        assert_eq!(meter.loudest(), loud);
        meter.start_over();
        assert_eq!((meter.take(), meter.loudest()), (0.0, 0.0));
    }
}
