//! Which pool address to try when, without a socket: the host as typed,
//! the order of the addresses DNS gave, and the timing of the attempts
//! (Happy Eyeballs, RFC 8305). The firmware owns the sockets and the
//! clock; it asks [`Race::step`] what to do next and reports back.
//!
//! The rules, and why:
//! - IPv6 first, then the families alternate (RFC 8305 §4). A pool with
//!   only A records loses nothing; one with both is reached over IPv6
//!   when that works.
//! - The next address starts [`STAGGER_MS`] after the previous one, or at
//!   once when the previous one failed. A route that drops packets
//!   silently costs a quarter second, not a whole connect timeout per
//!   address (ESP-Miner PR #2105 waits 5 s per AAAA record, sequentially;
//!   tested 2026-11-17).
//! - The first connection that completes wins; the others are closed.

/// Delay before the next address is tried while earlier ones are still
/// pending (RFC 8305 §5 recommends 250 ms).
pub const STAGGER_MS: u64 = 250;

/// The head start of the first address in the first race on a fresh
/// IPv6 address (once per Wi-Fi association) that leads with IPv6. The
/// first IPv6 packets after SLAAC are slow to get an answer (neighbour
/// discovery on either side); on the fleet that took longer than
/// [`STAGGER_MS`] (2026-11-23: IPv4 won 276–304 ms in on four boards
/// while IPv6 to the same pool answered in ~21 ms from the Mac), so a
/// dual-stack pool was reached over IPv4 until the next reconnect.
pub const FIRST_IPV6_STAGGER_MS: u64 = 1000;

/// The host part of a pool address as the user may type it: an IPv6
/// literal in brackets (`[2001:db8::1]`, the usual form next to a port)
/// loses them; surrounding spaces go. Anything else is returned as is.
pub fn pool_host(s: &str) -> &str {
    let s = s.trim();
    match s.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        Some(inner) => inner,
        None => s,
    }
}

/// `host:port` for a log line or the API, with brackets around an IPv6
/// literal so the port stays readable.
pub fn host_port(host: &str, port: u16) -> String {
    let host = pool_host(host);
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// The host back out of a [`host_port`] string, for a display that has
/// no room for the port: `[2001:db8::1]:3333` gives `2001:db8::1`,
/// `pool.example.org:3333` gives `pool.example.org`.
pub fn host_of(host_port: &str) -> &str {
    match host_port.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(rest),
        None => host_port.split(':').next().unwrap_or(host_port),
    }
}

/// Whether an IPv6 peer of the web UI counts as local: the link
/// (fe80::/10), unique local (fc00::/7), loopback, an IPv4 address on the
/// dual-stack socket (::ffff:a.b.c.d), or the same /64 as one of `own`
/// (the miner's global addresses). Everything else is the internet.
pub fn ipv6_peer_is_local(peer: core::net::Ipv6Addr, own: &[core::net::Ipv6Addr]) -> bool {
    let seg = peer.segments();
    let o = peer.octets();
    let v4_mapped = o[..10].iter().all(|&b| b == 0) && o[10] == 0xff && o[11] == 0xff;
    v4_mapped
        || peer.is_loopback()
        || (seg[0] & 0xffc0) == 0xfe80
        || (seg[0] & 0xfe00) == 0xfc00
        || own.iter().any(|a| a.segments()[..4] == seg[..4])
}

