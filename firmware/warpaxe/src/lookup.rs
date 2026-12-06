//! The explorer lookup (docs/26): with `coinLookup` on for the pool in
//! use, ask a node of the chain whether the previous block of work that
//! is not Bitcoin is there. What to ask, what an answer means and when
//! to ask is `warpaxe_stratum::lookup`; this is the network part and the
//! thread.
//!
//! One background thread (stack in PSRAM: no flash writes here), one
//! lookup at a time, none while an update or a self-test runs. A verdict
//! goes to the stratum state (the Pool card, the displays) and, for a
//! found block, to the miner, which relabels the block on a mining
//! thread (an NVS write needs an internal stack). Shares are never held
//! or changed.

use std::io::{Read, Write};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use esp_idf_svc::http::client::Configuration;
use esp_idf_svc::sys;
use esp_idf_svc::tls::{Config as TlsConfig, EspTls};
use warpaxe_stratum::coin::{self, Coin, Seen};
use warpaxe_stratum::lookup::{
    self as plan, Answer, Endpoint, OwnUrl, Planner, Proven, Rpc, Verdict,
};

use crate::{diag, stratum};

/// One connect and one read get this long.
const TIMEOUT: Duration = Duration::from_secs(10);
/// One service gets this long in all: a server dribbling a byte every
/// few seconds must not hold the thread.
const DEADLINE: Duration = Duration::from_secs(20);
/// A lookup is asked only with this much internal heap free and this
/// large a piece of it: the TLS handshake takes about 40–45 KB, and the
/// pool's own connection must not run short of it.
const HEAP_FREE_MIN: u32 = 60 * 1024;
const HEAP_PIECE_MIN: u32 = 20 * 1024;
/// An answer is read up to this many bytes (a header answer is 82 B to
/// about 700 B; anything longer is cut and judged on what came).
const BODY_MAX: usize = 4096;

/// A previous block the work was on: its hash (header byte order), the
/// height of the block on it (from the job; 0 = not readable) and the
/// job's class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Target {
    prev: [u8; 32],
    height: u64,
    seen: Seen,
}

/// The settings a lookup runs under: the coin, the switch and the own
/// URL of the pool in use. A change forgets every verdict.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    /// The coin of the pool in use.
    pub coin: String,
    /// Its `coinLookup`.
    pub on: bool,
    /// Its `coinLookupUrl`.
    pub url: String,
}

struct Shared {
    planner: Planner,
    settings: Settings,
    /// The newest work's target.
    current: Option<Target>,
    /// Targets seen lately, for a found block's lookup and a retry.
    targets: Vec<Target>,
    /// BCH's Fulcrum servers are taken in turn.
    turn: usize,
    /// The services that have answered "found" under these settings.
    proven: Proven,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    planner: Planner::new(),
    settings: Settings {
        coin: String::new(),
        on: false,
        url: String::new(),
    },
    current: None,
    targets: Vec::new(),
    turn: 0,
    proven: Proven::new(),
});

/// Whether a job of class `seen` would be looked up under `s`.
fn wanted(s: &Settings, seen: Seen) -> bool {
    if !s.on {
        return false;
    }
    let own = matches!(OwnUrl::parse(&s.url), Ok(Some(_)));
    !plan::chains(Coin::of(&s.coin), seen, own).is_empty()
}

/// The API's word for verdict `v` on work of class `seen` under `s`.
fn word(s: &Settings, seen: Seen, v: Verdict) -> &'static str {
    let own = matches!(OwnUrl::parse(&s.url), Ok(Some(_)));
    v.word(Coin::of(&s.coin), seen, own)
}

/// From every job (the stratum threads; cheap): note the work's previous
/// block. What the Pool card says about it (`coinLookupState`: "" when
/// it is not looked up, "pending", or a verdict's word; "unclear" also
/// while a backoff holds the lookups) and the verdict, if known, for the
/// job's check.
pub fn job(prev: &[u8; 32], height: u64, seen: Seen) -> (&'static str, Option<Verdict>) {
    let mut g = SHARED.lock().unwrap();
    let t = Target {
        prev: *prev,
        height,
        seen,
    };
    g.current = Some(t);
    if !wanted(&g.settings, seen) {
        return ("", None);
    }
    if !g.targets.iter().any(|x| x.prev == *prev) {
        if g.targets.len() >= 8 {
            g.targets.remove(0);
        }
        g.targets.push(t);
    }
    let now = diag::uptime_s();
    g.planner.seen(prev, now);
    let v = g.planner.verdict(prev);
    let word = match v {
        Some(v) => word(&g.settings, seen, v),
        None if g.planner.quiet(now) => "unclear",
        None => "pending",
    };
    (word, v)
}

