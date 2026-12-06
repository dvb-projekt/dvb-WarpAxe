//! The explorer lookup (docs/26): which services are asked about a
//! job's previous block, the owner's own URL, what an answer means, and
//! when to ask. The firmware's `lookup` thread does the network part.
//!
//! The job's class ([`crate::coin::Seen`]) says "not Bitcoin" and the
//! family; whether the previous block is on BCH, BSV or eCash only a
//! node of that chain can say. Off by default: the explorer learns the
//! miner's address, the chain and when.

use crate::coin::{Check, Coin, Seen};
use crate::sha256d;

/// How a service is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint<'a> {
    /// Electrum / Fulcrum JSON-RPC, one JSON object per line:
    /// `blockchain.header.get` with the hash, or
    /// `blockchain.block.header` with the height where the server does
    /// not know the first.
    Electrum {
        /// Server name.
        host: &'a str,
        /// Its port (50002 for TLS by custom).
        port: u16,
        /// Over TLS (else plain TCP, for a node on the LAN).
        tls: bool,
    },
    /// An HTTP(S) GET.
    Http {
        /// The address, `{hash}` replaced by the hash (display order,
        /// lower case).
        template: &'a str,
        /// The service answers 400 for a hash it does not know
        /// (WhatsOnChain), not 404.
        missing_400: bool,
    },
}

/// A built-in service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Service {
    /// For the log and the API.
    pub name: &'static str,
    /// How to ask it.
    pub endpoint: Endpoint<'static>,
}

const fn fulcrum(host: &'static str) -> Service {
    Service {
        name: host,
        endpoint: Endpoint::Electrum {
            host,
            port: 50002,
            tls: true,
        },
    }
}

/// BCH's Fulcrum servers (volunteers, Fulcrum 2.1, checked 2026-12-06),
/// taken in turn.
const BCH_FULCRUM: [Service; 3] = [
    fulcrum("bch.imaginary.cash"),
    fulcrum("bch.loping.net"),
    fulcrum("electrum.imaginary.cash"),
];

const BITCORE: Service = Service {
    name: "api.bitcore.io",
    endpoint: Endpoint::Http {
        template: "https://api.bitcore.io/api/BCH/mainnet/block/{hash}",
        missing_400: false,
    },
};

const WHATSONCHAIN: Service = Service {
    name: "api.whatsonchain.com",
    endpoint: Endpoint::Http {
        template: "https://api.whatsonchain.com/v1/bsv/main/block/{hash}/header",
        missing_400: true,
    },
};

const BITAILS: Service = Service {
    name: "api.bitails.io",
    endpoint: Endpoint::Http {
        template: "https://api.bitails.io/block/{hash}/header",
        missing_400: false,
    },
};

const CHRONIK: Service = Service {
    name: "chronik.e.cash",
    endpoint: Endpoint::Http {
        template: "https://chronik.e.cash/block-header/{hash}",
        missing_400: false,
    },
};

const ABC_ELECTRUM: Service = fulcrum("electrum.bitcoinabc.org");

/// The built-in services for `chain`, primary first, at most two: a
/// lookup asks the second only when the first cannot answer. `turn`
/// rotates BCH's Fulcrum servers from one lookup to the next. None for
/// Bitcoin (told offline) and for chains without a known public API
/// (DGB, FIX, Qbit, a hand-typed ticker): those need the own URL.
pub fn services(chain: Coin, turn: usize) -> Vec<Service> {
    match chain {
        Coin::Bch => vec![BCH_FULCRUM[turn % BCH_FULCRUM.len()], BITCORE],
        Coin::Bsv => vec![WHATSONCHAIN, BITAILS],
        Coin::Xec => vec![CHRONIK, ABC_ELECTRUM],
        Coin::Btc | Coin::Dgb | Coin::Fix | Coin::Other => Vec::new(),
    }
}

/// The owner's own service (`coinLookupUrl`): a node or explorer of the
/// coin set for that pool. It replaces the built-in services.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnUrl {
    /// `electrums://host:port` (TLS) or `electrum://host:port` (plain,
    /// for a node on the LAN).
    Electrum {
        /// Server name or address.
        host: String,
        /// Its port (default 50002 with TLS, 50001 without).
        port: u16,
        /// `electrums://`.
        tls: bool,
    },
    /// `https://…{hash}…` or `http://…{hash}…`.
    Http {
        /// The address with `{hash}` in it.
        template: String,
    },
}

/// Longest own URL kept.
pub const MAX_URL: usize = 160;

