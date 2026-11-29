//! G.722 at 64 kbit/s: wideband speech (16 kHz sampling) as two bands of ADPCM, one byte
//! for every two samples.
//!
//! The algorithm follows the G.722 codec of SpanDSP, which Steve Underwood placed in the
//! public domain and which is based on the codec of Chengxiang Lu and Alex Hauptmann,
//! Copyright (c) 1993 Carnegie Mellon University, whose use is unrestricted.

/// Samples per second of the sound the codec takes and gives.
pub const SAMPLE_RATE: u32 = 16000;

const QMF_COEFFS: [i32; 12] = [3, -11, 12, 32, -210, 951, 3876, -805, 362, -156, 53, -11];
const WL: [i32; 8] = [-60, -30, 58, 172, 334, 538, 1198, 3042];
const RL42: [usize; 16] = [0, 7, 6, 5, 4, 3, 2, 1, 7, 6, 5, 4, 3, 2, 1, 0];
const ILB: [i32; 32] = [
    2048, 2093, 2139, 2186, 2233, 2282, 2332, 2383, 2435, 2489, 2543, 2599, 2656, 2714, 2774, 2834, 2896, 2960, 3025, 3091, 3158, 3228, 3298, 3371,
    3444, 3520, 3597, 3676, 3756, 3838, 3922, 4008,
];
const WH: [i32; 3] = [0, -214, 798];
const RH2: [usize; 4] = [2, 1, 2, 1];
const QM2: [i32; 4] = [-7408, -1616, 7408, 1616];
const QM4: [i32; 16] = [0, -20456, -12896, -8968, -6288, -4240, -2584, -1200, 20456, 12896, 8968, 6288, 4240, 2584, 1200, 0];
const QM6: [i32; 64] = [
    -136, -136, -136, -136, -24808, -21904, -19008, -16704, -14984, -13512, -12280, -11192, -10232, -9360, -8576, -7856, -7192, -6576, -6000, -5456,
    -4944, -4464, -4008, -3576, -3168, -2776, -2400, -2032, -1688, -1360, -1040, -728, 24808, 21904, 19008, 16704, 14984, 13512, 12280, 11192, 10232,
    9360, 8576, 7856, 7192, 6576, 6000, 5456, 4944, 4464, 4008, 3576, 3168, 2776, 2400, 2032, 1688, 1360, 1040, 728, 432, 136, -432, -136,
];
const Q6: [i32; 32] = [
    0, 35, 72, 110, 150, 190, 233, 276, 323, 370, 422, 473, 530, 587, 650, 714, 786, 858, 940, 1023, 1121, 1219, 1339, 1458, 1612, 1765, 1980, 2195,
    2557, 2919, 0, 0,
];
const ILN: [usize; 32] = [0, 63, 62, 31, 30, 29, 28, 27, 26, 25, 24, 23, 22, 21, 20, 19, 18, 17, 16, 15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 0];
const ILP: [usize; 32] = [0, 61, 60, 59, 58, 57, 56, 55, 54, 53, 52, 51, 50, 49, 48, 47, 46, 45, 44, 43, 42, 41, 40, 39, 38, 37, 36, 35, 34, 33, 32, 0];
const IHN: [usize; 3] = [0, 1, 0];
const IHP: [usize; 3] = [0, 3, 2];

fn saturate(amp: i32) -> i32 {
    amp.clamp(i16::MIN as i32, i16::MAX as i32)
}

/// The adaptive predictor and quantizer scale of one of the two bands. Encoder and decoder
/// run the same one, so that they stay in step without exchanging anything but the codes.
#[derive(Clone)]
struct Band {
    /// The predicted next value.
    s: i32,
    sp: i32,
    sz: i32,
    r: [i32; 3],
    a: [i32; 3],
    ap: [i32; 3],
    p: [i32; 3],
    d: [i32; 7],
    b: [i32; 7],
    bp: [i32; 7],
    sg: [i32; 7],
    /// Logarithm of the quantizer's step size, and the step size itself.
    nb: i32,
    det: i32,
}

