//! Whether a job is Bitcoin work, for a pool whose coin is set to BTC
//! (docs/26).
//!
//! Stratum says nothing about the chain a job belongs to, and a pool
//! may hand out work of another SHA-256 chain on a Bitcoin connection
//! (Braiins: Qbit and BCH jobs from its hashrate market, ESP-Miner#1688).
//! A share that meets such a job's low target is a block there, not on
//! Bitcoin. The check runs only while the coin of the pool in use is
//! BTC ([`checks`]); any other ticker is only the unit of the amounts,
//! as before v0.1.54.
//!
//! What the job itself tells, offline and for every job, is its
//! difficulty: Bitcoin's is about 145 T (Dec 2026), BCH's about 1/270
//! of it, BSV, eCash, Qbit, DigiByte and FixedCoin far below. A job at
//! or above [`BTC_FLOOR`], and not below a quarter of the highest
//! difficulty seen on the connection (mutatrum's rule: a real retarget
//! never drops by more than three quarters), is Bitcoin; one below
//! the floor is not. One at or above the floor but below the quarter
//! rule is not believed (unknown, which counts as Bitcoin for a find):
//! no other chain is that high, and a real Bitcoin job must never read
//! as another chain's. A job on a Bitcoin test network that pays the miner's own
//! test address is Bitcoin whatever its difficulty. Which other chain
//! a job is for is not told: no service on the internet is asked.

/// The lowest difficulty taken for Bitcoin: 10 T. Bitcoin passed it in
/// 2019; BCH, the largest of the others, is at about 0.5 T.
pub const BTC_FLOOR: f64 = 10e12;

/// Above this a job's difficulty is not believed (Bitcoin is near 1.5e14
/// in late 2026): one bogus nbits from a pool must not lift the highest
/// difficulty seen so far that every real Bitcoin job after it falls
/// below the quarter rule (which then makes them unknown, not "not
/// Bitcoin", but still clears the dashboard's check).
pub const MAX_DIFFICULTY: f64 = 1e18;

/// The pool's work is checked: the ticker is BTC (trimmed, any case) or
/// empty, which has always meant BTC.
pub fn checks(ticker: &str) -> bool {
    let t = ticker.trim();
    t.is_empty() || t.eq_ignore_ascii_case("BTC")
}

/// The coin of the pool in use: the main pool's `main`, or on the
/// fallback pool its own `fallback`.
pub fn pool_coin<'a>(main: &'a str, fallback: &'a str, on_fallback: bool) -> &'a str {
    if on_fallback {
        fallback
    } else {
        main
    }
}

/// What a job is, as far as its difficulty tells.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Seen {
    /// No job yet, or no believable difficulty.
    #[default]
    Unknown,
    /// Bitcoin work.
    Bitcoin,
    /// Not Bitcoin work.
    NotBitcoin,
}

impl Seen {
    /// The API's word.
    pub const fn word(self) -> &'static str {
        match self {
            Seen::Unknown => "",
            Seen::Bitcoin => "btc",
            Seen::NotBitcoin => "notbtc",
        }
    }
}

/// The class of a job that is not on record (an earlier session's): by
/// its difficulty alone, without the quarter rule or the test-network
/// mark.
pub fn by_difficulty(difficulty: f64) -> Seen {
    if !(difficulty.is_finite() && difficulty > 0.0 && difficulty <= MAX_DIFFICULTY) {
        Seen::Unknown
    } else if difficulty >= BTC_FLOOR {
        Seen::Bitcoin
    } else {
        Seen::NotBitcoin
    }
}

/// The classifier of one pool connection: the highest difficulty seen
/// on it for mutatrum's quarter rule. A new connection starts a new one.
#[derive(Debug, Clone, Copy, Default)]
pub struct Classifier {
    /// The highest difficulty of Bitcoin's scale (at or above
    /// [`BTC_FLOOR`]) seen on the connection.
    highest: f64,
    /// Jobs in a row more than four times above `highest`.
    rise: u8,
}

impl Classifier {
    /// For a new connection.
    pub const fn new() -> Self {
        Classifier {
            highest: 0.0,
            rise: 0,
        }
    }

