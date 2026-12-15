//! What a miner tells support about itself, and what it must not.
//!
//! Two things the firmware's diagnostics need to get right every time,
//! kept apart from any I/O so they are host tests:
//!
//! - [`scrub`]: the privacy rules of the diagnostics file. No password
//!   is ever written (the config goes in redacted), the worker's address
//!   and the Wi-Fi name are masked, and the log excerpt is scrubbed of
//!   every secret the firmware knows, in case a line ever carried one.
//! - [`events`]: the event log that survives restarts: a ring of the
//!   last few dozen events (restarts, stops, pool switches, updates,
//!   silent chips, self-test results) stored as one NVS string like the
//!   config patches, written only when an event happens, never on a
//!   timer, and never twice for the same thing within a minute.
//! - [`dump`]: the core dump as it is downloaded, with the passwords,
//!   the Wi-Fi name and the worker's address masked.
//! - [`restart`]: the marker stored before an intentional restart and
//!   read at the next boot, so a crash in that restart leaves a trace
//!   even when no core dump could be written.

#![forbid(unsafe_code)]

pub mod cores;
pub mod dump;
pub mod events;
pub mod heartbeat;
pub mod restart;
pub mod scrub;

/// A stable sort for the short lists of this firmware (Wi-Fi scan,
/// mDNS names, masking rules): the order `sort_by` gives, without the
/// standard library's merge sort, which is instantiated anew for every
/// element type and costs kilobytes of image each time (docs/16).
/// Quadratic: for lists of a few hundred at most.
pub fn isort_by<T>(v: &mut [T], mut less: impl FnMut(&T, &T) -> bool) {
    for i in 1..v.len() {
        let mut j = i;
        while j > 0 && less(&v[j], &v[j - 1]) {
            v.swap(j, j - 1);
            j -= 1;
        }
    }
}

#[cfg(test)]
mod isort_tests {
    #[test]
    fn same_order_as_the_stable_sort() {
        let mut seed = 7u32;
        for n in 0..60 {
            let v: Vec<(u8, usize)> = (0..n)
                .map(|i| {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    ((seed >> 16) as u8 % 7, i)
                })
                .collect();
            let mut a = v.clone();
            let mut b = v;
            a.sort_by(|x, y| x.0.cmp(&y.0));
            super::isort_by(&mut b, |x, y| x.0 < y.0);
            assert_eq!(a, b);
        }
    }
}
