//! What a nonce is worth in hashes, for the hashrate estimate.
//!
//! The chips report every nonce whose hash meets their ticket mask, the
//! largest power of two at or below the requested difficulty, so each
//! nonce stands for that many times 2^32 hashes. The firmware moves the
//! mask with the pool difficulty: down to it once VarDiff has settled,
//! back to the chip cap ([`chip_cap`]) as soon as the pool changes it
//! again. After
//! a raise, nonces the chips found under the old, lower mask are still on
//! the wire for a moment; counted at the new mask, each read 256 times
//! too much on a BM1370 going from 1 to 256. Seen 2026-10-24 on a Bitaxe
//! Gamma behind a pool that starts at difficulty 0.001 and steps it up
//! four times in the first six minutes: 637 such nonces, a displayed
//! 3.2 TH/s against 1.42 TH/s from the chip's own counter.
//!
//! So for a short while after a raise, a nonce below the new mask counts
//! at the old one. Outside that window a nonce below the mask is a
//! hardware error and still counts at the mask, as before (and as the
//! reference counts every nonce).

/// Hashes per difficulty-1 nonce.
const HASHES_PER_DIFF1: f64 = 4_294_967_296.0;
/// How long after a raise nonces found under the old mask may still
/// arrive.
pub const RAISE_GRACE_US: u64 = 2_000_000;

/// The ticket mask a requested difficulty gives: the largest power of
/// two at or below it.
pub fn ticket_mask(difficulty: u32) -> u32 {
    let d = difficulty.max(1);
    1u32 << (31 - d.leading_zeros())
}

/// Nonces per second the chip cap aims for at least: the cap gives
/// between this and twice this (a power of two), 1 200 to 2 400 in the
/// ten-minute hashrate window, ±2–3 % (1σ) on the estimate. At a fixed
/// mask of 256 a lone BM1397 gave 0.16 a second (±10 %) and a lone
/// BM1373 at 4096 0.13 (±11.5 %), against 9 on an eight-chip BM1370
/// (fleet, 2026-12-04).
pub const TARGET_NONCES_PER_S: f64 = 2.0;
/// Lowest chip cap: 32, what ESP-Miner's dynamic ASIC difficulty
/// (`calculate_effective_asic_difficulty`, #1955) picks for a lone
/// BM1397 at its stock clock.
pub const MIN_CHIP_CAP: u32 = 32;

/// The ticket mask the chips filter at when the pool does not ask for
/// less: the largest power of two that still gives about
/// [`TARGET_NONCES_PER_S`] at `expected_hs`, never above the chip's
/// `default` (fewer nonces where a chain yields plenty already, as
/// before) and never below [`MIN_CHIP_CAP`]. Without an expected rate,
/// the default.
pub fn chip_cap(default: u32, expected_hs: f64) -> u32 {
    let default = default.max(1);
    if expected_hs.is_nan() || expected_hs <= 0.0 {
        return default;
    }
    let raw = expected_hs / (HASHES_PER_DIFF1 * TARGET_NONCES_PER_S);
    let raw = if raw >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        raw as u32
    };
    ticket_mask(raw).max(MIN_CHIP_CAP).min(default)
}

/// Tracks the mask and the one before a raise.
#[derive(Debug, Clone, Copy)]
pub struct NonceWorth {
    mask: u32,
    /// The mask before the last raise, and when it was raised.
    raised_from: Option<(u32, u64)>,
}

impl NonceWorth {
    /// Starting at this requested difficulty.
    pub fn new(difficulty: u32) -> Self {
        NonceWorth {
            mask: ticket_mask(difficulty),
            raised_from: None,
        }
    }

    /// The chips now run at this requested difficulty.
    pub fn set(&mut self, difficulty: u32, now_us: u64) {
        let mask = ticket_mask(difficulty);
        if mask > self.mask {
            self.raised_from = Some((self.mask, now_us));
        } else if mask < self.mask {
            // Nonces found under the higher mask meet the lower one too;
            // counting them low only undercounts for a moment.
            self.raised_from = None;
        }
        self.mask = mask;
    }

    /// The current ticket mask.
    pub fn mask(&self) -> u32 {
        self.mask
    }

    /// The hashes a nonce of this difficulty stands for.
    pub fn hashes(&self, diff: f64, now_us: u64) -> f64 {
        let mask = match self.raised_from {
            Some((old, at))
                if diff < f64::from(self.mask) && now_us.saturating_sub(at) < RAISE_GRACE_US =>
            {
                old
            }
            _ => self.mask,
        };
        f64::from(mask) * HASHES_PER_DIFF1
    }