    /// The class of a job of network difficulty `difficulty` (from its
    /// nbits); `test_net` its coinbase pays the miner's own address on
    /// a Bitcoin test network (testnet, signet, regtest).
    pub fn job(&mut self, difficulty: f64, test_net: bool) -> Seen {
        if by_difficulty(difficulty) == Seen::Unknown {
            return Seen::Unknown;
        }
        if test_net {
            return Seen::Bitcoin;
        }
        if difficulty < BTC_FLOOR {
            return Seen::NotBitcoin;
        }
        // Bitcoin's difficulty rises by at most four times per retarget:
        // one job far above that is not believed (a bad nbits must not
        // turn every Bitcoin job after it into "not Bitcoin" until the
        // next reconnect); the next job that agrees is.
        if self.highest > 0.0 && difficulty > self.highest * 4.0 {
            self.rise = self.rise.saturating_add(1);
            if self.rise < 2 {
                return Seen::Unknown;
            }
        }
        self.rise = 0;
        self.highest = self.highest.max(difficulty);
        // mutatrum's quarter rule. A job of 10 T or more below a quarter
        // of the highest is not believed either way: no other chain is
        // that high, and a bogus first nbits (no rise check yet) must
        // never turn real Bitcoin jobs into "not Bitcoin".
        if difficulty * 4.0 >= self.highest {
            Seen::Bitcoin
        } else {
            Seen::Unknown
        }
    }
}

/// The setting against what the pool sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// The coin is not BTC: not checked.
    Unchecked,
    /// No job yet, or no believable difficulty.
    Unknown,
    /// Bitcoin work.
    Match,
    /// Not Bitcoin work while BTC is set.
    Mismatch,
}

impl Check {
    /// The API's word.
    pub const fn word(self) -> &'static str {
        match self {
            Check::Unchecked => "unchecked",
            Check::Unknown => "unknown",
            Check::Match => "match",
            Check::Mismatch => "mismatch",
        }
    }
}

/// The check of a job of class `seen` for a pool whose coin is `ticker`.
pub fn check(ticker: &str, seen: Seen) -> Check {
    if !checks(ticker) {
        return Check::Unchecked;
    }
    match seen {
        Seen::Unknown => Check::Unknown,
        Seen::Bitcoin => Check::Match,
        Seen::NotBitcoin => Check::Mismatch,
    }
}

/// A block on a job of class `seen` is not a Bitcoin block although the
/// coin is set to BTC: labelled "not Bitcoin", not hidden, and not
/// counted with the Bitcoin blocks.
pub fn other_chain(ticker: &str, seen: Seen) -> bool {
    check(ticker, seen) == Check::Mismatch
}

/// What a block that is not Bitcoin is kept under in the block record
/// (`coin`): never a ticker, so its height never counts against a
/// Bitcoin block's, and an older firmware's web UI shows it as such.
pub const NOT_BTC: &str = "not BTC";

/// The coin a block found on a job of class `seen` is kept under:
/// [`NOT_BTC`] for one that is not Bitcoin while BTC is set, `BTC` for
/// the others while BTC is set, else the ticker as set.
pub fn block_coin(ticker: &str, seen: Seen) -> String {
    if other_chain(ticker, seen) {
        NOT_BTC.into()
    } else if checks(ticker) {
        "BTC".into()
    } else {
        ticker.into()
    }
}

/// The mismatch events (start and end) are written at most once per
/// this many seconds of uptime: a pool that switches chains every few
/// jobs must not wear the flash. When a start was not written, its end
/// is not either.
pub const MISMATCH_EVENT_S: u64 = 600;

/// What to write after a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tell {
    /// No event.
    Nothing,
    /// The pool's work stopped being Bitcoin.
    Start,
    /// It is Bitcoin again, or the check stopped (another coin set).
    End,
}

/// Mismatch on and off, rate-limited.
#[derive(Debug, Clone, Copy, Default)]
pub struct MismatchWatch {
    on: bool,
    told: bool,
    last_told: Option<u64>,
}

impl MismatchWatch {
    /// Nothing seen yet.
    pub const fn new() -> Self {
        MismatchWatch {
            on: false,
            told: false,
            last_told: None,
        }
    }

    /// The work is not Bitcoin now.
    pub const fn on(&self) -> bool {
        self.on
    }

