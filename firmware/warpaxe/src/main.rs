#![recursion_limit = "1024"]
//! WarpAxe firmware: the ESP32-S3 side of the miner.
//!
//! Boot order matters and is deliberate: diagnostics first (a crash in the
//! previous run is shown and, after a crash, the USB PHY stays on
//! USB-Serial/JTAG for a while so the board can always be reflashed),
//! then config, display, the network interfaces as a list (USB always,
//! Ethernet when the board has the HAT, Wi-Fi when configured), then the
//! API.

mod alerts;
mod api;
mod board;
mod clock;
mod config;
mod cpuminer;
mod diag;
mod display;
mod display_i18n;
mod events;
mod font;
mod gfx;
mod history;
mod link;
mod lookup;
mod market;
mod miner;
mod net;
mod ntc;
mod regulator;
mod screens;
mod selftest;
mod stratum;
mod swarm;
mod tls_trust;
mod uart;
mod update;

use std::sync::Mutex;
use std::time::Duration;

use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sys;
use log::info;

static STEP: Mutex<&'static str> = Mutex::new("boot");

fn set_step(s: &'static str) {
    *STEP.lock().unwrap() = s;
    info!("step: {s}");
}

/// Seconds after boot the splash stays up (the display thread starts
/// about a second in, so it shows for four to five).
const SPLASH_S: u64 = 6;
/// The LCD's splash frame and the makers' wordmarks are in the image
/// packed (raw DEFLATE, written by tools/make-splash.py) and unpacked
/// when the splash is drawn: the frame straight into the display's
/// frame buffer, a wordmark into a PSRAM buffer that lives for the one
/// draw. 203 KB of pictures take 35 KB of the image that way; that each
/// unpacks to its raw file byte for byte is a host test
/// (crates/inflate/tests/splash.rs, docs/16).
static SPLASH_LCD: &[u8] = include_bytes!("splash/lcd_320x170.rgb565.z");
/// The makers' wordmarks (docs/brand/nerd and docs/brand/bitaxe, used with
/// their authors' and the trade mark holders' consent): width, height,
/// packed RGB565 + alpha.
static MARK_NQPP: (i32, i32, &[u8]) = (
    138,
    30,
    include_bytes!("splash/mark_nerdqaxe-plusplus_138x30.rgb565a.z"),
);
static MARK_NQP: (i32, i32, &[u8]) = (
    130,
    30,
    include_bytes!("splash/mark_nerdqaxe-plus_130x30.rgb565a.z"),
);
static MARK_OCTAXE: (i32, i32, &[u8]) = (
    143,
    34,
    include_bytes!("splash/mark_nerdoctaxe_143x34.rgb565a.z"),
);
static MARK_NERDAXE: (i32, i32, &[u8]) = (
    143,
    34,
    include_bytes!("splash/mark_nerdaxe_143x34.rgb565a.z"),
);
static MARK_GAIA: (i32, i32, &[u8]) = (
    108,
    40,
    include_bytes!("splash/mark_nerdaxe-gaia_108x40.rgb565a.z"),
);
static MARK_NERDNOS: (i32, i32, &[u8]) = (
    51,
    40,
    include_bytes!("splash/mark_nerdnos_51x40.rgb565a.z"),
);
static MARK_NERDQX: (i32, i32, &[u8]) =
    (86, 38, include_bytes!("splash/mark_nerdqx_86x38.rgb565a.z"));
static MARK_BITAXE: (i32, i32, &[u8]) =
    (92, 40, include_bytes!("splash/mark_bitaxe_92x40.rgb565a.z"));
/// The Naja Duo's front silkscreen: the Bitaxe logo with "1201" (the
/// board's KiCad layout, docs/brand/bitaxe).
static MARK_NAJA: (i32, i32, &[u8]) = (
    97,
    42,
    include_bytes!("splash/mark_bitaxe-naja-duo_97x42.rgb565a.z"),
);

