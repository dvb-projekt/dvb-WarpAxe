//! Which chain a job is for, and whether that is the coin the miner is
//! set to (docs/26).
//!
//! Stratum says nothing about the chain a job belongs to, and a pool
//! may hand out work of another SHA-256 chain on a Bitcoin connection
//! (Braiins: Qbit and BCH jobs from its hashrate market, ESP-Miner#1688).
//! A share that meets such a job's low target is a block there, not on
//! Bitcoin. What the job itself tells, offline and for every job:
//!
//! - its difficulty: Bitcoin's is about 145 T (Dec 2026), BCH's about
//!   1/270 of it, BSV, eCash, Qbit, DigiByte and FixedCoin far below.
//!   A job at or above [`BTC_FLOOR`], and not below a quarter of the
//!   highest difficulty seen on the connection (mutatrum's rule: a real
//!   retarget never drops by more than three quarters), is Bitcoin;
//!   anything else is not;
//! - for a job that is not Bitcoin, its coinbase narrows down the
//!   family: a segwit witness commitment (`OP_RETURN aa21a9ed…`) is a
//!   segwit chain (DigiByte, Qbit, a test network), none is one of the
//!   Bitcoin Cash line (BCH, BSV, eCash), and eCash's consensus-enforced
//!   miner-fund output names eCash itself. The commitment alone proves
//!   nothing: Qbit carries one, and a Bitcoin job for an empty block
//!   may lack it.
//!
//! BCH and BSV cannot be told apart from a job; that needs a look at an
//! explorer (docs/26, not built).

/// The lowest difficulty taken for Bitcoin: 10 T. Bitcoin passed it in
/// 2019; BCH, the largest of the others, is at about 0.5 T.
pub const BTC_FLOOR: f64 = 10e12;

/// A coin the setting offers, or `Other` for a ticker typed by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coin {
    /// Bitcoin.
    Btc,
    /// Bitcoin Cash.
    Bch,
    /// Bitcoin SV.
    Bsv,
    /// eCash.
    Xec,
    /// DigiByte (its SHA-256 algorithm).
    Dgb,
    /// FixedCoin.
    Fix,
    /// A ticker the firmware does not know: not checked.
    Other,
}

/// What a coin's jobs look like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    /// Bitcoin's difficulty.
    Bitcoin,
    /// Low difficulty, no witness commitment.
    Cash,
    /// Low difficulty with a witness commitment.
    Segwit,
    /// Low difficulty, either coinbase (FixedCoin: the commitment
    /// depends on the pool).
    AnyAlt,
}

impl Coin {
    /// The coins of the select list, in its order.
    pub const LISTED: [Coin; 6] = [
        Coin::Btc,
        Coin::Bch,
        Coin::Bsv,
        Coin::Xec,
        Coin::Dgb,
        Coin::Fix,
    ];

    /// The stored ticker; `None` for [`Coin::Other`].
    pub const fn ticker(self) -> Option<&'static str> {
        Some(match self {
            Coin::Btc => "BTC",
            Coin::Bch => "BCH",
            Coin::Bsv => "BSV",
            Coin::Xec => "XEC",
            Coin::Dgb => "DGB",
            Coin::Fix => "FIX",
            Coin::Other => return None,
        })
    }

    /// The coin a ticker names (as [`normalize`] leaves it, or as typed).
    pub fn of(ticker: &str) -> Coin {
        let t = normalize(ticker);
        Coin::LISTED
            .into_iter()
            .find(|c| c.ticker() == Some(t.as_str()))
            .unwrap_or(Coin::Other)
    }

    fn family(self) -> Option<Family> {
        Some(match self {
            Coin::Btc => Family::Bitcoin,
            Coin::Bch | Coin::Bsv | Coin::Xec => Family::Cash,
            Coin::Dgb => Family::Segwit,
            // Segwit from block 0, but whether its coinbase carries the
            // commitment depends on the pool: Mining-Dutch (about half
            // its blocks, Dec 2026) leaves it out of blocks without a
            // witness transaction, ckpool-based pools put it in. Its
            // jobs read as `cash` or `segwit`, so FIX fits both (docs/26).
            Coin::Fix => Family::AnyAlt,
            Coin::Other => return None,
        })
    }
}

/// Longest ticker kept from a hand-typed one.
pub const MAX_TICKER: usize = 12;