impl Band {
    fn new(det: i32) -> Band {
        Band { s: 0, sp: 0, sz: 0, r: [0; 3], a: [0; 3], ap: [0; 3], p: [0; 3], d: [0; 7], b: [0; 7], bp: [0; 7], sg: [0; 7], nb: 0, det }
    }

    /// Adapts the step size after a code whose weight is `weight` (blocks 3, LOGSC and SCALE).
    fn rescale(&mut self, weight: i32, limit: i32, shift: i32) {
        self.nb = (((self.nb * 127) >> 7) + weight).clamp(0, limit);
        let mantissa = ILB[((self.nb >> 6) & 31) as usize];
        let exponent = shift - (self.nb >> 11);
        self.det = (if exponent < 0 { mantissa << -exponent } else { mantissa >> exponent }) << 2;
    }

    /// Takes in the quantized difference `d` and predicts the next value (block 4).
    fn predict(&mut self, d: i32) {
        // RECONS, PARREC
        self.d[0] = d;
        self.r[0] = saturate(self.s + d);
        self.p[0] = saturate(self.sz + d);

        // UPPOL2
        for i in 0..3 {
            self.sg[i] = self.p[i] >> 15;
        }
        let wd1 = saturate(self.a[1] << 2);
        let wd2 = (if self.sg[0] == self.sg[1] { -wd1 } else { wd1 }).min(32767);
        let mut wd3 = (wd2 >> 7) + if self.sg[0] == self.sg[2] { 128 } else { -128 };
        wd3 += (self.a[2] * 32512) >> 15;
        self.ap[2] = wd3.clamp(-12288, 12288);

        // UPPOL1
        self.sg[0] = self.p[0] >> 15;
        self.sg[1] = self.p[1] >> 15;
        let wd1 = if self.sg[0] == self.sg[1] { 192 } else { -192 };
        let wd2 = (self.a[1] * 32640) >> 15;
        let limit = saturate(15360 - self.ap[2]);
        self.ap[1] = saturate(wd1 + wd2).clamp(-limit, limit);

        // UPZERO
        let wd1 = if d == 0 { 0 } else { 128 };
        self.sg[0] = d >> 15;
        for i in 1..7 {
            self.sg[i] = self.d[i] >> 15;
            let wd2 = if self.sg[i] == self.sg[0] { wd1 } else { -wd1 };
            let wd3 = (self.b[i] * 32640) >> 15;
            self.bp[i] = saturate(wd2 + wd3);
        }

        // DELAYA
        for i in (1..7).rev() {
            self.d[i] = self.d[i - 1];
            self.b[i] = self.bp[i];
        }
        for i in (1..3).rev() {
            self.r[i] = self.r[i - 1];
            self.p[i] = self.p[i - 1];
            self.a[i] = self.ap[i];
        }

        // FILTEP
        let wd1 = (self.a[1] * saturate(self.r[1] + self.r[1])) >> 15;
        let wd2 = (self.a[2] * saturate(self.r[2] + self.r[2])) >> 15;
        self.sp = saturate(wd1 + wd2);

        // FILTEZ
        self.sz = 0;
        for i in (1..7).rev() {
            self.sz += (self.b[i] * saturate(self.d[i] + self.d[i])) >> 15;
        }
        self.sz = saturate(self.sz);

        // PREDIC
        self.s = saturate(self.sp + self.sz);
    }

    fn rescale_low(&mut self, code4: usize) {
        self.rescale(WL[RL42[code4]], 18432, 8);
    }

    fn rescale_high(&mut self, code2: usize) {
        self.rescale(WH[RH2[code2]], 22528, 10);
    }
}

/// Start values of the step sizes of the lower and the higher band.
const DET_LOW: i32 = 32;
const DET_HIGH: i32 = 8;

pub struct Encoder {
    /// The last samples, for the filter that splits the sound into the two bands.
    x: [i32; 24],
    low: Band,
    high: Band,
}

impl Default for Encoder {
    fn default() -> Self {
        Encoder { x: [0; 24], low: Band::new(DET_LOW), high: Band::new(DET_HIGH) }
    }
}

impl Encoder {
    pub fn new() -> Encoder {
        Encoder::default()
    }