/// One frame: the splash for the first seconds, then the screens.
/// Returns how long until the next frame. `splash_for` is the board the
/// LCD's splash was last composed for (the display thread keeps it).
fn draw(
    d: &mut display::Display,
    ui: &mut screens::Ui,
    splash_for: &mut Option<&'static str>,
) -> Duration {
    if diag::uptime_s() < SPLASH_S {
        draw_splash(d, splash_for);
        return Duration::from_millis(500);
    }
    ui.frame(d)
}

/// The wordmark with the model and firmware version under it, in the
/// board family's colour (as the web UI's type plate).
fn draw_splash(d: &mut display::Display, splash_for: &mut Option<&'static str>) {
    let cfg = config::get();
    let profile = board::profile();
    let version = env!("CARGO_PKG_VERSION");
    match d {
        // The splash is sent twice a second, but nothing else draws into
        // the frame buffer before it ends: it is unpacked and composed
        // once, and again only for another board (the one detected on a
        // first start arrives a moment into the splash). The other
        // calls send the frame as it stands.
        display::Display::Lcd(l) if *splash_for == Some(profile.name) => {
            l.orient(
                cfg.flipscreen ^ crate::board::profile().display_flip,
                cfg.invertscreen,
            );
        }
        display::Display::Lcd(l) => {
            use display::*;
            *splash_for = Some(profile.name);
            l.orient(
                cfg.flipscreen ^ crate::board::profile().display_flip,
                cfg.invertscreen,
            );
            l.blit_packed(SPLASH_LCD);
            let col = if profile.name.starts_with("bitaxe") {
                BTC
            } else {
                PLASMA
            };
            let mark = match profile.name {
                "nerdqaxe-plusplus" | "nerdqaxe-plusplus-rev7" => Some(MARK_NQPP),
                "nerdqaxe-plus" => Some(MARK_NQP),
                "nerdoctaxe-gamma" => Some(MARK_OCTAXE),
                "nerdaxe-gamma" => Some(MARK_NERDAXE),
                "nerdaxe-gaia" => Some(MARK_GAIA),
                "nerdnos" => Some(MARK_NERDNOS),
                "q1370" | "q1373" => Some(MARK_NERDQX),
                "bitaxe-naja-duo" => Some(MARK_NAJA),
                "bitaxe-gamma-hex" => Some(MARK_BITAXE),
                _ => None,
            };
            // Centred where the model name would stand; a wordmark that
            // cannot be unpacked (no PSRAM to be had) leaves the name.
            let marked = mark.is_some_and(|(w, h, packed)| {
                with_psram_scratch((w * h * 3) as usize, |data| {
                    let whole = warpaxe_inflate::inflate(packed, data) == Ok(data.len());
                    if whole {
                        l.canvas()
                            .sprite((WIDTH as i32 - w) / 2, 125 - h / 2, w, h, data);
                    }
                    whole
                })
                .unwrap_or(false)
            });
            if !marked {
                let model = profile.model.to_ascii_uppercase();
                l.text((WIDTH - text_width(&model, 2)) / 2, 122, 2, col, &model);
            }
            let line = format!("FIRMWARE {version}");
            l.text((WIDTH - text_width(&line, 1)) / 2, 148, 1, GREY, &line);
        }
        display::Display::Oled(o) => {
            o.orient(
                cfg.flipscreen ^ crate::board::profile().display_flip,
                cfg.invertscreen,
            );
            o.bitmap(screens::SPLASH_OLED);
            let line = format!("{} {version}", profile.model.to_ascii_uppercase());
            let w = display::text_width(&line, 1).min(128);
            o.text((128 - w) / 2, 23, 1, &line);
        }
    }
    if let Err(e) = match d {
        display::Display::Lcd(l) => l.flush().map_err(|e| e.to_string()),
        display::Display::Oled(o) => o.flush(),
    } {
        log::warn!("display: splash: {e}");
    }
}

