//! HTTP API. Two faces on one server: the AxeOS-compatible routes a tuner
//! already speaks (`/api/system/info`, `PATCH /api/system`, restart, OTA)
//! and WarpAxe's own `/api/v1/*`, plus a small web UI at `/`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use esp_idf_svc::http::server::{Configuration, EspHttpServer, Request};
use esp_idf_svc::http::Method;
use esp_idf_svc::io::{EspIOError, Write};
use esp_idf_svc::ota::EspOta;
use warpaxe_jsonval::json;

use crate::{board, config, diag, display, events, miner, net, selftest, stratum, swarm};
use warpaxe_displaycfg as dcfg;

/// The icon, once in the image for both of its paths.
static FAVICON: &[u8] = include_bytes!("ui/assets/favicon.svg");

/// The web UI's files: fonts (OFL, Latin subsets), the wordmark and the
/// icon, all in the firmware so the page looks the same offline.
fn asset(name: &str) -> Option<(&'static [u8], &'static str)> {
    Some(match name {
        "favicon.svg" => (FAVICON, "image/svg+xml"),
        "wordmark.webp" => (include_bytes!("ui/assets/wordmark.webp"), "image/webp"),
        "inter.woff2" => (include_bytes!("ui/assets/inter.woff2"), "font/woff2"),
        "space-grotesk-700.woff2" => (
            include_bytes!("ui/assets/space-grotesk-700.woff2"),
            "font/woff2",
        ),
        "jetbrains-mono-400.woff2" => (
            include_bytes!("ui/assets/jetbrains-mono-400.woff2"),
            "font/woff2",
        ),
        _ => return None,
    })
}

/// The web UI: one static page on top of the JSON API, gzip-compressed
/// by build.rs (the source is `ui/index.html`; the image holds only the
/// compressed form, 131 KB instead of 433 KB) and served with
/// `Content-Encoding: gzip` on every path the page comes from: Wi-Fi,
/// the USB network and the setup hotspot's captive portal, whose
/// redirects all end at `/`.
const UI_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/index.html.gz"));

pub const VERSION: &str = concat!("warpaxe ", env!("CARGO_PKG_VERSION"));

/// The cases this firmware heals on its own (`selfHeals` in
/// `/api/system/info`): the chain restart after a silent minute of every
/// chip, the restart for one silent chip (v0.1.40), and the chips off and
/// on for a stuck hash domain. A fixed list per firmware version; a tuner
/// decides per case by it, not by the version number.
const SELF_HEALS: [&str; 3] = ["chain_silent", "chip_silent", "domain_latch"];

/// The chip name the API reports. The devkit (a profile without chips)
/// names what actually hashes, so an AxeOS-style scanner lists it as
/// what it is and not as a BM1370 (Warppool, 2026-10-05).
fn asic_model() -> &'static str {
    if board::devkit() {
        return "ESP32-S3 SHA";
    }
    board::chip().name
}

/// NerdOS `GET /api/v2/dashboard` → `performance` (v1.1.1-alpha4,
/// shufps, ESP-Miner-NerdQAxePlus #706): hash rates and per chip the hash
/// rate and the error hash rate, GH/s, from the chips' own counters. Only
/// the `performance` object; `hashRate1d` is null (three hours are kept).
fn dashboard_v2() -> serde_json::Value {
    let m = miner::state();
    let i = system_info();
    let chips: Vec<serde_json::Value> = m
        .hashrate_monitor
        .iter()
        .map(|a| json!({"hashRate": a.total, "errorHashRate": a.error_ghs}))
        .collect();
    let one_min: f32 = m.hashrate_monitor.iter().map(|a| a.total_1m).sum();
    json!({"performance": {
        "hashRateTimestamp": diag::uptime_s() * 1000,
        "hashRate": m.hashrate_now_ghs,
        "hashRate1m": one_min,
        "hashRate10m": m.hashrate_ghs,
        "hashRate1h": crate::history::hour_ghs(),
        "hashRate1d": null,
        "bestDiff": i["bestDiff"], "bestSessionDiff": i["bestSessionDiff"],
        "sharesAccepted": i["sharesAccepted"], "sharesRejected": i["sharesRejected"],
        "frequency": i["frequency"], "asicCount": i["asicCount"], "smallCoreCount": i["smallCoreCount"],
        "chips": chips,
    }})
}

fn mac_str(m: [u8; 6]) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        m[0], m[1], m[2], m[3], m[4], m[5]
    )
}