/// The ticker as stored from now on: the known coins under their
/// ticker (names and old tickers mapped: `XBT`, `BCHN`, `BCHA`,
/// `ECASH`, `DIGIBYTE` …), empty as `BTC`, anything else trimmed,
/// upper case, at most [`MAX_TICKER`] characters ("Other" in the web
/// UI). Applied when the config is read and patched, so the entries
/// stored before v0.1.54 move once and a profile's coin follows.
pub fn normalize(ticker: &str) -> String {
    let up: String = ticker
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TICKER * 2)
        .collect::<String>()
        .to_uppercase();
    let squeezed: String = up.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let known = match squeezed.as_str() {
        "" | "BTC" | "XBT" | "BITCOIN" => Some("BTC"),
        "BCH" | "BCHN" | "BCC" | "BITCOINCASH" => Some("BCH"),
        "BSV" | "BCHSV" | "BITCOINSV" => Some("BSV"),
        "XEC" | "ECASH" | "BCHA" => Some("XEC"),
        "DGB" | "DIGIBYTE" | "DGBSHA" | "DGBSHA256" => Some("DGB"),
        "FIX" | "FIXEDCOIN" => Some("FIX"),
        _ => None,
    };
    match known {
        Some(k) => k.into(),
        None => up.trim().chars().take(MAX_TICKER).collect(),
    }
}

/// The fallback pool's coin as stored: empty means "the same as the
/// main pool" (what a config from before v0.1.54 has, and the safer
/// reading: both pools on one coin is the common setup, and a block on
/// Bitcoin work is a Bitcoin block whatever is set); anything else as
/// [`normalize`].
pub fn normalize_fallback(ticker: &str) -> String {
    if !ticker.chars().any(char::is_alphanumeric) {
        String::new()
    } else {
        normalize(ticker)
    }
}

/// The coin of the pool in use: the main pool's `main`, or on the
/// fallback pool its own `fallback` (empty: the main pool's).
pub fn pool_coin<'a>(main: &'a str, fallback: &'a str, on_fallback: bool) -> &'a str {
    if on_fallback && !fallback.is_empty() {
        fallback
    } else {
        main
    }
}

/// What a job's coinbase carries that [`classify`] reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Marks {
    /// The coinbase could be read.
    pub read: bool,
    /// An output is a segwit witness commitment.
    pub witness: bool,
    /// An output pays eCash's miner fund.
    pub ecash_fund: bool,
    /// An output pays the miner's own address on a Bitcoin test network
    /// (testnet, signet, regtest): the work is Bitcoin, whatever its
    /// difficulty.
    pub test_net: bool,
}

/// eCash's miner fund (P2SH, consensus since 2020; the output every
/// eCash coinbase of late 2026 pays about 32 % to).
const ECASH_FUND: [u8; 23] = [
    0xa9, 0x14, 0xd3, 0x7c, 0x4c, 0x80, 0x9f, 0xe9, 0x84, 0x0e, 0x7b, 0xfa, 0x77, 0xb8, 0x6b, 0xd4,
    0x71, 0x63, 0xf6, 0xfb, 0x6c, 0x60, 0x87,
];

impl Marks {
    /// Note one output script.
    pub fn see(&mut self, script: &[u8]) {
        if script.len() >= 38 && script[..6] == [0x6a, 0x24, 0xaa, 0x21, 0xa9, 0xed] {
            self.witness = true;
        }
        if script == ECASH_FUND {
            self.ecash_fund = true;
        }
    }
}

/// What a job is for, as far as the job tells.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Seen {
    /// No job yet, or no readable difficulty.
    #[default]
    Unknown,
    /// Bitcoin's difficulty.
    Bitcoin,
    /// Not Bitcoin; the coinbase was not readable.
    NotBitcoin,
    /// Not Bitcoin, no witness commitment: BCH, BSV or eCash.
    Cash,
    /// Not Bitcoin, with eCash's miner fund.
    Ecash,
    /// Not Bitcoin, with a witness commitment: DigiByte, Qbit, a test
    /// network.
    Segwit,
}