/// How long the boot key is held for "home" on a board where it also
/// steps the pages (a Bitaxe with an LCD).
const BOOT_LONG_PRESS: std::time::Duration = std::time::Duration::from_secs(1);

fn main() {
    sys::link_patches();
    diag::init_logger();
    diag::start_log_capture();
    diag::mark_boot();
    // A panic's message goes to RTC memory before the abort, for the
    // next boot: the console is not readable after a boot's first 30 s,
    // and a core dump is not always written (docs/12).
    diag::install_panic_hook();
    info!(
        "{} boot, reset reason {} (rtc cause 0x{:02x})",
        api::VERSION,
        diag::reset_reason(),
        diag::reset_cause()
    );

    let peripherals = Peripherals::take().expect("peripherals");
    let sysloop = EspSystemEventLoop::take().expect("event loop");
    let nvs = EspDefaultNvsPartition::take().expect("nvs");
    if let Err(e) = config::init(nvs.clone()) {
        log::error!("config init failed: {e}");
    }
    // The marker of a restart the previous run began, taken (removed)
    // before anything else of this boot can crash: a crash from here on
    // would otherwise be blamed on that restart at the next boot.
    let restart = config::take_restart().map(|m| {
        warpaxe_diag::restart::outcome(m, diag::reset_class())
    });
    // On the main task, before any thread with a PSRAM stack exists: it
    // reads the otadata partition from flash.
    update::init_ota_state();
    // An RTC-watchdog reset on the first boot of an image with no
    // restart marker open is how the web flasher, espflash and esptool
    // leave download mode, not a crash: no banner, no 30 s on
    // USB-Serial/JTAG, no old dump taken for this reset
    // (`warpaxe_diag::restart::crashed`, docs/12). Not after a rollback:
    // the bootloader comes back to this image when the new one failed
    // to prove itself, and the new image's own end (a panic whose dump
    // write hung into the RTC watchdog, say) must stay a crash. One NVS
    // write per new image, here on the main task; the last words are
    // taken after the decision, so they are kept only for a crash.
    {
        use warpaxe_diag::restart::{Outcome, Reset};
        let first_boot = config::note_image(&diag::app_elf_sha());
        let marker = restart
            .as_ref()
            .map(|o| match o {
                Outcome::Completed(m) | Outcome::Crashed(m) => m,
            });
        let reset = diag::reset_class();
        if reset == Reset::Watchdog
            && update::ota_state() != "aborted"
            && !warpaxe_diag::restart::crashed(reset, marker, first_boot)
        {
            diag::forgive_watchdog();
            info!(
                "watchdog reset {}: the flashing tool's reset, not a crash",
                if first_boot && marker.is_none() {
                    "on the first boot of this image, no restart marker open"
                } else {
                    "after the way into download mode"
                }
            );
        }
    }
    diag::take_last_words();
    // The event log: read, then this boot and what the bootloader says
    // about the image, written here on the main task's internal stack.
    events::init();
    // The boot event names the reset reason and, after a crash, the
    // stored core dump's identity, so a later boot can tell an old dump
    // from a new one (diag::check_core_dump).
    let earlier: Vec<String> = events::list()
        .iter()
        .filter(|e| e.k == "boot")
        .map(|e| e.d.clone())
        .collect();
    use warpaxe_diag::events::detail;
    let boot_detail = match diag::check_core_dump(&earlier) {
        Some((tag, true)) => detail::boot(diag::reset_reason(), Some((&tag, true))),
        Some((tag, false)) if diag::last_run_crashed() => {
            detail::boot(diag::reset_reason(), Some((&tag, false)))
        }
        _ => detail::boot(diag::reset_reason(), None),
    };
    events::record("boot", boot_detail);
    // A crash or a watchdog ended the last run (a flashing tool's
    // watchdog reset was forgiven above): a Discord message, sent once
    // the network is up.
    if diag::last_run_crashed() {
        alerts::crash(diag::reset_reason());
    }
    // The marker of a restart the previous run began (update, upload,
    // restart, download mode; `warpaxe_diag::restart`): a crash reset
    // after it is a crash in that restart, which the event log says
    // with the step it got to. A completed restart that installed an
    // image says so too, on any bootloader: the bootloader's own
    // "pending verify" below needs its rollback support, which a
    // bootloader flashed before v0.1.22 has not (a user's "installed"
    // event was missing for that, docs/12).
    use warpaxe_diag::restart::Outcome;
    let mut installed = false;
    match &restart {
        Some(Outcome::Completed(m)) => {
            info!(
                "restart ({}) begun by {} at uptime {} s: no crash reset",
                m.why, m.from, m.uptime_s
            );
            installed = m.installs() && update::ota_state() != "aborted";
        }
        Some(Outcome::Crashed(m)) => {
            log::error!(
                "restart ({}) begun by {} at uptime {} s: crashed {} (reset reason {})",
                m.why,
                m.from,
                m.uptime_s,
                m.step.text(),
                diag::reset_reason()
            );
            events::record("boot", detail::restart_crash(&m.why, &m.from, m.step));
            // The written image boots all the same after a crash in
            // the old one's restart: installed, unless the old image is
            // the one that came back.
            installed = m.installs() && update::ota_state() != "aborted" && m.from != api::VERSION;
        }
        None => {}
    }
    if installed {
        events::record(
            "update",
            detail::installed(api::VERSION, &config::last_install()),
        );
    }
    match update::ota_state() {
        "aborted" => events::record("rollback", detail::rollback()),
        "pending-verify" if !installed => events::record(
            "update",
            detail::installed(api::VERSION, &config::last_install()),
        ),
        _ => {}
    }
    events::flush();
    // The core dump partition: a dump that would not fit is not written
    // at all, and this firmware's dumps run 60–64 KB. The partition
    // table is written by a USB flash only (the web flasher, the
    // factory image); an online update keeps the one in flash.
    let room = diag::core_dump_room();
    if room < diag::CORE_DUMP_ROOM_WANTED {
        log::warn!(
            "core dump partition {} KB: this firmware's dumps run 60–64 KB, so a crash may leave none; a USB flash of this release's partition table makes it 256 KB (docs/12)",
            room / 1024
        );
    } else {
        info!("core dump partition {} KB", room / 1024);
    }

    // The fallback for boards that never report a chain (the devkit, chips
    // off on purpose): the image counts as good after three minutes up.
    std::thread::Builder::new()
        .stack_size(3072)
        .spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(180));
            update::mark_app_valid("three minutes up");
        })
        .ok();
    set_step("BOARD BUS");
    board::init_bus(peripherals.i2c0);
    // Chips in reset and the core rail off before USB, Wi-Fi and the rest
    // take their seconds: a reset leaves the board as it was.
    board::quiesce();
    set_step("DISPLAY");
    let mut d = display::Display::new();
    let crashed = diag::log_core_dump();
    if let Some(mut d) = d.take() {
        diag::spawn_psram("display", 16 * 1024, move || {
            // Keys, active low: GPIO0 (boot key) on every board; GPIO14
            // (page key) next to the LCD on the Nerd boards. A Bitaxe
            // with an LCD (Naja Duo) has the boot key alone: a short
            // press there steps the page, a long one goes home.
            let lcd = matches!(d, display::Display::Lcd(_));
            let page_key = lcd && board::profile().has_page_key();
            let boot_pages = lcd && !page_key;
            let keys: &[i32] = if page_key { &[0, 14] } else { &[0] };
            for &k in keys {
                unsafe {
                    sys::gpio_set_direction(k, sys::gpio_mode_t_GPIO_MODE_INPUT);
                    sys::gpio_set_pull_mode(k, sys::gpio_pull_mode_t_GPIO_PULLUP_ONLY);
                }
            }
            display::touch();
            let mut ui = screens::Ui::new();
            let mut splash_for = None;
            let mut awake = true;
            let mut level: u8 = 100;
            // Last failed brightness write; the night flag and when it
            // was looked up.
            let start = std::time::Instant::now();
            let mut level_at = start.checked_sub(Duration::from_secs(1)).unwrap_or(start);
            let (mut night, mut night_at) = (false, level_at);
            let (mut alert, mut alert_at) = (false, std::time::Instant::now());
            let mut was_down = [false; 2];
            // The boot key on a board without a page key: when it went
            // down, whether that press counts (it did not wake the
            // display), and whether the long press has fired.
            let (mut boot_at, mut boot_counts, mut boot_long) =
                (std::time::Instant::now(), false, false);
            let mut next_frame = std::time::Instant::now();
            loop {
                for (i, &k) in keys.iter().enumerate() {
                    let down = unsafe { sys::gpio_get_level(k) } == 0;
                    if boot_pages {
                        if down && !was_down[i] {
                            // A press that wakes the display (or lights
                            // it at night) does nothing else.
                            boot_counts = awake && !ui.night;
                            boot_at = std::time::Instant::now();
                            boot_long = false;
                            display::touch_key();
                            next_frame = std::time::Instant::now();
                        } else if down && boot_counts && !boot_long {
                            if boot_at.elapsed() >= BOOT_LONG_PRESS {
                                boot_long = true;
                                ui.key(screens::Key::Home);
                                next_frame = std::time::Instant::now();
                            }
                        } else if !down && was_down[i] && boot_counts && !boot_long {
                            ui.key(screens::Key::Next);
                            display::touch_key();
                            next_frame = std::time::Instant::now();
                        }
                        was_down[i] = down;
                        continue;
                    }
                    if down && !was_down[i] {
                        // A press that wakes the display does nothing else.
                        if awake {
                            ui.key(if k == 14 {
                                screens::Key::Next
                            } else {
                                screens::Key::Home
                            });
                        }
                        display::touch_key();
                        next_frame = std::time::Instant::now();
                    }
                    was_down[i] = down;
                }
                match display::REMOTE_KEY.swap(0, std::sync::atomic::Ordering::Relaxed) {
                    1 => ui.key(screens::Key::Next),
                    2 => ui.key(screens::Key::Home),
                    _ => {}
                }
                let cfg = config::get();
                let timeout_s = u64::from(cfg.display_timeout) * 60;
                let idle = diag::uptime_s().saturating_sub(display::last_wake());
                // Night mode: the clock, dimmed, and no timeout; a key
                // press brings the full display back for a while.
                // The night window, looked up once a second.
                if night_at.elapsed() >= Duration::from_secs(1) {
                    night_at = std::time::Instant::now();
                    night = screens::night_now(&cfg);
                }
                // A key, or an alert the person should see (a found
                // block, an overheat stop, an update, a self-test).
                // Looked up once a second, and only at night.
                if night && alert_at.elapsed() >= Duration::from_secs(1) {
                    alert_at = std::time::Instant::now();
                    alert = ui.alert();
                }
                let woken =
                    display::since_key() < warpaxe_displaycfg::NIGHT_WAKE_S || (night && alert);
                let night_pct = warpaxe_displaycfg::night_brightness(cfg.night_brightness);
                let want_awake = if night {
                    night_pct > 0 || woken
                } else {
                    timeout_s == 0 || idle < timeout_s
                };
                if want_awake != awake {
                    awake = want_awake;
                    d.set_awake(awake);
                    // Waking powers the panel up but keeps its last
                    // contrast (OLED): send the level again.
                    level = u8::MAX;
                }
                let dim = night && !woken;
                ui.night = dim;
                let want_level = if dim { night_pct } else { 100 };
                // A write the OLED missed (shared I²C bus) is tried
                // again, at most once a second.
                let retry_ok = level_at.elapsed() >= Duration::from_secs(1);
                if awake && want_level != level && retry_ok {
                    if d.set_brightness(want_level) {
                        level = want_level;
                        next_frame = std::time::Instant::now();
                    } else {
                        level_at = std::time::Instant::now();
                    }
                }
                if awake && std::time::Instant::now() >= next_frame {
                    next_frame = std::time::Instant::now() + draw(&mut d, &mut ui, &mut splash_for);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        })
        .expect("display thread");
    }

    // After a crash: keep USB-Serial/JTAG for a while, then continue.
    let grace = diag::jtag_grace();
    if !grace.is_zero() {
        set_step("JTAG WINDOW");
        info!(
            "last run crashed (core dump shown: {crashed}); {} s on USB-Serial/JTAG before USB OTG",
            grace.as_secs()
        );
        std::thread::sleep(grace);
    }

    set_step("USB");
    if let Err(e) = net::usb::start_usb() {
        log::error!("usb start failed: {e}");
    } else {
        // The console follows the PHY: logs are readable on the CDC port.
        unsafe { sys::tusb::wa_usb_console_to_cdc() };
    }
    // esp_netif_init is one-shot; the event loop already exists.
    unsafe {
        let rc = sys::esp_netif_init();
        if rc != sys::ESP_OK && rc != sys::ESP_ERR_INVALID_STATE {
            log::error!("esp_netif_init: {rc}");
        }
    }
    // Wait (bounded) for the host to open the NCM link before the netif
    // starts talking, so its link-up chatter is not dropped for nothing.
    for _ in 0..20 {
        if net::usb::link_ready() {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    if let Err(e) = net::usb::start_netif() {
        log::error!("usb netif failed: {e}");
    }

    // The Ethernet HAT, on the boards with a header for it and only once
    // the board is known (the pins are power lines on other boards): a
    // W5500 that answers runs as one more interface, preferred over Wi-Fi.
    let cfg = config::get();
    set_step("ETHERNET");
    match board::ethernet_pins() {
        Some(pins) => net::eth::start(
            peripherals.spi2,
            sysloop.clone(),
            pins,
            net::mdns::label(&cfg.hostname),
        ),
        None => info!("eth: not tried on this board"),
    }
    // Always: without a network in the config (or one that cannot be
    // reached after boot, and no Ethernet link) Wi-Fi opens the setup
    // hotspot.
    set_step("WIFI");
    net::wifi::start(
        peripherals.modem,
        sysloop.clone(),
        nvs.clone(),
        cfg.ssid.clone(),
        cfg.wifi_pass.clone(),
        net::mdns::label(&cfg.hostname),
    );
    net::mdns::start(cfg.hostname.clone());

    set_step("API");
    let _server = match api::start() {
        Ok(s) => Some(s),
        Err(e) => {
            log::error!("api failed: {e}");
            None
        }
    };
    set_step("STRATUM");
    stratum::start();
    set_step("BOARD");
    board::start();
    history::start();
    clock::start();
    market::start();
    lookup::start();
    update::start();
    alerts::start();
    set_step("CHAIN");
    if board::devkit() {
        // A T-Display-S3 without chips: no chain, the ESP32-S3 hashes by
        // itself. Never on a board with chips (board::devkit).
        cpuminer::start();
    } else if board::profile().name == "undetected" {
        // First start without a known board: no chain until one is chosen
        // in the web UI (board::first_start).
        log::warn!("chain: not started, the board is not known yet");
    } else {
        match uart::ChipUart::new(
            peripherals.uart1,
            peripherals.pins.gpio17,
            peripherals.pins.gpio18,
        ) {
            Ok(u) => miner::start(u),
            Err(e) => log::error!("chain uart failed: {e}"),
        }
    }
    set_step("RUN");
    info!(
        "running: http on usb {} and wifi when up",
        net::usb::ip_string()
    );
    info!("heap: {}", diag::heap_line());
    // From here on the main task is the firmware writer: its stack is in
    // internal RAM and was there before the heap could fragment, so an
    // update never waits for a 16 KB piece (update::serve_writes).
    update::serve_writes()
}