/// The verdict on `prev`, if asked (a found block's label).
pub fn verdict(prev: &[u8; 32]) -> Option<Verdict> {
    SHARED.lock().unwrap().planner.verdict(prev)
}

/// The verdict on `prev` if it is clear (a chain named or "not found").
pub fn settled(prev: &[u8; 32]) -> Option<Verdict> {
    let g = SHARED.lock().unwrap();
    if g.planner.settled(prev) {
        g.planner.verdict(prev)
    } else {
        None
    }
}

/// A block was found on work whose previous block is `prev`: looked up
/// (even in a backoff) if the switch is on and its verdict is not clear.
/// `true` when the switch covers this work: the miner then waits for the
/// verdict (`settled`, `lookup_done`) and relabels the block.
pub fn found_on(prev: &[u8; 32], height: u64, seen: Seen) -> bool {
    let mut g = SHARED.lock().unwrap();
    if !wanted(&g.settings, seen) {
        return false;
    }
    if g.planner.settled(prev) {
        return true;
    }
    if !g.targets.iter().any(|x| x.prev == *prev) {
        if g.targets.len() >= 8 {
            g.targets.remove(0);
        }
        g.targets.push(Target {
            prev: *prev,
            height,
            seen,
        });
    }
    g.planner.found_on(prev, diag::uptime_s());
    true
}

pub fn start() {
    diag::spawn_psram("lookup", 10 * 1024, || loop {
        std::thread::sleep(Duration::from_secs(1));
        let now = diag::uptime_s();
        let settings = stratum::lookup_settings();
        let (next, target) = {
            let mut g = SHARED.lock().unwrap();
            if g.settings != settings {
                g.planner.reset();
                g.targets.clear();
                g.proven = Proven::new();
                g.settings = settings.clone();
            }
            if !settings.on {
                continue;
            }
            let cur = g.current.map(|t| t.prev);
            let next = g.planner.next(cur.as_ref(), now);
            let target = next.and_then(|p| g.targets.iter().find(|t| t.prev == p).copied());
            (next, target)
        };
        let Some(prev) = next else {
            // Nothing to ask: the Pool card shows a backoff as "not
            // checkable" rather than "asking".
            continue;
        };
        let heap_short = diag::free_heap_internal() < HEAP_FREE_MIN
            || diag::largest_free_internal() < HEAP_PIECE_MIN;
        if crate::update::writing() || update_busy() || crate::selftest::running() || heap_short {
            // Asked once the update, the test or the shortage is over
            // (the planner gives it again: nothing was marked done).
            if heap_short {
                log::info!("lookup: waiting, {}", diag::heap_line());
            }
            SHARED.lock().unwrap().planner.found_on(&prev, now);
            std::thread::sleep(Duration::from_secs(10));
            continue;
        }
        let Some(t) = target else {
            // A found block or retry whose work is no longer on record:
            // nothing to ask with.
            SHARED
                .lock()
                .unwrap()
                .planner
                .done(&prev, Verdict::Unclear, now);
            continue;
        };
        stratum::lookup_shown(&t.prev, "pending", None);
        let (turn, mut proven) = {
            let mut g = SHARED.lock().unwrap();
            g.turn = g.turn.wrapping_add(1);
            (g.turn, g.proven.clone())
        };
        let (v, by) = ask(&settings, &t, turn, &mut proven);
        let now = diag::uptime_s();
        // The settings changed while asking: the answer is for the old
        // ones (the next round resets the planner).
        if stratum::lookup_settings() != settings {
            continue;
        }
        // What the planner keeps: a young miss is no verdict until its
        // retry, a retry without a clear answer keeps the miss.
        let (kept, backoff) = {
            let mut g = SHARED.lock().unwrap();
            if g.settings != settings {
                continue;
            }
            g.proven = proven;
            g.planner.done(&t.prev, v, now);
            (g.planner.verdict(&t.prev), g.planner.backoff_s())
        };
        if backoff > 0 {
            log::info!("lookup: no clear answer, the next lookup waits {backoff} s");
        }
        log::info!(
            "lookup: {} {} ({by})",
            warpaxe_stratum::block::hash_hex(&t.prev),
            match v {
                Verdict::On(c) => format!("is on {}", c.ticker().unwrap_or("?")),
                Verdict::NotFound => "is on none of the chains asked".into(),
                Verdict::Unclear => "not checkable".into(),
            }
        );
        let Some(kept) = kept else {
            // Asked again in 30 s; the Pool card keeps "asking".
            continue;
        };
        stratum::lookup_shown(&t.prev, word(&settings, t.seen, kept), Some((kept, by)));
        crate::miner::lookup_done(&t.prev, kept);
    })
    .expect("lookup thread");
}

