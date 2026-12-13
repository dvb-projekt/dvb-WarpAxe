//! The settings document's two edges, kept free of the firmware so the
//! host can test them: what a PATCH body is turned into before it is
//! merged (AxeOS's names and number forms), and how a stored document
//! is read when one of its keys no longer fits (one key falls back to
//! its default, not the whole document).

use serde::{de::DeserializeOwned, Serialize};
use serde_json::{Map, Value};

/// AxeOS (or older WarpAxe) names a PATCH may use, and the settings key
/// each one sets. The settings key wins when a body carries both.
pub const ALIASES: &[(&str, &str)] = &[
    // AxeOS since v2.11: the manual fan duty.
    ("manualFanSpeed", "fanspeed"),
    // AxeOS: the fan's target temperature.
    ("temptarget", "pidTargetTemp"),
    // WarpAxe since v0.1.57: the IPv6 switch under its own name; `ipv6`
    // in `/api/system/info` is the address, as in AxeOS.
    ("ipv6Enabled", "ipv6"),
];

/// Turn a PATCH body into settings keys and number forms the settings
/// document takes. `current` is the settings document as it stands (its
/// value types decide how a number is read):
///
/// - an alias from [`ALIASES`] becomes its settings key, unless the body
///   names that key itself;
/// - a whole-valued float (`525.0`) for an integer field becomes that
///   integer; a fractional one is rounded to the nearest (AxeOS keeps
///   the clock as a float, WarpAxe in whole MHz);
/// - `displayTimeout: -1` (AxeOS: never off) becomes 0, WarpAxe's never;
/// - `ipv6` as a string or null is the address `/api/system/info` shows,
///   sent back by a tool that echoes what it read: dropped, the switch
///   stays as it is.
///
/// Keys the settings document does not have are passed through
/// unchanged; the merge drops them as before.
pub fn normalize_patch(
    body: &Map<String, Value>,
    current: &Map<String, Value>,
) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in body {
        let key = ALIASES
            .iter()
            .find(|(alias, _)| alias == k)
            .map_or(k.as_str(), |(_, to)| *to);
        // The settings key wins over its alias, unless it is the status
        // echo of `ipv6` (an address, dropped below): a tool that sends
        // back what it read carries both `ipv6` and `ipv6Enabled`.
        if key != k && body.get(key).is_some_and(|c| !is_echoed_address(key, c)) {
            continue;
        }
        if is_echoed_address(key, v) {
            continue;
        }
        let v = match (key, current.get(key)) {
            ("displayTimeout", _) if v.as_f64().is_some_and(|t| t < 0.0) => Value::from(0),
            (_, Some(old)) if is_integer(old) => whole(v),
            _ => v.clone(),
        };
        out.insert(key.to_string(), v);
    }
    out
}

/// `ipv6` as `/api/system/info` shows it: the address, a string ("" or
/// null without one), not the switch.
fn is_echoed_address(key: &str, v: &Value) -> bool {
    key == "ipv6" && (v.is_string() || v.is_null())
}

fn is_integer(v: &Value) -> bool {
    v.as_u64().is_some() || v.as_i64().is_some()
}

/// A float that stands for a whole number, as that number; anything else
/// as it is (the settings parser then accepts or refuses it).
fn whole(v: &Value) -> Value {
    match v.as_f64() {
        Some(f) if !is_integer(v) && f.is_finite() => {
            let r = f.round();
            if r >= 0.0 && r <= u64::MAX as f64 {
                Value::from(r as u64)
            } else if r >= i64::MIN as f64 && r < 0.0 {
                Value::from(r as i64)
            } else {
                v.clone()
            }
        }
        _ => v.clone(),
    }
}

