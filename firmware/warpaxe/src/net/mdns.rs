//! mDNS / DNS-SD, as AxeOS and NerdOS announce a miner: the hostname as
//! `<hostname>.local`, and `_http._tcp` on port 80 with the `_axeos`
//! subtype and the TXT items `board`, `family`, `asic`, `asic_count` and
//! `fw_version`, so tools that find Bitaxes that way find this one too.
//!
//! Started once the station or the Ethernet link has an address. A name already taken on the
//! network is renamed by the mDNS component itself (`name-2`);
//! [`hostname`] reports the name actually announced.
//!
//! The component judges an IPv6 answer for its name against the
//! interface's link-local address, and while that address is still being
//! checked for duplicates (a second or two after the association) it
//! loses every such answer. A router that answers `<DHCP name>.local`
//! for its clients (FRITZ!OS does, with the client's IPv6 addresses)
//! then renames the miner at boot: four of six on 2026-12-07. So the
//! start waits up to [`LINK_LOCAL_WAIT`] for the link-local address, and
//! a renamed miner asks for its own name again ([`RETRY_FIRST`], doubling
//! up to [`RETRY_MAX`]), since a Wi-Fi reconnect runs the same check.
//! A netif without a link-local address loses every such answer, so the
//! Ethernet cable gets one too (`net::eth`).

use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::atomic::Ordering;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use esp_idf_svc::mdns::EspMdns;
use esp_idf_svc::sys;

use crate::board;

static MDNS: Mutex<Option<EspMdns>> = Mutex::new(None);

/// The name asked for (the label of the configured hostname), once mDNS
/// runs: the goodbye of [`cable_gone`] names it.
static WANTED: Mutex<Option<String>> = Mutex::new(None);

/// Set by [`cable_gone`]: [`keep_name`] asks for the name again a few
/// seconds later instead of waiting out its backoff.
static RECHECK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// How long the start waits, in all, for the link-local addresses of the
/// links that have an IPv4 address.
const LINK_LOCAL_WAIT: Duration = Duration::from_secs(10);
/// A renamed miner asks for its own name again this long after the
/// rename was seen, then after twice that, up to [`RETRY_MAX`].
const RETRY_FIRST: Duration = Duration::from_secs(120);
const RETRY_MAX: Duration = Duration::from_secs(3600);
/// How often the thread looks at the announced name.
const CHECK_EVERY: Duration = Duration::from_secs(30);

/// A DNS label from the configured hostname: lower case, letters, digits
/// and `-`, at most 63 bytes, never empty.
pub fn label(hostname: &str) -> String {
    let mut s: String = hostname
        .trim()
        .chars()
        .map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_alphanumeric() {
                c
            } else {
                '-'
            }
        })
        .collect();
    s = s.trim_matches('-').to_string();
    s.truncate(63);
    if s.is_empty() {
        "warpaxe".into()
    } else {
        s
    }
}

