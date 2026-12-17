# NerdAxe Gaia Pro

Status: preparation only (17 Dec 2026). No code, no board in hand. The
profile is planned for after v1.0.0 (1.0.1 or 1.1), because a new board
profile is a firmware change and would restart the four-week v1.0 run.

## What the board is

The Gaia Pro is Bitronics' successor to the NerdAxe Gaia (one BM1373 on
12 V), orderable since 16 Dec 2026. Its only published firmware is
Bitronics' fork of shufps' C firmware:
[BitMaker-hub/ESP-Miner-NerdQAxePlus](https://github.com/BitMaker-hub/ESP-Miner-NerdQAxePlus),
releases `gaia-pro-v1.1.3`, `.1` and `.2` (17 Dec 2026), built from branch
`gaia-pro-release` (head `db982ee`). It is shufps v1.1.3 plus a board
class `NerdaxeGaiaPro` (`main/boards/nerdaxegaiapro.{h,cpp}`), a subclass
of the Gaia. shufps' Rust firmware (nerd-os-rs, master `543a743` of
16 Dec) has no Gaia Pro yet.

We read the board class and the release notes, and checked the shipped
image `esp-miner-NerdAxeGaiaPro.bin` of `gaia-pro-v1.1.3.2`: its SHA-256
matches the release notes (`c195e49d…884830d`), its app descriptor says
`gaia-pro-v1.1.3.2`, built 17 Dec 2026 07:57:50 with ESP-IDF v5.3.6. That
matches the branch head, so the values below are the shipped ones.

| | Gaia Pro (Bitronics firmware) | Gaia (WarpAxe today) |
|---|---|---|
| Core regulator | two TPS546D24A as one stack: master and one slave (2-phase) | one TPS546D24A |
| Switching frequency | 650 kHz, the strapped value | 400 kHz written at init |
| IOUT OC warn / fault | 40 A / 52 A | 28 A / 33 A |
| Factory clock / voltage | 550 MHz / 1040 mV (about 3.8 TH/s, about 50 W) | 350 MHz / 940 mV |
| Clock options | 300–650 MHz, hard ceiling 650 | 300–420 MHz |
| Voltage options | 900–1200 mV | 900–960 mV (max 970) |
| Power shown | 12 V input: `Vout·Iout / 0.92 + 9 W` (calibrated against an ammeter: 48.9 W at 600 MHz, 56.1 W at 650 MHz) | regulator `Vout·Iout + 5 W` |
| Ethernet | W5500 on the board, same pins as the Gaia's NerdHat | NerdHat (optional) |
| Display | flipped by default | flipped |
| ASIC overheat stop | 75 °C | 75 °C |

Bitronics' comment in the board class says the second phase is
transparent to firmware: only the master answers on PMBus (0x24), the
slave gets its settings over the back channel (BCX).

Bitronics confirmed by e-mail on 17 Dec 2026, in answer to ours of
15 Dec: the two TPS546D24A are a 2-phase stack set by pin straps, only
the master is visible on PMBus (0x24); they run 650 kHz with 40 A
warning and 52 A fault; factory 550 MHz at 1040 mV (about 3.8 TH/s at
about 50 W on their bench); device model `NerdAxeGaiaPro`; the display
is flipped by default for the Pro case. The W5500 is on SPI with the
same pins as the Gaia's Ethernet interposer, SCLK GPIO10, MOSI GPIO3,
MISO GPIO16, CS GPIO21, reset by an RC circuit and INT not connected.
That is exactly WarpAxe's `NERDHAT_GAIA` (`profile.rs`: no reset pin,
no interrupt), so the Pro reuses it as it is. They asked us to test the
board before listing it as supported.

## Bitronics' default pool