/// The AxeOS `/api/system/info` shape, as far as a tuner reads it.
pub fn system_info() -> serde_json::Value {
    let cfg = config::get();
    let n = net::state();
    let m = miner::state();
    let st = stratum::state();
    let b = board::state();
    let profile = board::profile();
    let blocks = config::blocks();
    let tls_pending_main = stratum::tls_pending(false);
    let tls_pending_fb = stratum::tls_pending(true);
    #[allow(unused_mut)]
    // Delivered against small cores × clock (see yieldPercent below),
    // each chip at its own clock.
    let expected_ghs = m.expected_hs(board::chip().small_cores) / 1e9;
    let yield_percent = (expected_ghs > 0.0 && m.hashrate_ghs > 0.0)
        .then(|| (f64::from(m.hashrate_ghs) / expected_ghs * 100.0).min(999.0));
    let mut v = json!({
        "boardVersion": b.board, "deviceModel": b.board, "boardName": profile.model,
        // The board's chips by its profile: what the page shows before the
        // chain has counted them (`asicCount` is 0 until then, and stays 0
        // when a stop comes first, as on a Gamma Turbo held in OVERHEAT).
        "boardAsicCount": profile.asic_count,
        "boardDetect": board::detect_info(),
        // `experimental` stays for older readers of this list; since v0.1.53
        // no board is (the T-Display-S3 was, up to v0.1.52). `cpu`: a board
        // without chips that hashes on the ESP32-S3 (the T-Display-S3).
        "boardModels": warpaxe_board::profile::ALL.iter().map(|p| json!({"name": p.name, "model": if p.asic_count == 0 { "WarpMiner (T-Display-S3)" } else { p.model }, "experimental": false, "cpu": p.asic_count == 0, "tested": warpaxe_board::detect::TESTED.contains(&p.name)})).collect::<Vec<_>>(),
        "nominalVoltage": profile.nominal_voltage_v, "maxPower": choices().max_power_w,
        "power": b.power_w, "powerEstimated": b.power_estimated, "hasFan": profile.has_fan(), "hasVr": b.has_vr, "voltage": b.vin_mv, "current": b.iout_ma,
        // The supply under load (`warpaxe_board::psu_sag`): input voltage at
        // rest and hashing, the sag between them, and its warning.
        "vinIdle": b.vin_idle_v, "vinLoad": b.vin_load_v, "vinSag": b.vin_sag_v, "psuSagWarning": b.psu_sag_warn,
        "temp": b.temp_c, "vrTemp": b.vr_temp_c.unwrap_or(0),
        "overheat_mode": u8::from(b.overheat), "overheatLatched": b.overheat_latched, "overheatTrips": b.overheat_trips, "overheatCause": b.overheat_cause, "fanWarmup": b.fan_warmup, "faultCause": fault_cause(&b), "coreCurrentA": b.core_current_a, "coreCurrentWarnA": b.core_current_warn_a, "power_fault": b.power_fault, "powerFaultCodes": b.power_fault_codes, "shutdown": b.shutdown, "chainStopped": board::chain_stopped(), "fanrpm": b.fan_rpm,
        "vrOverheatTemp": profile.vr_stop_c.round() as u32, "boardError": b.last_error,
        "fanrpm2": b.fan2_rpm, "fanspeed2": b.fan2_pct, "vrPart": b.vr_part,
        "fans": nerd_fans(&cfg, profile, &b),
        "invertfanpolarity": u8::from(cfg.invertfanpolarity), "minFanSpeed": cfg.min_fan_speed,
        "pidTargetTemp": if cfg.pid_target_temp > 0 { u32::from(cfg.pid_target_temp) } else { profile.fan_target_c.round() as u32 },
        // ESP-Miner's name for the fan target; tuners clamp their own target to it.
        "temptarget": if cfg.pid_target_temp > 0 { u32::from(cfg.pid_target_temp) } else { profile.fan_target_c.round() as u32 },
        "pidP": cfg.pid_p, "pidI": cfg.pid_i, "pidD": cfg.pid_d,
        "autofanspeed2": cfg.autofanspeed2, "manualFanSpeed2": cfg.manual_fan_speed2, "manualFanSpeed": cfg.fanspeed,
        "vrTargetTemp": vr_target(&cfg), "linkFans": cfg.link_fans,
        "stratumSuggestedDifficulty": cfg.suggested_difficulty, "jobInterval": cfg.job_interval_ms,
        "overheat_temp": profile.chip_limit_c(cfg.overheat_temp).round() as u32, "overheatTempMax": profile.chip_stop_max_c().round() as u32,
        "hashRate": m.hashrate_ghs, "hashRate_10m": m.hashrate_ghs, "hashRate_now": m.hashrate_now_ghs,
        "hashrateMonitor": { "asics": m.hashrate_monitor }, "errorPercentage": m.error_percent, "errorPercentage1m": m.error_percent_1m,
        "expectedHashrate": expected_ghs,
        // What the chips deliver against small cores × clock, from the
        // nonce-weighted ten-minute figure: a chip without an error counter
        // (the BM1397) shows a failing core only as missing nonces, so this
        // is its health figure (the .46 runs 90–95 % on its 1.4 V rail).
        "yieldPercent": yield_percent,
        // The devkit's shares sit below 1: its figures with decimals.
        "bestDiff": if board::devkit() { json!(config::best_diff_f()) } else { json!(config::best_diff()) },
        "bestSessionDiff": if board::devkit() { json!(crate::cpuminer::info().best_diff) } else { json!(m.best_session_diff) },
        "freeHeap": diag::free_heap(), "freeHeapInternal": diag::free_heap_internal(),
        // The largest piece of internal heap in one go (bytes): a task
        // stack or a DMA buffer must fit into it, the total says nothing
        // about that once the heap is fragmented.
        "largestFreeInternal": diag::largest_free_internal(),
        // A fixed rail (the NerdNOS) has no setting: report the profile's 1400 mV.
        "coreVoltage": profile.reported_core_mv(cfg.core_voltage),
        "coreVoltageActual": b.vout_mv.map(|v| profile.core_mv_for_vout(v / 1000.0)).unwrap_or(0),
        // The lowest core voltage the regulator holds cleanly, mV; a
        // PATCH below it is refused (400). WarpTune's floor for every
        // voltage search.
        "regulatorMinMv": profile.regulator_min_core_mv(),
        // A requested core voltage the regulator refused (mV), null
        // while the last request went through; `coreVoltage` still
        // shows the configured value, `coreVoltageActual` the real one.
        "coreVoltageRefused": b.core_mv_refused,
        // What the regulator answered at boot, before init wrote it:
        // after a power cycle its window is what the straps set.
        "vrProbe": b.vr_probe,
        "frequency": cfg.frequency,
        "ssid": cfg.ssid, "macAddr": mac_str(net::usb::base_mac()),
        "hostname": cfg.hostname, "mdnsHostname": net::mdns::hostname(), "fullHostname": net::mdns::hostname().map(|h| format!("{h}.local")), "usbSubnet": cfg.usb_subnet, "psuWatts": (cfg.psu_watts > 0).then_some(cfg.psu_watts),
        "wifiStatus": if n.wifi_connected { "Connected!" } else { "Not connected" },
        "wifiRSSI": n.wifi_rssi.unwrap_or(0),
        "usbStatus": if n.usb_mounted { "Connected!" } else { "Not connected" },
        "sharesAccepted": st.shares_accepted, "sharesRejected": st.shares_rejected,
        "staleAfterCleanHist": st.stale_after_clean_hist, "sharesRejectedReasons": st.reject_reasons.iter().map(|(m, c)| json!({"message": m, "count": c})).collect::<Vec<_>>(),
        "uptimeSeconds": diag::uptime_s(), "unixTime": crate::clock::unix_now(), "ntpLastSync": crate::clock::last_sync(), "useNTP": u8::from(cfg.use_ntp), "ntpServer": cfg.ntp_server,
        "asicCount": m.chips, "smallCoreCount": board::chip().small_cores, "ASICModel": asic_model(),
        // Which init brings the chips up (NerdOS, ESP-Miner, or NerdOS
        // after a failed ESP-Miner start); `chipInit` in the settings.
        "chipInit": board::chip_init_name(),
        "chainPhase": m.phase, "frequencyActual": m.frequency_hz / 1_000_000, "clockStep": m.clock_step,
        // The ESP32-S3's own die temperature, on every board: how warm the
        // controller next to the chip runs (the NerdNOS shares a case with it).
        "dieTempC": crate::cpuminer::die_temp_c(),
        // Chips flagged silent right now, and the chain restarts after a
        // silent minute: in all, and in a row at the current core
        // voltage (two or more = the chips do not run at this voltage).
        "silentChips": m.silent_chips, "chainSilentRestarts": m.chain_restarts,
        "chainSilentRestartsSameMv": m.silent_restarts_same_mv,
        // Chain restarts for one chip silent for ten minutes while the
        // others hashed, the last one, and the chips left silent after
        // three restarts that did not hold (until the next boot).
        "chipSilentRestarts": m.chip_restarts,
        "lastChipSilentRestart": m.last_chip_restart.map(|(chip, mv, at)| json!({"chip": chip, "mv": mv, "uptime_s": at})),
        "chipsGivenUp": m.chips_given_up,
        "stratumURL": cfg.stratum_url, "stratumPort": cfg.stratum_port, "stratumUser": cfg.stratum_user, "stratumTLS": cfg.stratum_tls, "fallbackStratumTLS": cfg.fallback_tls, "stratumTLSActive": st.tls,
        "stratumProtocol": cfg.stratum_protocol, "stratumV2AuthorityPubkey": cfg.stratum_v2_authority_pubkey, "stratumV2ChannelType": cfg.stratum_v2_channel_type, "stratumV2RequireAuth": cfg.stratum_v2_require_auth,
        "fallbackStratumProtocol": cfg.fallback_protocol, "fallbackStratumV2AuthorityPubkey": cfg.fallback_v2_authority_pubkey, "fallbackStratumV2ChannelType": cfg.fallback_v2_channel_type, "fallbackStratumV2RequireAuth": cfg.fallback_v2_require_auth,
        "stratumProtocolActive": if st.sv2 { "SV2" } else { "SV1" },
        "isUsingFallbackStratum": u8::from(st.using_fallback), "activePool": st.pool,
        // Plain V1 on a public host, and the main pool kept because its
        // certificate was refused while the fallback is such a pool
        // (docs/25).
        "stratumPlainPublic": st.plain_public, "stratumHeldForCert": st.held_for_cert,
        // Neither the main nor (where set) the fallback pool answers:
        // the chips are off until one does (AxeOS's and ForgeOS's name).
        "poolsUnavailable": st.pools_unavailable,
        // NerdOS keeps the fallback flag in a nested `stratum` object;
        // mirror it so scripts written for NerdOS read the same path.
        "stratum": {
            "usingFallback": st.using_fallback,
            "pools": [{
                "connected": stratum::state().authorized,
                "poolDifficulty": st.difficulty, "networkDifficulty": st.network_difficulty,
                "accepted": st.shares_accepted, "rejected": st.shares_rejected,
            }],
        },
        "useFallbackStratum": u8::from(cfg.use_fallback), "fallbackStratumURL": cfg.fallback_url, "fallbackStratumPort": cfg.fallback_port, "fallbackStratumUser": cfg.fallback_user,
        "poolDifficulty": st.difficulty,
        "blockHeight": st.block_height, "networkDifficulty": st.network_difficulty, "scriptsig": st.scriptsig,
        "coinbaseOutputs": st.coinbase_outputs.iter().map(|(v, a)| json!({"value": v, "address": a})).collect::<Vec<_>>(),
        "coinbaseOutputsHidden": st.coinbase_outputs_hidden, "coinbaseOutputsHiddenSatoshis": st.coinbase_outputs_hidden_sat,
        "stratumLinesTooLong": st.lines_too_long,
        "coinbaseValueTotalSatoshis": st.coinbase_total_sat, "coinbaseValueUserSatoshis": st.coinbase_user_sat,
        "coinbaseOwnAddress": st.coinbase_own_address, "coinbaseBitcoin": st.coinbase_bitcoin, "coinTicker": cfg.coin_ticker, "fallbackCoinTicker": cfg.fallback_coin_ticker, "coinActive": cfg.pool_coin(st.using_fallback),
        "coinSeen": st.coin_seen, "coinCheck": st.coin_check,
        "blockFound": m.blocks_found, "blocksFoundTotal": blocks.n, "otherChainBlocksTotal": blocks.o, "otherChainFound": m.other_chain_found, "lastBlock": (blocks.n > 0).then(|| serde_json::json!({"height": blocks.h, "time": blocks.t, "coin": blocks.coin, "hash": (!blocks.hash.is_empty()).then_some(&blocks.hash), "status": (!blocks.status.is_empty()).then_some(&blocks.status)})), "lastOtherBlock": blocks.other.as_ref().map(|o| serde_json::json!({"height": o.h, "time": o.t, "hash": o.hash})), "updateAvailable": crate::update::state().available, "updateCheck": cfg.update_check, "timezone": cfg.timezone, "btcPrice": cfg.btc_price, "showHashCounters": cfg.show_hash_counters, "priceCurrency": cfg.price_currency, "displayLanguage": cfg.display_language,
        // The display's choosable parts, as they take effect (the
        // config's empty lists resolved to the board's defaults), and
        // what kind of display the board has, so the web UI shows the
        // LCD or the OLED settings.
        "displayKind": display_kind(profile),
        "displayPages": dcfg::pages(&cfg.display_pages), "displayStartPage": dcfg::pages(&cfg.display_pages)[dcfg::start_index(&dcfg::pages(&cfg.display_pages), &cfg.display_start_page)],
        "cockpitBig": dcfg::big(&cfg.cockpit_big), "cockpitSlots": dcfg::slots(&cfg.cockpit_slots, board::devkit()), "cockpitFooter": dcfg::footer(&cfg.cockpit_footer),
        "oledSlides": dcfg::oled_slides(&cfg.oled_slides), "oledInterval": dcfg::oled_interval_s(cfg.oled_interval),
        "stratumConnected": stratum::state().authorized,
        "version": VERSION, "gitHash": env!("WARPAXE_GIT"), "runningPartition": crate::update::running_partition(), "otaState": crate::update::ota_state(),
        "fanspeed": if b.has_thermal { b.fan_pct } else { cfg.fanspeed }, "autofanspeed": u8::from(cfg.autofanspeed),
        "resetReason": diag::reset_reason(), "resetCause": diag::reset_cause(),
        // The last reset was a crash or a watchdog: the web UI shows a
        // banner once per boot (bootId tells one boot from the next).
        "crashed": diag::last_run_crashed(), "bootId": diag::boot_id(), "coreDumpBytes": diag::core_dump().map(|(_, n)| n),
        // The stored dump was written by the crash this boot followed
        // (this image, not reported before); false for an older dump
        // that stayed in flash because the last crash wrote none.
        "coreDumpCurrent": diag::core_dump_current(),
        // What a dump may be at most (the partition), and what the
        // crashed run managed to say without one (docs/12).
        "coreDumpPartition": diag::core_dump_room(), "lastWords": diag::last_words().map(|w| scrubber(&cfg).apply(&w)),
        "selfTest": selftest::brief(),
    });
    // Added after the macro: the object above is at the limit of what
    // `json!` expands in one go (recursion_limit 512).
    // Chips switched off and on for one hash domain stuck for ten
    // minutes while its chip kept hashing, the last one (`percent`: the
    // domain's share of the mean of the chip's other domains over those
    // ten minutes), and the domains left alone after three resets that
    // did not hold (until a new clock or voltage, or the next boot).
    // Chips and domains from 0.
    // The core-group check, per chip from 0 (absent on a chip whose
    // profile lists no core numbers, the BM1368): the groups, how many
    // had a nonce in the last full window of 20 nonces a group and the
    // core numbers that had none (both null until the first window is
    // full), and how far the current window is, percent. The counts
    // behind it: `/api/v1/chip/cores`. Absent while the chain is stopped
    // (overheat, shutdown, no pool): the last verdict is of chips that
    // no longer hash, and the check starts over with the chain.
    let groups = miner::core_groups(m.chips);
    if !groups.is_empty() && !board::chain_stopped() {
        v["coreGroups"] = groups
            .iter()
            .map(|(n, verdict, pct)| {
                warpaxe_diag::cores::info(*n, verdict.map(|v| (v.active, v.silent_mask)), *pct)
            })
            .collect();
    }
    // A clock of its own per chip: the offsets as set (MHz added to
    // `frequency` per chip from 0; empty = none) and the clock every
    // chip runs at now, MHz on the PLL's grid, in the order of
    // `hashrateMonitor.asics`: the chain's clock on every chip while a
    // list that does not fit the chips that answered is not in force.
    // `expectedHashrate` is the sum over the chips at these clocks.
    // Whether this board takes offsets at all: more than one chip, of a
    // kind that can be written to alone (the BM1370 and the BM1373).
    v["chipFreqOffsetsSupported"] =
        json!(board::chips_expected() > 1 && board::chip().single_chip_clock);
    // Voltage domains in series behind the regulator: 1 = every chip on
    // the full core voltage (offsets only change a chip's own clock);
    // more = chips in series, an offset shifts the voltage between them,
    // and `chipFreqOffsetSpread` is how far apart their clocks may lie
    // (MHz at the current clock; 0 = no such limit).
    let domains = board::profile().voltage_domains.max(1);
    v["voltageDomains"] = json!(domains);
    v["chipFreqOffsetSpread"] = json!(if domains > 1 {
        warpaxe_chain::offsets::series_spread_mhz(config::get().frequency)
    } else {
        0
    });
    v["chipFreqOffsets"] = config::chip_offsets()
        .list()
        .iter()
        .map(|&mhz| serde_json::Value::from(mhz))
        .collect();
    // Who set them and when (seconds since 1970; null when unknown).
    let set = config::chip_offsets_set();
    v["chipFreqOffsetsBy"] = json!(set.by.name());
    v["chipFreqOffsetsAt"] = json!((set.unix > 0).then_some(set.unix));
    v["asicFrequencies"] = m
        .chip_clocks()
        .iter()
        .map(|&hz| serde_json::Value::from(f64::from(hz) / 1e6))
        .collect();
    v["domainLatchResets"] = json!(m.domain_latch_resets);
    // The fan's thermal chip did not answer at start: chips held off.
    v["fanChipMissing"] = json!(board::fan_chip_missing());
    // The core regulator found back on its NVM values and set up again.
    v["vrResets"] = json!(b.vr_resets);
    v["lastDomainLatchReset"] = m.last_domain_latch_reset.map_or(serde_json::Value::Null, |(chip, domain, percent, at)| json!({"chip": chip, "domain": domain, "percent": percent, "uptime_s": at}));
    v["domainsGivenUp"] = m.domains_given_up.iter().map(|(c, d)| json!({"chip": c, "domain": d})).collect();
    // Night mode (display): on/off, the window in minutes of the local
    // day, the brightness in percent, and whether it is in force now
    // (on, the clock set, the time inside the window).
    v["nightMode"] = json!(cfg.night_mode);
    v["nightStart"] = json!(cfg.night_start);
    v["nightEnd"] = json!(cfg.night_end);
    v["nightBrightness"] = json!(warpaxe_displaycfg::night_brightness(cfg.night_brightness));
    v["nightActive"] = json!(crate::screens::night_now(&cfg));
    // The clock's format as set, and whether it shows 12 hours now.
    v["clockFormat"] = json!(cfg.clock_format);
    v["clock12h"] = json!(warpaxe_displaycfg::twelve_hour(&cfg.clock_format, &cfg.timezone));
    // A board with a diode per chip (Naja Duo, Gamma Turbo): `temp`
    // above is the hotter of the two, which fan and stop line act on;
    // `temp2` is the second chip's own, under AxeOS's name and with its
    // -1 for no reading (ESP-Miner v2.15.4 `system_api_json.c`;
    // dashboards and tools expect a number there), and `asicTemps`
    // both, chip 1 first, null for a diode without a reading. Absent on
    // every other board.
    if let [_, second] = b.chip_temps[..] {
        v["temp2"] = json!(second.unwrap_or(-1.0));
        v["asicTemps"] = json!(b.chip_temps);
    }
    // What this firmware heals on its own: a tuner that reads the list
    // waits for the firmware on these and acts itself on the rest
    // (concept 2026-11-04, Block 5). Fixed per firmware version.
    v["selfHeals"] = json!(SELF_HEALS);
    // The least stack the mining loop has had to spare since boot,
    // bytes (0 in its first second): the margin behind
    // `miner::STACK_BYTES`, to be read after an hour of mining.
    v["minerStackFree"] = json!(miner::stack_free());
    // The same for the fallback probe's 4 KB stack (0 before its first
    // probe, which needs the miner on the fallback).
    v["probeStackFree"] = json!(stratum::probe_stack_free());
    // Nonces the chain driver dropped as repeats of one it had just
    // counted (ESP-Miner's name). 0 on the devkit, which has no chain.
    v["duplicateHWNonces"] = json!(m.duplicates);
    // Per chip since the chain start: nonces that missed the chip's own
    // ticket mask on the re-hash (miner::MinerState::nonce_errors), the
    // error count the hash-counter card shows on a chip without an
    // error counter (the BM1397).
    v["nonceErrors"] = json!(&m.nonce_errors[..usize::from(m.chips).min(m.nonce_errors.len())]);
    v["sharesDroppedOldSession"] =
        json!(crate::stratum::OLD_SESSION_SHARES.load(std::sync::atomic::Ordering::Relaxed));
    // WarpTune's heartbeat (`POST /api/v1/regulator`): active while its
    // time to live runs. Always present.
    v["externalRegulator"] = crate::regulator::json();
    // A pool on a certificate no public authority issued: the key
    // confirmed for it (SHA-256 of the SubjectPublicKeyInfo as
    // `AB:CD:…:EF`, empty = none), whether the running session was
    // accepted by that key rather than the CA bundle, and the key seen
    // but not confirmed yet (null = none) with whether it differs from
    // a confirmed one. Main and fallback pool apart.
    v["stratumTLSPin"] = json!(cfg.stratum_tls_pin);
    v["fallbackStratumTLSPin"] = json!(cfg.fallback_tls_pin);
    v["stratumTLSPinned"] = json!(st.tls_pinned);
    // IPv6 (`docs/17`): the setting, the station's addresses that reach
    // beyond the link (global, unique local), and the address and family
    // the live pool connection went to (null while none is up).
    // `ipv6` is the address, as in AxeOS (always a string, "" without
    // one); the switch is `ipv6Enabled` (docs/28; a PATCH takes both).
    let ip6 = crate::net::dial::global_ipv6();
    v["ipv6"] = json!(ip6.first().map_or_else(String::new, |a| a.to_string()));
    v["ipv6Enabled"] = json!(cfg.ipv6);
    v["ipv6Addresses"] = ip6
        .iter()
        .map(|a| serde_json::Value::from(a.to_string()))
        .collect();
    v["poolAddress"] = json!((!st.pool_ip.is_empty()).then(|| st.pool_ip.clone()));
    v["ipv6Refused"] = json!(IPV6_REFUSED.load(Ordering::Relaxed));
    v["poolAddressFamily"] = json!(
        (!st.pool_ip.is_empty()).then(|| if st.pool_ip.contains(':') {
            "IPv6"
        } else {
            "IPv4"
        })
    );
    v["stratumTLSPending"] = json!(tls_pending_main.as_ref().map(|p| p.key.clone()));
    v["stratumTLSKeyChanged"] = json!(tls_pending_main.as_ref().is_some_and(|p| p.changed));
    v["fallbackStratumTLSPending"] = json!(tls_pending_fb.as_ref().map(|p| p.key.clone()));
    v["fallbackStratumTLSKeyChanged"] = json!(tls_pending_fb.as_ref().is_some_and(|p| p.changed));
    // The W5500 Ethernet HAT (docs/13), outside the big macro (its
    // recursion limit): `ethStatus` is null on a board without the
    // header, "Not fitted" when no chip answered at boot, "Failed" when
    // the bus or the driver did not come up (the log says why), "No link"
    // without a cable, "No address" while DHCP runs, "Connected!" with an
    // address. `netInterface` is the default route: ethernet, wifi, usb
    // or null.
    let eth_status = if n.eth_failed {
        Some("Failed")
    } else {
        n.eth_fitted.map(|f| if !f { "Not fitted" } else if n.eth_connected { "Connected!" } else if n.eth_link { "No address" } else { "No link" })
    };
    let eth = json!({
        "ethStatus": eth_status,
        "ethIP": n.eth_ip, "ethMAC": n.eth_mac, "ethSpeed": n.eth_speed_mbit, "ethFullDuplex": n.eth_full_duplex,
        "netInterface": n.active(), "wifiIP": n.wifi_ip,
    });
    if let (Some(o), Some(e)) = (v.as_object_mut(), eth.as_object()) {
        o.extend(e.clone());
    }
    // IPv4 addressing of the LAN interface: `ipMode` dhcp, static-wait
    // (static, nothing has answered yet), static (answered) or
    // static-fallback (no answer, DHCP until a restart), and `ipv4Now`,
    // the mask, gateway and DNS in use now as "mask,gateway,dns" (the
    // hint next to the static fields; null without a LAN address).
    v["ipMode"] = json!(crate::net::static_ip::mode());
    v["ipv4Now"] = json!(crate::net::lan_ip4(&n).map(|i| {
        let mut s = String::new();
        for a in [i.mask, i.gateway, i.dns] {
            if !s.is_empty() {
                s.push(',');
            }
            if a != [0; 4] {
                s += &std::net::Ipv4Addr::from(a).to_string();
            }
        }
        s
    }));
    // Discord notifications (docs/22): whether a webhook is set (never
    // the URL: it holds a token) and the last send's result (null
    // before the first): ok, HTTP code, error, what, unix time, uptime.
    v["discordWebhookSet"] = json!(!cfg.discord_webhook.is_empty());
    // The payout check (docs/23): the setting, whether the pool in use
    // has paid the miner's address (armed), whether it is found keeping
    // the payout now, and the last pool found so (null = none since boot).
    let pay = crate::stratum::payout_status();
    v["payoutCheck"] = json!(cfg.payout_check);
    v["payoutArmed"] = json!(pay.armed);
    v["payoutMissing"] = json!(cfg.payout_check && pay.missing);
    v["payoutLastMissing"] =
        pay.last.map_or(serde_json::Value::Null, |(host, at, fee)| json!({"host": host, "uptime_s": at, "why": if fee { "fee" } else { "missing" }}));
    // The fee rule: the limit (tenths of a percent), the pool's fee in its
    // last decoded job (tenths, null before one; 1000 for a coinbase
    // that pays the address nothing), and whether it is found over.
    v["payoutMaxFee"] = json!(cfg.payout_max_fee);
    v["payoutFee"] = json!(pay.fee);
    v["payoutFeeOver"] = json!(cfg.payout_check && pay.fee_over);
    v["discordLastResult"] = json!(crate::alerts::last_result());
    if board::devkit() {
        v["cpuMiner"] = json!(crate::cpuminer::info());
    }
    v
}