    /// One job's check at uptime second `now`.
    pub fn job(&mut self, c: Check, now: u64) -> Tell {
        match c {
            Check::Mismatch if !self.on => {
                self.on = true;
                let due = self
                    .last_told
                    .is_none_or(|t| now.saturating_sub(t) >= MISMATCH_EVENT_S);
                if due {
                    self.told = true;
                    self.last_told = Some(now);
                    Tell::Start
                } else {
                    Tell::Nothing
                }
            }
            Check::Match | Check::Unchecked if self.on => {
                self.on = false;
                if std::mem::take(&mut self.told) {
                    Tell::End
                } else {
                    Tell::Nothing
                }
            }
            _ => Tell::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coinbase::nbits_difficulty;

    fn d(nbits: u32) -> f64 {
        nbits_difficulty(nbits)
    }

    #[test]
    fn only_btc_is_checked() {
        for t in ["BTC", "btc", " Btc ", "", "  "] {
            assert!(checks(t), "{t:?}");
        }
        for t in ["BCH", "XBT", "TBTC", "FIX", "BTC2", "B TC"] {
            assert!(!checks(t), "{t:?}");
            for s in [Seen::Unknown, Seen::Bitcoin, Seen::NotBitcoin] {
                assert_eq!(check(t, s), Check::Unchecked);
                assert!(!other_chain(t, s));
                assert_eq!(block_coin(t, s), t, "the ticker as set");
            }
        }
    }

    #[test]
    fn the_fallback_pool_has_its_own_coin() {
        assert_eq!(pool_coin("BTC", "BCH", true), "BCH");
        assert_eq!(pool_coin("BTC", "BCH", false), "BTC");
        assert_eq!(pool_coin("BCH", "BTC", true), "BTC");
    }

    #[test]
    fn bitcoin_work_is_bitcoin() {
        let mut c = Classifier::new();
        // Mainnet 2026 (about 145 T).
        let btc = d(0x1701_e2a0);
        assert!(btc > 140e12 && btc < 150e12, "{btc}");
        assert_eq!(c.job(btc, false), Seen::Bitcoin);
        // At the floor still; the difficulty of 2019 too.
        assert_eq!(Classifier::new().job(BTC_FLOOR, false), Seen::Bitcoin);
        assert_eq!(check("BTC", Seen::Bitcoin), Check::Match);
    }

    #[test]
    fn the_other_chains_are_not_bitcoin() {
        let mut c = Classifier::new();
        // Qbit on a Braiins connection (ESP-Miner#1688, nbits 0x19021f73,
        // about 2 G), BCH (535 G), BSV (42 G), eCash (7.5 G), FixedCoin
        // (nbits 0x19232934, about 122 M), regtest.
        for diff in [
            d(0x1902_1f73),
            535e9,
            42.4e9,
            7.47e9,
            d(0x1923_2934),
            d(0x207f_ffff),
        ] {
            assert_eq!(c.job(diff, false), Seen::NotBitcoin, "{diff}");
        }
        assert_eq!(check("BTC", Seen::NotBitcoin), Check::Mismatch);
        assert_eq!(check("", Seen::NotBitcoin), Check::Mismatch);
        // No difficulty to go by.
        assert_eq!(c.job(0.0, false), Seen::Unknown);
        assert_eq!(c.job(f64::NAN, false), Seen::Unknown);
        assert_eq!(check("BTC", Seen::Unknown), Check::Unknown);
    }

    #[test]
    fn test_networks_paying_the_miner_are_bitcoin() {
        // testnet4 / signet / regtest: a tiny difficulty, but the
        // coinbase pays the miner's tb1/bcrt1 address.
        let mut c = Classifier::new();
        assert_eq!(c.job(1.0, true), Seen::Bitcoin);
        assert_eq!(c.job(2e9, true), Seen::Bitcoin);
        // Without that mark the same job is not Bitcoin.
        assert_eq!(c.job(1.0, false), Seen::NotBitcoin);
        // The mark does not make a bogus difficulty believable.
        assert_eq!(c.job(0.0, true), Seen::Unknown);
    }

    #[test]
    fn a_bogus_difficulty_does_not_poison_the_connection() {
        let mut c = Classifier::new();
        let btc = d(0x1701_e2a0);
        // nbits with a tiny target: far above any real difficulty.
        let bogus = d(0x0300_0001);
        assert!(bogus > MAX_DIFFICULTY, "{bogus}");
        assert_eq!(c.job(bogus, false), Seen::Unknown);
        assert_eq!(c.job(f64::INFINITY, false), Seen::Unknown);
        assert_eq!(c.job(btc, false), Seen::Bitcoin);
        // Far above a retarget's rise but believable as a number: one
        // such job is not believed and leaves the connection as it was.
        assert_eq!(c.job(1e17, false), Seen::Unknown);
        assert_eq!(c.job(btc, false), Seen::Bitcoin);
        // Two in a row are what the pool sends: the new level holds.
        assert_eq!(c.job(1e17, false), Seen::Unknown);
        assert_eq!(c.job(1e17, false), Seen::Bitcoin);
        // Below a quarter of it, a job of 10 T or more is not believed,
        // so a real Bitcoin job is never called "not Bitcoin".
        assert_eq!(c.job(btc, false), Seen::Unknown);
        // A bogus first job (no rise check yet) cannot do it either.
        let mut c = Classifier::new();
        assert_eq!(c.job(1e17, false), Seen::Bitcoin);
        assert_eq!(c.job(btc, false), Seen::Unknown);
        // Jobs of other chains in between do not raise the level.
        let mut c = Classifier::new();
        assert_eq!(c.job(535e9, false), Seen::NotBitcoin);
        assert_eq!(c.job(btc, false), Seen::Bitcoin);
    }

    #[test]
    fn below_a_quarter_of_the_highest_on_the_connection_is_not_believed() {
        let mut c = Classifier::new();
        assert_eq!(c.job(145e12, false), Seen::Bitcoin);
        // A real retarget moves by less than that.
        assert_eq!(c.job(120e12, false), Seen::Bitcoin);
        assert_eq!(c.job(36.3e12, false), Seen::Bitcoin);
        // Above the floor but at a fraction of the highest: no chain is
        // there today, so it is not believed either way.
        assert_eq!(c.job(36e12, false), Seen::Unknown);
        // A new connection starts over.
        let mut c = Classifier::new();
        assert_eq!(c.job(20e12, false), Seen::Bitcoin);
    }

    #[test]
    fn a_job_not_on_record_goes_by_its_difficulty() {
        assert_eq!(by_difficulty(145e12), Seen::Bitcoin);
        assert_eq!(by_difficulty(535e9), Seen::NotBitcoin);
        assert_eq!(by_difficulty(0.0), Seen::Unknown);
        assert_eq!(by_difficulty(2e18), Seen::Unknown);
    }

    #[test]
    fn a_block_that_is_not_bitcoin_is_kept_apart() {
        assert!(other_chain("BTC", Seen::NotBitcoin));
        assert_eq!(block_coin("BTC", Seen::NotBitcoin), NOT_BTC);
        assert_eq!(block_coin("btc", Seen::NotBitcoin), NOT_BTC);
        // Bitcoin work, or nothing to go by: a Bitcoin block, as before.
        for s in [Seen::Bitcoin, Seen::Unknown] {
            assert!(!other_chain("BTC", s));
            assert_eq!(block_coin("BTC", s), "BTC");
            assert_eq!(block_coin("", s), "BTC");
        }
        assert!(
            !checks(NOT_BTC),
            "never read back as a ticker that is checked"
        );
    }

    #[test]
    fn mismatch_events_are_rate_limited_and_paired() {
        let mut w = MismatchWatch::new();
        assert_eq!(w.job(Check::Match, 10), Tell::Nothing);
        assert_eq!(w.job(Check::Mismatch, 20), Tell::Start);
        assert!(w.on());
        // Once per stretch; unknown jobs change nothing.
        assert_eq!(w.job(Check::Mismatch, 21), Tell::Nothing);
        assert_eq!(w.job(Check::Unknown, 22), Tell::Nothing);
        assert!(w.on());
        assert_eq!(w.job(Check::Match, 30), Tell::End);
        assert!(!w.on());
        // Another stretch within ten minutes: not written, nor its end.
        assert_eq!(w.job(Check::Mismatch, 100), Tell::Nothing);
        assert!(w.on(), "still shown on the dashboard");
        assert_eq!(w.job(Check::Match, 110), Tell::Nothing);
        // After ten minutes again.
        assert_eq!(w.job(Check::Mismatch, 20 + MISMATCH_EVENT_S), Tell::Start);
        // The setting switched to another coin: over.
        assert_eq!(w.job(Check::Unchecked, 700), Tell::End);
        assert_eq!(w.job(Check::Unchecked, 701), Tell::Nothing);
    }
}