/// An update is checking, downloading or writing.
fn update_busy() -> bool {
    matches!(
        crate::update::state().phase.as_str(),
        "checking" | "downloading" | "verifying" | "flashing"
    )
}

/// One lookup: the chains for the job's class, each with its services
/// (or the own URL), until one has the block. The verdict and who gave
/// it (a service name, "own URL", or "" when nobody answered clearly).
/// A service's "missing" counts only once it has found a block
/// (`Proven`).
fn ask(s: &Settings, t: &Target, turn: usize, proven: &mut Proven) -> (Verdict, &'static str) {
    let set = Coin::of(&s.coin);
    let own = OwnUrl::parse(&s.url).ok().flatten();
    let mut answers: Vec<(Coin, Answer)> = Vec::new();
    let mut by = "";
    for chain in plan::chains(set, t.seen, own.is_some()) {
        let mut answer = Answer::Unclear;
        if let Some(o) = &own {
            answer = proven.judge("own URL", one(o.endpoint(), t));
            if answer != Answer::Unclear {
                by = "own URL";
            }
        } else {
            for svc in plan::services(chain, turn) {
                answer = proven.judge(svc.name, one(svc.endpoint, t));
                if answer != Answer::Unclear {
                    by = svc.name;
                    break;
                }
                log::info!("lookup: {} gave no clear answer", svc.name);
            }
        }
        answers.push((chain, answer));
        if answer == Answer::Found {
            break;
        }
    }
    (Verdict::of(&answers), by)
}

/// Ask one endpoint about `t.prev`.
fn one(e: Endpoint<'_>, t: &Target) -> Answer {
    match e {
        Endpoint::Http {
            template,
            missing_400,
        } => http(template, &t.prev, missing_400).unwrap_or_else(|err| {
            log::info!("lookup: {}: {err}", host_of(template));
            Answer::Unclear
        }),
        Endpoint::Electrum { host, port, tls } => {
            electrum(host, port, tls, t).unwrap_or_else(|err| {
                log::info!("lookup: {host}:{port}: {err}");
                Answer::Unclear
            })
        }
    }
}

fn host_of(url: &str) -> &str {
    url.split("://")
        .nth(1)
        .and_then(|r| r.split('/').next())
        .unwrap_or(url)
}

fn http(template: &str, prev: &[u8; 32], missing_400: bool) -> anyhow::Result<Answer> {
    let url = template.replace("{hash}", &warpaxe_stratum::block::hash_hex(prev));
    let (mut c, via) = crate::net::http::get(
        &url,
        &Configuration {
            crt_bundle_attach: Some(crate::tls_trust::attach),
            timeout: Some(TIMEOUT),
            ..Default::default()
        },
        &[],
        crate::net::http::Family::Any,
    )?;
    let status = c.status();
    let mut body = Vec::new();
    let mut buf = [0u8; 256];
    let end = Instant::now() + DEADLINE;
    while body.len() < BODY_MAX {
        if Instant::now() > end {
            anyhow::bail!("no complete answer within {} s", DEADLINE.as_secs());
        }
        let n = c.read(&mut buf).inspect_err(|_| via.body_failed())?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&buf[..n.min(BODY_MAX - body.len())]);
    }
    Ok(plan::http_answer(status, &body, prev, missing_400))
}

/// A line-based connection to an Electrum server.
trait Lines {
    fn send(&mut self, line: &str) -> anyhow::Result<()>;
    fn recv(&mut self, buf: &mut [u8]) -> anyhow::Result<usize>;
}

struct Tls(EspTls<esp_idf_svc::tls::InternalSocket>);