/// "lcd", "oled" or "none": which display settings apply to this board.
fn display_kind(p: &warpaxe_board::Profile) -> &'static str {
    use warpaxe_board::profile::Display;
    match p.display {
        Display::St7789I80 => "lcd",
        Display::Ssd1306 { .. } => "oled",
        Display::None => "none",
    }
}

/// NerdOS's `fans` array on the two-channel Nerd boards, the place a
/// tuner reads the shutdown and fan-target temperatures from: channel 0
/// on the chips, channel 1 on the regulator. Other boards leave it out,
/// so a tuner keeps its stock-firmware defaults for them.
fn nerd_fans(
    cfg: &config::Config,
    p: &warpaxe_board::Profile,
    b: &board::BoardState,
) -> serde_json::Value {
    if p.thermal != warpaxe_board::Thermal::Tmp1075Emc2302 {
        return json!([]);
    }
    let chip_limit = p.chip_limit_c(cfg.overheat_temp).round() as u32;
    let target = if cfg.pid_target_temp > 0 {
        u32::from(cfg.pid_target_temp)
    } else {
        p.fan_target_c.round() as u32
    };
    let gains = |t: u32| json!({"targetTemp": t, "p": cfg.pid_p, "i": cfg.pid_i, "d": cfg.pid_d});
    json!([
        {"label": "M2", "mode": if cfg.autofanspeed { 2 } else { 0 }, "manualSpeed": cfg.fanspeed,
         "overheatTemp": chip_limit, "pid": gains(target),
         "rpm": b.fan_rpm, "speedPerc": b.fan_pct},
        // NerdOS's modes for the second fan: 3 = linked to the first,
        // 2 = its own control loop (the regulator), 0 = manual. The fan
        // loop asks `linkFans` first (board.rs), so does this.
        {"label": "M1", "mode": if cfg.link_fans { 3 } else if cfg.autofanspeed2 { 2 } else { 0 }, "manualSpeed": cfg.manual_fan_speed2,
         "overheatTemp": p.vr_stop_c.round() as u32, "pid": gains(vr_target(cfg)),
         "rpm": b.fan2_rpm.unwrap_or(0), "speedPerc": b.fan2_pct.unwrap_or(0)},
    ])
}

/// The regulator temperature the fans hold, °C (the second fan output on
/// the two-fan Nerd boards, the one fan with the chip on every other
/// board with a fan: Bitaxe, NerdAxe, BitForge Nano).
fn vr_target(cfg: &config::Config) -> u32 {
    if cfg.vr_target_temp > 0 {
        u32::from(cfg.vr_target_temp)
    } else {
        board::vr_fan_target_c(board::profile()).round() as u32
    }
}

/// NerdOS `GET /api/v2/settings`: the board's own clock and voltage
/// choices, where a tuner looks for them.
/// The board's published choices for the regulator found at start.
fn choices() -> warpaxe_board::profile::Choices {
    board::profile().choices(board::state().vr_part.starts_with("Tps53667"))
}

fn settings_v2() -> Option<serde_json::Value> {
    let p = board::profile();
    let c = choices();
    if c.frequency_options.is_empty() {
        return None;
    }
    Some(json!({
        "deviceModel": p.name,
        "defaultFrequency": c.default_frequency_mhz, "defaultCoreVoltage": c.default_core_mv,
        "absMinCoreVoltage": c.abs_min_core_mv, "absMaxCoreVoltage": c.abs_max_core_mv,
        "frequencyOptions": c.frequency_options, "voltageOptions": c.voltage_options,
    }))
}

/// ESP-Miner's clock and voltage choices per chip (main/device_config.h,
/// v2.15), which AxeOS serves under `/api/system/asic`.
fn axeos_options(chip: &str) -> Option<(&'static [u32], &'static [u32], u32)> {
    match chip {
        "BM1370" => Some((
            &[400, 490, 525, 550, 600, 625, 690],
            &[1000, 1060, 1100, 1150, 1200, 1250],
            4,
        )),
        _ => None,
    }
}

/// `/api/system/asic`: NerdOS's shape (with the board's absolute limits)
/// for boards whose stock firmware publishes its own choices, AxeOS's
/// shape for Bitaxe boards. `/api/v2/settings` stays NerdOS-only: WarpTune
/// takes a device ladder from there and keeps its own table on a Bitaxe.
fn asic_options() -> Option<serde_json::Value> {
    let p = board::profile();
    let c = choices();
    if c.frequency_options.is_empty() {
        let chip = board::chip().name;
        let (f, v, domains) = axeos_options(chip).filter(|_| p.name.starts_with("bitaxe"))?;
        return Some(json!({
            "ASICModel": chip, "deviceModel": p.name, "swarmColor": "green",
            "asicCount": p.asic_count, "hashDomains": domains,
            "defaultFrequency": p.default_frequency_mhz, "frequencyOptions": f,
            "defaultVoltage": p.default_core_mv, "voltageOptions": v,
        }));
    }
    Some(json!({
        "ASICModel": asic_model(), "deviceModel": p.name, "asicCount": p.asic_count,
        "defaultFrequency": c.default_frequency_mhz, "defaultVoltage": c.default_core_mv,
        "absMaxFrequency": c.abs_max_frequency_mhz,
        "absMinVoltage": c.abs_min_core_mv, "absMaxVoltage": c.abs_max_core_mv,
        "ecoFrequency": 0, "ecoVoltage": 0,
        "frequencyOptions": c.frequency_options, "voltageOptions": c.voltage_options,
    }))
}

/// A PATCH body in the settings' own keys and number forms
/// (`warpaxe_jsonval::settings::normalize_patch`); anything but an
/// object as it came.
fn axeos_forms(v: serde_json::Value) -> serde_json::Value {
    match (&v, serde_json::to_value(config::get())) {
        (serde_json::Value::Object(body), Ok(serde_json::Value::Object(cur))) => {
            serde_json::Value::Object(warpaxe_jsonval::settings::normalize_patch(body, &cur))
        }
        _ => v,
    }
}

/// A PATCH outside the board's absolute limits is refused whole, as
/// NerdOS `validateVoltage` / `absMaxAsicFrequency` do.
fn limits_refuse(v: &serde_json::Value) -> Option<String> {
    // A board name this firmware does not know never reaches the config:
    // the next boot would fall back to detection and lose the choice.
    if let Some(name) = v.get("boardModel").and_then(|b| b.as_str()) {
        if warpaxe_board::Profile::by_name(name).is_none() {
            return Some(format!("unknown boardModel {name:?}"));
        }
    }
    let p = choices();
    if let Some(f) = v.get("frequency").and_then(|f| f.as_u64()) {
        if p.abs_max_frequency_mhz > 0 && f > u64::from(p.abs_max_frequency_mhz) {
            return Some(format!(
                "frequency {f} MHz above the board's {} MHz",
                p.abs_max_frequency_mhz
            ));
        }
        // A clock the chips cannot be set to would leave them at the
        // one they have, with whatever voltage came along (and a chain
        // start falls back to the stock clock): refused here.
        if let Some(why) = clock_refuse(board::chip(), f) {
            return Some(why);
        }
    }
    if let Some(why) = chip_offsets_refuse(v, &p) {
        return Some(why);
    }
    if let Some(mv) = v.get("coreVoltage").and_then(|m| m.as_u64()) {
        // Never a core voltage below the regulator's clean range,
        // whatever the board's own choices say (`regulatorMinMv`).
        let floor = u64::from(board::profile().regulator_min_core_mv());
        if floor > 0 && mv < floor {
            return Some(format!(
                "coreVoltage {mv} mV below the regulator's {floor} mV floor"
            ));
        }
        let lo = u64::from(p.abs_min_core_mv);
        let hi = u64::from(p.abs_max_core_mv);
        if (lo > 0 && mv < lo) || (hi > 0 && mv > hi) {
            return Some(format!(
                "coreVoltage {mv} mV outside the board's {lo}–{hi} mV"
            ));
        }
    }
    expert_refuse(v).or_else(|| display_refuse(v))
}

/// The clock offsets per chip a PATCH carries (`chipFreqOffsets`, whole
/// MHz), in their stored form: one entry per chip of this board or
/// none. `Err` for anything that is not a list of them.
fn patched_offsets(v: &serde_json::Value) -> Option<Result<config::ChipOffsets, ()>> {
    let list = v.get("chipFreqOffsets")?;
    let mut mhz = [0i16; warpaxe_chain::MAX_CHIPS];
    for (k, x) in list.as_array().map_or(&[][..], |a| a).iter().enumerate() {
        let Some(n) = x.as_i64().and_then(|m| i16::try_from(m).ok()) else {
            return Some(Err(()));
        };
        // Past the longest chain: no chip's, as past this board's.
        if let Some(o) = mhz.get_mut(k) {
            *o = n;
        }
    }
    if !list.is_array() {
        return Some(Err(()));
    }
    let (mhz, len) = warpaxe_chain::offsets::normalise(&mhz, usize::from(board::chips_expected()));
    Some(Ok(config::ChipOffsets { mhz, len }))
}