    /// Whether a nonce of this difficulty is a hardware error: below
    /// the mask, and not one from before a raise that is still on the
    /// wire (below the new mask but at or above the old one, inside the
    /// grace). The chip sent a nonce that does not meet its own filter,
    /// so it miscalculated: cgminer's "HW error", and the only error
    /// count on a chip without an error counter (the BM1397).
    pub fn is_error(&self, diff: f64, now_us: u64) -> bool {
        if diff >= f64::from(self.mask) {
            return false;
        }
        !matches!(self.raised_from,
            Some((old, at)) if diff >= f64::from(old) && now_us.saturating_sub(at) < RAISE_GRACE_US)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_nonce_below_the_mask_is_an_error_unless_from_before_a_raise() {
        let mut w = NonceWorth::new(32);
        assert!(!w.is_error(32.0, 0));
        assert!(!w.is_error(1e6, 0));
        assert!(w.is_error(31.9, 0));
        assert!(w.is_error(0.5, 0));
        // Raised to 256 at t = 10 s: a 40 is from the old mask for 2 s.
        w.set(256, 10_000_000);
        assert!(!w.is_error(40.0, 10_500_000));
        assert!(w.is_error(20.0, 10_500_000));
        assert!(w.is_error(40.0, 10_000_000 + RAISE_GRACE_US));
        // Lowered again: no grace, the new mask alone.
        w.set(64, 20_000_000);
        assert!(w.is_error(40.0, 20_000_001));
        assert!(!w.is_error(64.0, 20_000_001));
    }

    #[test]
    fn chip_cap_aims_at_two_nonces_a_second() {
        let ghs = |g: f64| g * 1e9;
        // A lone BM1397 at 300 MHz (672 cores): 32, the floor.
        assert_eq!(chip_cap(256, ghs(201.6)), 32);
        // A Gamma (one BM1370, 1.07 TH/s): 64.
        assert_eq!(chip_cap(256, ghs(1071.0)), 64);
        // Two BM1370 at 625 MHz and more chips keep their 256 (two at
        // the stock 525 MHz, 2.14 TH/s, get 128).
        assert_eq!(chip_cap(256, ghs(2142.0)), 128);
        assert_eq!(chip_cap(256, ghs(2550.0)), 256);
        assert_eq!(chip_cap(256, ghs(10_200.0)), 256);
        // BM1373: one chip 256, the Naja Duo 512, never above 4096.
        assert_eq!(chip_cap(4096, ghs(2209.0)), 256);
        assert_eq!(chip_cap(4096, ghs(4512.0)), 512);
        assert_eq!(chip_cap(4096, ghs(100_000.0)), 4096);
        // No rate known: the default.
        assert_eq!(chip_cap(256, 0.0), 256);
        assert_eq!(chip_cap(256, f64::NAN), 256);
        // A default below the floor stays the ceiling.
        assert_eq!(chip_cap(16, ghs(1.0)), 16);
        // Absurd rates do not overflow.
        assert_eq!(chip_cap(4096, f64::INFINITY), 4096);
    }

    #[test]
    fn chip_cap_gives_one_to_two_times_the_target_rate_where_not_clamped() {
        for g in [300.0, 700.0, 1071.0, 1500.0, 2209.0, 3000.0, 4512.0, 7000.0] {
            let hs = g * 1e9;
            let cap = chip_cap(1 << 20, hs);
            let rate = hs / (HASHES_PER_DIFF1 * f64::from(cap));
            assert!(
                (TARGET_NONCES_PER_S..2.0 * TARGET_NONCES_PER_S).contains(&rate),
                "{g} GH/s: cap {cap}, {rate}/s"
            );
        }
    }

    use super::*;

    const S: u64 = 1_000_000;

    #[test]
    fn mask_is_the_power_of_two_at_or_below() {
        assert_eq!(ticket_mask(0), 1);
        assert_eq!(ticket_mask(1), 1);
        assert_eq!(ticket_mask(16), 16);
        assert_eq!(ticket_mask(17), 16);
        assert_eq!(ticket_mask(256), 256);
        assert_eq!(ticket_mask(1000), 512);
    }

    #[test]
    fn steady_mask_counts_every_nonce_at_the_mask() {
        let w = NonceWorth::new(256);
        assert_eq!(w.hashes(300.0, 0), 256.0 * HASHES_PER_DIFF1);
        // A hardware error below the mask still counts as before.
        assert_eq!(w.hashes(3.0, 0), 256.0 * HASHES_PER_DIFF1);
    }

    #[test]
    fn nonces_from_before_a_raise_count_at_the_old_mask() {
        let mut w = NonceWorth::new(256);
        w.set(1, 81 * S);
        assert_eq!(w.hashes(5.0, 82 * S), HASHES_PER_DIFF1);
        w.set(256, 82 * S);
        // Still on the wire from the mask-1 time.
        assert_eq!(w.hashes(5.0, 82 * S + 300_000), HASHES_PER_DIFF1);
        // A nonce that meets the new mask counts at it.
        assert_eq!(w.hashes(400.0, 82 * S + 300_000), 256.0 * HASHES_PER_DIFF1);
        // After the grace, below the mask is an error again.
        assert_eq!(w.hashes(5.0, 85 * S), 256.0 * HASHES_PER_DIFF1);
    }

    #[test]
    fn a_lower_mask_ends_the_grace() {
        let mut w = NonceWorth::new(1);
        w.set(256, 10 * S);
        w.set(16, 10 * S + 100_000);
        assert_eq!(w.mask(), 16);
        assert_eq!(w.hashes(5.0, 10 * S + 200_000), 16.0 * HASHES_PER_DIFF1);
    }

    /// The Bitaxe Gamma case: a pool starting at 0.001 and stepping it
    /// up; the mask goes 256 → 1 → 256 each time. With the old count
    /// every leftover low nonce read 256 times too much.
    #[test]
    fn a_vardiff_ramp_no_longer_inflates_the_count() {
        let mut w = NonceWorth::new(256);
        let mut old_way = 0.0;
        let mut new_way = 0.0;
        for round in 0..4u64 {
            let t = round * 60 * S;
            w.set(1, t);
            w.set(256, t + 20 * S);
            // 160 nonces of difficulty 1–255 found under mask 1 arrive
            // within half a second of the raise.
            for i in 0..160u64 {
                let at = t + 20 * S + i * 3_000;
                old_way += 256.0 * HASHES_PER_DIFF1;
                new_way += w.hashes(1.0 + (i % 255) as f64, at);
            }
        }
        assert_eq!(new_way, 640.0 * HASHES_PER_DIFF1);
        assert_eq!(old_way, 640.0 * 256.0 * HASHES_PER_DIFF1);
    }
}
