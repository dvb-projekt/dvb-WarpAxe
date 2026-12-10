//! IPv6 over the Ethernet cable while it is up (`docs/17`).
//!
//! The cable and the station sit on the same router and get addresses
//! from the same prefix, and lwIP routes an IPv6 connection by its own
//! rules: the first netif on the prefix, then the first router it learned
//! (usually the station's, which came first). Its route hook
//! (`CONFIG_LWIP_HOOK_IP6_ROUTE_CUSTOM`, [`lwip_hook_ip6_route`]) sends a
//! connection out of the cable instead while the cable has an IPv4 and an
//! IPv6 address beyond the link: a new one (source not chosen yet) and
//! one that left from a cable address. One that left from a station
//! address keeps lwIP's route until the pool session moves to the cable
//! (`net::eth`), as over IPv4.

use std::net::Ipv6Addr;
use std::sync::atomic::{AtomicPtr, Ordering};

use esp_idf_svc::sys;

/// The cable's lwIP netif while IPv6 goes over the cable; null otherwise.
static CABLE: AtomicPtr<sys::netif> = AtomicPtr::new(core::ptr::null_mut());

/// IPv6 over the cable (`Some(esp_netif)`) or by lwIP's rules (`None`).
pub fn set_cable(esp_netif: Option<*mut sys::esp_netif_t>) {
    let n = match esp_netif {
        // SAFETY: a live esp_netif; its lwIP netif lives as long.
        Some(h) if !h.is_null() => unsafe { sys::esp_netif_get_netif_impl(h) }.cast(),
        _ => core::ptr::null_mut(),
    };
    let old = CABLE.swap(n, Ordering::AcqRel);
    if old != n {
        log::info!(
            "ip6: IPv6 connections go {}",
            if n.is_null() {
                "by lwIP's routes (the station)"
            } else {
                "over the Ethernet cable"
            }
        );
    }
}

/// Whether IPv6 goes over the cable now.
pub fn over_cable() -> bool {
    !CABLE.load(Ordering::Acquire).is_null()
}

/// The preferred IPv6 addresses of the netif with `key` (`WIFI_STA_DEF`,
/// `ETH_DEF`) that reach beyond the link: global unicast and unique local.
pub fn addresses(key: &str) -> Vec<Ipv6Addr> {
    let key = std::ffi::CString::new(key).unwrap();
    // SAFETY: a NUL-terminated key; a null handle is checked.
    let netif = unsafe { sys::esp_netif_get_handle_from_ifkey(key.as_ptr()) };
    if netif.is_null() {
        return Vec::new();
    }
    // ESP-IDF writes up to LWIP_IPV6_NUM_ADDRESSES entries, unbounded.
    const N: usize = sys::LWIP_IPV6_NUM_ADDRESSES as usize;
    let mut buf: [sys::esp_ip6_addr_t; N] = unsafe { core::mem::zeroed() };
    let n = unsafe { sys::esp_netif_get_all_preferred_ip6(netif, buf.as_mut_ptr()) };
    buf.iter()
        .take(n.clamp(0, N as i32) as usize)
        .map(|a| words(&a.addr))
        .filter(|a| (a.segments()[0] & 0xffc0) != 0xfe80 && !a.is_unspecified())
        .collect()
}

fn words(w: &[u32; 4]) -> Ipv6Addr {
    let mut b = [0u8; 16];
    for (i, x) in w.iter().enumerate() {
        b[i * 4..i * 4 + 4].copy_from_slice(&x.to_ne_bytes());
    }
    Ipv6Addr::from(b)
}

/// lwIP's IPv6 route hook, called in the TCP/IP thread with the core lock
/// held, after the link-local and scoped cases: the cable's netif for a
/// connection with no source yet or a source of the cable's, while
/// [`set_cable`] holds it; otherwise null (lwIP's own rules).
///
/// # Safety
/// Called by lwIP with valid (or null) address pointers.
#[no_mangle]
pub unsafe extern "C" fn lwip_hook_ip6_route(
    src: *const sys::ip6_addr_t,
    _dest: *const sys::ip6_addr_t,
) -> *mut sys::netif {
    let n = CABLE.load(Ordering::Acquire);
    if n.is_null() {
        return n;
    }
    let s = if src.is_null() { [0; 4] } else { (*src).addr };
    if s == [0; 4] {
        return n;
    }
    let netif = &*n;
    // A netif going down (cable pulled, driver stopped) before the eth
    // loop clears CABLE: lwIP's own rules.
    let up = (sys::NETIF_FLAG_UP | sys::NETIF_FLAG_LINK_UP) as u8;
    if netif.flags & up != up {
        return core::ptr::null_mut();
    }
    for i in 0..sys::LWIP_IPV6_NUM_ADDRESSES as usize {
        // ip6_addr_isvalid: preferred or deprecated (IP6_ADDR_VALID 0x10).
        if netif.ip6_addr_state[i] & 0x10 != 0 && netif.ip6_addr[i].u_addr.ip6.addr == s {
            return n;
        }
    }
    core::ptr::null_mut()
}