/// The PATCH names another board than the one running: its chips are
/// not the ones the stored offsets are for.
fn other_board(v: &serde_json::Value) -> bool {
    v.get("boardModel")
        .is_some_and(|b| b != board::profile().name)
}

/// Every chip's own clock, the chain's plus its offset, within the
/// board's limits and with a PLL setting (`warpaxe_chain::offsets`):
/// for new offsets against the clock that comes with them or the one
/// set, and for a new clock against the offsets that stay.
fn chip_offsets_refuse(
    v: &serde_json::Value,
    p: &warpaxe_board::profile::Choices,
) -> Option<String> {
    let clock = v.get("frequency").and_then(|f| f.as_u64());
    let offsets = match patched_offsets(v) {
        // One chip has no other to differ from: its clock is `frequency`.
        Some(Ok(list)) if list.len > 0 && board::chips_expected() < 2 => {
            return Some("chipFreqOffsets: this board has one chip; set frequency instead".into())
        }
        Some(Ok(list)) => list,
        Some(Err(())) => return Some("chipFreqOffsets: a list of whole MHz per chip".into()),
        // Dropped with the change of board (`store_chip_offsets`).
        None if clock.is_none() || other_board(v) => return None,
        None => config::chip_offsets(),
    };
    let base = clock
        .and_then(|f| u32::try_from(f).ok())
        .unwrap_or_else(|| config::get().frequency);
    warpaxe_chain::offsets::check(
        &board::chip().pll,
        base,
        offsets.list(),
        board::MIN_FREQUENCY_MHZ,
        p.abs_max_frequency_mhz,
        // Chips in series (Naja Duo, Gamma Hex, NerdQAxe++ Rev 7) may
        // lie only a little apart: the slower chip takes voltage from
        // the faster one.
        board::profile().voltage_domains > 1,
    )
    .err()
    .map(|why| why.to_string())
}

/// After a PATCH went through: its clock offsets per chip stored and
/// handed to the mining loop; the stored ones dropped when the PATCH
/// names another board.
///
/// Who sent it (`chipFreqOffsetsBy`) is stored with them and shown in
/// the web UI. A change by hand or through another client also goes
/// into the event log; WarpTune's steps do not (one every few minutes
/// while it searches would push boots and crashes out of the 32
/// events; WarpTune keeps its own journal, and the patch record has
/// every change with its sender).
fn store_chip_offsets(v: &serde_json::Value) {
    // Another board: the offsets go with the old one, without an event
    // (it would read "turned off through the API").
    let board_change = other_board(v);
    let new = match patched_offsets(v) {
        _ if board_change => config::ChipOffsets::NONE,
        Some(Ok(list)) => list,
        _ => return,
    };
    let by = config::OffsetsBy::from_patch(v.get("chipFreqOffsetsBy").and_then(|b| b.as_str()));
    if config::set_chip_offsets(new, by) {
        miner::request_chip_offsets();
        if !board_change && by != config::OffsetsBy::WarpTune && api_event_due(by) {
            crate::events::record(
                "chain",
                warpaxe_diag::events::detail::chip_clocks(
                    new.list(),
                    by == config::OffsetsBy::Manual,
                ),
            );
            crate::events::flush();
        }
    }
}

/// An event for a change of the clock offsets: always for one by hand;
/// through the API at most every ten minutes, so a tuner that does not
/// say it is WarpTune (`chipFreqOffsetsBy`) cannot fill the 32 events.
fn api_event_due(by: config::OffsetsBy) -> bool {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    if by == config::OffsetsBy::Manual {
        return true;
    }
    let mut last = LAST.lock().unwrap();
    if last.is_some_and(|t| t.elapsed() < Duration::from_secs(600)) {
        return false;
    }
    *last = Some(std::time::Instant::now());
    true
}

/// A clock below [`board::MIN_FREQUENCY_MHZ`], or one the chip's PLL
/// has no setting for.
fn clock_refuse(chip: &warpaxe_core::chip::ChipProfile, mhz: u64) -> Option<String> {
    let min = board::MIN_FREQUENCY_MHZ;
    if mhz < u64::from(min) {
        return Some(format!("frequency {mhz} MHz below {min} MHz"));
    }
    let hz = u32::try_from(mhz).ok().and_then(|m| m.checked_mul(1_000_000));
    match hz.and_then(|hz| warpaxe_core::pll::solve(&chip.pll, hz)) {
        Some(_) => None,
        None => Some(format!("frequency {mhz} MHz has no PLL setting on the {}", chip.name)),
    }
}

/// The display's choosable parts, checked by `warpaxe_displaycfg` (host-tested).
fn display_refuse(v: &serde_json::Value) -> Option<String> {
    dcfg::check_patch(v, &config::get().display_pages)
}

/// Expert fields outside what the controllers can use sensibly.
fn expert_refuse(v: &serde_json::Value) -> Option<String> {
    let num = |k: &str| v.get(k).and_then(|x| x.as_f64());
    if let Some(x) = num("overheat_temp") {
        let max = board::profile().chip_stop_max_c();
        if x > f64::from(max) {
            return Some(format!(
                "overheat_temp {x} above this board's ceiling of {max} °C (0 = default)"
            ));
        }
    }
    for (k, lo, hi) in [
        ("pidP", 0.0, 100.0),
        ("pidI", 0.0, 10.0),
        ("pidD", 0.0, 100.0),
        ("manualFanSpeed2", 0.0, 100.0),
        ("fanspeed", 0.0, 100.0),
        ("minFanSpeed", 0.0, 100.0),
        ("usbSubnet", 1.0, 254.0),
    ] {
        if let Some(x) = num(k) {
            if !(lo..=hi).contains(&x) {
                return Some(format!("{k} {x} outside {lo}–{hi}"));
            }
        }
    }
    for (k, lo, hi) in [
        ("stratumTLS", 0.0, 1.0),
        ("fallbackStratumTLS", 0.0, 1.0),
        ("vrTargetTemp", 40.0, 90.0),
        ("pidTargetTemp", 35.0, 85.0),
        // The chip stop: 50 at the lowest, the board's ceiling checked
        // below (90 on the NerdOS boards, the board's own line elsewhere).
        ("overheat_temp", 50.0, 90.0),
        // 10 ms: a BM1397 scans its nonce space in ~100 ms at 250 MHz, so
        // cadence experiments need the range below the old 100 ms floor.
        ("jobInterval", 10.0, 5000.0),
        // Whole watts of the miner's power supply, for WarpTune.
        ("psuWatts", 5.0, 3000.0),
    ] {
        // 0 = the default.
        if let Some(x) = num(k) {
            if x != 0.0 && !(lo..=hi).contains(&x) {
                return Some(format!("{k} {x} outside {lo}–{hi} (0 = default)"));
            }
        }
    }
    None
}

/// The app slot this boot runs from; it cannot change until the next
/// boot, so it is read once (each `EspOta` also logs its drop).
/// A pool's unconfirmed TLS key belongs to the pool as it was set: once
/// its address, port, TLS switch or confirmed key is patched, the Pool
/// page starts afresh (a pin that was just confirmed is no longer
/// "pending"; another pool's key is not offered under the new address).
fn forget_pending_keys(keys: &[String]) {
    let touches = |prefix: &str| {
        keys.iter().any(|k| {
            k.strip_prefix(prefix).is_some_and(|rest| {
                matches!(rest, "URL" | "Port" | "TLS" | "TLSPin" | "Protocol")
            })
        })
    };
    if touches("stratum") {
        stratum::clear_tls_pending(false);
    }
    if touches("fallbackStratum") {
        stratum::clear_tls_pending(true);
    }
}

/// The pool protocol fields as tools send them: AxeOS strings ("SV1",
/// "SV2") or NerdOS numbers (0, 1). Numbers become strings, anything
/// else is refused; an authority key must parse.
fn pool_refuse(v: &mut serde_json::Value) -> Option<String> {
    for k in ["stratumProtocol", "fallbackStratumProtocol"] {
        let Some(p) = v.get(k).cloned() else {
            continue;
        };
        let norm = match &p {
            serde_json::Value::Number(n) => match n.as_u64() {
                Some(0) => "SV1",
                Some(1) => "SV2",
                _ => return Some(format!("{k}: 0 (V1) or 1 (V2)")),
            },
            serde_json::Value::String(s) if s.eq_ignore_ascii_case("sv1") => "SV1",
            serde_json::Value::String(s) if s.eq_ignore_ascii_case("sv2") => "SV2",
            _ => return Some(format!("{k}: SV1 or SV2")),
        };
        if let Some(o) = v.as_object_mut() {
            o.insert(k.into(), serde_json::Value::String(norm.into()));
        }
    }
    for k in [
        "stratumV2AuthorityPubkey",
        "fallbackStratumV2AuthorityPubkey",
    ] {
        if let Some(key) = v.get(k).and_then(|x| x.as_str()) {
            if !key.trim().is_empty() && warpaxe_sv2::authority_key_from_b58(key).is_err() {
                return Some(format!("{k}: not a valid Sv2 authority key (Base58Check)"));
            }
        }
    }
    // The fallback pool's coin is checked as the main pool's (docs/26).
    for k in ["coinTicker", "fallbackCoinTicker"] {
        if let Some(c) = v.get(k).cloned() {
            match c.as_str().map(normalize_ticker) {
                Some(Some(t)) => {
                    if let Some(o) = v.as_object_mut() {
                        o.insert(k.into(), serde_json::Value::String(t));
                    }
                }
                _ => return Some(format!("{k}: 1 to 8 letters or digits")),
            }
        }
    }
    for k in ["stratumV2ChannelType", "fallbackStratumV2ChannelType"] {
        if let Some(t) = v.get(k).and_then(|x| x.as_str()) {
            if t != "extended" {
                log::warn!("config: {k} {t:?} noted; WarpAxe opens extended channels");
            }
        }
    }
    // The confirmed key of a pool on its own certificate: the written
    // form in any case, with or without colons; stored as `AB:CD:…:EF`.
    // Empty or null forgets it.
    for k in ["stratumTLSPin", "fallbackStratumTLSPin"] {
        let Some(x) = v.get(k).cloned() else {
            continue;
        };
        let norm = match &x {
            serde_json::Value::Null => String::new(),
            serde_json::Value::String(t) if t.trim().is_empty() => String::new(),
            serde_json::Value::String(t) => match warpaxe_trust::pin::Pin::parse(t) {
                Some(p) => p.text().as_str().to_string(),
                None => return Some(format!("{k}: not a key fingerprint (SHA-256, 32 bytes as AB:CD:…:EF)")),
            },
            _ => return Some(format!("{k}: a string, or empty to forget the key")),
        };
        if let Some(o) = v.as_object_mut() {
            o.insert(k.into(), serde_json::Value::String(norm));
        }
    }
    None
}

/// A coin ticker as the web UI shows it: upper case, 1–8 letters or
/// digits; empty means the default, BTC.
fn normalize_ticker(t: &str) -> Option<String> {
    let t = t.trim().to_ascii_uppercase();
    if t.is_empty() {
        return Some("BTC".into());
    }
    (t.len() <= 8 && t.chars().all(|c| c.is_ascii_alphanumeric())).then_some(t)
}

/// WarpAxe's own state document.
pub fn v1_state() -> serde_json::Value {
    let n = net::state();
    json!({
        "device": "warpaxe", "version": VERSION,
        "uptime_s": diag::uptime_s(), "reset_reason": diag::reset_reason(),
        "free_heap": diag::free_heap(),
        "net": {
            "usb": { "mounted": n.usb_mounted, "ip": n.usb_ip,
                     "rx": net::usb::RX_FRAMES.load(Ordering::Relaxed),
                     "tx": net::usb::TX_FRAMES.load(Ordering::Relaxed),
                     "dropped": net::usb::TX_DROPPED.load(Ordering::Relaxed) },
            "wifi": { "connected": n.wifi_connected, "ip": n.wifi_ip, "rssi": n.wifi_rssi },
            "eth": { "fitted": n.eth_fitted, "failed": n.eth_failed, "link": n.eth_link, "connected": n.eth_connected, "ip": n.eth_ip,
                     "mac": n.eth_mac, "speed_mbit": n.eth_speed_mbit, "full_duplex": n.eth_full_duplex },
            "active": n.active(),
        },
        "http_hits": diag::HTTP_HITS.load(Ordering::Relaxed),
        "config_patches": config::patches(),
        "last_crash": diag::last_crash(),
        "core_dump_bytes": diag::core_dump().map(|(_, n)| n),
        "stratum": stratum::state(),
        "miner": miner::state(),
        "board": board::state(),
        "display": json!({"asleep": crate::display::asleep(), "timeout_min": config::get().display_timeout}),
        "config": config::get().redacted(),
        "events": events::list(),
    })
}

fn read_body(
    req: &mut Request<&mut esp_idf_svc::http::server::EspHttpConnection<'_>>,
    max: usize,
) -> Result<Vec<u8>, EspIOError> {
    // The whole body is held at once (an update image is 2.8 MB). A Vec
    // that grows by doubling went 2 -> 4 MB at the copy, with both in
    // PSRAM for a moment, and an allocation failure there aborted the
    // firmware (OTA upload on .41, 2026-11-20). So: one allocation of the
    // announced size, and every growth as try_reserve, so that no room
    // ends this request with an error instead of a panic. `max` still
    // bounds what is kept. The announced size is reserved only once the
    // first bytes are in, so a header alone holds no memory.
    let mut announced = req
        .header("Content-Length")
        .and_then(|v| v.trim().parse::<usize>().ok())
        .map(|n| n.min(max.saturating_add(1)));
    let mut body = Vec::new();
    let mut buf = [0u8; 512];
    loop {
        let n = req.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if let Some(size) = announced.take() {
            body.try_reserve_exact(size.max(n))
                .map_err(|_| no_room(size))?;
        }
        body.try_reserve(n).map_err(|_| no_room(body.len() + n))?;
        body.extend_from_slice(&buf[..n]);
        if body.len() > max {
            break;
        }
    }
    Ok(body)
}