impl Seen {
    /// The API's word.
    pub const fn word(self) -> &'static str {
        match self {
            Seen::Unknown => "",
            Seen::Bitcoin => "btc",
            Seen::NotBitcoin => "other",
            Seen::Cash => "cash",
            Seen::Ecash => "xec",
            Seen::Segwit => "segwit",
        }
    }

    /// From [`Seen::word`].
    pub fn parse(s: &str) -> Seen {
        match s {
            "btc" => Seen::Bitcoin,
            "other" => Seen::NotBitcoin,
            "cash" => Seen::Cash,
            "xec" => Seen::Ecash,
            "segwit" => Seen::Segwit,
            _ => Seen::Unknown,
        }
    }

    /// The chain as the event log, Discord and the displays name it:
    /// a ticker or the tickers it may be; empty when unknown.
    pub const fn label(self) -> &'static str {
        match self {
            Seen::Unknown => "",
            Seen::Bitcoin => "BTC",
            Seen::NotBitcoin => "?",
            Seen::Cash => "BCH/BSV/XEC",
            Seen::Ecash => "XEC",
            Seen::Segwit => "DGB/QBIT",
        }
    }

    /// Not Bitcoin, whatever it is.
    pub const fn not_bitcoin(self) -> bool {
        matches!(
            self,
            Seen::NotBitcoin | Seen::Cash | Seen::Ecash | Seen::Segwit
        )
    }
}

/// The classifier of one pool connection: the highest difficulty seen
/// on it for mutatrum's quarter rule. A new connection starts a new one.
#[derive(Debug, Clone, Copy, Default)]
pub struct Classifier {
    highest: f64,
}

/// Above this a job's difficulty is not believed (Bitcoin is near 1.5e14
/// in late 2026): one bogus nbits from a pool must not lift the highest
/// difficulty seen so far that every real Bitcoin job after it falls
/// below the quarter rule.
pub const MAX_DIFFICULTY: f64 = 1e18;

impl Classifier {
    /// For a new connection.
    pub const fn new() -> Self {
        Classifier { highest: 0.0 }
    }

    /// The class of a job of network difficulty `difficulty` (from its
    /// nbits) with these coinbase marks.
    pub fn job(&mut self, difficulty: f64, marks: Marks) -> Seen {
        if !(difficulty.is_finite() && difficulty > 0.0 && difficulty <= MAX_DIFFICULTY) {
            return Seen::Unknown;
        }
        if marks.test_net {
            return Seen::Bitcoin;
        }
        self.highest = self.highest.max(difficulty);
        if difficulty >= BTC_FLOOR && difficulty * 4.0 >= self.highest {
            return Seen::Bitcoin;
        }
        if !marks.read {
            Seen::NotBitcoin
        } else if marks.ecash_fund {
            Seen::Ecash
        } else if marks.witness {
            Seen::Segwit
        } else {
            Seen::Cash
        }
    }
}

/// The setting against what the pool sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// A ticker typed by hand: nothing to compare with.
    Unchecked,
    /// The job does not say enough (no job yet, the family not readable).
    Unknown,
    /// The jobs fit the coin set.
    Match,
    /// They do not.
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

/// Whether jobs of class `seen` fit the coin `expected`.
pub fn check(expected: Coin, seen: Seen) -> Check {
    let Some(family) = expected.family() else {
        return Check::Unchecked;
    };
    let fits = match (family, seen) {
        (_, Seen::Unknown) => return Check::Unknown,
        (Family::Bitcoin, s) => s == Seen::Bitcoin,
        (_, Seen::Bitcoin) => false,
        // Not Bitcoin, family unreadable: fits any other coin as far as
        // can be told.
        (_, Seen::NotBitcoin) => return Check::Unknown,
        (Family::AnyAlt, _) => true,
        (Family::Cash, Seen::Cash) => true,
        // The miner fund names eCash; a coinbase without it may still be
        // eCash (the fund can move), so XEC fits the whole Cash family.
        (Family::Cash, Seen::Ecash) => expected == Coin::Xec,
        (Family::Segwit, s) => s == Seen::Segwit,
        _ => false,
    };
    if fits {
        Check::Match
    } else {
        Check::Mismatch
    }
}

/// A block on a job of class `seen` is on another chain than the coin
/// set: the job is not Bitcoin and does not fit the coin. Such a block
/// is labelled, not hidden, and not counted with the coin's blocks. A
/// ticker typed by hand is never contradicted, nor a block on Bitcoin
/// work (it is a Bitcoin block, whatever the setting).
pub fn other_chain(expected: Coin, seen: Seen) -> bool {
    seen.not_bitcoin() && check(expected, seen) == Check::Mismatch
}

