//! How loud the two sides of a call are, measured for the display.

use std::sync::atomic::{AtomicU32, Ordering};

/// What is shown as silence, in dB below full scale. Speech lies between -35 and -10.
const FLOOR_DB: f32 = -60.0;
/// Levels are kept as whole numbers up to this.
const FULL: f32 = 1000.0;
/// Sound is measured in pieces of this length.
const PIECE_MS: u32 = 20;
/// When a call is answered, up to 300 ms of what came before still wait to be played. Until
/// they are through, no moment counts as the loudest one.
const LEFTOVER_PIECES: u32 = 320 / PIECE_MS;

/// The loudness of one side. All values go from 0 (silence) to 1 (as loud as can be), evenly
/// in decibels, which is how the ear judges it.
#[derive(Debug, Default)]
pub struct Meter {
    recent: AtomicU32,
    loudest: AtomicU32,
    /// Pieces that do not count for the loudest moment yet.
    leftover: AtomicU32,
}

impl Meter {
    /// Takes in the next 20 ms of sound.
    pub fn feed(&self, pcm: &[i16]) {
        self.add(power_of(pcm));
    }

    fn add(&self, power: f32) {
        let level = (level_of(power) * FULL).round() as u32;
        self.recent.fetch_max(level, Ordering::Relaxed);
        let leftover = self.leftover.load(Ordering::Relaxed);
        if leftover > 0 {
            self.leftover.store(leftover - 1, Ordering::Relaxed);
        } else {
            self.loudest.fetch_max(level, Ordering::Relaxed);
        }
    }

    /// The loudest moment since this was last asked; silence if no sound came since.
    pub fn take(&self) -> f32 {
        self.recent.swap(0, Ordering::Relaxed) as f32 / FULL
    }

    /// The loudest moment of the call.
    pub fn loudest(&self) -> f32 {
        self.loudest.load(Ordering::Relaxed) as f32 / FULL
    }

    fn start_over(&self, leftover: u32) {
        self.leftover.store(leftover, Ordering::Relaxed);
        self.recent.store(0, Ordering::Relaxed);
        self.loudest.store(0, Ordering::Relaxed);
    }
}

/// Cuts sound that comes sample by sample into pieces for a meter.
pub(crate) struct Pieces {
    len: u32,
    count: u32,
    sum: f32,
}

impl Pieces {
    pub(crate) fn new(rate: u32) -> Pieces {
        Pieces { len: (rate * PIECE_MS / 1000).max(1), count: 0, sum: 0.0 }
    }

    /// Takes the next sample, between -1 and 1.
    pub(crate) fn push(&mut self, sample: f32, meter: &Meter) {
        self.sum += sample * sample;
        self.count += 1;
        if self.count == self.len {
            meter.add(self.sum / self.len as f32);
            (self.count, self.sum) = (0, 0.0);
        }
    }
}

/// Both sides of a call, each at the end of its way through the program: what the speaker
/// plays of the other one, and what we send of the microphone.
#[derive(Debug, Default)]
pub struct Levels {
    pub peer: Meter,
    pub own: Meter,
}

impl Levels {
    /// Forgets what was before, such as the ringback tone when the call is answered.
    pub fn start_over(&self) {
        self.peer.start_over(LEFTOVER_PIECES);
        self.own.start_over(0);
    }
}

/// The values change all the time; two are the same if they belong to the same call.
impl PartialEq for Levels {
    fn eq(&self, other: &Levels) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Eq for Levels {}

fn power_of(pcm: &[i16]) -> f32 {
    pcm.iter().map(|s| (*s as f32 / 32768.0).powi(2)).sum::<f32>() / pcm.len().max(1) as f32
}

fn level_of(power: f32) -> f32 {
    // Silence has minus infinity decibels, which becomes 0 as well.
    (1.0 - 10.0 * power.log10() / FLOOR_DB).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_in_decibels() {
        let level_of = |pcm: &[i16]| super::level_of(power_of(pcm));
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
        meter.start_over(0);
        assert_eq!((meter.take(), meter.loudest()), (0.0, 0.0));
    }

    #[test]
    fn what_is_left_from_before_the_answer_is_not_the_loudest() {
        let levels = Levels::default();
        levels.start_over();
        let mut pieces = Pieces::new(48_000);
        let mut play = |ms: u32, sample: f32| (0..48 * ms).for_each(|_| pieces.push(sample, &levels.peer));
        play(300, 0.9);
        assert!(levels.peer.take() > 0.9, "it is heard, so it is shown");
        assert_eq!(levels.peer.loudest(), 0.0);
        play(100, 0.1);
        assert!((levels.peer.loudest() - 0.667).abs() < 0.001);
    }
}