The image carries the pool `pool.bitronics.com` and the user
`bc1qzuf3sg46tn5y8dt40h3ryzxg0z4yy5lrgyvh8t.gaiapro`, Bitronics' own
payout address (`CONFIG_STRATUM_URL`/`CONFIG_STRATUM_USER` in the
branch's sdkconfig; port 3333 per the release notes). A freshly flashed Gaia Pro mines there as
soon as it has a network, until the owner sets a pool. (A second address,
`bc1q7n70…egum3q`, is shufps' upstream Kconfig default and a display
placeholder, not a Bitronics addition.) Besides the pool, the only hosts
in the image are mempool.space, the shufps GitHub link and the NTP pools.

WarpAxe takes over the stock pool when switching
(`config.rs`, `stratumurl`/`stratumuser` from the stock NVS). Bitronics'
`main.cpp` reads the user with the build default as the fallback
(`cfgGetStrAlloc(NVS_CONFIG_STRATUM_USER, CONFIG_STRATUM_USER)`), and
shufps' `nvs_config_get_string` opens NVS read-only and returns the
default without storing it. So a Gaia Pro that never saved its settings
brings no pool along. One that saved the form unchanged brings Bitronics'
address. **Rule for the profile:** a stock pool or fallback user
(`stratumuser`, `fbstratumuser`) whose part before the first `.` is
`bc1qzuf3sg46tn5y8dt40h3ryzxg0z4yy5lrgyvh8t` is not taken over; the
setup asks for the owner's address as on a fresh device, and the log
says why.

## Telling it from a Gaia: the regulator says so

Both boards put a TPS546 and an EMC2101 on the Nerd bus at 12 V, so
today's detection (`detect.rs`, "12 V at the regulator") takes a Gaia
Pro as a Gaia. The regulator itself reports whether it is a stack. From
the TPS546D24A datasheet (SLUSDN0A, Nov 2020):

- **(ECh) MFR_SPECIFIC_28 (STACK_CONFIG)**, section 7.6.81, table 7-98:
  bits 3:0 `BCX_STOP` = 0000b stand-alone single-phase, 0001b one slave
  (2-phase), 0010b 3-phase, 0011b 4-phase. Read-only while converting,
  readable at any time. At power-on or RESTORE it comes from the MSEL2 strap
  (table 7-11) or from NVM, as PIN_DETECT_OVERRIDE bit 12 says (7.6.83).
- During POR the master checks that every slave answers to its
  STACK_CONFIG and sets the POR fault bit in (80h) STATUS_MFR_SPECIFIC
  if not (section 7.5.2.5 note). A Pro whose slave is missing does not
  convert at all.
- **(04h) PHASE**, 7.6.5, table 7-21: FFh (reset) addresses all phases
  as one; 00h is the master, 01h the slave. A value the stack does not
  have is invalid data and flagged per PMBus 1.3.1 Part II 10.9.3.
- **(8Ch) READ_IOUT**, 7.6.65: with PHASE = FFh the total current of the
  stack, with PHASE = n that device's own current.
- The over-current limits are not a usable hint: MSEL2 straps 40/52 A
  for a stand-alone part as well as for a 2-phase master (table 7-11).

**Plan:** on the Nerd bus at 12 V, read STACK_CONFIG (one read word,
before any write). `0x0001` → Gaia Pro; `0x0000` → Gaia; anything else
or a read error → the Gaia, as today, with the Pro offered in the board
choice. A Pro running on Gaia limits is only held back; a Gaia never
gets Pro limits. Cross-check, logged only: PHASE = 01h, READ_IOUT, PHASE
back to FFh. `Tps546::phase_currents` does that for the Naja Duo and the
Gamma Hex, but not as it stands for the Pro: `phases()` answers 1 unless
the config writes STACK_CONFIG, and the page is restored to `cfg.phase`
(0x00 on the Gaia). The Pro config needs phase 0xFF and its phase count
from the STACK_CONFIG it read, without writing it. A hint when switching from Bitronics' firmware: the
other OTA slot holds an app with version `gaia-pro-v…` and device model
`NerdAxeGaiaPro`.

## What WarpAxe does to a Gaia Pro today

Nobody has run one, but going by the code: it is taken as a Gaia. Init then
writes FREQUENCY_SWITCH 400 kHz, OC 28/33 A and PIN_DETECT_OVERRIDE
0x0000. STACK_CONFIG, SYNC_CONFIG and PHASE are not written
(`write_phase_config: false`), so the stack stays intact. Nothing is
stored to NVM, so a power cycle restores the straps.

- 400 kHz: the master relays FREQUENCY_SWITCH to the slave (7.3.20), so
  both run at 400 kHz against a compensation that, per Bitronics'
  comment, is strapped for 650 kHz ("detunes it"). Unproven either way.
- OC limits: a write with PHASE = FFh sets each phase to the written
  value divided by the number of phases (7.6.39: "Multi-phase Stack
  Current Limit up to 62 A x Number of Phases (PHASE = FFh)"). Neither
  WarpAxe's Gaia config nor Bitronics' driver writes PHASE, so it stays
  at its reset value FFh and both write stack totals. Our 28/33 A are a
  28/33 A stack (14/16.5 A per phase, rounded up by the analog limit's
  steps), below Bitronics' 40/52 A stack. It trips earlier, never later.
  The MSEL2 strap gives 40/52 A per device (table 7-11), so Bitronics'
  write most likely lowers the stack from a strapped 80/104 A to 40/52 A
  (our reading, not measured).
- The Gaia ceilings (420 MHz, 970 mV) keep the load far below what the
  Pro is built for.

So: probably safe and slow, but not tested. Until the profile exists,
installer and manual should say that the Gaia Pro is not supported yet.
That is WarpPool's text, not a firmware change.

## Open points

- The Gaia's own STACK_CONFIG reading. The diagnostics' `vrProbe`
  (on .40: device id, window, compensation `[19, 17, 8, 25, 4]`) does
  not include it; reading it needs a build, after the v1.0 cut.
- A Gaia Pro to test on: bought, or a tester who sends the diagnostics
  file. Owner's decision.
- The logo on the boot screen: Bitronics agreed by e-mail on 17 Dec 2026
  that WarpAxe shows the Gaia Pro logo on the start-up screen, as for
  the Gaia. Cut the wordmark from their Gaia Pro theme when the profile
  is built, and record the consent in `docs/brand/nerd/README.md` then.
- OC limits for the profile: written at PHASE = FFh they are the stack
  total. Bitronics uses 40/52 A total; take that as the ceiling, or stay
  lower until a measurement says otherwise.
- The power formula is Bitronics' calibration on their bench. Take it,
  and mark the power as estimated until measured on our own board.