/// A request body that does not fit the free memory, as the read error
/// the handlers already report.
fn no_room(bytes: usize) -> EspIOError {
    log::warn!("api: no room for a {bytes}-byte request body");
    EspIOError(esp_idf_svc::sys::EspError::from_infallible::<{ esp_idf_svc::sys::ESP_ERR_NO_MEM }>())
}

/// `key=` from a request's query string: hex with `0x`, else decimal.
fn query_num(uri: &str, key: &str) -> Option<u32> {
    let q = uri.split_once('?')?.1;
    let v = q
        .split('&')
        .find_map(|kv| kv.strip_prefix(key).and_then(|r| r.strip_prefix('=')))?;
    match v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
        Some(h) => u32::from_str_radix(h, 16).ok(),
        None => v.parse().ok(),
    }
}

fn reply_json(
    req: Request<&mut esp_idf_svc::http::server::EspHttpConnection<'_>>,
    status: u16,
    v: &serde_json::Value,
) -> Result<(), EspIOError> {
    reply_json_cors(req, status, v, true)
}

/// `reply_json` with the choice of the CORS header: every API route
/// carries `Access-Control-Allow-Origin: *` (the swarm page of another
/// miner reads this one), except where the reply was fetched from a
/// third device for this page only.
fn reply_json_cors(
    req: Request<&mut esp_idf_svc::http::server::EspHttpConnection<'_>>,
    status: u16,
    v: &serde_json::Value,
    cors: bool,
) -> Result<(), EspIOError> {
    let body = v.to_string();
    let json = ("Content-Type", "application/json");
    let mut r = if cors {
        req.into_response(status, None, &[json, ("Access-Control-Allow-Origin", "*")])?
    } else {
        req.into_response(status, None, &[json])?
    };
    r.write_all(body.as_bytes())?;
    Ok(())
}

/// Handler slots the HTTP server is given. Every `fn_handler` below
/// takes one, the captive-portal loop seven; past the limit the
/// registration fails, `start` returns the error and the device runs
/// without a web server (and without OTA: only USB brings it back).
/// Seen 2026-10-02 on a NerdQAxe++ with 41 handlers at a limit of 40.
/// Keep a margin; [`handler_count`] says how many are in use.
const MAX_URI_HANDLERS: usize = 64;
/// Handlers registered by [`start`], for the log and the check.
static HANDLERS: AtomicUsize = AtomicUsize::new(0);

/// How many handler slots [`start`] used, of [`MAX_URI_HANDLERS`].
pub fn handler_count() -> (usize, usize) {
    (HANDLERS.load(Ordering::Relaxed), MAX_URI_HANDLERS)
}

/// Write requests refused since boot because a browser sent them from
/// a page on another site (`Counted::fn_handler`).
pub static REFUSED_ORIGIN: AtomicUsize = AtomicUsize::new(0);

/// Connections refused by [`local_only`] since boot.
pub static IPV6_REFUSED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// The web UI and API have no login: they answer the local network only.
/// With IPv4 the router's NAT keeps the rest of the internet out; a
/// global IPv6 address (docs/17) has no NAT in front, only the router's
/// firewall. So a connection from IPv6 is served when it comes from the
/// link (fe80::/10), a unique-local address (fc00::/7) or the miner's own
/// /64; IPv4 (also as ::ffff:a.b.c.d on the dual-stack socket) always.
/// Everything else is closed before a byte is read.
unsafe extern "C" fn local_only(
    _hd: esp_idf_svc::sys::httpd_handle_t,
    fd: i32,
) -> esp_idf_svc::sys::esp_err_t {
    use esp_idf_svc::sys;
    // A connection to a static address that waits for its first answer
    // confirms it (`net::static_ip`).
    crate::net::static_ip::note_inbound(fd);
    let mut buf = [0u8; 32];
    let mut len = buf.len() as sys::socklen_t;
    if sys::lwip_getpeername(fd, buf.as_mut_ptr() as *mut sys::sockaddr, &mut len) != 0 {
        return sys::ESP_OK;
    }
    if u32::from(buf[1]) != sys::AF_INET6 {
        return sys::ESP_OK;
    }
    let mut a = [0u8; 16];
    a.copy_from_slice(&buf[8..24]);
    let peer = std::net::Ipv6Addr::from(a);
    if warpaxe_stratum::dial::ipv6_peer_is_local(peer, &crate::net::dial::all_ipv6()) {
        return sys::ESP_OK;
    }
    let n = IPV6_REFUSED.fetch_add(1, Ordering::Relaxed);
    if n < 10 || n % 100 == 0 {
        log::warn!("api: refused {peer}: not on the local network (IPv6, docs/17)");
    }
    sys::ESP_FAIL
}