    /// Encodes sound sampled at 16 kHz into `out`, one byte for every two samples. A last
    /// sample without a partner is left out.
    pub fn encode(&mut self, pcm: &[i16], out: &mut Vec<u8>) {
        out.clear();
        for pair in pcm.chunks_exact(2) {
            // The transmit filter: both bands at half the sampling rate.
            self.x.copy_within(2.., 0);
            self.x[22] = pair[0] as i32;
            self.x[23] = pair[1] as i32;
            let (mut sum_even, mut sum_odd) = (0, 0);
            for i in 0..12 {
                sum_odd += self.x[2 * i] * QMF_COEFFS[i];
                sum_even += self.x[2 * i + 1] * QMF_COEFFS[11 - i];
            }
            let xlow = (sum_even + sum_odd) >> 14;
            let xhigh = (sum_even - sum_odd) >> 14;

            // Lower band: the difference to the prediction in 6 bits.
            let el = saturate(xlow - self.low.s);
            let magnitude = if el >= 0 { el } else { -(el + 1) };
            let mut i = 1;
            while i < 30 && magnitude >= (Q6[i] * self.low.det) >> 12 {
                i += 1;
            }
            let ilow = if el < 0 { ILN[i] } else { ILP[i] };
            // The predictor only follows the upper 4 bits, which every mode of G.722 carries.
            let code4 = ilow >> 2;
            let dlow = (self.low.det * QM4[code4]) >> 15;
            self.low.rescale_low(code4);
            self.low.predict(dlow);

            // Higher band: 2 bits.
            let eh = saturate(xhigh - self.high.s);
            let magnitude = if eh >= 0 { eh } else { -(eh + 1) };
            let mih = if magnitude >= (564 * self.high.det) >> 12 { 2 } else { 1 };
            let ihigh = if eh < 0 { IHN[mih] } else { IHP[mih] };
            let dhigh = (self.high.det * QM2[ihigh]) >> 15;
            self.high.rescale_high(ihigh);
            self.high.predict(dhigh);

            out.push((ihigh << 6 | ilow) as u8);
        }
    }
}

pub struct Decoder {
    /// The last values of the two bands, for the filter that puts them together again.
    x: [i32; 24],
    low: Band,
    high: Band,
}

impl Default for Decoder {
    fn default() -> Self {
        Decoder { x: [0; 24], low: Band::new(DET_LOW), high: Band::new(DET_HIGH) }
    }
}

impl Decoder {
    pub fn new() -> Decoder {
        Decoder::default()
    }