impl OwnUrl {
    /// From the setting: `Ok(None)` when empty; an error text for the
    /// API when it is none of the forms.
    pub fn parse(s: &str) -> Result<Option<OwnUrl>, &'static str> {
        let s = s.trim();
        if s.is_empty() {
            return Ok(None);
        }
        if s.len() > MAX_URL || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err("at most 160 characters, no spaces");
        }
        let lower = s.to_ascii_lowercase();
        for (scheme, tls) in [("electrums://", true), ("electrum://", false)] {
            if let Some(rest) = lower.strip_prefix(scheme) {
                let rest = rest.trim_end_matches('/');
                let default = if tls { 50002 } else { 50001 };
                // `[v6]:port`, `[v6]`, `host:port` or `host`.
                let (host, port) = if let Some(v6) = rest.strip_prefix('[') {
                    let (h, after) = v6.split_once(']').ok_or("electrums://[address]:port")?;
                    match after.strip_prefix(':') {
                        Some(p) => (h, p.parse::<u16>().map_err(|_| "the port is a number")?),
                        None if after.is_empty() => (h, default),
                        None => return Err("electrums://[address]:port"),
                    }
                } else {
                    match rest.split_once(':') {
                        Some((h, p)) => (h, p.parse::<u16>().map_err(|_| "the port is a number")?),
                        None => (rest, default),
                    }
                };
                if host.is_empty() || host.contains('/') || port == 0 {
                    return Err("electrums://host:port");
                }
                return Ok(Some(OwnUrl::Electrum {
                    host: host.into(),
                    port,
                    tls,
                }));
            }
        }
        if (lower.starts_with("https://") || lower.starts_with("http://")) && s.contains("{hash}") {
            let host = s.split("://").nth(1).unwrap_or("");
            if host.starts_with('{') || host.starts_with('/') || host.is_empty() {
                return Err("a host after the scheme");
            }
            return Ok(Some(OwnUrl::Http { template: s.into() }));
        }
        Err("electrums://host:port or an https:// address with {hash}")
    }

    /// As an endpoint (borrowing the URL).
    pub fn endpoint(&self) -> Endpoint<'_> {
        match self {
            OwnUrl::Electrum { host, port, tls } => Endpoint::Electrum {
                host,
                port: *port,
                tls: *tls,
            },
            OwnUrl::Http { template } => Endpoint::Http {
                template,
                missing_400: false,
            },
        }
    }
}

/// The chains to ask about a job of class `seen` with the coin `set`,
/// in order: the coin set first if it is one of them, then the rest of
/// the family. Empty for Bitcoin work and for a class no built-in
/// service covers (`segwit`: DGB, Qbit). With an own URL only the coin
/// set is asked (the URL is that coin's node), never for BTC.
pub fn chains(set: Coin, seen: Seen, own: bool) -> Vec<Coin> {
    if !seen.not_bitcoin() {
        return Vec::new();
    }
    if own {
        // A hand-typed ticker ("Other") is never checked.
        return if matches!(set, Coin::Btc | Coin::Other) {
            Vec::new()
        } else {
            vec![set]
        };
    }
    let family: &[Coin] = match seen {
        Seen::Cash | Seen::NotBitcoin => &[Coin::Bch, Coin::Bsv, Coin::Xec],
        Seen::Ecash => &[Coin::Xec],
        _ => &[],
    };
    let mut v: Vec<Coin> = family.to_vec();
    if let Some(i) = v.iter().position(|c| *c == set) {
        let c = v.remove(i);
        v.insert(0, c);
    }
    v
}

/// One service's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// The block is on that chain.
    Found,
    /// The service says it does not know the block.
    Missing,
    /// No answer that says either: an error, a timeout, a refusal, a
    /// rate limit, a body that does not show the block.
    Unclear,
}

/// Whether `header` (80 bytes) is the block `hash` (header byte order).
fn header_is(header: &[u8], hash: &[u8; 32]) -> bool {
    header.len() == 80 && sha256d(header) == *hash
}

/// Whether hex text holds the 80-byte header of `hash` somewhere (a
/// header without the hash beside it: Bitails, Electrum).
fn hex_header_in(text: &str, hash: &[u8; 32]) -> bool {
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_hexdigit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && b[i].is_ascii_hexdigit() {
            i += 1;
        }
        if i - start == 160 {
            if let Ok(h) = hex::decode(&text[start..i]) {
                if header_is(&h, hash) {
                    return true;
                }
            }
        }
    }
    false
}

/// An HTTP answer about `hash` (header byte order). Found: a 2xx whose
/// body carries the block's header (160 hex characters, Chronik's
/// protobuf `0a 50` + 80 bytes, or the 80 bytes alone), or, unless it is
/// an HTML page, names the hash as a quoted JSON string (display order,
/// any case). A web page may echo the hash it was asked about, so a page
/// counts only with the header. Missing: 404, or 400 where the service
/// answers so. Anything else is unclear, never "missing".
pub fn http_answer(status: u16, body: &[u8], hash: &[u8; 32], missing_400: bool) -> Answer {
    if (200..300).contains(&status) {
        if body.len() == 82 && body[0] == 0x0a && body[1] == 0x50 && header_is(&body[2..], hash) {
            return Answer::Found;
        }
        if header_is(body, hash) {
            return Answer::Found;
        }
        let text = String::from_utf8_lossy(body).to_ascii_lowercase();
        let page = text.trim_start().starts_with('<');
        let quoted = format!("\"{}\"", crate::block::hash_hex(hash));
        if (!page && text.contains(&quoted)) || hex_header_in(&text, hash) {
            return Answer::Found;
        }
        return Answer::Unclear;
    }
    match status {
        404 => Answer::Missing,
        400 if missing_400 => Answer::Missing,
        _ => Answer::Unclear,
    }
}

