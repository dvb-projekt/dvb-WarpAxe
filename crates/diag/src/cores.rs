//! The core-group check as the API shows it (`warpaxe_chain::cores` does
//! the judging): one entry per chip in the info's `coreGroups`, and the
//! core numbers a chip has for the heatmap of `/api/v1/chip/cores`.

use serde_json::{json, Value};

/// One chip in `coreGroups`: the groups its profile lists, how many of
/// them had a nonce in the last full window and the core numbers that
/// had none (both null until the first window is full), and how far the
/// current window is, percent. `verdict` is the last window's active
/// count and silent groups (bit `n` for core `n`).
pub fn info(groups: u16, verdict: Option<(u16, u128)>, progress_pct: u8) -> Value {
    let silent = verdict.map(|(_, mask)| {
        (0u8..128)
            .filter(|&c| mask >> c & 1 == 1)
            .collect::<Vec<u8>>()
    });
    json!({
        "groups": groups,
        "active": verdict.map(|(active, _)| active),
        "silent": silent,
        "progress": progress_pct.min(100),
    })
}

/// The core numbers a chip's nonces can name, as inclusive ranges
/// (`[[0,41],[64,105]]`); empty where the profile lists none.
pub fn ids(ranges: &[(u8, u8)]) -> Value {
    ranges.iter().map(|&(a, b)| json!([a, b])).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn before_the_first_window_active_and_silent_are_null() {
        assert_eq!(
            info(84, None, 37),
            json!({"groups": 84, "active": null, "silent": null, "progress": 37})
        );
    }

    #[test]
    fn a_verdict_names_the_silent_cores_ascending() {
        assert_eq!(
            info(84, Some((84, 0)), 0),
            json!({"groups": 84, "active": 84, "silent": [], "progress": 0})
        );
        assert_eq!(
            info(128, Some((125, 1 << 127 | 1 << 3 | 1)), 250),
            json!({"groups": 128, "active": 125, "silent": [0, 3, 127], "progress": 100})
        );
    }

    #[test]
    fn the_ranges_as_pairs() {
        assert_eq!(ids(&[(0, 41), (64, 105)]), json!([[0, 41], [64, 105]]));
        assert_eq!(ids(&[]), json!([]));
    }
}