/// Read a stored settings document key by key: a key whose value no
/// longer fits its field (a type changed, a value out of range) keeps
/// the default, the rest is taken. Returns the settings and the keys
/// that were left at their default. `None` when the bytes are not a
/// JSON object at all.
///
/// Every step goes through the same byte parser as a document that reads
/// in one go (`from_slice`), so a key reads here exactly as it would
/// there.
pub fn read_lenient<T>(bytes: &[u8]) -> Option<(T, Vec<String>)>
where
    T: Serialize + DeserializeOwned + Default,
{
    let stored: Map<String, Value> = serde_json::from_slice(bytes).ok()?;
    let mut base = match serde_json::to_value(T::default()).ok()? {
        Value::Object(m) => m,
        _ => return None,
    };
    let mut skipped = Vec::new();
    for (k, v) in stored {
        let previous = base.insert(k.clone(), v);
        let fits = serde_json::to_vec(&base)
            .ok()
            .is_some_and(|text| serde_json::from_slice::<T>(&text).is_ok());
        if !fits {
            match previous {
                Some(p) => base.insert(k.clone(), p),
                None => base.remove(&k),
            };
            skipped.push(k);
        }
    }
    let text = serde_json::to_vec(&base).ok()?;
    let cfg = serde_json::from_slice(&text).ok()?;
    Some((cfg, skipped))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::json;

    fn obj(v: Value) -> Map<String, Value> {
        match v {
            Value::Object(m) => m,
            _ => panic!("not an object"),
        }
    }

    fn current() -> Map<String, Value> {
        obj(json!({"fanspeed": 100, "pidTargetTemp": 0, "ipv6": true,
                   "frequency": 525, "displayTimeout": 30, "hostname": "x",
                   "pidP": 5.0}))
    }

    #[test]
    fn aliases_become_settings_keys() {
        let out = normalize_patch(
            &obj(json!({"manualFanSpeed": 60, "temptarget": 58, "ipv6Enabled": false})),
            &current(),
        );
        assert_eq!(
            out,
            obj(json!({"fanspeed": 60, "pidTargetTemp": 58, "ipv6": false}))
        );
    }

    #[test]
    fn the_settings_key_wins_over_its_alias() {
        let out = normalize_patch(
            &obj(json!({"manualFanSpeed": 60, "fanspeed": 70})),
            &current(),
        );
        assert_eq!(out, obj(json!({"fanspeed": 70})));
        let out = normalize_patch(
            &obj(json!({"fanspeed": 70, "manualFanSpeed": 60})),
            &current(),
        );
        assert_eq!(out, obj(json!({"fanspeed": 70})));
    }

    #[test]
    fn floats_for_integer_fields_are_rounded() {
        let out = normalize_patch(&obj(json!({"frequency": 525.0})), &current());
        assert_eq!(out["frequency"], json!(525));
        assert!(out["frequency"].is_u64());
        let out = normalize_patch(&obj(json!({"frequency": 562.5})), &current());
        assert_eq!(out["frequency"], json!(563));
        let out = normalize_patch(&obj(json!({"manualFanSpeed": 59.6})), &current());
        assert_eq!(out["fanspeed"], json!(60));
    }

    #[test]
    fn float_fields_and_other_types_pass_unchanged() {
        let out = normalize_patch(
            &obj(json!({"pidP": 4.5, "hostname": "y", "frequency": "x"})),
            &current(),
        );
        assert_eq!(
            out,
            obj(json!({"pidP": 4.5, "hostname": "y", "frequency": "x"}))
        );
    }

    #[test]
    fn negative_float_for_an_integer_field_stays_negative() {
        // The parser refuses it for an unsigned field, as before.
        let out = normalize_patch(&obj(json!({"frequency": -3.0})), &current());
        assert_eq!(out["frequency"], json!(-3));
    }

    #[test]
    fn display_timeout_minus_one_is_never() {
        let out = normalize_patch(&obj(json!({"displayTimeout": -1})), &current());
        assert_eq!(out["displayTimeout"], json!(0));
        let out = normalize_patch(&obj(json!({"displayTimeout": 45})), &current());
        assert_eq!(out["displayTimeout"], json!(45));
    }

    #[test]
    fn the_ipv6_address_read_back_is_dropped() {
        let out = normalize_patch(
            &obj(json!({"ipv6": "2001:db8::1", "hostname": "y"})),
            &current(),
        );
        assert_eq!(out, obj(json!({"hostname": "y"})));
        let out = normalize_patch(&obj(json!({"ipv6": null})), &current());
        assert!(out.is_empty());
        let out = normalize_patch(&obj(json!({"ipv6": false})), &current());
        assert_eq!(out["ipv6"], json!(false));
    }

    #[test]
    fn unknown_keys_pass_through() {
        let out = normalize_patch(&obj(json!({"overheat_mode": 0})), &current());
        assert_eq!(out, obj(json!({"overheat_mode": 0})));
    }

    #[derive(Serialize, Deserialize, Debug, PartialEq)]
    #[serde(default)]
    struct S {
        name: String,
        port: u16,
        on: bool,
        list: Vec<String>,
    }

    impl Default for S {
        fn default() -> Self {
            S {
                name: "d".into(),
                port: 3333,
                on: true,
                list: vec!["a".into()],
            }
        }
    }

    #[test]
    fn a_whole_document_reads_as_is() {
        let (s, skipped) =
            read_lenient::<S>(br#"{"name":"n","port":4000,"on":false,"list":[]}"#).unwrap();
        assert_eq!(
            s,
            S {
                name: "n".into(),
                port: 4000,
                on: false,
                list: vec![]
            }
        );
        assert!(skipped.is_empty());
    }

    #[test]
    fn one_bad_key_keeps_its_default_and_the_rest_is_taken() {
        let (s, skipped) =
            read_lenient::<S>(br#"{"name":"n","port":"oops","on":false,"list":["b"]}"#).unwrap();
        assert_eq!(
            s,
            S {
                name: "n".into(),
                port: 3333,
                on: false,
                list: vec!["b".into()]
            }
        );
        assert_eq!(skipped, vec!["port".to_string()]);
    }

    #[test]
    fn out_of_range_and_unknown_keys() {
        let (s, skipped) = read_lenient::<S>(br#"{"port":70000,"gone":1,"name":"n"}"#).unwrap();
        assert_eq!(s.port, 3333);
        assert_eq!(s.name, "n");
        assert_eq!(skipped, vec!["port".to_string()]);
    }

    #[test]
    fn not_an_object_is_none() {
        assert!(read_lenient::<S>(b"[1,2]").is_none());
        assert!(read_lenient::<S>(b"{broken").is_none());
    }

    #[test]
    fn an_echoed_status_keeps_the_ipv6_switch() {
        for addr in [json!("2001:db8::1"), json!(""), Value::Null] {
            let out = normalize_patch(
                &obj(json!({"ipv6": addr, "ipv6Enabled": false})),
                &current(),
            );
            assert_eq!(out, obj(json!({"ipv6": false})));
        }
    }
}