    /// Decodes into `out`: two samples at 16 kHz for every byte.
    pub fn decode(&mut self, data: &[u8], out: &mut Vec<i16>) {
        out.clear();
        for &code in data {
            let (code6, ihigh) = ((code & 0x3f) as usize, (code >> 6) as usize);
            let code4 = code6 >> 2;

            // Lower band: the value from all 6 bits, the predictor from the upper 4.
            let rlow = (self.low.s + ((self.low.det * QM6[code6]) >> 15)).clamp(-16384, 16383);
            let dlow = (self.low.det * QM4[code4]) >> 15;
            self.low.rescale_low(code4);
            self.low.predict(dlow);

            // Higher band.
            let dhigh = (self.high.det * QM2[ihigh]) >> 15;
            let rhigh = (dhigh + self.high.s).clamp(-16384, 16383);
            self.high.rescale_high(ihigh);
            self.high.predict(dhigh);

            // The receive filter: back to the full sampling rate.
            self.x.copy_within(2.., 0);
            self.x[22] = rlow + rhigh;
            self.x[23] = rlow - rhigh;
            let (mut out1, mut out2) = (0, 0);
            for i in 0..12 {
                out2 += self.x[2 * i] * QMF_COEFFS[i];
                out1 += self.x[2 * i + 1] * QMF_COEFFS[11 - i];
            }
            out.push(saturate(out1 >> 11) as i16);
            out.push(saturate(out2 >> 11) as i16);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f64, amplitude: f64, samples: usize) -> Vec<i16> {
        (0..samples).map(|i| ((i as f64 * hz * std::f64::consts::TAU / SAMPLE_RATE as f64).sin() * amplitude) as i16).collect()
    }

    /// Encodes and decodes in frames of 20 ms, as a call does.
    fn through_codec(pcm: &[i16]) -> (usize, Vec<i16>) {
        let (mut enc, mut dec) = (Encoder::new(), Decoder::new());
        let (mut bytes, mut frame, mut bytes_total, mut out) = (Vec::new(), Vec::new(), 0, Vec::new());
        for chunk in pcm.chunks(320) {
            enc.encode(chunk, &mut bytes);
            bytes_total += bytes.len();
            dec.decode(&bytes, &mut frame);
            out.extend_from_slice(&frame);
        }
        (bytes_total, out)
    }

    /// Signal-to-noise ratio in dB of `out` against `original`, at the delay where they fit best.
    fn snr(original: &[i16], out: &[i16]) -> f64 {
        let skip = 800; // the codec needs a moment to adapt
        (0..48)
            .map(|delay| {
                let pairs = original[skip..].iter().zip(&out[skip + delay..]);
                let (signal, noise) = pairs.fold((0.0, 0.0), |(s, n), (a, b)| (s + (*a as f64).powi(2), n + (*a as f64 - *b as f64).powi(2)));
                10.0 * (signal / noise.max(1.0)).log10()
            })
            .fold(f64::MIN, f64::max)
    }

    #[test]
    fn one_byte_for_two_samples() {
        let (mut enc, mut dec) = (Encoder::new(), Decoder::new());
        let (mut bytes, mut pcm) = (Vec::new(), Vec::new());
        enc.encode(&tone(440.0, 5000.0, 320), &mut bytes);
        assert_eq!(bytes.len(), 160, "20 ms are 160 bytes: 64 kbit/s");
        dec.decode(&bytes, &mut pcm);
        assert_eq!(pcm.len(), 320);
        // The buffers are replaced, not appended to, and an odd sample is left out.
        enc.encode(&[1, 2, 3], &mut bytes);
        assert_eq!(bytes.len(), 1);
        dec.decode(&[], &mut pcm);
        assert!(pcm.is_empty());
    }

    #[test]
    fn carries_the_telephone_band_and_what_lies_above() {
        // 1 kHz is in the lower band; 5 kHz is beyond what G.711 can carry at all and
        // travels in the higher band with its 2 bits.
        for (hz, least_snr) in [(300.0, 25.0), (1000.0, 25.0), (3000.0, 20.0), (5000.0, 8.0), (6500.0, 8.0)] {
            let original = tone(hz, 8000.0, 6400);
            let (bytes, out) = through_codec(&original);
            assert_eq!((bytes, out.len()), (3200, 6400));
            let snr = snr(&original, &out);
            assert!(snr > least_snr, "{hz} Hz: signal-to-noise ratio {snr:.1} dB");
        }
    }

    #[test]
    fn silence_stays_silent_and_loud_sound_does_not_overflow() {
        let (_, out) = through_codec(&vec![0i16; 3200]);
        assert!(out.iter().all(|s| s.abs() < 40), "noise on silence: {:?}", out.iter().map(|s| s.abs()).max());
        // A full-scale square wave is the worst a microphone can deliver.
        let loud: Vec<i16> = (0..3200).map(|i| if (i / 16) % 2 == 0 { i16::MAX } else { i16::MIN }).collect();
        let (_, out) = through_codec(&loud);
        let level = (out[800..].iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / 2400.0).sqrt();
        assert!(level > 10000.0, "level of a loud signal: {level}");
    }

    #[test]
    fn encoder_and_decoder_are_deterministic() {
        let pcm = tone(700.0, 6000.0, 640);
        let (mut a, mut b) = (Vec::new(), Vec::new());
        Encoder::new().encode(&pcm, &mut a);
        Encoder::new().encode(&pcm, &mut b);
        assert_eq!(a, b);
        // The codes of the lower band use the values the standard defines, never the
        // ones it leaves out (0 to 3 in the 6 bits would be decoded as noise).
        assert!(a.iter().all(|code| code & 0x3f >= 4));
    }
}