pub fn start() -> anyhow::Result<EspHttpServer<'static>> {
    let mut http = EspHttpServer::new(&Configuration {
        stack_size: 12 * 1024,
        max_uri_handlers: MAX_URI_HANDLERS,
        uri_match_wildcard: true,
        open_fn: Some(local_only),
        ..Default::default()
    })?;
    let mut counted = Counted(&mut http);
    let server = &mut counted;

    server.fn_handler("/", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        // Every browser, the captive-portal sheets of phones and laptops
        // included, takes gzip; a client that says in so many words that
        // it does not (an Accept-Encoding without gzip or identity-only)
        // gets a line of plain text instead of the compressed bytes. A
        // missing header means anything goes (RFC 9110), so curl and
        // the like get the gzip, which `curl --compressed` unpacks.
        let accepts_gzip = req
            .header("Accept-Encoding")
            .is_none_or(|v| v.contains("gzip") || v.contains('*'));
        if !accepts_gzip {
            let mut r = req.into_response(
                406,
                None,
                &[("Content-Type", "text/plain; charset=utf-8")],
            )?;
            r.write_all(b"WarpAxe: the web UI is served gzip-compressed; open it in a browser or request it with gzip in Accept-Encoding.\n")?;
            return Ok::<(), EspIOError>(());
        }
        let len = UI_GZ.len().to_string();
        let mut r = req.into_response(
            200,
            None,
            &[
                ("Content-Type", "text/html; charset=utf-8"),
                ("Content-Encoding", "gzip"),
                ("Content-Length", &len),
                ("Vary", "Accept-Encoding"),
                ("Cache-Control", "no-cache"),
            ],
        )?;
        r.write_all(UI_GZ)?;
        Ok::<(), EspIOError>(())
    })?;

    server.fn_handler("/api/v2/dashboard", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        reply_json(req, 200, &dashboard_v2())
    })?;

    server.fn_handler("/api/v2/settings", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        match settings_v2() {
            Some(v) => reply_json(req, 200, &v),
            None => reply_json(req, 404, &json!({"error": "no options for this board"})),
        }
    })?;
    server.fn_handler("/api/system/asic", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        match asic_options() {
            Some(v) => reply_json(req, 200, &v),
            None => reply_json(req, 404, &json!({"error": "no options for this board"})),
        }
    })?;

    server.fn_handler("/api/system/info", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        reply_json(req, 200, &system_info())
    })?;

    // The captured IDF log ring (what the display's log tail shows),
    // oldest first, one line each.
    server.fn_handler("/api/v1/log", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        let out = log_text();
        let mut r = req.into_response(200, None, &[("Content-Type", "text/plain")])?;
        r.write_all(out.as_bytes())?;
        Ok::<(), anyhow::Error>(())
    })?;

    server.fn_handler("/api/v1/state", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        reply_json(req, 200, &v1_state())
    })?;

    // The settings document as `PATCH /api/system` takes it, secrets as
    // "***" (the PATCH reply's form). Promised from v1.0 (docs/28);
    // `/api/v1/state` around it is internal.
    server.fn_handler("/api/v1/config", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        reply_json(
            req,
            200,
            &serde_json::to_value(config::get().redacted()).unwrap_or_default(),
        )
    })?;

    // Diagnostics, not in the UI: the raw registers of one chip, read
    // between the work. ?chip=0&from=0x80&to=0x9f (hex or decimal, at
    // most 64 registers); a register the chip did not answer is null.
    server.fn_handler("/api/v1/chip/regs", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        let uri = req.uri().to_string();
        let chip = query_num(&uri, "chip").unwrap_or(0);
        let from = query_num(&uri, "from").unwrap_or(0x80);
        let to = query_num(&uri, "to").unwrap_or(0x9f);
        if chip > 255 || from > 255 || to > 255 || to < from || to - from >= 64 {
            return reply_json(
                req,
                400,
                &json!({"error": "chip, from, to: 0..=255, from <= to, at most 64 registers"}),
            );
        }
        if !miner::request_reg_scan(chip as u8, from as u8, to as u8) {
            return reply_json(req, 409, &json!({"error": "a scan is still running"}));
        }
        let mut scan = None;
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(100));
            scan = miner::reg_scan();
            if scan.as_ref().is_some_and(|s| s.done) {
                break;
            }
        }
        let Some(s) = scan else {
            return reply_json(req, 500, &json!({"error": "scan lost"}));
        };
        // One insert per register: a `collect` into the map sorts the
        // pairs first, 4 KB of sort code for this one page (docs/16).
        let mut regs = serde_json::Map::new();
        for (i, v) in s.values.iter().enumerate() {
            regs.insert(
                format!("0x{:02x}", usize::from(s.from) + i),
                v.map_or(serde_json::Value::Null, |v| json!(format!("0x{v:08x}"))),
            );
        }
        let answered = s.values.iter().filter(|v| v.is_some()).count();
        reply_json(
            req,
            200,
            &json!({"chip": s.chip, "from": format!("0x{:02x}", s.from), "to": format!("0x{:02x}", s.to),
                "done": s.done, "answered": answered, "uptime": diag::uptime_s(), "regs": regs}),
        )
    })?;

    // Which cores the nonces came from since the chain started, per chip
    // (?chip=N for one), and the core numbers the chip has (`coreIds`,
    // inclusive ranges; empty = unknown): the dashboard's heatmap under
    // the core-group line. The rest is diagnostics.
    server.fn_handler("/api/v1/chip/cores", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        let uri = req.uri().to_string();
        let all = miner::core_hist();
        let body = match query_num(&uri, "chip") {
            Some(c) => match all.get(c as usize) {
                Some(h) => json!({"chip": c, "uptime": diag::uptime_s(), "nonces": h.nonces, "cores": h.cores, "smallCores": h.small_cores,
                    "coreIds": warpaxe_diag::cores::ids(board::chip().core_ids)}),
                None => return reply_json(req, 404, &json!({"error": "no such chip"})),
            },
            // The whole chain, with the nonces' bits 24..17 for the
            // attribution question: each value seen and its count, the
            // chip the firmware credits it to (bits ÷ `256 / chips`; on
            // the BM1373 the address in bits 22..16 ÷ the stride, see
            // `NonceAddress`). `addressInterval` is that divisor.
            None => {
                let chips = miner::state().chips.max(1);
                let profile = board::chip();
                let interval = match profile.nonce_address {
                    warpaxe_core::chip::NonceAddress::High8 => (256 / u32::from(chips)).max(1),
                    warpaxe_core::chip::NonceAddress::Low7 => {
                        u32::from(profile.address_interval(chips)).max(1)
                    }
                };
                let bits: Vec<serde_json::Value> = miner::address_bits()
                    .into_iter()
                    .map(|(b, n)| {
                        let chip = profile.chip_index_from_nonce(chips, u32::from(b) << 17);
                        json!({"bits": b, "count": n, "chip": chip})
                    })
                    .collect();
                json!({"uptime": diag::uptime_s(), "chips": all, "coreIds": warpaxe_diag::cores::ids(profile.core_ids),
                    "addressBits": bits, "addressInterval": interval})
            }
        };
        reply_json(req, 200, &body)
    })?;

    server.fn_handler("/api/system", Method::Patch, |mut req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        let who = peer(&mut req);
        let body = read_body(&mut req, 4096)?;
        // The payout check's two settings before the change (docs/23).
        let pay_before = config::with(|c| (c.payout_max_fee, c.payout_check));
        // AxeOS's names and number forms first (docs/28), so the limits,
        // the pool check and every follow-up below see the settings keys.
        match serde_json::from_slice::<serde_json::Value>(&body).map(axeos_forms) {
            Ok(v) if limits_refuse(&v).is_some() => {
                let why = limits_refuse(&v).unwrap_or_default();
                reply_json(req, 400, &json!({ "error": why }))
            }
            Ok(mut v) => match pool_refuse(&mut v)
                .map_or_else(|| config::patch(&v), |why| Err(anyhow::anyhow!(why)))
            {
                Ok(cfg) => {
                    crate::display::touch();
                    // A board chosen by hand: said so in the event log, and
                    // not verified until its first start passes
                    // (board::verify_choice; the name in NVS stays the
                    // old one until then).
                    // `reverify: true` next to the verified board's own
                    // name puts it through the check and the counted
                    // first start again (a fleet board on purpose).
                    if let Some(name) = v.get("boardModel").and_then(|b| b.as_str()) {
                        let reverify = v.get("reverify").and_then(|r| r.as_bool()).unwrap_or(false);
                        if warpaxe_board::choice::choice_needs_check(
                            config::verified_board().as_deref(),
                            name,
                            reverify,
                        ) {
                            log::warn!(
                                "api: board {name} {} from {who} (running as {}): checked at the next start",
                                if reverify { "to be verified again" } else { "chosen by hand" },
                                board::profile().name
                            );
                            // The entry present but not a name: a choice
                            // under this firmware, to be verified
                            // (board::init_bus).
                            if let Err(e) = config::set_verified_board(config::BOARD_PENDING) {
                                log::warn!("api: marking the choice pending failed: {e}");
                            }
                            events::record(
                                "board",
                                warpaxe_diag::events::detail::chosen(&name, reverify),
                            );
                            events::flush();
                        }
                    }
                    let keys: Vec<String> = v
                        .as_object()
                        .map(|o| o.keys().cloned().collect())
                        .unwrap_or_default();
                    forget_pending_keys(&keys);
                    // Who changed what, kept across reboots: a worker renamed
                    // in the web UI showed at the pool hours later (2026-10-08)
                    // and nobody could say where the change had come from.
                    log::info!("config patched from {who}: {keys:?}");
                    config::record_patch(&who, &keys);
                    if v.get("frequency").is_some() {
                        miner::request_frequency(cfg.frequency);
                    }
                    // Before the voltage below, like the clock.
                    store_chip_offsets(&v);
                    // Any pool field (main or fallback, the fallback
                    // switch, the suggested difficulty) or the IPv6
                    // switch: the session is rebuilt from the new config
                    // at once.
                    let pool_change = v.as_object().is_some_and(|o| {
                        o.keys().any(|k| {
                            k.starts_with("stratum")
                                || k.starts_with("fallbackStratum")
                                || k == "useFallbackStratum"
                                || k == "ipv6"
                        })
                    });
                    if pool_change {
                        stratum::reconnect();
                    }
                    // A new fee limit forgets the pools left for their fee,
                    // the check switched every pool left (docs/23).
                    let check_changed = cfg.payout_check != pay_before.1;
                    if check_changed || cfg.payout_max_fee != pay_before.0 {
                        stratum::payout_settings_changed(check_changed);
                    }
                    if v.get("coreVoltage").is_some() {
                        board::request_core_mv(cfg.core_voltage);
                    }
                    reply_json(
                        req,
                        200,
                        &serde_json::to_value(cfg.redacted()).unwrap_or_default(),
                    )
                }
                Err(e) => reply_json(req, 400, &json!({"error": e.to_string()})),
            },
            Err(e) => reply_json(req, 400, &json!({"error": format!("bad json: {e}")})),
        }
    })?;

    // Captive-portal probes of phones and laptops that joined the setup
    // hotspot (its DNS sends every name here): a redirect to the web UI
    // makes them open it as a sign-in page.
    for probe in [
        "/generate_204",
        "/gen_204",
        "/hotspot-detect.html",
        "/library/test/success.html",
        "/ncsi.txt",
        "/connecttest.txt",
        "/redirect",
    ] {
        server.fn_handler(probe, Method::Get, |req| {
            req.into_response(302, None, &[("Location", "http://192.168.4.1/")])?;
            Ok::<(), EspIOError>(())
        })?;
    }

    server.fn_handler("/assets/*", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        let name = req
            .uri()
            .trim_start_matches("/assets/")
            .split('?')
            .next()
            .unwrap_or("")
            .to_string();
        match asset(&name) {
            Some((body, kind)) => {
                let mut r = req.into_response(
                    200,
                    None,
                    &[
                        ("Content-Type", kind),
                        ("Cache-Control", "public, max-age=604800"),
                    ],
                )?;
                r.write_all(body)?;
            }
            None => {
                req.into_status_response(404)?.write_all(b"not found")?;
            }
        }
        Ok::<(), EspIOError>(())
    })?;
    server.fn_handler("/favicon.ico", Method::Get, |req| {
        let mut r = req.into_response(200, None, &[("Content-Type", "image/svg+xml")])?;
        r.write_all(FAVICON)?;
        Ok::<(), EspIOError>(())
    })?;
    server.fn_handler("/api/system/wifi/scan", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        match crate::clock::wifi_scan() {
            Ok(v) => reply_json(req, 200, &v),
            Err(e) => reply_json(req, 409, &json!({ "error": e })),
        }
    })?;
    server.fn_handler("/api/v1/history", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        let span = req
            .uri()
            .split_once("span=")
            .and_then(|(_, v)| v.split('&').next())
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(3600);
        reply_json(req, 200, &crate::history::json(span))
    })?;
    server.fn_handler("/api/v1/overheat/reset", Method::Post, |mut req| {
        log::warn!("api: overheat reset requested from {}", peer(&mut req));
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        board::reset_overheat();
        reply_json(req, 200, &json!({"overheat": board::overheat()}))
    })?;
    server.fn_handler("/api/v1/chips/off", Method::Post, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        board::set_shutdown(true);
        reply_json(req, 200, &json!({"shutdown": true}))
    })?;
    // WarpTune's heartbeat: {"ttl_s": 600} (the default without it; 60 to
    // 3600, clamped; 0 ends it). RAM only: no NVS write, no display wake,
    // no event. The reply is the same object `/api/system/info` carries
    // as `externalRegulator`.
    server.fn_handler("/api/v1/regulator", Method::Post, |mut req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        let body = read_body(&mut req, 256)?;
        let v = if body.iter().all(u8::is_ascii_whitespace) {
            json!({})
        } else {
            match serde_json::from_slice::<serde_json::Value>(&body) {
                Ok(v) if v.is_object() => v,
                _ => {
                    return reply_json(req, 400, &json!({"error": "expected a JSON object, e.g. {\"ttl_s\": 600}"}))
                }
            }
        };
        let ttl = match v.get("ttl_s") {
            None | Some(serde_json::Value::Null) => None,
            // Any number at or above 0 (a float is rounded); the clamp
            // to 60–3600 is the heartbeat's.
            Some(t) => match t.as_f64() {
                Some(t) if t >= 0.0 => Some(t.round().min(f64::from(u32::MAX)) as u32),
                _ => return reply_json(req, 400, &json!({"error": "ttl_s: a number of seconds, 0 to end the heartbeat"})),
            },
        };
        let s = crate::regulator::beat(ttl);
        reply_json(
            req,
            200,
            &json!({"externalRegulator": {"active": s.active, "expires_in_s": s.expires_in_s}}),
        )
    })?;
    server.fn_handler("/api/v1/chips/on", Method::Post, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        // A refused board choice holds the chips off until a restart or
        // another choice: say so instead of claiming they are on.
        if board::choice_blocked() {
            return reply_json(
                req,
                409,
                &json!({"shutdown": true, "error": "the chosen board was refused; restart or choose another board", "boardChoice": board::choice()}),
            );
        }
        if board::fan_chip_missing() {
            return reply_json(
                req,
                409,
                &json!({"shutdown": true, "error": "the fan chip did not answer at start; the chips stay off until a restart"}),
            );
        }
        if board::no_temp_sensor() {
            return reply_json(
                req,
                409,
                &json!({"shutdown": true, "error": "the thermistor cannot be read; the chip stays off until a restart"}),
            );
        }
        board::set_shutdown(false);
        // Switched on, but still off while no pool answers: say so.
        reply_json(
            req,
            200,
            &json!({"shutdown": false, "poolsUnavailable": stratum::state().pools_unavailable}),
        )
    })?;
    // Diagnostics on the chipless board: run the SHA peripheral bench
    // again (the peripheral worker does it between two batches, results
    // in cpuMiner.bench of /api/system/info and in the log). Only in a
    // build with the `shabench` feature (docs/06).
    #[cfg(feature = "shabench")]
    server.fn_handler("/api/v1/cpuminer/bench", Method::Post, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        if !board::devkit() {
            return reply_json(req, 404, &json!({"error": "this board has chips"}));
        }
        if crate::cpuminer::request_bench() {
            reply_json(req, 202, &json!({"status": "bench requested"}))
        } else {
            reply_json(req, 409, &json!({"error": "a bench is still pending"}))
        }
    })?;
    // A test build only (`fragtest`, docs/09): take the internal heap
    // apart so no 16 KB piece is left, as hours of mining do, and prove
    // an update still goes through. `?free=1` gives the blocks back.
    #[cfg(feature = "fragtest")]
    server.fn_handler("/api/v1/diag/fragment", Method::Post, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        let free = req.uri().contains("free=1");
        let (before_free, before_largest) =
            (diag::free_heap_internal(), diag::largest_free_internal());
        let kept = if free {
            fragtest::release()
        } else {
            fragtest::fragment()
        };
        reply_json(
            req,
            200,
            &json!({
                "blocksKept": kept, "blockBytes": fragtest::BLOCK,
                "before": {"freeHeapInternal": before_free, "largestFreeInternal": before_largest},
                "after": {"freeHeapInternal": diag::free_heap_internal(), "largestFreeInternal": diag::largest_free_internal()},
            }),
        )
    })?;
    // The self-test (docs/10): start, follow, cancel.
    server.fn_handler("/api/v1/selftest", Method::Post, |mut req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        log::info!("api: self-test requested from {}", peer(&mut req));
        match selftest::start() {
            Ok(id) => reply_json(req, 202, &json!({"started": true, "id": id})),
            Err(e) => reply_json(req, 409, &json!({"error": e})),
        }
    })?;
    server.fn_handler("/api/v1/selftest", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        events::flush();
        reply_json(req, 200, &selftest::status_json())
    })?;
    server.fn_handler("/api/v1/selftest", Method::Delete, |mut req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        log::info!("api: self-test cancel requested from {}", peer(&mut req));
        let was = selftest::abort();
        reply_json(req, 200, &json!({"cancelled": was}))
    })?;
    // The event log that survives restarts, newest first.
    server.fn_handler("/api/v1/events", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        events::flush();
        reply_json(req, 200, &events::json())
    })?;
    // The diagnostics file for support: one JSON document, secrets never,
    // addresses and the network name masked (docs/10).
    server.fn_handler("/api/v1/diagnostics", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        events::flush();
        diagnostics(req)
    })?;
    // Discord notifications (docs/22): a test message to the webhook
    // set, queued for the alerts thread (202), or why not (409).
    server.fn_handler("/api/v1/alerts/test", Method::Post, |mut req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        log::info!("api: Discord test message requested from {}", peer(&mut req));
        match crate::alerts::test() {
            Ok(()) => reply_json(req, 202, &json!({"queued": true})),
            Err(e) => reply_json(req, 409, &json!({"queued": false, "error": e})),
        }
    })?;
    server.fn_handler("/api/v1/bestdiff/reset", Method::Post, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        config::reset_best_diff();
        miner::reset_best_session();
        reply_json(req, 200, &json!({"bestDiff": 0}))
    })?;

    server.fn_handler("/api/system/restart", Method::Post, |mut req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        log::warn!("api: restart requested from {}", peer(&mut req));
        let mut r = req.into_ok_response()?;
        r.write_all(b"restarting\n")?;
        r.flush()?;
        // On the main task (update::serve_writes): no thread to spawn
        // from a heap that may have no 8 KB piece left.
        crate::update::submit_restart(crate::update::Work::Restart("restart"));
        Ok::<(), EspIOError>(())
    })?;

    // The display's next frame, raw: RGB565 big-endian 320×170 (LCD) or
    // SSD1306 pages 128×32 (OLED); the size tells which.
    server.fn_handler("/api/v1/display/frame", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        match display::capture() {
            Some(f) => {
                let mut r =
                    req.into_response(200, None, &[("Content-Type", "application/octet-stream")])?;
                r.write_all(&f)?;
                Ok::<(), EspIOError>(())
            }
            None => reply_json(req, 503, &json!({"error": "display off or not drawing"})),
        }
    })?;

    // The last crash's core dump (ELF) for espcoredump.py, read straight
    // from flash in pieces; it stays until erased here or overwritten by
    // the next crash. Runs on the HTTP task (internal stack), never on a
    // PSRAM thread: flash reads switch the cache off.
    server.fn_handler("/api/v1/coredump", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        let Some((addr, size)) = diag::core_dump() else {
            return reply_json(req, 404, &json!({"error": "no core dump stored"}));
        };
        let len = size.to_string();
        let mut r = req.into_response(
            200,
            None,
            &[
                ("Content-Type", "application/octet-stream"),
                ("Content-Length", &len),
                (
                    "Content-Disposition",
                    "attachment; filename=\"warpaxe-coredump.elf\"",
                ),
            ],
        )?;
        // The passwords, the Wi-Fi name and the worker addresses a task
        // had in hand go out as `x`, the CRC32 at the end recomputed
        // (warpaxe_diag::dump); the copy in flash stays as written.
        let mut masker = warpaxe_diag::dump::DumpMasker::new(dump_texts(&config::get()));
        let body = size.saturating_sub(warpaxe_diag::dump::CRC_LEN as u32);
        let mut buf = vec![0u8; 4096];
        let mut off = 0u32;
        while off < body {
            let n = (body - off).min(buf.len() as u32) as usize;
            if !diag::read_core_dump(addr + off, &mut buf[..n]) {
                log::warn!("coredump: flash read failed at {off}");
                return Ok(());
            }
            r.write_all(&masker.push(&buf[..n]))?;
            off += n as u32;
        }
        let (rest, crc) = masker.finish();
        r.write_all(&rest)?;
        r.write_all(&crc)?;
        log::info!(
            "coredump: sent {size} bytes, {} texts masked",
            masker.masked()
        );
        Ok::<(), EspIOError>(())
    })?;
    server.fn_handler("/api/v1/coredump", Method::Delete, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        diag::erase_core_dump();
        log::info!("coredump: erased");
        reply_json(req, 200, &json!({"erased": true}))
    })?;

    // Online update from the project's releases.
    // The swarm page's list of other miners (addresses only).
    server.fn_handler("/api/v1/swarm", Method::Get, |req| {
        reply_json(
            req,
            200,
            &json!({"members": config::swarm(), "max": config::SWARM_MAX}),
        )
    })?;
    server.fn_handler("/api/v1/swarm", Method::Put, |mut req| {
        let mut body = [0u8; 2048];
        let mut n = 0;
        while n < body.len() {
            match req.read(&mut body[n..]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(_) => break,
            }
        }
        let members = serde_json::from_slice::<serde_json::Value>(&body[..n])
            .ok()
            .and_then(|v| serde_json::from_value::<Vec<String>>(v["members"].clone()).ok());
        match members.map(|m| config::set_swarm(&m)) {
            Some(Ok(m)) => {
                log::info!("api: swarm list saved ({} miners)", m.len());
                reply_json(req, 200, &json!({"members": m}))
            }
            Some(Err(e)) => reply_json(req, 400, &json!({"error": e})),
            None => reply_json(
                req,
                400,
                &json!({"error": "expected {\"members\": [addresses]}"}),
            ),
        }
    })?;
    // Saved pools: GET lists them (passwords never leave the miner),
    // POST {"action": "save"|"use"|"delete", "name": …} saves the main
    // pool as it is now, makes a saved one the main pool, or drops one.
    server.fn_handler("/api/v1/pools", Method::Get, |req| {
        let list: Vec<_> = config::pools().iter().map(|p| p.redacted()).collect();
        reply_json(req, 200, &json!({"pools": list, "max": config::POOLS_MAX}))
    })?;
    server.fn_handler("/api/v1/pools", Method::Post, |mut req| {
        let who = peer(&mut req);
        let body = read_body(&mut req, 512)?;
        let v = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
        let name = v["name"].as_str().unwrap_or("").to_string();
        let done = match v["action"].as_str() {
            Some("save") => config::save_pool(config::PoolProfile::current(&name, &config::get())),
            Some("delete") => config::delete_pool(&name),
            Some("use") => match config::pool(&name) {
                None => Err("no saved pool of that name".into()),
                Some(p) => {
                    let mut patch = p.as_patch();
                    match pool_refuse(&mut patch)
                        .map_or_else(|| config::patch(&patch).map_err(|e| e.to_string()), Err)
                    {
                        Ok(_) => {
                            log::info!("pools: {who} switched to saved pool {:?}", p.name);
                            stratum::clear_tls_pending(false);
                            config::record_patch(&who, &[format!("pool:{}", p.name)]);
                            crate::events::record(
                                "pool",
                                warpaxe_diag::events::detail::pool_saved(&p.name),
                            );
                            crate::events::flush();
                            crate::display::touch();
                            stratum::reconnect();
                            Ok(config::pools())
                        }
                        Err(e) => Err(e),
                    }
                }
            },
            _ => Err("expected {\"action\": \"save\"|\"use\"|\"delete\", \"name\": …}".into()),
        };
        match done {
            Ok(list) => {
                let list: Vec<_> = list.iter().map(|p| p.redacted()).collect();
                reply_json(req, 200, &json!({"pools": list}))
            }
            Err(e) => reply_json(req, 400, &json!({"error": e})),
        }
    })?;

    // An Avalon on the swarm list, read over the cgminer API for the
    // browser (see `swarm.rs`): ?host=<ip>. 200 with the AxeOS-like
    // document, 202 while a read is under way (the page asks again, the
    // HTTP task never waits), 403 for a host not on the list as
    // cgminer:<host>, 502 when the Avalon did not answer.
    server.fn_handler("/api/v1/swarm/cgminer", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        let uri = req.uri().to_string();
        let host = uri
            .split_once('?')
            .map(|(_, q)| q)
            .unwrap_or("")
            .split('&')
            .find_map(|kv| kv.strip_prefix("host="))
            .unwrap_or("");
        // No CORS header: the Avalon's data is for this miner's own page.
        let (status, body) = swarm::lookup(host);
        reply_json_cors(req, status, &body, false)
    })?;
    // The network search for an Avalon: POST starts a walk of the own
    // /24 for port 4028 (or answers with the one under way or just
    // finished), GET says where it stands; neither waits (see swarm.rs).
    server.fn_handler("/api/v1/swarm/cgminer/scan", Method::Post, |mut req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        log::info!("swarm: cgminer search requested from {}", peer(&mut req));
        let (status, body) = swarm::scan_start();
        reply_json_cors(req, status, &body, false)
    })?;
    server.fn_handler("/api/v1/swarm/cgminer/scan", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        let (status, body) = swarm::scan_status();
        reply_json_cors(req, status, &body, false)
    })?;
    server.fn_handler("/api/v1/update", Method::Get, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        let mut v = serde_json::to_value(crate::update::state()).unwrap_or_default();
        let ota = display::OTA_STATE.load(Ordering::Relaxed);
        v["flashProgress"] = if ota >= 2 {
            json!(ota - 2)
        } else {
            json!(null)
        };
        reply_json(req, 200, &v)
    })?;
    server.fn_handler("/api/v1/update/check", Method::Post, |mut req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        log::info!("update: check requested from {}", peer(&mut req));
        crate::update::request_check();
        reply_json(req, 200, &json!({"checking": true}))
    })?;
    server.fn_handler("/api/v1/update/install", Method::Post, |mut req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        let who = peer(&mut req);
        match crate::update::request_install() {
            Ok(()) => {
                log::warn!(
                    "update: install of {} requested from {who}",
                    crate::update::state().latest.map_or("?".into(), |r| r.tag)
                );
                reply_json(req, 200, &json!({"installing": true}))
            }
            Err(e) => reply_json(req, 409, &json!({"error": e})),
        }
    })?;

    // Press a display key remotely: ?k=next|home.
    server.fn_handler("/api/v1/display/key", Method::Post, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        let k = if req.uri().contains("k=home") { 2 } else { 1 };
        display::REMOTE_KEY.store(k, Ordering::Relaxed);
        display::touch_key();
        reply_json(
            req,
            200,
            &json!({"key": if k == 1 { "next" } else { "home" }}),
        )
    })?;

    // Show a special screen on the device for 20 s:
    // ?event=block|overheat|off|nopool|ota.
    server.fn_handler("/api/v1/display/demo", Method::Post, |req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        let ev = req
            .uri()
            .split_once("event=")
            .map(|(_, v)| v.split('&').next().unwrap_or("").to_string())
            .unwrap_or_default();
        if !["block", "otherblock", "overheat", "off", "nopool", "ota"].contains(&ev.as_str()) {
            return reply_json(
                req,
                400,
                &json!({"error": "event must be block, otherblock, overheat, off, nopool or ota"}),
            );
        }
        display::demo(&ev, 20);
        reply_json(req, 200, &json!({"demo": ev, "seconds": 20}))
    })?;

    server.fn_handler("/api/system/OTA", Method::Post, |mut req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        log::warn!("ota: upload started from {}", peer(&mut req));
        // Take the whole image into RAM first (PSRAM has room), answer, and
        // flash on a thread of our own: esp_ota_begin erases the target
        // partition, which takes seconds and must not stall the HTTP task.
        let image = match read_body(&mut req, 4 * 1024 * 1024) {
            Ok(b) => b,
            Err(e) => {
                let mut r = req.into_response(500, None, &[])?;
                r.write_all(format!("ota: read failed: {e:?}\n").as_bytes())?;
                return Ok(());
            }
        };
        if image.len() < 4096 || image[0] != 0xE9 {
            let mut r = req.into_response(400, None, &[])?;
            r.write_all(b"ota: not an ESP image (first byte must be 0xE9)\n")?;
            return Ok(());
        }
        let n = image.len();
        log::info!("ota: {n} bytes received, flashing in background");
        // Hand the image to the main task's writer (update::serve_writes):
        // no thread, no 16 KB of internal RAM to find in a fragmented
        // heap. It waits a moment so the answer goes out first. Refused
        // only while another image is queued or being written.
        if let Err(why) = crate::update::submit(crate::update::Job {
            image,
            origin: "ota",
            record: None,
            delay: Duration::from_millis(300),
        }) {
            let mut r = req.into_response(409, None, &[])?;
            r.write_all(format!("ota: {why}, try again later\n").as_bytes())?;
            return Ok(());
        }
        let mut r = req.into_ok_response()?;
        r.write_all(
            format!("ota: {n} bytes accepted, flashing, restarting when done\n").as_bytes(),
        )?;
        r.flush()?;
        Ok::<(), EspIOError>(())
    })?;

    // Diagnostics: swallow a body and report how much arrived and how fast.
    server.fn_handler("/api/v1/sink", Method::Post, |mut req| {
        diag::HTTP_HITS.fetch_add(1, Ordering::Relaxed);
        let t0 = std::time::Instant::now();
        let mut total = 0usize;
        let mut buf = [0u8; 1024];
        loop {
            match req.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => total += n,
                Err(e) => {
                    log::warn!("sink: read error after {total} bytes: {e:?}");
                    break;
                }
            }
        }
        let ms = t0.elapsed().as_millis();
        log::info!("sink: {total} bytes in {ms} ms");
        reply_json(req, 200, &json!({"bytes": total, "ms": ms}))
    })?;

    // The flash-back path: into ROM download mode, PHY handed to Serial/JTAG.
    server.fn_handler("/api/v1/bootloader", Method::Post, |req| bootloader(req))?;
    // The handbook's way in (`http://<miner>/bootloader`): a page with
    // one button that posts the request. A GET alone (a link preview, a
    // browser that prefetches) no longer restarts the miner (docs/28).
    server.fn_handler("/bootloader", Method::Get, |req| {
        let mut r =
            req.into_response(200, None, &[("Content-Type", "text/html; charset=utf-8")])?;
        r.write_all(BOOTLOADER_PAGE.as_bytes())?;
        Ok::<(), EspIOError>(())
    })?;

    let (n, max) = handler_count();
    log::info!("api: {n} of {max} handler slots used");
    if n > max {
        anyhow::bail!("api: {n} handlers, the server has {max} slots");
    }
    Ok(http)
}