/// The first Electrum line: the protocol range the methods need.
pub fn electrum_hello() -> String {
    "{\"id\":0,\"method\":\"server.version\",\"params\":[\"warpaxe\",[\"1.4\",\"1.6\"]]}\n".into()
}

/// Ask for the header of `hash` (Electrum-Cash 1.5.2 and later).
pub fn electrum_by_hash(hash: &[u8; 32]) -> String {
    format!(
        "{{\"id\":1,\"method\":\"blockchain.header.get\",\"params\":[\"{}\"]}}\n",
        crate::block::hash_hex(hash)
    )
}

/// Ask for the header at `height` (every Electrum server).
pub fn electrum_by_height(height: u64) -> String {
    format!("{{\"id\":2,\"method\":\"blockchain.block.header\",\"params\":[{height}]}}\n")
}

/// An Electrum answer line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rpc {
    /// A verdict.
    Answer(Answer),
    /// The server does not know the method: ask by height.
    NoMethod,
}

/// What an Electrum line says about `hash` (header byte order).
/// `blockchain.header.get` answers `{"hex": …}` or an error "not found";
/// `blockchain.block.header` answers the hex of the block at the height,
/// which is `hash` or another block (then `hash` is not on this chain
/// at that height: missing).
pub fn electrum_answer(line: &str, hash: &[u8; 32], by_height: bool) -> Rpc {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
        return Rpc::Answer(Answer::Unclear);
    };
    if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
        let code = e.get("code").and_then(|c| c.as_i64()).unwrap_or(0);
        let msg = e
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if code == -32601 || msg.contains("unknown method") || msg.contains("method not found") {
            return Rpc::NoMethod;
        }
        if !by_height && msg.contains("not found") {
            return Rpc::Answer(Answer::Missing);
        }
        return Rpc::Answer(Answer::Unclear);
    }
    let r = v.get("result");
    let hex = r
        .and_then(|r| r.get("hex"))
        .or(r)
        .and_then(|h| h.as_str())
        .unwrap_or("");
    let Ok(header) = hex::decode(hex) else {
        return Rpc::Answer(Answer::Unclear);
    };
    if header.len() != 80 {
        return Rpc::Answer(Answer::Unclear);
    }
    Rpc::Answer(if header_is(&header, hash) {
        Answer::Found
    } else if by_height {
        Answer::Missing
    } else {
        // Asked by hash, answered with another block: a broken server.
        Answer::Unclear
    })
}

/// The services that have shown they work: each has answered "found"
/// at least once since the settings last changed. Until then a service's
/// "missing" counts as unclear: a mistyped own URL or an API path that
/// moved answers 404 to everything, and must not make the coin's own
/// blocks another chain's. Most work is on the coin set, so a working
/// service proves itself with its first lookups.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Proven(Vec<&'static str>);

impl Proven {
    /// None proven yet.
    pub const fn new() -> Self {
        Proven(Vec::new())
    }

    /// Service `who`'s answer as it counts: "found" proves it; "missing"
    /// from a service not proven yet is unclear.
    pub fn judge(&mut self, who: &'static str, a: Answer) -> Answer {
        match a {
            Answer::Found => {
                if !self.0.contains(&who) {
                    self.0.push(who);
                }
                Answer::Found
            }
            Answer::Missing if !self.0.contains(&who) => Answer::Unclear,
            a => a,
        }
    }
}

/// A whole lookup's result for one previous block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// On this chain.
    On(Coin),
    /// None of the chains asked has it (each said so).
    NotFound,
    /// Not checkable: no service gave a clear answer.
    Unclear,
}

impl Verdict {
    /// From the answers per chain in the order asked: the first found
    /// names it; all missing is "not found"; otherwise unclear.
    pub fn of(answers: &[(Coin, Answer)]) -> Verdict {
        if let Some((c, _)) = answers.iter().find(|(_, a)| *a == Answer::Found) {
            return Verdict::On(*c);
        }
        if !answers.is_empty() && answers.iter().all(|(_, a)| *a == Answer::Missing) {
            Verdict::NotFound
        } else {
            Verdict::Unclear
        }
    }

    /// The API's word (`coinLookupState`) for this verdict on work of
    /// class `seen` with the coin `set` (`own`: an own URL is set):
    /// "named"; "notfound" when the coin set was among the chains asked
    /// ("not BCH"); "elsewhere" when it was not (BTC set, cash work on
    /// none of BCH, BSV, eCash); "unclear".
    pub fn word(self, set: Coin, seen: Seen, own: bool) -> &'static str {
        match self {
            Verdict::On(_) => "named",
            Verdict::NotFound if chains(set, seen, own).contains(&set) => "notfound",
            Verdict::NotFound => "elsewhere",
            Verdict::Unclear => "unclear",
        }
    }
}

/// The offline check (`coin::check`) with a lookup's verdict: a chain
/// named decides match or mismatch; "not found" on the coin set is a
/// mismatch; unclear changes nothing. A hand-typed ticker is never
/// contradicted.
pub fn refine(set: Coin, offline: Check, verdict: Option<Verdict>) -> Check {
    if set == Coin::Other || offline == Check::Unchecked {
        return offline;
    }
    match verdict {
        Some(Verdict::On(c)) if c == set => Check::Match,
        Some(Verdict::On(_)) => Check::Mismatch,
        Some(Verdict::NotFound) => Check::Mismatch,
        Some(Verdict::Unclear) | None => offline,
    }
}