/// Whether a request that changes something (any method but GET/HEAD)
/// may run, judged by its `Origin` and `Host` headers. A browser sends
/// `Origin` with every such request; a page on another site would
/// otherwise reach the miner through its user's browser (`fetch` with
/// `mode: "no-cors"` needs no preflight, also for a firmware upload).
/// Without `Origin` (curl, WarpTune, scripts) the request runs; with
/// one, only when the origin's host (and port) is the `Host` the
/// request was sent to, as for the miner's own web UI. `Origin: null`
/// (a file, a sandboxed frame) does not run.
pub fn write_origin_ok(origin: Option<&str>, host: Option<&str>) -> bool {
    let Some(origin) = origin.map(str::trim) else {
        return true;
    };
    let Some(host) = host.map(str::trim).filter(|h| !h.is_empty()) else {
        return false;
    };
    let (rest, default_port) = if let Some(r) = strip_prefix_ci(origin, "http://") {
        (r, "80")
    } else if let Some(r) = strip_prefix_ci(origin, "https://") {
        (r, "443")
    } else {
        return false;
    };
    if rest.is_empty() || rest.contains('/') {
        return false;
    }
    // Host and port alike, a default port spelled out or left away alike
    // ("a:80" is "a" over http); the miner serves plain HTTP, so a Host
    // without a port is port 80. No allocation: this runs on every write.
    let (oh, op) = split_host_port(rest);
    let (hh, hp) = split_host_port(host);
    oh.trim_end_matches('.')
        .eq_ignore_ascii_case(hh.trim_end_matches('.'))
        && op.unwrap_or(default_port) == hp.unwrap_or("80")
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

/// `host[:port]` or `[v6][:port]` into the host and the port, if any.
fn split_host_port(hp: &str) -> (&str, Option<&str>) {
    if hp.starts_with('[') {
        match hp.find(']') {
            Some(end) => (&hp[..=end], hp[end + 1..].strip_prefix(':')),
            None => (hp, None),
        }
    } else {
        match hp.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (hp, None),
        }
    }
}

/// The order of the attempts: IPv6 and IPv4 addresses alternating,
/// IPv6 first (RFC 8305 §4, "first address family count" 1). Either list
/// may be empty.
pub fn interleave<T>(v6: Vec<T>, v4: Vec<T>) -> Vec<T> {
    let mut out = Vec::with_capacity(v6.len() + v4.len());
    let (mut a, mut b) = (v6.into_iter(), v4.into_iter());
    loop {
        match (a.next(), b.next()) {
            (None, None) => return out,
            (x, y) => {
                out.extend(x);
                out.extend(y);
            }
        }
    }
}

/// Whether IPv4 goes first this time instead of IPv6. A session over
/// IPv6 that brought no work (`silent_v6`) puts IPv4 first while the
/// name has IPv4 addresses; IPv6 stays in the race behind it, so a
/// broken IPv4 path still falls through to IPv6. Silence over IPv4
/// changes nothing: IPv6 is first anyway, and IPv4 stays behind it.
pub fn ipv4_first(silent_v6: bool, has_v6: bool, has_v4: bool) -> bool {
    silent_v6 && has_v6 && has_v4
}

/// The wait before the next probe of the main pool, in seconds, after a
/// probe whose session did not hold: doubled, at most `max`.
pub fn next_probe_s(current: u32, max: u32) -> u32 {
    current.saturating_mul(2).min(max)
}

/// What the dialer should do now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Start a connect to address `i` (index into the ordered list).
    Start(usize),
    /// Nothing to start yet: wait for a pending connect at most this many
    /// milliseconds, then ask again.
    Wait(u64),
    /// No address left and none pending, or the deadline passed.
    GiveUp,
}

/// Happy Eyeballs timing for `n` addresses, all times in milliseconds of
/// the caller's clock.
#[derive(Debug, Clone)]
pub struct Race {
    n: usize,
    next: usize,
    pending: usize,
    /// When the next start is due (after a start: start + stagger; after
    /// a failure: now).
    due_ms: u64,
    deadline_ms: u64,
    /// The gap after the first start (later gaps are [`STAGGER_MS`]).
    first_gap_ms: u64,
}

impl Race {
    /// `n` addresses, the first one due at `now_ms`, all of it over at
    /// `now_ms + budget_ms`.
    pub fn new(n: usize, now_ms: u64, budget_ms: u64) -> Race {
        Race::with_first_gap(n, now_ms, budget_ms, STAGGER_MS)
    }