/// `EspHttpServer` with a count of the handlers registered through it.
struct Counted<'a>(&'a mut EspHttpServer<'static>);

impl Counted<'_> {
    fn fn_handler<'r, F, E>(
        &mut self,
        uri: &str,
        method: Method,
        f: F,
    ) -> Result<&mut Self, esp_idf_svc::sys::EspError>
    where
        F: for<'q> Fn(
                Request<&mut esp_idf_svc::http::server::EspHttpConnection<'q>>,
            ) -> Result<(), E>
            + Send
            + 'static,
        E: std::fmt::Debug,
    {
        HANDLERS.fetch_add(1, Ordering::Relaxed);
        if matches!(method, Method::Get | Method::Head) {
            self.0.fn_handler(uri, method, f)?;
        } else {
            // Everything that changes something: refused when a browser
            // sends it from a page on another site (write_origin_ok).
            self.0.fn_handler(uri, method, move |req| {
                // Both halves out of line: this closure is built once per
                // route, so it stays a call and a branch.
                if !origin_ok(&req) {
                    refuse_origin(req);
                    return Ok(());
                }
                f(req)
            })?;
        }
        Ok(self)
    }
}

/// The `Origin` check of a write request (`write_origin_ok`).
#[inline(never)]
fn origin_ok(req: &Request<&mut esp_idf_svc::http::server::EspHttpConnection<'_>>) -> bool {
    warpaxe_stratum::dial::write_origin_ok(req.header("Origin"), req.header("Host"))
}

/// Answer a write request from a page on another site with 403.
#[inline(never)]
fn refuse_origin(req: Request<&mut esp_idf_svc::http::server::EspHttpConnection<'_>>) {
    REFUSED_ORIGIN.fetch_add(1, Ordering::Relaxed);
    log::warn!(
        "api: refused {}: Origin {:?} is not this miner",
        req.uri(),
        req.header("Origin").unwrap_or("")
    );
    if let Ok(mut r) = req.into_response(403, None, &[]) {
        let _ = r.write_all(b"refused: request from a page on another site\n");
    }
}

/// `GET /bootloader`: what it does, and the button that does it.
const BOOTLOADER_PAGE: &str = "<!doctype html><meta name=viewport content='width=device-width'>\
<title>Download mode</title><body style='font-family:sans-serif;max-width:32em;margin:2em auto'>\
<h1>ROM download mode</h1><p>The miner stops and restarts into the ESP32-S3's download mode, \
for a flasher over the USB cable. It stays there until it is flashed or powered off.</p>\
<form method=post action='/api/v1/bootloader'><button>Restart into download mode</button></form>";

fn bootloader(
    mut req: Request<&mut esp_idf_svc::http::server::EspHttpConnection<'_>>,
) -> Result<(), EspIOError> {
    log::warn!("api: download mode requested from {}", peer(&mut req));
    let mut r = req.into_ok_response()?;
    r.write_all(b"Restarting into download mode. Flash it over the USB cable now; the flasher starts the firmware again afterwards. (Without a flasher: clear RTC_CNTL_OPTION1_REG, or power it off completely.)\n")?;
    r.flush()?;
    crate::update::submit_restart(crate::update::Work::Bootloader);
    Ok(())
}