/// A found block with a lookup's verdict: whether it is on another chain
/// than the coin set, and the coin it is kept under. A chain named gives
/// its ticker (no longer the family's label); "not found" makes it
/// another chain's under the offline label; unclear leaves the offline
/// verdict (`coin::other_chain`, `coin::block_coin`).
pub fn block(ticker: &str, seen: Seen, verdict: Option<Verdict>) -> (bool, String) {
    let set = Coin::of(ticker);
    let offline = (
        crate::coin::other_chain(set, seen),
        crate::coin::block_coin(ticker, seen),
    );
    if set == Coin::Other || !seen.not_bitcoin() {
        return offline;
    }
    match verdict {
        Some(Verdict::On(c)) if c == set => (false, ticker.into()),
        Some(Verdict::On(c)) => (true, c.ticker().unwrap_or("?").into()),
        Some(Verdict::NotFound) => {
            let l = seen.label();
            (true, if l.is_empty() { "?".into() } else { l.into() })
        }
        Some(Verdict::Unclear) | None => offline,
    }
}

/// A miss on a block first seen less than this many seconds before is
/// asked once more after [`RETRY_S`]: explorers lag a little behind.
pub const YOUNG_S: u64 = 60;
/// See [`YOUNG_S`].
pub const RETRY_S: u64 = 30;
/// After an unclear lookup the next waits this long, doubling with each
/// unclear one in a row up to [`BACKOFF_MAX_S`]; a clear answer resets it.
pub const BACKOFF_S: u64 = 60;
/// See [`BACKOFF_S`]: a dead explorer is asked at most twice an hour.
pub const BACKOFF_MAX_S: u64 = 1800;
/// Previous blocks remembered with their verdict.
const KEEP: usize = 8;

/// One previous block's record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    prev: [u8; 32],
    first_seen: u64,
    verdict: Option<Verdict>,
    /// A young miss: asked again at this uptime.
    retry_at: Option<u64>,
    /// The young miss's answer, held back until the retry: an explorer
    /// a little behind must not show "not <coin>" in the meantime.
    held: Option<Verdict>,
    asked: u8,
}

/// When to ask: at most one lookup per new previous block (plus one
/// retry of a young miss), never two at once, none in a backoff unless
/// for a found block, and the verdicts of the last few blocks kept so a
/// pool switching back and forth is not asked about again.
#[derive(Debug, Clone, Default)]
pub struct Planner {
    entries: Vec<Entry>,
    backoff_s: u64,
    quiet_until: u64,
    /// Found blocks waiting for a lookup (their previous block).
    found: Vec<[u8; 32]>,
}

impl Planner {
    /// Nothing asked yet.
    pub const fn new() -> Self {
        Planner {
            entries: Vec::new(),
            backoff_s: 0,
            quiet_until: 0,
            found: Vec::new(),
        }
    }

    fn entry(&mut self, prev: &[u8; 32], now: u64) -> &mut Entry {
        if let Some(i) = self.entries.iter().position(|e| e.prev == *prev) {
            return &mut self.entries[i];
        }
        if self.entries.len() >= KEEP {
            self.entries.remove(0);
        }
        self.entries.push(Entry {
            prev: *prev,
            first_seen: now,
            verdict: None,
            retry_at: None,
            held: None,
            asked: 0,
        });
        self.entries.last_mut().unwrap()
    }

    /// Note the current work's previous block (from every job; cheap).
    pub fn seen(&mut self, prev: &[u8; 32], now: u64) {
        self.entry(prev, now);
    }

    /// A block was found on work whose previous block is `prev`: asked
    /// about even in a backoff, unless it is settled or its retry is
    /// coming anyway.
    pub fn found_on(&mut self, prev: &[u8; 32], now: u64) {
        let e = self.entry(prev, now);
        let known =
            matches!(e.verdict, Some(Verdict::On(_) | Verdict::NotFound)) || e.retry_at.is_some();
        if !known && !self.found.contains(prev) {
            self.found.push(*prev);
        }
    }

    /// The verdict on `prev`, if asked.
    pub fn verdict(&self, prev: &[u8; 32]) -> Option<Verdict> {
        self.entries
            .iter()
            .find(|e| e.prev == *prev)
            .and_then(|e| e.verdict)
    }

    /// Whether `prev` has a clear verdict (a chain named or "not
    /// found"): "not checkable" is asked again for a found block.
    pub fn settled(&self, prev: &[u8; 32]) -> bool {
        matches!(self.verdict(prev), Some(Verdict::On(_) | Verdict::NotFound))
    }

    /// Whether a backoff holds the lookups of new blocks at `now`.
    pub fn quiet(&self, now: u64) -> bool {
        now < self.quiet_until
    }

