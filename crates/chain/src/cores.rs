//! Which core groups of a chip deliver nonces: the core-group check.
//!
//! Every nonce names the core it came from (`core_id`). On a healthy
//! chip the nonces spread evenly over the core numbers its profile lists
//! ([`ChipProfile::core_ids`]); a group that has died stays at zero.
//! Nonces come at random, so a single group's count says little until
//! enough have arrived: the check collects nonces in a window and judges
//! it once every group should have had [`EXPECTED_PER_GROUP`] of them.
//! A healthy group then stays silent with a chance of e⁻²⁰ (2·10⁻⁹), so
//! a group with none in a full window has stopped. The window starts
//! over after each verdict, so a group that dies later shows up in the
//! next one; the counts since the chain start stay with the histogram.
//!
//! [`ChipProfile::core_ids`]: warpaxe_core::chip::ChipProfile::core_ids

/// Nonces each core group should have had before a window is judged.
pub const EXPECTED_PER_GROUP: u32 = 20;

/// One window's verdict on a chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verdict {
    /// Core groups the profile lists.
    pub groups: u16,
    /// Of those, groups with at least one nonce in the window.
    pub active: u16,
    /// The core numbers that had none, bit `n` for core `n`.
    pub silent_mask: u128,
}

impl Verdict {
    /// The core numbers that had none, ascending.
    pub fn silent(&self) -> impl Iterator<Item = u8> + '_ {
        (0u8..128).filter(|&c| self.silent_mask >> c & 1 == 1)
    }
}

/// The check for one chip. A window keeps one bit per core group (had
/// a nonce or not), so the check costs 56 bytes a chip and a nonce a
/// few instructions: it runs in the mining loop for every nonce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreWatch {
    /// The core numbers the profile lists, bit `n` for core `n`.
    listed: u128,
    /// Of those, the ones with a nonce in the current window.
    heard: u128,
    in_window: u32,
    last: Option<Verdict>,
}

impl Default for CoreWatch {
    /// No core numbers: nothing is judged.
    fn default() -> Self {
        CoreWatch::new(&[])
    }
}

impl CoreWatch {
    /// A check over the core numbers in `ids` (inclusive ranges, below
    /// 128). Empty `ids`: nothing is judged.
    pub fn new(ids: &[(u8, u8)]) -> Self {
        let listed = ids.iter().fold(0u128, |m, &(a, b)| {
            (a..=b.min(127)).fold(m, |m, c| m | 1 << c)
        });
        CoreWatch {
            listed,
            heard: 0,
            in_window: 0,
            last: None,
        }
    }

    /// Core groups the profile lists (0: no check).
    pub fn groups(&self) -> u16 {
        self.listed.count_ones() as u16
    }

    /// A nonce from `core`. Returns true when this nonce completed a
    /// window and a new verdict is out.
    pub fn seen(&mut self, core: u8) -> bool {
        if core >= 128 || self.listed >> core & 1 == 0 {
            return false;
        }
        self.heard |= 1 << core;
        self.in_window += 1;
        if self.in_window < self.window_size() {
            return false;
        }
        let silent_mask = self.listed & !self.heard;
        self.last = Some(Verdict {
            groups: self.groups(),
            active: self.groups() - silent_mask.count_ones() as u16,
            silent_mask,
        });
        self.heard = 0;
        self.in_window = 0;
        true
    }

    /// Nonces a window holds.
    pub fn window_size(&self) -> u32 {
        u32::from(self.groups()) * EXPECTED_PER_GROUP
    }

    /// How far the current window is, 0–100 %.
    pub fn progress_pct(&self) -> u8 {
        match self.window_size() {
            0 => 0,
            n => (u64::from(self.in_window) * 100 / u64::from(n)) as u8,
        }
    }

    /// The last full window's verdict; `None` before the first.
    pub fn verdict(&self) -> Option<&Verdict> {
        self.last.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NERD: &[(u8, u8)] = &[(0, 41), (64, 105)];

    #[test]
    fn groups_follow_the_ranges() {
        assert_eq!(CoreWatch::new(NERD).groups(), 84);
        assert_eq!(CoreWatch::new(&[(0, 127)]).groups(), 128);
        assert_eq!(CoreWatch::new(&[(0, 107)]).groups(), 108);
        assert_eq!(CoreWatch::new(&[]).groups(), 0);
    }

    #[test]
    fn an_even_chip_gets_a_clean_verdict_after_one_window() {
        let mut w = CoreWatch::new(NERD);
        let cores: Vec<u8> = (0..42).chain(64..106).collect();
        let mut done = 0;
        for i in 0..w.window_size() {
            if w.seen(cores[i as usize % cores.len()]) {
                done += 1;
            }
            if i + 1 < w.window_size() {
                assert!(w.verdict().is_none());
            }
        }
        assert_eq!(done, 1);
        let v = w.verdict().unwrap();
        assert_eq!((v.groups, v.active), (84, 84));
        assert_eq!(v.silent_mask, 0);
        assert_eq!(w.progress_pct(), 0);
    }

    #[test]
    fn a_dead_group_shows_and_comes_back_in_the_next_window() {
        let mut w = CoreWatch::new(&[(0, 127)]);
        let mut n = 0u32;
        while w.verdict().is_none() {
            let c = (n % 127) as u8; // never core 127
            w.seen(c + u8::from(c >= 100)); // 100 skipped instead
            n += 1;
        }
        assert_eq!(w.verdict().unwrap().silent().collect::<Vec<_>>(), vec![100]);
        assert_eq!(w.verdict().unwrap().active, 127);
        for i in 0..w.window_size() {
            w.seen((i % 128) as u8);
        }
        assert_eq!(w.verdict().unwrap().silent_mask, 0);
    }

    #[test]
    fn unlisted_cores_and_an_empty_profile_count_for_nothing() {
        let mut w = CoreWatch::new(NERD);
        for _ in 0..10_000 {
            assert!(!w.seen(50));
            assert!(!w.seen(200));
        }
        assert_eq!(w.progress_pct(), 0);
        let mut e = CoreWatch::new(&[]);
        assert!(!e.seen(0));
        assert_eq!((e.window_size(), e.progress_pct()), (0, 0));
        assert!(e.verdict().is_none());
        assert_eq!(CoreWatch::default(), e);
    }

    #[test]
    fn ranges_past_127_or_overlapping_count_each_core_once() {
        assert_eq!(CoreWatch::new(&[(120, 200)]).groups(), 8);
        assert_eq!(CoreWatch::new(&[(0, 10), (5, 15)]).groups(), 16);
        assert!(core::mem::size_of::<CoreWatch>() <= 96);
    }
}