/// The coin a block found on a job of class `seen` is kept under: the
/// ticker set, `BTC` for a block on Bitcoin work (whatever coin is
/// picked from the list),
/// or for a block on another chain the chain's label, so that the
/// heights of the two (BCH, BSV and eCash are within a few thousand
/// blocks of Bitcoin) never count against each other. A label may stand
/// for several chains, so the firmware does not judge an other-chain
/// block against the pool's tip, nor drop one for its height.
pub fn block_coin(ticker: &str, seen: Seen) -> String {
    if other_chain(Coin::of(ticker), seen) {
        seen.label().into()
    } else if seen == Seen::Bitcoin && Coin::of(ticker) != Coin::Other {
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
    /// The pool's jobs stopped fitting the coin.
    Start,
    /// They fit again (or the setting stopped asking).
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

    /// The jobs do not fit now.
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

    const READ: Marks = Marks {
        read: true,
        witness: false,
        ecash_fund: false,
        test_net: false,
    };
    const WITNESS: Marks = Marks {
        read: true,
        witness: true,
        ecash_fund: false,
        test_net: false,
    };
    const ECASH: Marks = Marks {
        read: true,
        witness: false,
        ecash_fund: true,
        test_net: false,
    };

    #[test]
    fn stored_tickers_move_onto_the_list_once() {
        for (stored, now) in [
            ("BTC", "BTC"),
            ("", "BTC"),
            (" btc ", "BTC"),
            ("XBT", "BTC"),
            ("Bitcoin", "BTC"),
            ("bch", "BCH"),
            ("BCHN", "BCH"),
            ("Bitcoin Cash", "BCH"),
            ("bsv", "BSV"),
            ("BCHSV", "BSV"),
            ("eCash", "XEC"),
            ("BCHA", "XEC"),
            ("xec", "XEC"),
            ("DigiByte", "DGB"),
            ("dgb-sha256", "DGB"),
            ("FIX", "FIX"),
            ("FixedCoin", "FIX"),
            ("tbtc", "TBTC"),
            ("nmc", "NMC"),
            ("averyveryverylongticker", "AVERYVERYVER"),
        ] {
            assert_eq!(normalize(stored), now, "{stored}");
            // Once is enough: the stored form stays.
            assert_eq!(normalize(&normalize(stored)), now);
        }
        assert_eq!(Coin::of("ecash"), Coin::Xec);
        assert_eq!(Coin::of("TBTC"), Coin::Other);
        for c in Coin::LISTED {
            assert_eq!(Coin::of(c.ticker().unwrap()), c);
        }
        assert_eq!(Coin::Other.ticker(), None);
    }

    #[test]
    fn the_fallback_pool_has_its_own_coin_or_follows_the_main_pool() {
        // Stored before v0.1.54: nothing, which follows the main pool.
        assert_eq!(normalize_fallback(""), "");
        assert_eq!(normalize_fallback("  "), "");
        assert_eq!(
            normalize_fallback("-"),
            "",
            "no ticker in it: as the main pool"
        );
        assert_eq!(normalize_fallback("bch"), "BCH");
        assert_eq!(normalize_fallback("eCash"), "XEC");
        assert_eq!(normalize_fallback("tbtc"), "TBTC");
        assert_eq!(pool_coin("BTC", "", true), "BTC");
        assert_eq!(pool_coin("BCH", "", true), "BCH");
        assert_eq!(pool_coin("BTC", "BCH", true), "BCH");
        assert_eq!(pool_coin("BTC", "BCH", false), "BTC");
    }

    #[test]
    fn script_marks_are_read() {
        let mut m = Marks::default();
        let mut c = vec![0x6a, 0x24, 0xaa, 0x21, 0xa9, 0xed];
        c.extend([0x11; 32]);
        m.see(&[0x76, 0xa9]);
        assert_eq!(m, Marks::default());
        m.see(&c[..20]);
        assert!(!m.witness, "a cut commitment is not one");
        m.see(&c);
        assert!(m.witness);
        m.see(&ECASH_FUND);
        assert!(m.ecash_fund);
        let mut other = ECASH_FUND;
        other[5] ^= 1;
        let mut n = Marks::default();
        n.see(&other);
        assert!(!n.ecash_fund);
    }

    /// The chains as of 6 Dec 2026: nbits from their difficulty.
    fn d(nbits: u32) -> f64 {
        nbits_difficulty(nbits)
    }

    #[test]
    fn bitcoin_work_is_bitcoin_whatever_its_coinbase() {
        let mut c = Classifier::new();
        // Mainnet 2026 (about 145 T), with and without a commitment (an
        // empty block's job may have none), and a coinbase not read.
        let btc = d(0x1701_e2a0);
        assert!(btc > 140e12 && btc < 150e12, "{btc}");
        assert_eq!(c.job(btc, WITNESS), Seen::Bitcoin);
        assert_eq!(c.job(btc, READ), Seen::Bitcoin);
        assert_eq!(c.job(btc, Marks::default()), Seen::Bitcoin);
        // At the floor still; the difficulty of 2019 too.
        assert_eq!(Classifier::new().job(BTC_FLOOR, READ), Seen::Bitcoin);
    }

    #[test]
    fn fixedcoin_jobs_fit_fix_with_or_without_a_commitment() {
        // FixedCoin at height 60,340 (6 Dec 2026, nbits 0x19232934, about
        // 122 M): Mining-Dutch jobs pay one P2PKH output and carry no
        // witness commitment when the block has no witness transaction;
        // ckpool-based pools always put one in.
        let fix = d(0x1923_2934);
        assert!(fix > 100e6 && fix < 150e6, "{fix}");
        let mut c = Classifier::new();
        let no_commitment = c.job(fix, READ);
        let commitment = c.job(fix, WITNESS);
        assert_eq!((no_commitment, commitment), (Seen::Cash, Seen::Segwit));
        for s in [no_commitment, commitment] {
            assert_eq!(check(Coin::Fix, s), Check::Match);
            assert_eq!(check(Coin::Btc, s), Check::Mismatch);
        }
    }

    #[test]
    fn test_networks_paying_the_miner_are_bitcoin() {
        // testnet4 / signet / regtest: low difficulty and a witness
        // commitment, like Qbit; the coinbase pays the miner's tb1/bcrt1
        // address, so it is Bitcoin.
        let mut c = Classifier::new();
        let tn = Marks {
            test_net: true,
            ..WITNESS
        };
        assert_eq!(c.job(1.0, tn), Seen::Bitcoin);
        assert_eq!(c.job(2e9, tn), Seen::Bitcoin);
        assert_eq!(check(Coin::Btc, c.job(1.0, tn)), Check::Match);
        // Without that mark the same job is a segwit alt.
        assert_eq!(c.job(1.0, WITNESS), Seen::Segwit);
    }

    #[test]
    fn a_bogus_difficulty_does_not_poison_the_connection() {
        let mut c = Classifier::new();
        let btc = d(0x1701_e2a0);
        // nbits with a tiny target: far above any real difficulty.
        let bogus = d(0x0300_0001);
        assert!(bogus > MAX_DIFFICULTY, "{bogus}");
        assert_eq!(c.job(bogus, WITNESS), Seen::Unknown);
        assert_eq!(c.job(f64::INFINITY, WITNESS), Seen::Unknown);
        assert_eq!(c.job(btc, WITNESS), Seen::Bitcoin);
    }

    #[test]
    fn the_other_chains_are_not_bitcoin_and_their_family_shows() {
        let mut c = Classifier::new();
        // Qbit on a Braiins connection (ESP-Miner#1688, nbits 0x19021f73,
        // about 2 G): a witness commitment, and a ckpool tag.
        assert_eq!(c.job(d(0x1902_1f73), WITNESS), Seen::Segwit);
        // BCH (535 G), BSV (42 G): no commitment.
        assert_eq!(c.job(535e9, READ), Seen::Cash);
        assert_eq!(c.job(42.4e9, READ), Seen::Cash);
        // eCash (7.5 G) with its miner fund; without it the Cash family.
        assert_eq!(c.job(7.47e9, ECASH), Seen::Ecash);
        assert_eq!(c.job(7.47e9, READ), Seen::Cash);
        // FixedCoin (125 M), coinbase not readable.
        assert_eq!(c.job(125e6, Marks::default()), Seen::NotBitcoin);
        // No difficulty to go by.
        assert_eq!(c.job(0.0, READ), Seen::Unknown);
        assert_eq!(c.job(f64::NAN, READ), Seen::Unknown);
        // A test network or regtest has segwit and a tiny difficulty.
        assert_eq!(c.job(d(0x207f_ffff), WITNESS), Seen::Segwit);
    }

    #[test]
    fn below_a_quarter_of_the_highest_on_the_connection_is_not_bitcoin() {
        let mut c = Classifier::new();
        assert_eq!(c.job(145e12, WITNESS), Seen::Bitcoin);
        // A real retarget moves by less than that.
        assert_eq!(c.job(120e12, WITNESS), Seen::Bitcoin);
        assert_eq!(c.job(36.3e12, WITNESS), Seen::Bitcoin);
        // A chain above the floor but at a fraction of Bitcoin's.
        assert_eq!(c.job(36e12, WITNESS), Seen::Segwit);
        assert_eq!(c.job(20e12, READ), Seen::Cash);
        // A new connection starts over.
        let mut c = Classifier::new();
        assert_eq!(c.job(20e12, READ), Seen::Bitcoin);
    }

    #[test]
    fn the_setting_is_checked_against_the_family() {
        use Check::*;
        use Seen as S;
        let cases = [
            (Coin::Btc, S::Bitcoin, Match),
            (Coin::Btc, S::Cash, Mismatch),
            (Coin::Btc, S::Ecash, Mismatch),
            (Coin::Btc, S::Segwit, Mismatch),
            (Coin::Btc, S::NotBitcoin, Mismatch),
            (Coin::Btc, S::Unknown, Unknown),
            (Coin::Bch, S::Cash, Match),
            (Coin::Bch, S::Ecash, Mismatch),
            (Coin::Bch, S::Bitcoin, Mismatch),
            (Coin::Bch, S::Segwit, Mismatch),
            (Coin::Bch, S::NotBitcoin, Unknown),
            (Coin::Bsv, S::Cash, Match),
            (Coin::Xec, S::Ecash, Match),
            (Coin::Xec, S::Cash, Match),
            (Coin::Dgb, S::Segwit, Match),
            (Coin::Dgb, S::Cash, Mismatch),
            (Coin::Dgb, S::Bitcoin, Mismatch),
            (Coin::Fix, S::Segwit, Match),
            (Coin::Fix, S::Cash, Match),
            (Coin::Fix, S::Bitcoin, Mismatch),
            (Coin::Other, S::Bitcoin, Unchecked),
            (Coin::Other, S::Cash, Unchecked),
            (Coin::Other, S::Unknown, Unchecked),
        ];
        for (coin, seen, want) in cases {
            assert_eq!(check(coin, seen), want, "{coin:?} {seen:?}");
        }
    }

    #[test]
    fn a_block_on_another_chain_is_labelled_and_kept_apart() {
        // Set to BTC, Qbit work: another chain, kept under its label.
        assert!(other_chain(Coin::Btc, Seen::Segwit));
        assert_eq!(block_coin("BTC", Seen::Segwit), "DGB/QBIT");
        assert_eq!(block_coin("BTC", Seen::Cash), "BCH/BSV/XEC");
        assert_eq!(block_coin("BTC", Seen::NotBitcoin), "?");
        // Bitcoin work: a Bitcoin block, whatever the setting.
        assert!(!other_chain(Coin::Btc, Seen::Bitcoin));
        assert!(!other_chain(Coin::Bch, Seen::Bitcoin));
        assert_eq!(block_coin("BTC", Seen::Bitcoin), "BTC");
        assert_eq!(block_coin("BCH", Seen::Bitcoin), "BTC");
        assert_eq!(block_coin("TBTC", Seen::Bitcoin), "TBTC");
        // Set to BCH and mining BCH: the coin's own block.
        assert!(!other_chain(Coin::Bch, Seen::Cash));
        assert_eq!(block_coin("BCH", Seen::Cash), "BCH");
        // Set to BCH, eCash work: another chain.
        assert_eq!(block_coin("BCH", Seen::Ecash), "XEC");
        // Unknown: as before.
        assert_eq!(block_coin("BTC", Seen::Unknown), "BTC");
        // A hand-typed ticker is never contradicted.
        assert!(!other_chain(Coin::Other, Seen::Segwit));
        assert_eq!(block_coin("TBTC", Seen::Segwit), "TBTC");
        for s in [
            Seen::Unknown,
            Seen::Bitcoin,
            Seen::NotBitcoin,
            Seen::Cash,
            Seen::Ecash,
            Seen::Segwit,
        ] {
            assert_eq!(Seen::parse(s.word()), s);
        }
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
        // The setting switched to a hand-typed ticker: over.
        assert_eq!(w.job(Check::Unchecked, 700), Tell::End);
        assert_eq!(w.job(Check::Unchecked, 701), Tell::Nothing);
    }
}