    /// What to ask now, if anything: a found block's previous block
    /// first, then a young miss due for its retry, then the current
    /// work's previous block `current` if not asked yet and no backoff
    /// holds.
    pub fn next(&mut self, current: Option<&[u8; 32]>, now: u64) -> Option<[u8; 32]> {
        while let Some(p) = self.found.first().copied() {
            self.found.remove(0);
            // Answered meanwhile (the lookup of the work it was on).
            if !self.settled(&p) {
                return Some(p);
            }
        }
        if let Some(e) = self
            .entries
            .iter()
            .find(|e| e.retry_at.is_some_and(|t| now >= t))
        {
            return Some(e.prev);
        }
        if now < self.quiet_until {
            return None;
        }
        let cur = current?;
        let e = self.entries.iter().find(|e| e.prev == *cur)?;
        (e.asked == 0).then_some(*cur)
    }

    /// The lookup of `prev` ended with `v`.
    pub fn done(&mut self, prev: &[u8; 32], v: Verdict, now: u64) {
        match v {
            Verdict::Unclear => {
                self.backoff_s = if self.backoff_s == 0 {
                    BACKOFF_S
                } else {
                    (self.backoff_s * 2).min(BACKOFF_MAX_S)
                };
                self.quiet_until = now + self.backoff_s;
            }
            _ => {
                self.backoff_s = 0;
                self.quiet_until = 0;
            }
        }
        let e = self.entry(prev, now);
        e.asked = e.asked.saturating_add(1);
        e.retry_at = None;
        if v == Verdict::NotFound && e.asked == 1 && now.saturating_sub(e.first_seen) < YOUNG_S {
            // No verdict yet: the block may just not have reached the
            // explorer.
            e.retry_at = Some(now + RETRY_S);
            e.held = Some(v);
            return;
        }
        // A retry that is unclear keeps the first answer.
        let first = e.held.take().or(e.verdict);
        e.verdict = Some(match (v, first) {
            (Verdict::Unclear, Some(f)) if e.asked > 1 => f,
            _ => v,
        });
    }

    /// The switch went off or the pool changed coin: forget everything.
    pub fn reset(&mut self) {
        *self = Planner::new();
    }