/// Starts mDNS on a thread of its own once Wi-Fi or Ethernet has an
/// address. The mDNS component itself answers on every interface it
/// knows (its predefined station and `ETH_DEF` netifs), so a cable that
/// comes later is announced too. The thread waits on a PSRAM stack
/// (docs/20): it touches no flash, and without a network it may wait for
/// good. The component's own task and its records are in PSRAM too
/// (`CONFIG_MDNS_TASK_CREATE_FROM_SPIRAM`, `CONFIG_MDNS_MEMORY_ALLOC_SPIRAM`).
pub fn start(hostname: String) {
    crate::diag::spawn_psram("mdns", 4096, move || {
        while super::state().lan_ip().is_none() {
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        let wanted = label(&hostname);
        wait_for_link_local();
        if let Err(e) = announce(&wanted) {
            log::warn!("mdns: not announced: {e}");
            return;
        }
        *WANTED.lock().unwrap() = Some(wanted.clone());
        keep_name(&wanted);
    })
    .expect("mdns thread");
}

/// The IPv6 link-local address of the netif with `key` (`WIFI_STA_DEF`,
/// `ETH_DEF`) once it is preferred (past its duplicate check); `None`
/// while it is not, or without that netif.
fn link_local(key: &str) -> Option<std::net::Ipv6Addr> {
    let key = std::ffi::CString::new(key).unwrap();
    // SAFETY: a NUL-terminated key; a null handle is checked.
    let netif = unsafe { sys::esp_netif_get_handle_from_ifkey(key.as_ptr()) };
    if netif.is_null() {
        return None;
    }
    let mut a: sys::esp_ip6_addr_t = unsafe { core::mem::zeroed() };
    // SAFETY: a valid netif and an out-parameter of the right type.
    if unsafe { sys::esp_netif_get_ip6_linklocal(netif, &mut a) } != sys::ESP_OK {
        return None;
    }
    let mut b = [0u8; 16];
    for (i, w) in a.addr.iter().enumerate() {
        b[i * 4..i * 4 + 4].copy_from_slice(&w.to_ne_bytes());
    }
    Some(std::net::Ipv6Addr::from(b))
}

/// With IPv6 on: wait up to [`LINK_LOCAL_WAIT`] for the link-local
/// address of each link that has an IPv4 address (the station, the
/// Ethernet cable: `net::eth` creates one there too), so the component's
/// first name check on it can compare against it.
fn wait_for_link_local() {
    if !crate::config::with(|c| c.ipv6) {
        return;
    }
    let n = super::state();
    let mut keys = Vec::new();
    if n.wifi_connected {
        keys.push("WIFI_STA_DEF");
    }
    if n.eth_ip.is_some() {
        keys.push("ETH_DEF");
    }
    let t0 = Instant::now();
    for key in keys {
        loop {
            if link_local(key).is_some() {
                log::info!(
                    "mdns: {key} link-local ready {} ms after the IPv4 address",
                    t0.elapsed().as_millis()
                );
                break;
            }
            if t0.elapsed() >= LINK_LOCAL_WAIT {
                log::warn!(
                    "mdns: {key} has no link-local after {} s, starting anyway",
                    LINK_LOCAL_WAIT.as_secs()
                );
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// The Ethernet cable lost its addresses (`net::eth`): send a goodbye
/// (RFC 6762 10.1: the records with TTL 0) for the cable's IPv4 and IPv6
/// addresses under the miner's name, over whatever link is left, and ask
/// for the name again soon. The cable cannot take back its own records
/// any more, and a FRITZ!Box answers them for over an hour from what it
/// heard (.41, 2026-12-09); the station then loses its name to the
/// cable's address. A goodbye from the Mac cleared them at once.
pub fn cable_gone(v4: Option<&str>, v6: &[String]) {
    let Some(wanted) = WANTED.lock().unwrap().clone() else {
        return;
    };
    // The name the cable announced may already be gone: the component
    // renames the station the moment the cable's link drops (it loses to
    // the router's copy of the cable's records), so the name now is not
    // the one the router holds them under (.41: the records sat under
    // `-2`, the goodbye named `-3`). The wanted name, its first renames
    // and the name now; a goodbye for a name nobody holds costs nothing.
    let mut names = vec![wanted.clone()];
    for n in 2..=4 {
        names.push(format!("{wanted}-{n}"));
    }
    if let Some(now) = hostname() {
        names.push(now);
    }
    names.retain(|n| n.len() <= 63);
    warpaxe_diag::isort_by(&mut names, |a, b| a < b);
    names.dedup();
    let addrs: Vec<std::net::IpAddr> = v4
        .into_iter()
        .chain(v6.iter().map(String::as_str))
        .filter_map(|a| a.parse().ok())
        .collect();
    if addrs.is_empty() {
        return;
    }
    // One packet per name, each well under the MTU.
    let pkts: Vec<Vec<u8>> = names
        .iter()
        .map(|n| goodbye(std::slice::from_ref(n), &addrs))
        .collect();
    // Bound to the station's address: ESP-IDF's lwIP routes a packet by
    // its source (`ip4_route_src_hook`), and a multicast one unbound goes
    // to lwIP's default netif, which right after the cable went may not
    // be the station yet (on the .41 a goodbye sent unbound did not clear
    // the router's cache, bound it did). Without the station there is no
    // one left to tell.
    let Some(sta) = super::state()
        .wifi_ip
        .and_then(|a| a.parse::<Ipv4Addr>().ok())
    else {
        RECHECK.store(true, Ordering::Release);
        return;
    };
    match UdpSocket::bind(SocketAddrV4::new(sta, 0)) {
        Ok(s) => {
            let _ = s.set_multicast_ttl_v4(255);
            let to = SocketAddrV4::new(Ipv4Addr::new(224, 0, 0, 251), 5353);
            // Three times, at 0, 0.25 and 1 s (multicast over Wi-Fi is
            // lossy).
            'send: for wait in [0, 250, 750] {
                std::thread::sleep(Duration::from_millis(wait));
                for pkt in &pkts {
                    if let Err(e) = s.send_to(pkt, to) {
                        log::warn!("mdns: goodbye not sent: {e}");
                        break 'send;
                    }
                }
            }
            log::info!(
                "mdns: goodbye for the cable's {} address(es) under {}",
                addrs.len(),
                names.join(", ")
            );
        }
        Err(e) => log::warn!("mdns: goodbye not sent: {e}"),
    }
    RECHECK.store(true, Ordering::Release);
}

/// An mDNS response (authoritative, no questions) holding an A or AAAA
/// record with TTL 0 for each name and address. It leaves from an
/// ephemeral port, not 5353 (the component holds 5353 without reuse):
/// RFC 6762 6 lets receivers drop that, but the FRITZ!Box and the
/// reflecting Pi's Avahi both took such a goodbye from the Mac and from
/// the .41 (2026-12-09).
fn goodbye(names: &[String], addrs: &[std::net::IpAddr]) -> Vec<u8> {
    let mut rrs = Vec::new();
    let mut n: u16 = 0;
    for name in names {
        let mut label = Vec::new();
        for part in [name.as_str(), "local"] {
            label.push(part.len() as u8);
            label.extend_from_slice(part.as_bytes());
        }
        label.push(0);
        for a in addrs {
            let (ty, data): (u16, Vec<u8>) = match a {
                std::net::IpAddr::V4(x) => (1, x.octets().to_vec()),
                std::net::IpAddr::V6(x) => (28, x.octets().to_vec()),
            };
            rrs.extend_from_slice(&label);
            rrs.extend_from_slice(&ty.to_be_bytes());
            // Class IN without the cache-flush bit: only these records
            // go, not the station's under the same name.
            rrs.extend_from_slice(&1u16.to_be_bytes());
            rrs.extend_from_slice(&0u32.to_be_bytes());
            rrs.extend_from_slice(&(data.len() as u16).to_be_bytes());
            rrs.extend_from_slice(&data);
            n += 1;
        }
    }
    let mut pkt = Vec::with_capacity(12 + rrs.len());
    for w in [0u16, 0x8400, 0, n, 0, 0] {
        pkt.extend_from_slice(&w.to_be_bytes());
    }
    pkt.extend_from_slice(&rrs);
    pkt
}

/// Watches the announced name; after a rename by the component asks for
/// `wanted` again, first after [`RETRY_FIRST`], then twice as long each
/// time it is renamed again, up to [`RETRY_MAX`]. A name kept for a
/// whole [`RETRY_MAX`] starts the backoff over.
fn keep_name(wanted: &str) {
    let mut backoff = RETRY_FIRST;
    let mut renamed_at: Option<Instant> = None;
    let mut good_since = Instant::now();
    loop {
        // CHECK_EVERY, cut short by a cable that went (`cable_gone`): a
        // few seconds for the goodbye to reach the caches, then a new try
        // whatever the backoff.
        let mut waited = Duration::ZERO;
        let mut recheck = false;
        while waited < CHECK_EVERY {
            std::thread::sleep(Duration::from_secs(1));
            waited += Duration::from_secs(1);
            if RECHECK.swap(false, Ordering::AcqRel) {
                std::thread::sleep(Duration::from_secs(3));
                recheck = true;
                break;
            }
        }
        let Some(now) = hostname() else { continue };
        // After a goodbye: one try now, and the backoff starts over.
        let force = recheck && now != wanted;
        if force {
            backoff = RETRY_FIRST;
        }
        if now == wanted {
            renamed_at = None;
            if good_since.elapsed() >= RETRY_MAX {
                backoff = RETRY_FIRST;
            }
            continue;
        }
        let since = *renamed_at.get_or_insert_with(|| {
            log::warn!("mdns: announced as {now}.local, not {wanted}.local (name taken?)");
            Instant::now()
        });
        if !force && since.elapsed() < backoff {
            continue;
        }
        log::info!("mdns: asking for {wanted}.local again");
        // The component queues the request without waiting and answers
        // ESP_ERR_NO_MEM when its queue is full (seen on the .41 while
        // packets for the name came in from three hosts): a few more
        // tries a second apart.
        for attempt in 1..=5 {
            let r = match MDNS.lock().unwrap().as_mut() {
                Some(m) => m.set_hostname(wanted),
                None => break,
            };
            match r {
                Ok(()) => break,
                Err(e) if attempt < 5 && e.code() == sys::ESP_ERR_NO_MEM => {
                    std::thread::sleep(Duration::from_secs(1));
                }
                Err(e) => {
                    log::warn!("mdns: {wanted}: {e}");
                    break;
                }
            }
        }
        renamed_at = None;
        good_since = Instant::now();
        backoff = (backoff * 2).min(RETRY_MAX);
    }
}

fn announce(host: &str) -> Result<(), sys::EspError> {
    let mut mdns = EspMdns::take()?;
    mdns.set_hostname(host)?;
    let p = board::profile();
    let (family, asic, count) = if board::devkit() {
        ("WarpMiner", "ESP32-S3 SHA", 0)
    } else {
        (p.model, board::chip().name, p.asic_count)
    };
    // AxeOS: "Bitaxe <family> <board> (<last two MAC bytes>)".
    let mac = super::usb::base_mac();
    let instance = format!("WarpAxe {} ({:02X}{:02X})", p.model, mac[4], mac[5]);
    mdns.set_instance_name(&instance)?;
    let count = count.to_string();
    let fw = env!("CARGO_PKG_VERSION");
    mdns.add_service(
        Some(&instance),
        "_http",
        "_tcp",
        80,
        &[
            ("board", p.name),
            ("family", family),
            ("asic", asic),
            ("asic_count", &count),
            ("fw_version", fw),
        ],
    )?;
    let c = |s: &str| std::ffi::CString::new(s).unwrap();
    let (inst, ty, proto, sub) = (c(&instance), c("_http"), c("_tcp"), c("_axeos"));
    sys::esp!(unsafe {
        sys::mdns_service_subtype_add_for_host(
            inst.as_ptr(),
            ty.as_ptr(),
            proto.as_ptr(),
            std::ptr::null(),
            sub.as_ptr(),
        )
    })?;
    log::info!("mdns: {host}.local, _http._tcp \"{instance}\" (_axeos)");
    *MDNS.lock().unwrap() = Some(mdns);
    Ok(())
}

/// The name announced, without `.local`: `None` until mDNS runs. After
/// a name clash it is the component's renamed one (`name-2`).
pub fn hostname() -> Option<String> {
    MDNS.lock().unwrap().as_ref()?;
    let mut buf = [0u8; 64];
    let rc = unsafe { sys::mdns_hostname_get(buf.as_mut_ptr() as *mut _) };
    if rc != sys::ESP_OK {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    std::str::from_utf8(&buf[..end]).ok().map(str::to_string)
}