    /// As [`Race::new`], with `first_gap_ms` between the first and the
    /// second start ([`FIRST_IPV6_STAGGER_MS`] for the first IPv6 dial
    /// on a fresh address). A failure of the first address still starts the next
    /// at once.
    pub fn with_first_gap(n: usize, now_ms: u64, budget_ms: u64, first_gap_ms: u64) -> Race {
        Race {
            n,
            next: 0,
            pending: 0,
            due_ms: now_ms,
            deadline_ms: now_ms.saturating_add(budget_ms),
            first_gap_ms,
        }
    }

    /// The next action at `now_ms`. A [`Step::Start`] counts the attempt
    /// as pending until [`Race::failed`] (or the caller's success) ends it.
    pub fn step(&mut self, now_ms: u64) -> Step {
        if now_ms >= self.deadline_ms {
            return Step::GiveUp;
        }
        if self.next < self.n && now_ms >= self.due_ms {
            let i = self.next;
            self.next += 1;
            self.pending += 1;
            let gap = if i == 0 {
                self.first_gap_ms
            } else {
                STAGGER_MS
            };
            self.due_ms = now_ms.saturating_add(gap);
            return Step::Start(i);
        }
        if self.pending == 0 && self.next >= self.n {
            return Step::GiveUp;
        }
        let until_deadline = self.deadline_ms - now_ms;
        if self.next < self.n {
            Step::Wait(self.due_ms.saturating_sub(now_ms).min(until_deadline))
        } else {
            Step::Wait(until_deadline)
        }
    }

    /// A pending attempt failed (refused, unreachable, reset): the next
    /// address may start at once.
    pub fn failed(&mut self, now_ms: u64) {
        self.pending = self.pending.saturating_sub(1);
        self.due_ms = self.due_ms.min(now_ms);
    }