    /// The wait before the next lookup after unclear ones (0: none).
    pub fn backoff_s(&self) -> u64 {
        self.backoff_s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A header and its hash.
    fn header(n: u8) -> (Vec<u8>, [u8; 32]) {
        let h = vec![n; 80];
        let hash = sha256d(&h);
        (h, hash)
    }

    #[test]
    fn services_per_chain() {
        assert_eq!(services(Coin::Bch, 0)[0].name, "bch.imaginary.cash");
        assert_eq!(services(Coin::Bch, 1)[0].name, "bch.loping.net");
        assert_eq!(services(Coin::Bch, 4)[1], BITCORE);
        assert_eq!(services(Coin::Bsv, 0), vec![WHATSONCHAIN, BITAILS]);
        assert_eq!(services(Coin::Xec, 0), vec![CHRONIK, ABC_ELECTRUM]);
        for c in [Coin::Btc, Coin::Dgb, Coin::Fix, Coin::Other] {
            assert!(services(c, 0).is_empty(), "{c:?}");
        }
        for c in [Coin::Bch, Coin::Bsv, Coin::Xec] {
            for s in services(c, 0) {
                match s.endpoint {
                    Endpoint::Http { template, .. } => {
                        assert!(template.starts_with("https://") && template.contains("{hash}"))
                    }
                    Endpoint::Electrum { tls, port, .. } => assert!(tls && port == 50002),
                }
            }
        }
    }

    #[test]
    fn own_urls() {
        assert_eq!(OwnUrl::parse("  "), Ok(None));
        assert_eq!(
            OwnUrl::parse("electrums://node.lan:50002"),
            Ok(Some(OwnUrl::Electrum {
                host: "node.lan".into(),
                port: 50002,
                tls: true
            }))
        );
        assert_eq!(
            OwnUrl::parse("electrum://192.168.1.5"),
            Ok(Some(OwnUrl::Electrum {
                host: "192.168.1.5".into(),
                port: 50001,
                tls: false
            }))
        );
        assert_eq!(
            OwnUrl::parse("electrums://[fd00::5]:50002"),
            Ok(Some(OwnUrl::Electrum {
                host: "fd00::5".into(),
                port: 50002,
                tls: true
            }))
        );
        assert_eq!(
            OwnUrl::parse("https://explorer.lan/api/block/{hash}"),
            Ok(Some(OwnUrl::Http {
                template: "https://explorer.lan/api/block/{hash}".into()
            }))
        );
        assert_eq!(
            OwnUrl::parse("electrums://[fd00::5]"),
            Ok(Some(OwnUrl::Electrum {
                host: "fd00::5".into(),
                port: 50002,
                tls: true
            }))
        );
        for bad in [
            "electrums://fd00::5",
            "electrums://[fd00::5]x",
            "https://explorer.lan/api/block/",
            "ftp://x/{hash}",
            "electrums://:50002",
            "electrums://host:port",
            "https://{hash}",
            "https://a b/{hash}",
        ] {
            assert!(OwnUrl::parse(bad).is_err(), "{bad}");
        }
        assert!(OwnUrl::parse(&format!("https://x/{}{{hash}}", "a".repeat(160))).is_err());
    }

    #[test]
    fn chains_to_ask() {
        // BTC set, cash work: identify among the cash chains.
        assert_eq!(
            chains(Coin::Btc, Seen::Cash, false),
            vec![Coin::Bch, Coin::Bsv, Coin::Xec]
        );
        // The coin set first.
        assert_eq!(
            chains(Coin::Bsv, Seen::Cash, false),
            vec![Coin::Bsv, Coin::Bch, Coin::Xec]
        );
        assert_eq!(chains(Coin::Xec, Seen::Ecash, false), vec![Coin::Xec]);
        // Never for Bitcoin work or an unknown job; no built-in service
        // for the segwit family.
        for s in [Seen::Bitcoin, Seen::Unknown] {
            assert!(chains(Coin::Bch, s, false).is_empty());
            assert!(chains(Coin::Bch, s, true).is_empty());
        }
        assert!(chains(Coin::Btc, Seen::Segwit, false).is_empty());
        // An own URL is the coin set's node: only that, never for BTC.
        assert_eq!(chains(Coin::Dgb, Seen::Segwit, true), vec![Coin::Dgb]);
        assert_eq!(chains(Coin::Bch, Seen::Cash, true), vec![Coin::Bch]);
        assert!(chains(Coin::Btc, Seen::Cash, true).is_empty());
        // A hand-typed ticker is never checked, not even by its own node.
        assert!(chains(Coin::Other, Seen::Segwit, true).is_empty());
    }

    #[test]
    fn http_answers() {
        let (h, hash) = header(7);
        let shown = crate::block::hash_hex(&hash);
        // Bitcore / WhatsOnChain: JSON naming the hash (any case).
        let body = format!("{{\"hash\":\"{}\",\"height\":1}}", shown.to_uppercase());
        assert_eq!(
            http_answer(200, body.as_bytes(), &hash, false),
            Answer::Found
        );
        // Bitails: the header in hex, no hash.
        let body = format!("{{\"header\":\"{}\",\"note\":\"pruned\"}}", hex::encode(&h));
        assert_eq!(
            http_answer(200, body.as_bytes(), &hash, false),
            Answer::Found
        );
        // Chronik: protobuf 0a 50 + the header.
        let mut pb = vec![0x0a, 0x50];
        pb.extend_from_slice(&h);
        assert_eq!(http_answer(200, &pb, &hash, false), Answer::Found);
        // Another block's header, or a 200 that says nothing: unclear.
        let (other, _) = header(8);
        let mut pb2 = vec![0x0a, 0x50];
        pb2.extend_from_slice(&other);
        assert_eq!(http_answer(200, &pb2, &hash, false), Answer::Unclear);
        assert_eq!(
            http_answer(200, b"{\"error\":\"not found\"}", &hash, false),
            Answer::Unclear
        );
        // 404 is missing; 400 only where the service says so.
        assert_eq!(
            http_answer(404, b"block not found", &hash, false),
            Answer::Missing
        );
        assert_eq!(http_answer(400, b"", &hash, true), Answer::Missing);
        assert_eq!(http_answer(400, b"", &hash, false), Answer::Unclear);
        // Rate limits, refusals, server errors: never "missing".
        for s in [429, 430, 403, 500, 503, 301] {
            assert_eq!(http_answer(s, b"", &hash, true), Answer::Unclear, "{s}");
        }
        // A web page or plain text that only echoes the hash it was
        // asked about: not proof. A page with the header is.
        let page = format!(
            "<!doctype html><link rel=canonical href=\"/block/{shown}\"><p>\"{shown}\"</p>"
        );
        assert_eq!(
            http_answer(200, page.as_bytes(), &hash, false),
            Answer::Unclear
        );
        let text = format!("block {shown} unknown");
        assert_eq!(
            http_answer(200, text.as_bytes(), &hash, false),
            Answer::Unclear
        );
        let page = format!("<html><pre>{}</pre></html>", hex::encode(&h));
        assert_eq!(
            http_answer(200, page.as_bytes(), &hash, false),
            Answer::Found
        );
    }

    #[test]
    fn a_service_counts_missing_only_once_it_has_found_something() {
        let mut p = Proven::new();
        // A mistyped URL answers 404 to everything: never "missing".
        assert_eq!(p.judge("own URL", Answer::Missing), Answer::Unclear);
        assert_eq!(p.judge("own URL", Answer::Unclear), Answer::Unclear);
        assert_eq!(p.judge("own URL", Answer::Found), Answer::Found);
        assert_eq!(p.judge("own URL", Answer::Missing), Answer::Missing);
        // Per service.
        assert_eq!(p.judge("Bitails", Answer::Missing), Answer::Unclear);
        // All unproven: the lookup is not checkable, not "not found".
        let mut q = Proven::new();
        let answers = [
            (Coin::Bch, q.judge("Fulcrum", Answer::Missing)),
            (Coin::Bsv, q.judge("WhatsOnChain", Answer::Missing)),
        ];
        assert_eq!(Verdict::of(&answers), Verdict::Unclear);
    }

    #[test]
    fn electrum_answers() {
        let (h, hash) = header(3);
        let (other, _) = header(4);
        let ok = format!(
            "{{\"id\":1,\"result\":{{\"height\":5,\"hex\":\"{}\"}}}}",
            hex::encode(&h)
        );
        assert_eq!(
            electrum_answer(&ok, &hash, false),
            Rpc::Answer(Answer::Found)
        );
        let nf = r#"{"id":1,"error":{"code":2,"message":"Block not found"}}"#;
        assert_eq!(
            electrum_answer(nf, &hash, false),
            Rpc::Answer(Answer::Missing)
        );
        let nm = r#"{"id":1,"error":{"code":-32601,"message":"unknown method \"blockchain.header.get\""}}"#;
        assert_eq!(electrum_answer(nm, &hash, false), Rpc::NoMethod);
        // By height: the block at that height is ours, or another one.
        let at = format!("{{\"id\":2,\"result\":\"{}\"}}", hex::encode(&h));
        assert_eq!(
            electrum_answer(&at, &hash, true),
            Rpc::Answer(Answer::Found)
        );
        let at = format!("{{\"id\":2,\"result\":\"{}\"}}", hex::encode(&other));
        assert_eq!(
            electrum_answer(&at, &hash, true),
            Rpc::Answer(Answer::Missing)
        );
        // A height beyond the tip, garbage, a wrong header by hash.
        let beyond = r#"{"id":2,"error":{"code":1,"message":"height 999999999 out of range"}}"#;
        assert_eq!(
            electrum_answer(beyond, &hash, true),
            Rpc::Answer(Answer::Unclear)
        );
        assert_eq!(
            electrum_answer("<html>", &hash, false),
            Rpc::Answer(Answer::Unclear)
        );
        let wrong = format!(
            "{{\"id\":1,\"result\":{{\"hex\":\"{}\"}}}}",
            hex::encode(&other)
        );
        assert_eq!(
            electrum_answer(&wrong, &hash, false),
            Rpc::Answer(Answer::Unclear)
        );
        assert!(electrum_by_hash(&hash).contains(&crate::block::hash_hex(&hash)));
        assert!(electrum_by_height(812_000).contains("[812000]"));
        assert!(electrum_hello().ends_with('\n'));
    }

    #[test]
    fn verdicts_and_their_effect() {
        use Answer::*;
        assert_eq!(
            Verdict::of(&[(Coin::Bch, Missing), (Coin::Bsv, Found)]),
            Verdict::On(Coin::Bsv)
        );
        assert_eq!(
            Verdict::of(&[(Coin::Bch, Missing), (Coin::Bsv, Missing)]),
            Verdict::NotFound
        );
        assert_eq!(
            Verdict::of(&[(Coin::Bch, Missing), (Coin::Bsv, Unclear)]),
            Verdict::Unclear
        );
        assert_eq!(Verdict::of(&[]), Verdict::Unclear);
        // "not BCH" only where BCH was asked.
        let nf = Verdict::NotFound;
        assert_eq!(nf.word(Coin::Bch, Seen::Cash, false), "notfound");
        assert_eq!(nf.word(Coin::Btc, Seen::Cash, false), "elsewhere");
        assert_eq!(nf.word(Coin::Dgb, Seen::Segwit, true), "notfound");
        assert_eq!(
            Verdict::On(Coin::Bsv).word(Coin::Bch, Seen::Cash, false),
            "named"
        );
        assert_eq!(
            Verdict::Unclear.word(Coin::Bch, Seen::Cash, false),
            "unclear"
        );
        // BCH set, cash work: offline a match; the lookup decides.
        let v = Some(Verdict::On(Coin::Bsv));
        assert_eq!(refine(Coin::Bch, Check::Match, v), Check::Mismatch);
        assert_eq!(
            refine(Coin::Bch, Check::Match, Some(Verdict::On(Coin::Bch))),
            Check::Match
        );
        assert_eq!(
            refine(Coin::Bch, Check::Match, Some(Verdict::NotFound)),
            Check::Mismatch
        );
        assert_eq!(
            refine(Coin::Bch, Check::Match, Some(Verdict::Unclear)),
            Check::Match
        );
        assert_eq!(refine(Coin::Other, Check::Unchecked, v), Check::Unchecked);
        // Blocks: named precisely, or as before.
        assert_eq!(block("BCH", Seen::Cash, v), (true, "BSV".into()));
        assert_eq!(
            block("BCH", Seen::Cash, Some(Verdict::On(Coin::Bch))),
            (false, "BCH".into())
        );
        assert_eq!(block("BTC", Seen::Cash, v), (true, "BSV".into()));
        assert_eq!(
            block("BCH", Seen::Cash, Some(Verdict::NotFound)),
            (true, "BCH/BSV/XEC".into())
        );
        assert_eq!(
            block("BCH", Seen::Cash, Some(Verdict::Unclear)),
            (false, "BCH".into())
        );
        assert_eq!(block("BTC", Seen::Cash, None), (true, "BCH/BSV/XEC".into()));
        // Bitcoin work and a hand-typed ticker: never changed.
        assert_eq!(block("BTC", Seen::Bitcoin, v), (false, "BTC".into()));
        assert_eq!(block("TBTC", Seen::Cash, v), (false, "TBTC".into()));
    }

    #[test]
    fn the_planner_asks_once_per_block_retries_a_young_miss_and_backs_off() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        let c = [3u8; 32];
        let mut p = Planner::new();
        // A new previous block: asked once, not again on clean jobs.
        p.seen(&a, 100);
        assert_eq!(p.next(Some(&a), 100), Some(a));
        p.done(&a, Verdict::On(Coin::Bch), 101);
        p.seen(&a, 130);
        assert_eq!(p.next(Some(&a), 130), None);
        assert_eq!(p.verdict(&a), Some(Verdict::On(Coin::Bch)));
        // A young miss: asked once more after 30 s, then final.
        p.seen(&b, 200);
        assert_eq!(p.next(Some(&b), 200), Some(b));
        p.done(&b, Verdict::NotFound, 202);
        assert_eq!(p.next(Some(&b), 220), None);
        assert_eq!(p.next(Some(&b), 232), Some(b));
        p.done(&b, Verdict::On(Coin::Bch), 233);
        assert_eq!(p.verdict(&b), Some(Verdict::On(Coin::Bch)));
        assert_eq!(p.next(Some(&b), 300), None);
        // An old miss is final at once.
        let d = [4u8; 32];
        p.seen(&d, 300);
        assert_eq!(p.next(Some(&d), 400), Some(d));
        p.done(&d, Verdict::NotFound, 400);
        assert_eq!(p.next(Some(&d), 500), None);
        // Unclear: 60 s, then 120 s, … up to 30 min of quiet.
        let mut t = 1000;
        let mut waits = Vec::new();
        for i in 0..8u8 {
            let prev = [10 + i; 32];
            p.seen(&prev, t);
            assert_eq!(p.next(Some(&prev), t), Some(prev), "lookup {i}");
            p.done(&prev, Verdict::Unclear, t);
            waits.push(p.backoff_s());
            let next = [50 + i; 32];
            p.seen(&next, t + 1);
            assert_eq!(p.next(Some(&next), t + 1), None, "quiet after {i}");
            t += p.backoff_s();
        }
        assert_eq!(waits, vec![60, 120, 240, 480, 960, 1800, 1800, 1800]);
        // A found block is asked about even in the quiet.
        p.found_on(&c, t);
        assert_eq!(p.next(None, t), Some(c));
        p.done(&c, Verdict::On(Coin::Bsv), t);
        assert_eq!(p.backoff_s(), 0);
        // … and not again once its verdict is known.
        p.found_on(&c, t + 5);
        assert_eq!(p.next(None, t + 5), None);
        // A block found while its work's lookup runs: that lookup's
        // answer serves it, no second one.
        let e = [90u8; 32];
        p.seen(&e, t + 10);
        assert_eq!(p.next(Some(&e), t + 10), Some(e));
        p.found_on(&e, t + 11);
        p.done(&e, Verdict::On(Coin::Bch), t + 12);
        assert_eq!(p.next(Some(&e), t + 13), None);
        p.reset();
        assert_eq!(p.verdict(&c), None);
    }