impl Lines for Tls {
    fn send(&mut self, line: &str) -> anyhow::Result<()> {
        let mut b = line.as_bytes();
        while !b.is_empty() {
            let n = self.0.write(b)?;
            if n == 0 {
                anyhow::bail!("connection closed");
            }
            b = &b[n..];
        }
        Ok(())
    }
    fn recv(&mut self, buf: &mut [u8]) -> anyhow::Result<usize> {
        Ok(self.0.read(buf)?)
    }
}

impl Lines for std::net::TcpStream {
    fn send(&mut self, line: &str) -> anyhow::Result<()> {
        Ok(self.write_all(line.as_bytes())?)
    }
    fn recv(&mut self, buf: &mut [u8]) -> anyhow::Result<usize> {
        Ok(self.read(buf)?)
    }
}

/// The next line from `c` (without the newline), at most [`BODY_MAX`],
/// before `end`.
fn line(c: &mut dyn Lines, pending: &mut Vec<u8>, end: Instant) -> anyhow::Result<String> {
    let mut buf = [0u8; 256];
    loop {
        if Instant::now() > end {
            anyhow::bail!("no complete answer within {} s", DEADLINE.as_secs());
        }
        if let Some(i) = pending.iter().position(|b| *b == b'\n') {
            let l: Vec<u8> = pending.drain(..=i).collect();
            return Ok(String::from_utf8_lossy(&l).into_owned());
        }
        if pending.len() > BODY_MAX {
            anyhow::bail!("answer line longer than {BODY_MAX} bytes");
        }
        let n = c.recv(&mut buf)?;
        if n == 0 {
            anyhow::bail!("connection closed");
        }
        pending.extend_from_slice(&buf[..n]);
    }
}

fn electrum(host: &str, port: u16, tls: bool, t: &Target) -> anyhow::Result<Answer> {
    let end = Instant::now() + DEADLINE;
    let mut conn: Box<dyn Lines> = if tls {
        let mut s = EspTls::new()?;
        let mut cfg = TlsConfig::new();
        cfg.common_name = Some(host);
        cfg.crt_bundle_attach = Some(crate::tls_trust::attach);
        cfg.timeout_ms = TIMEOUT.as_millis() as u32;
        s.connect(host, port, &cfg)?;
        // Reads wait at most TIMEOUT.
        let mut fd: i32 = -1;
        sys::esp!(unsafe { sys::esp_tls_get_conn_sockfd(s.context_handle(), &mut fd) })?;
        let tv = sys::timeval {
            tv_sec: TIMEOUT.as_secs() as _,
            tv_usec: 0,
        };
        let rc = unsafe {
            sys::lwip_setsockopt(
                fd,
                sys::SOL_SOCKET as i32,
                sys::SO_RCVTIMEO as i32,
                &tv as *const sys::timeval as *const core::ffi::c_void,
                core::mem::size_of::<sys::timeval>() as u32,
            )
        };
        if rc != 0 {
            anyhow::bail!("no read timeout on the socket");
        }
        Box::new(Tls(s))
    } else {
        let (s, _) = crate::net::dial::dial(host, port, TIMEOUT)?;
        s.set_read_timeout(Some(TIMEOUT))?;
        Box::new(s)
    };
    let c = conn.as_mut();
    let mut pending = Vec::new();
    c.send(&plan::electrum_hello())?;
    line(c, &mut pending, end)?;
    c.send(&plan::electrum_by_hash(&t.prev))?;
    match plan::electrum_answer(&line(c, &mut pending, end)?, &t.prev, false) {
        Rpc::Answer(a) => Ok(a),
        // An older server: the block at the previous block's height.
        Rpc::NoMethod if t.height > 1 => {
            c.send(&plan::electrum_by_height(t.height - 1))?;
            Ok(
                match plan::electrum_answer(&line(c, &mut pending, end)?, &t.prev, true) {
                    Rpc::Answer(a) => a,
                    Rpc::NoMethod => Answer::Unclear,
                },
            )
        }
        Rpc::NoMethod => Ok(Answer::Unclear),
    }
}

/// The offline check of a job of class `seen` against the coin `set`
/// with the lookup's verdict (`warpaxe_stratum::lookup::refine`).
pub fn check(set: Coin, seen: Seen, v: Option<Verdict>) -> coin::Check {
    plan::refine(set, coin::check(set, seen), v)
}