    /// Attempts started so far.
    pub fn started(&self) -> usize {
        self.next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_origin_no_origin_runs() {
        assert!(write_origin_ok(None, Some("192.0.2.10")));
        assert!(write_origin_ok(None, None));
    }

    #[test]
    fn write_origin_same_host_runs() {
        assert!(write_origin_ok(
            Some("http://192.0.2.10"),
            Some("192.0.2.10")
        ));
        assert!(write_origin_ok(
            Some("http://warpaxe.local"),
            Some("WarpAxe.local")
        ));
        assert!(write_origin_ok(
            Some("http://warpaxe.local."),
            Some("warpaxe.local")
        ));
        assert!(write_origin_ok(
            Some("http://192.0.2.10:80"),
            Some("192.0.2.10")
        ));
        assert!(write_origin_ok(
            Some("http://192.0.2.10"),
            Some("192.0.2.10:80")
        ));
        assert!(write_origin_ok(
            Some("http://192.0.2.10:8080"),
            Some("192.0.2.10:8080")
        ));
        assert!(write_origin_ok(Some("http://[fe80::1]"), Some("[fe80::1]")));
        assert!(write_origin_ok(
            Some("http://[fe80::1]:80"),
            Some("[FE80::1]")
        ));
    }

    #[test]
    fn write_origin_other_site_refused() {
        assert!(!write_origin_ok(
            Some("http://evil.example"),
            Some("192.0.2.10")
        ));
        assert!(!write_origin_ok(
            Some("https://192.0.2.10"),
            Some("192.0.2.10")
        ));
        assert!(!write_origin_ok(
            Some("http://192.0.2.10:8080"),
            Some("192.0.2.10")
        ));
        assert!(!write_origin_ok(
            Some("http://192.0.2.11"),
            Some("192.0.2.10")
        ));
        assert!(!write_origin_ok(
            Some("http://[fe80::2]"),
            Some("[fe80::1]")
        ));
        assert!(!write_origin_ok(Some("null"), Some("192.0.2.10")));
        assert!(!write_origin_ok(Some("file://"), Some("192.0.2.10")));
        assert!(!write_origin_ok(Some("http://192.0.2.10"), None));
        assert!(!write_origin_ok(Some("http://192.0.2.10"), Some("")));
        assert!(!write_origin_ok(
            Some("http://192.0.2.10/x"),
            Some("192.0.2.10")
        ));
        assert!(!write_origin_ok(Some("http://"), Some("192.0.2.10")));
    }

    #[test]
    fn ipv4_goes_first_only_after_silence_over_ipv6_with_both_families() {
        assert!(ipv4_first(true, true, true));
        // One family only: nothing to reorder.
        assert!(!ipv4_first(true, true, false));
        assert!(!ipv4_first(true, false, true));
        // No silence over IPv6: IPv6 first as always.
        assert!(!ipv4_first(false, true, true));
        // The order this gives: IPv4 first, IPv6 still in the race.
        assert_eq!(interleave(vec!["v4"], vec!["v6"]), vec!["v4", "v6"]);
    }

    #[test]
    fn probe_wait_doubles_up_to_the_cap() {
        assert_eq!(next_probe_s(300, 2400), 600);
        assert_eq!(next_probe_s(1200, 2400), 2400);
        assert_eq!(next_probe_s(2400, 2400), 2400);
        assert_eq!(next_probe_s(u32::MAX, 2400), 2400);
    }

    #[test]
    fn brackets_and_spaces_go_names_stay() {
        assert_eq!(pool_host("[2001:db8::1]"), "2001:db8::1");
        assert_eq!(pool_host("  [fd00::5] "), "fd00::5");
        assert_eq!(pool_host("2001:db8::1"), "2001:db8::1");
        assert_eq!(pool_host("pool.example.org"), "pool.example.org");
        assert_eq!(pool_host("192.168.1.10"), "192.168.1.10");
        // Half a bracket is not a literal: left for DNS to refuse.
        assert_eq!(pool_host("[2001:db8::1"), "[2001:db8::1");
    }

    #[test]
    fn host_port_brackets_only_ipv6() {
        assert_eq!(host_port("2001:db8::1", 3333), "[2001:db8::1]:3333");
        assert_eq!(host_port("[2001:db8::1]", 3333), "[2001:db8::1]:3333");
        assert_eq!(host_port("pool.example.org", 3333), "pool.example.org:3333");
        assert_eq!(host_port("10.0.0.2", 21496), "10.0.0.2:21496");
    }

    #[test]
    fn host_of_undoes_host_port() {
        for h in ["2001:db8::1", "pool.example.org", "10.0.0.2"] {
            assert_eq!(host_of(&host_port(h, 3333)), h);
        }
        assert_eq!(host_of("pool.example.org"), "pool.example.org");
        assert_eq!(host_of(""), "");
    }

    #[test]
    fn only_the_local_network_reaches_the_web_ui_over_ipv6() {
        let p = |s: &str| s.parse::<core::net::Ipv6Addr>().unwrap();
        let own = [p("2001:db8:1:10:1234:56ff:fe78:9abc"), p("fd00:1::5")];
        assert!(ipv6_peer_is_local(p("fe80::1"), &own));
        assert!(ipv6_peer_is_local(p("fd12:3456:789a::61"), &own));
        assert!(ipv6_peer_is_local(p("::ffff:192.0.2.10"), &own));
        assert!(ipv6_peer_is_local(p("::1"), &own));
        assert!(ipv6_peer_is_local(p("2001:db8:1:10::abcd"), &own));
        // Same provider, another customer's /64; and the wider internet.
        assert!(!ipv6_peer_is_local(p("2001:db8:1:11::abcd"), &own));
        assert!(!ipv6_peer_is_local(p("2600:9000:a612:9253::1"), &own));
        // Without a global address of our own, no global peer is local.
        assert!(!ipv6_peer_is_local(p("2001:db8:1:10::abcd"), &[]));
    }

    #[test]
    fn families_alternate_ipv6_first() {
        assert_eq!(
            interleave(vec!["a6", "b6", "c6"], vec!["a4"]),
            ["a6", "a4", "b6", "c6"]
        );
        assert_eq!(interleave(vec!["a6"], vec!["a4", "b4"]), ["a6", "a4", "b4"]);
        assert_eq!(
            interleave(Vec::<&str>::new(), vec!["a4", "b4"]),
            ["a4", "b4"]
        );
        assert_eq!(interleave(vec!["a6"], Vec::new()), ["a6"]);
        assert!(interleave(Vec::<u8>::new(), Vec::new()).is_empty());
    }

    #[test]
    fn a_silent_first_address_costs_one_stagger() {
        // IPv6 hangs (blackhole), IPv4 answers: IPv4 starts 250 ms in.
        let mut r = Race::new(2, 1000, 10_000);
        assert_eq!(r.step(1000), Step::Start(0));
        assert_eq!(r.step(1000), Step::Wait(250));
        assert_eq!(r.step(1100), Step::Wait(150));
        assert_eq!(r.step(1250), Step::Start(1));
        // Both pending, nothing left to start: wait up to the deadline.
        assert_eq!(r.step(1250), Step::Wait(9750));
    }

    #[test]
    fn a_refused_address_starts_the_next_at_once() {
        let mut r = Race::new(3, 0, 10_000);
        assert_eq!(r.step(0), Step::Start(0));
        r.failed(20);
        assert_eq!(r.step(20), Step::Start(1));
        r.failed(40);
        assert_eq!(r.step(40), Step::Start(2));
        r.failed(60);
        assert_eq!(r.step(60), Step::GiveUp);
        assert_eq!(r.started(), 3);
    }

    #[test]
    fn the_first_ipv6_dial_after_boot_gives_ipv6_a_longer_head_start() {
        let mut r = Race::with_first_gap(3, 0, 10_000, FIRST_IPV6_STAGGER_MS);
        assert_eq!(r.step(0), Step::Start(0));
        assert_eq!(r.step(0), Step::Wait(1000));
        assert_eq!(r.step(1000), Step::Start(1));
        // Later gaps are the usual quarter second.
        assert_eq!(r.step(1000), Step::Wait(250));
        // A first address that fails at once does not hold the next back.
        let mut r = Race::with_first_gap(2, 0, 10_000, FIRST_IPV6_STAGGER_MS);
        assert_eq!(r.step(0), Step::Start(0));
        r.failed(5);
        assert_eq!(r.step(5), Step::Start(1));
        // One address: the gap has nothing to hold back.
        let mut r = Race::with_first_gap(1, 0, 10_000, FIRST_IPV6_STAGGER_MS);
        assert_eq!(r.step(0), Step::Start(0));
        assert_eq!(r.step(0), Step::Wait(10_000));
        // A gap past the budget: the wait ends at the deadline.
        let mut r = Race::with_first_gap(2, 0, 600, FIRST_IPV6_STAGGER_MS);
        assert_eq!(r.step(0), Step::Start(0));
        assert_eq!(r.step(0), Step::Wait(600));
        assert_eq!(r.step(600), Step::GiveUp);
    }

    #[test]
    fn a_failure_while_others_pend_does_not_delay_the_next() {
        let mut r = Race::new(3, 0, 10_000);
        assert_eq!(r.step(0), Step::Start(0));
        assert_eq!(r.step(250), Step::Start(1));
        r.failed(300); // the second one, refused
        assert_eq!(r.step(300), Step::Start(2));
        assert_eq!(r.step(300), Step::Wait(9700));
    }

    #[test]
    fn the_deadline_ends_it() {
        let mut r = Race::new(5, 0, 600);
        assert_eq!(r.step(0), Step::Start(0));
        assert_eq!(r.step(250), Step::Start(1));
        assert_eq!(r.step(500), Step::Start(2));
        assert_eq!(r.step(550), Step::Wait(50));
        assert_eq!(r.step(600), Step::GiveUp);
    }

    #[test]
    fn no_address_gives_up_at_once() {
        let mut r = Race::new(0, 0, 10_000);
        assert_eq!(r.step(0), Step::GiveUp);
    }
}