    #[test]
    fn a_found_block_is_asked_again_after_not_checkable() {
        let a = [1u8; 32];
        let mut p = Planner::new();
        p.seen(&a, 100);
        assert_eq!(p.next(Some(&a), 100), Some(a));
        p.done(&a, Verdict::Unclear, 101);
        assert!(!p.settled(&a));
        assert!(p.quiet(150));
        assert!(!p.quiet(161));
        // A block found during the outage is asked about, in the quiet.
        p.found_on(&a, 120);
        assert_eq!(p.next(Some(&a), 120), Some(a));
        p.done(&a, Verdict::On(Coin::Bch), 121);
        assert!(p.settled(&a));
        p.found_on(&a, 130);
        assert_eq!(p.next(Some(&a), 130), None);
    }

    #[test]
    fn a_young_miss_is_no_verdict_until_its_retry() {
        let a = [1u8; 32];
        let mut p = Planner::new();
        p.seen(&a, 100);
        assert_eq!(p.next(Some(&a), 100), Some(a));
        p.done(&a, Verdict::NotFound, 102);
        // Not "not <coin>" while the explorer may be behind.
        assert_eq!(p.verdict(&a), None);
        // A block found meanwhile waits for the retry, no extra lookup.
        p.found_on(&a, 110);
        assert_eq!(p.next(Some(&a), 110), None);
        assert_eq!(p.next(Some(&a), 132), Some(a));
        // A retry without a clear answer keeps the miss.
        p.done(&a, Verdict::Unclear, 133);
        assert_eq!(p.verdict(&a), Some(Verdict::NotFound));
        assert_eq!(p.next(Some(&a), 200), None);
        // A second miss is final.
        let b = [2u8; 32];
        p.seen(&b, 300);
        assert_eq!(p.next(Some(&b), 300), Some(b));
        p.done(&b, Verdict::NotFound, 301);
        assert_eq!(p.next(Some(&b), 331), Some(b));
        p.done(&b, Verdict::NotFound, 332);
        assert_eq!(p.verdict(&b), Some(Verdict::NotFound));
    }
}