/// Write an app image to the other OTA slot and make it bootable.
pub(crate) fn flash_image(image: &[u8]) -> anyhow::Result<()> {
    let mut ota = EspOta::new()?;
    log::info!("ota: erasing target slot");
    display::OTA_STATE.store(1, Ordering::Relaxed);
    display::touch();
    let mut update = ota.initiate_update()?;
    log::info!("ota: writing {} bytes", image.len());
    let total = image.len().max(1);
    for (i, chunk) in image.chunks(4096).enumerate() {
        update
            .write_all(chunk)
            .map_err(|e| anyhow::anyhow!("write: {e:?}"))?;
        let pct = ((i + 1) * 4096).min(total) * 100 / total;
        display::OTA_STATE.store(2 + pct as u8, Ordering::Relaxed);
    }
    log::info!("ota: verifying");
    update.complete()?;
    Ok(())
}

/// The address a request came from ("192.0.2.20"), for the log of
/// actions that change the firmware; "?" if the socket does not say.
fn peer(req: &mut Request<&mut esp_idf_svc::http::server::EspHttpConnection>) -> String {
    use esp_idf_svc::handle::RawHandle;
    use esp_idf_svc::sys;
    let Ok(raw) = req.connection().raw_connection() else {
        return "?".into();
    };
    let fd = unsafe { sys::httpd_req_to_sockfd(raw.handle()) };
    // lwIP sockaddr: len, family, port, then the address (IPv4 at 4,
    // IPv6 at 8; the server socket is dual-stack, so IPv4 clients arrive
    // as ::ffff:a.b.c.d).
    let mut buf = [0u8; 32];
    let mut len = buf.len() as sys::socklen_t;
    let rc = unsafe { sys::lwip_getpeername(fd, buf.as_mut_ptr() as *mut sys::sockaddr, &mut len) };
    if rc != 0 {
        return "?".into();
    }
    match buf[1] as u32 {
        f if f == sys::AF_INET => format!("{}.{}.{}.{}", buf[4], buf[5], buf[6], buf[7]),
        f if f == sys::AF_INET6 => {
            let a = &buf[8..24];
            if a[..10].iter().all(|&b| b == 0) && a[10] == 0xff && a[11] == 0xff {
                format!("{}.{}.{}.{}", a[12], a[13], a[14], a[15])
            } else {
                a.chunks(2)
                    .map(|c| format!("{:x}", u16::from_be_bytes([c[0], c[1]])))
                    .collect::<Vec<_>>()
                    .join(":")
            }
        }
        _ => "?".into(),
    }
}

/// Why the regulator stopped the core, while it is stopped for that
/// (`overheatCause` "power"): "overcurrent", "overvoltage",
/// "undervoltage" or "overtemp"; null otherwise.
/// The log ring as one string, one line per entry.
fn log_text() -> String {
    let count = unsafe { esp_idf_svc::sys::tusb::wa_log_count() } as usize;
    let mut out = String::new();
    for i in 0..count {
        let mut buf = [0u8; 160];
        unsafe {
            esp_idf_svc::sys::tusb::wa_log_line(
                i as i32,
                buf.as_mut_ptr() as *mut core::ffi::c_char,
                buf.len(),
            )
        };
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        out.push_str(&String::from_utf8_lossy(&buf[..end]));
        out.push('\n');
    }
    out
}

/// The scrubber for the diagnostics file: every secret the firmware
/// knows replaced with `***`, the worker addresses and the Wi-Fi name
/// with their masked forms (`warpaxe_diag::scrub`).
fn scrubber(cfg: &config::Config) -> warpaxe_diag::scrub::Scrubber {
    use warpaxe_diag::scrub::{mask_ssid, mask_worker, Scrubber};
    let mut s = Scrubber::new()
        .secret(&cfg.wifi_pass)
        .secret(&cfg.stratum_pass)
        .secret(&cfg.fallback_pass)
        .secret(&cfg.discord_webhook)
        .secret(warpaxe_alerts::webhook::token(&cfg.discord_webhook).unwrap_or_default())
        .replace(&cfg.ssid, &mask_ssid(&cfg.ssid))
        .replace(&cfg.stratum_user, &mask_worker(&cfg.stratum_user))
        .replace(&cfg.fallback_user, &mask_worker(&cfg.fallback_user));
    for p in config::pools() {
        s = s.secret(&p.pass).replace(&p.user, &mask_worker(&p.user));
    }
    if let Some((_, pass)) = net::hotspot() {
        s = s.secret(&pass);
    }
    // A worker's address alone, as the coinbase outputs show it (also
    // inside a CashAddr "bitcoincash:" form): masked like the worker.
    let users = [cfg.stratum_user.clone(), cfg.fallback_user.clone()]
        .into_iter()
        .chain(config::pools().into_iter().map(|p| p.user));
    for u in users {
        let addr = u.split_once('.').map_or(u.as_str(), |(a, _)| a);
        if addr.chars().count() > 12 {
            s = s.replace(addr, &mask_worker(addr));
        }
    }
    s
}

/// What the core dump download masks: every secret the scrubber knows,
/// the Wi-Fi name and the worker names (warpaxe_diag::dump).
fn dump_texts(cfg: &config::Config) -> Vec<String> {
    let mut t = vec![
        cfg.wifi_pass.clone(),
        cfg.stratum_pass.clone(),
        cfg.fallback_pass.clone(),
        cfg.ssid.clone(),
        cfg.stratum_user.clone(),
        cfg.fallback_user.clone(),
    ];
    for p in config::pools() {
        t.push(p.pass.clone());
        t.push(p.user.clone());
    }
    if let Some((_, pass)) = net::hotspot() {
        t.push(pass);
    }
    // A worker name's address alone, in case a task held it without
    // the ".worker" part.
    let addrs: Vec<String> = t
        .iter()
        .filter_map(|u| u.split_once('.').map(|(a, _)| a.to_string()))
        .collect();
    t.extend(addrs);
    // The Discord webhook and its token alone (after the split above:
    // its dots are no worker's).
    t.push(cfg.discord_webhook.clone());
    if let Some(token) = warpaxe_alerts::webhook::token(&cfg.discord_webhook) {
        t.push(token.to_string());
    }
    t
}

/// `GET /api/v1/diagnostics`: the file, section by section so no whole
/// copy sits in RAM. Every section's text goes through the scrubber;
/// one that still contains a secret afterwards is replaced by a marker,
/// never sent.
fn diagnostics(
    req: Request<&mut esp_idf_svc::http::server::EspHttpConnection<'_>>,
) -> Result<(), EspIOError> {
    let cfg = config::get();
    let scrub = scrubber(&cfg);
    let now = crate::clock::unix_now().unwrap_or(0);
    let name = format!(
        "attachment; filename=\"warpaxe-diagnostics-{}-{}.json\"",
        net::mdns::label(&cfg.hostname),
        if now > 0 {
            now.to_string()
        } else {
            format!("up{}", diag::uptime_s())
        }
    );
    let mut r = req.into_response(
        200,
        None,
        &[
            ("Content-Type", "application/json; charset=utf-8"),
            ("Content-Disposition", &name),
            ("Cache-Control", "no-store"),
        ],
    )?;
    let mut first = true;
    let mut section = |r: &mut esp_idf_svc::http::server::Response<
        &mut esp_idf_svc::http::server::EspHttpConnection<'_>,
    >,
                       key: &str,
                       mut v: serde_json::Value|
     -> Result<(), EspIOError> {
        scrub.apply_json(&mut v);
        let leaked = scrub.leaks_json(&v);
        let text = serde_json::to_string_pretty(&v).unwrap_or_else(|_| "null".into());
        let text = if leaked {
            log::error!(
                "diagnostics: section {key} still carried a secret after scrubbing; left out"
            );
            "\"left out: a secret would have leaked\"".to_string()
        } else {
            text
        };
        r.write_all(if first { b"{\n" } else { b",\n" })?;
        first = false;
        r.write_all(format!("\"{key}\": ").as_bytes())?;
        r.write_all(text.as_bytes())?;
        Ok(())
    };
    section(
        &mut r,
        "file",
        json!({
            "what": "WarpAxe diagnostics file. No passwords; worker addresses and the Wi-Fi name are masked. Send it to support as it is.",
            "generatedAt": (now > 0).then_some(now), "uptimeSeconds": diag::uptime_s(),
            "resetReason": diag::reset_reason(), "resetCause": diag::reset_cause(), "crashed": diag::last_run_crashed(), "lastCrash": diag::last_crash(),
            "coreDumpBytes": diag::core_dump().map(|(_, n)| n),
            "coreDumpCurrent": diag::core_dump_current(), "coreDumpTag": diag::core_dump_tag(), "appElfSha": diag::app_elf_sha(),
            "coreDumpPartition": diag::core_dump_room(), "lastWords": diag::last_words().map(|w| scrub.apply(&w)),
            "coreDump": diag::core_dump().map(|_| if diag::core_dump_current() { "stored on the miner, from this crash: GET /api/v1/coredump (ELF)" } else { "stored on the miner, from an EARLIER crash or another image (none was written for the last one): GET /api/v1/coredump (ELF)" }),
            "installRecord": config::install_record(),
            "memory": {"freeHeap": diag::free_heap(), "freeHeapInternal": diag::free_heap_internal(), "largestFreeInternal": diag::largest_free_internal(), "httpHandlers": handler_count()},
        }),
    )?;
    // Everything /api/system/info says (firmware, board, chips, hash
    // counters, pool, regulator, temperatures, fans), with the worker
    // addresses and the Wi-Fi name masked by the scrubber.
    section(&mut r, "info", system_info())?;
    section(&mut r, "selfTest", selftest::status_json())?;
    section(&mut r, "events", json!(events::list()))?;
    // The chain driver's and the pool client's own state (chain counters,
    // the last nonce, reject reasons, reconnects).
    section(&mut r, "chain", json!(miner::state()))?;
    section(&mut r, "pool", json!(stratum::state()))?;
    let mut c = serde_json::to_value(cfg.redacted()).unwrap_or_default();
    if let Some(o) = c.as_object_mut() {
        o.remove("wifiPass");
        o.remove("stratumPassword");
        o.remove("fallbackStratumPassword");
        o.remove("discordWebhook");
    }
    section(&mut r, "config", c)?;
    section(&mut r, "savedPools", json!(config::pools().iter().map(|p| json!({"name": p.name, "host": p.url, "port": p.port, "user": p.user, "protocol": p.protocol})).collect::<Vec<_>>()))?;
    section(&mut r, "configPatches", json!(config::patches()))?;
    section(&mut r, "log", json!(log_text().lines().collect::<Vec<_>>()))?;
    r.write_all(b"\n}\n")?;
    Ok(())
}

fn fault_cause(b: &board::BoardState) -> Option<&'static str> {
    if b.overheat_cause != Some("power") {
        return None;
    }
    b.power_fault_codes.iter().find_map(|c| match *c {
        "iout_oc" => Some("overcurrent"),
        "vout_ov" => Some("overvoltage"),
        "vin_uv" => Some("undervoltage"),
        "temp" => Some("overtemp"),
        _ => None,
    })
}

/// The heap-fragmentation test (a build with the `fragtest` feature):
/// the internal heap is carved into [`BLOCK`]-byte pieces until none is
/// left, then every other piece is given back. What remains free is
/// half the heap, in holes of one block each: no allocation above
/// [`BLOCK`] bytes can succeed any more, which is what a fragmented heap
/// after hours of mining looks like to the writer thread of v0.1.31
/// (16 KB wanted, 45 KB free, no piece that size). 8 KB holes leave the
/// 6 KB threads of a pool reconnect their room; the 12 and 16 KB stacks
/// of v0.1.31's writers would not fit.
#[cfg(feature = "fragtest")]
mod fragtest {
    use std::sync::Mutex;

    use esp_idf_svc::sys;

    pub const BLOCK: usize = 8 * 1024;
    /// The pieces kept, as raw heap pointers (freed by [`release`]).
    static KEPT: Mutex<Vec<usize>> = Mutex::new(Vec::new());

    /// Carve the heap and keep every other piece; how many are kept.
    pub fn fragment() -> usize {
        let mut kept = KEPT.lock().unwrap();
        release_all(&mut kept);
        let mut all = Vec::new();
        loop {
            let p = unsafe {
                sys::heap_caps_malloc(BLOCK, sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_8BIT)
            };
            if p.is_null() {
                break;
            }
            all.push(p as usize);
        }
        for (i, p) in all.into_iter().enumerate() {
            if i % 2 == 0 {
                unsafe { sys::heap_caps_free(p as *mut core::ffi::c_void) };
            } else {
                kept.push(p);
            }
        }
        log::warn!(
            "fragtest: {} blocks of {BLOCK} bytes kept, {}",
            kept.len(),
            crate::diag::heap_line()
        );
        kept.len()
    }

    /// Give every kept piece back; how many were kept.
    pub fn release() -> usize {
        let mut kept = KEPT.lock().unwrap();
        let n = release_all(&mut kept);
        log::warn!(
            "fragtest: {n} blocks released, {}",
            crate::diag::heap_line()
        );
        n
    }

    fn release_all(kept: &mut Vec<usize>) -> usize {
        let n = kept.len();
        for p in kept.drain(..) {
            unsafe { sys::heap_caps_free(p as *mut core::ffi::c_void) };
        }
        n
    }
}
