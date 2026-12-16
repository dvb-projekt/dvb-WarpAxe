# API and settings promised from 1.0

Written 2026-12-13 on main `9f2b7cd` (v0.1.57 candidate), for the
v1.0.0 criterion "API and configuration frozen". It says which parts of
the HTTP API and the stored settings a tool may build on from v1.0.0
on, and which may change. A review of every route, every key of
`/api/system/info`, every PATCH key and all 81 settings against
ESP-Miner v2.15.4 and its master (`89638f3`) came first; what it found
and what was changed for it is at the end.

## The promise

From v1.0.0 on, WarpAxe follows semantic versioning:

- **1.x.y** fixes faults only.
- **1.x** adds: new routes, new keys in a reply, new settings, new
  values a PATCH accepts. A tool must ignore keys it does not know.
- **2.0** is the only release that may remove or rename a promised
  route or key, change its type, unit or meaning, or refuse a PATCH
  value that 1.x accepted.

A stored settings document from any 1.x release reads in every later
1.x release. A 1.x release installed over a newer one (a rollback) reads
the newer document and keeps every setting it knows; the settings it
does not know are lost at its first save (a PATCH, a migration) and are
back at their defaults after the next upgrade.

## Promised routes

| Route | Method | What |
|---|---|---|
| `/api/system/info` | GET | The status document, below. |
| `/api/system` | PATCH | Settings, below. Reply: the settings as stored, secrets as `"***"`. |
| `/api/v1/config` | GET | The settings document, secrets as `"***"` (new in v0.1.57). |
| `/api/system/asic` | GET | Clock and voltage choices (AxeOS's shape on BM1370 Bitaxes, NerdOS's where the board has a list; 404 on boards without one). |
| `/api/system/wifi/scan` | GET | `{networks:[{ssid, rssi, authmode}]}`, as AxeOS. |
| `/api/system/restart` | POST | Restart. |
| `/api/system/OTA` | POST | Firmware image upload (the app image, `warpaxe.bin`). |
| `/api/v2/dashboard`, `/api/v2/settings` | GET | NerdOS's shapes, for NerdOS tools. |
| `/api/v1/history` | GET | `?span=` seconds; the chart series. |
| `/api/v1/events` | GET | The event log; codes in docs/10. |
| `/api/v1/selftest` | POST, GET, DELETE | Self-test (docs/10). |
| `/api/v1/overheat/reset` | POST | Clear a latched overheat stop. |
| `/api/v1/chips/off`, `/api/v1/chips/on` | POST | Stop and start the chips. |
| `/api/v1/regulator` | POST | An external regulator's heartbeat (WarpTune), `{"ttl_s": n}`. |
| `/api/v1/bestdiff/reset` | POST | Reset the best difficulty. |
| `/api/v1/alerts/test` | POST | Send a test notification. |
| `/api/v1/swarm` | GET, PUT | The swarm list. |
| `/api/v1/pools` | GET, POST | Saved pools. |
| `/api/v1/update/check`, `/api/v1/update/install` | POST | Online update. |
| `/api/v1/diagnostics`, `/api/v1/coredump` | GET (coredump also DELETE) | The routes are promised; the diagnostics file's content is not, the core dump is ESP-IDF's format. |

## Internal routes

They exist for the web UI, the flasher and debugging, and may change
or go in any release: `/api/v1/state` (a dump of internal structures;
the web UI reads its settings form from it, a tool reads
`/api/v1/config`), `/api/v1/log`
(the text format), `/api/v1/update` (GET, the update state),
`/api/v1/chip/regs`, `/api/v1/chip/cores`, `/api/v1/display/frame`,
`/api/v1/display/key`, `/api/v1/display/demo`,
`/api/v1/swarm/cgminer` and its `/scan`, `/api/v1/sink`,
`/api/v1/bootloader` and the page `/bootloader`, the captive-portal
redirects, `/assets/*`, and the routes of test builds
(`/api/v1/cpuminer/bench`, `/api/v1/diag/fragment`).

## `/api/system/info`

Every key AxeOS also has keeps AxeOS's name. Where its meaning or unit
differs, it differs on purpose and is listed here; nothing else may
differ.

| Key | WarpAxe | AxeOS |
|---|---|---|
| `hashRate` | GH/s over the last 10 minutes (= `hashRate_10m`); the current figure is `hashRate_now`. A clock or voltage step shows in `hashRate_now` first. | The current chip-counter sum. |
| `ipv6` | The station's first global (or unique-local) IPv6 address, `""` without one; never a link-local address. **Changed in v0.1.57**: it was the IPv6 switch, which is now `ipv6Enabled`. | An IPv6 address of the station, `""` without one; it can be a link-local address with `%zone`. |
| `fanspeed` | Real duty in percent, on EMC2101 boards read back from the chip (since v0.1.53, README). | The duty last set, in percent (a float). |
| `temp` | The hotter chip on two-diode boards; `temp2` only there, -1 without a reading (README). | The board's chip reading. |
| `boardVersion`, `deviceModel` | The board profile's name (`bitaxe-gamma`, `nerdqaxe-plusplus`…): WarpAxe runs boards of several makers, and the name says which profile drives it. | A board number (`601`) and a family (`Gamma`). |
| `version` | `warpaxe <semver>` | ESP-Miner's version. |
| `resetReason` | Short codes (`diag.rs`). | Sentences. |
| `power_fault` | Always present, null while there is none. | Present only during a fault. |
| `stratumTLS` | 0 or 1; AxeOS's 2 (own certificate) is not offered, key pinning instead (docs/14). | 0, 1, 2. |
| `bestDiff` | Integer; a float on the T-Display-S3's CPU miner. | Integer. |

**No reading.** A sensor without a reading is `null` for `temp`,
`power`, `voltage`, `current`, `errorPercentage` and `fanrpm2`, 0 for
`vrTemp` and `coreVoltageActual`, -1 for `temp2`. This stays as it is
in 1.x.

**Settings echoed in the status.** Several settings appear in
`/api/system/info` with their *effective* value: `asicCount` (the chips
counted), `chipInit` (the init in use), `pidTargetTemp`, `temptarget`,
`overheat_temp` and `vrTargetTemp` (the board's default when the
setting is 0), the display lists. A tool that copies the status into a
PATCH would pin those values. Read settings from `/api/v1/config`, not
from the status.

**Booleans.** Switches AxeOS has are 0/1 (`autofanspeed`,
`flipscreen`…); WarpAxe's own are JSON booleans.

**Keys only WarpAxe has** are promised with their names, types and
units as they are in v1.0.0; the README describes each.

## What WarpTune and WarpPool read

WarpTune (the clock and voltage tuner in dvb-WarpPool) and WarpPool's
telemetry use the parts below; listed here so a change to any of them
is seen as a break of the promise. They take a key a board does not
have as "unknown", so a key may be absent on a board that lacks the
part, but not renamed, retyped or given another unit.

- Routes: `GET /api/system/info`, `GET /api/system/asic` (a 404 is
  fine), `PATCH /api/system`, `POST /api/system/restart`,
  `POST /api/v1/chips/off` and `/on` (no body), `POST /api/v1/regulator`
  (`{"ttl_s": n}`, 0 ends it). WarpTune knows a WarpAxe by the `version`
  prefix `warpaxe`.
- PATCH keys: `frequency` and `coreVoltage` (alone or together),
  `chipFreqOffsets` (array of integers) with `chipFreqOffsetsBy`,
  `pidTargetTemp` and `temptarget` (both sent, same value, °C).
- Info keys, by group:
  - temperature: `temp`, `temp2`, `asicTemps`, `vrTemp`;
  - power: `voltage` (mV), `power` (W), `current`, `nominalVoltage`,
    `maxPower`, `psuWatts`, `vinIdle`, `vinLoad`, `vinSag`,
    `psuSagWarning`;
  - clock and core: `coreVoltage`, `coreVoltageActual`, `frequency`,
    `frequencyActual`, `chipFreqOffsets`, `chipFreqOffsetsSupported`,
    `voltageDomains`, `chipFreqOffsetSpread`, `hasVr`,
    `asicFrequencies`, `defaultFrequency`, `defaultCoreVoltage`,
    `regulatorMinMv`, `coreVoltageRefused`;
  - hash rate: `hashRate`, `hashRate_10m`, `hashRate_now`,
    `expectedHashrate`, `hashrateMonitor.asics[]` (`total`,
    `errorCount`, `hashCount`, `domains`);
  - errors and shares: `errorPercentage`, `errorPercentage1m`,
    `sharesAccepted`, `sharesRejected`, `sharesRejectedReasons[]`
    (`message`, `count`), `poolDifficulty`, `duplicateHWNonces`,
    `bestDiff`;
  - board: `asicCount`, `smallCoreCount`, `ASICModel`, `cpuMiner`,
    `boardVersion`, `deviceModel`, `version`, `gitHash`, `hostname`,
    `macAddr`, `uptimeSeconds`;
  - fans and heat: `temptarget`, `fanspeed`, `fanrpm`, `autofanspeed`,
    `fans[].overheatTemp`, `fans[].pid.targetTemp`, `overheat_temp`,
    `overheatTempMax`, `vrOverheatTemp`, `fanChipMissing`;
  - faults: `overheat_mode`, `overheatTrips`, `overheatCause`,
    `faultCause`, `coreCurrentA`, `coreCurrentWarnA`, `boardError`,
    `power_fault`, `powerFaultCodes`, `overheatLatched`,
    `hardware_fault`, `miningPaused`, `selfTest` (`state`, `id`,
    `passed` — null without a run and, since v0.1.57, when a run
    judged no check — `finishedAt`), `shutdown`, `chainStopped`, `chainPhase`,
    `vrResets`, `poolsUnavailable`;
  - self-healing: `silentChips`, `chainSilentRestartsSameMv`,
    `coreGroups[]` (`groups`, `active`, `silent`),
    `chipSilentRestarts`, `lastChipSilentRestart` (`chip`, `mv`,
    `uptime_s`), `chipsGivenUp`, `externalRegulator` (`active`,
    `expires_in_s`), `selfHeals`, `domainLatchResets`,
    `lastDomainLatchReset` (`chip`, `domain`, `percent`, `uptime_s`),
    `domainsGivenUp[]` (`chip`, `domain`);
  - payout and blocks: `payoutCheck`, `payoutArmed`, `payoutMissing`,
    `payoutLastMissing` (`host`, `why`, `uptime_s`), `payoutFeeOver`,
    `payoutMaxFee`, `payoutFee`, `lastBlock` (`height`, `time`, `coin`,
    `hash`, `status`);
  - stratum: `isUsingFallbackStratum`, `stratumConnected`,
    `stratumUser`, `stratumURL`, `stratumPort`, `fallbackStratumURL`,
    `fallbackStratumPort`, `fallbackStratumUser`, `stratumTLS`,
    `stratumProtocol`, `stratumProtocolActive`, `stratumPlainPublic`,
    `stratumHeldForCert`.

WarpTune also reads names other firmwares use (`chiptemp1`/`2`,
`maxCurrentA`, `minVoltage`, `maxVoltage`, `coreCurrentFaultA`,
`counterRestarts`, `lastBlockHash`/`Status`/`Time`); WarpAxe does not
send them and does not promise them.

## `PATCH /api/system`

- Takes any subset of the settings keys (`/api/v1/config` shows them).
  A key the settings do not have is ignored. A value of the wrong type
  or outside the board's limits refuses the whole PATCH with 400 and
  `{"error": "…"}`; nothing is stored then.
- **AxeOS's forms** (new in v0.1.57, `warpaxe_jsonval::settings`):
  - `manualFanSpeed` sets `fanspeed`, `temptarget` sets
    `pidTargetTemp`, `ipv6Enabled` sets `ipv6`. The settings key wins
    when a body carries both.
  - A float for an integer setting is rounded (`frequency: 525.0` →
    525, `562.5` → 563).
  - `displayTimeout: -1` (AxeOS: never off) is stored as 0, WarpAxe's
    never off. **`displayTimeout: 0` means never off in WarpAxe**, where
    AxeOS turns the display off at once; WarpAxe has no display-off
    setting (the night mode dims it), and a tool that sends 0 for "off"
    gets "never off". The import of AxeOS's settings maps its 0 to one
    minute.
  - `ipv6` as a string or null (the address, read back from the
    status) is dropped; the switch keeps its value.
  - AxeOS's 0/1 for a switch is taken as false/true.
- Secrets read back as `"***"` keep their stored value when PATCHed
  as `"***"`.
- Not taken (they stay ignored in 1.x; additive later): AxeOS 2.15's
  `pools`/`primaryPoolIndex`/`secondaryPoolIndex` (WarpAxe has the
  `stratum*`/`fallbackStratum*` keys and `/api/v1/pools`), and
  `overheat_mode` (WarpAxe: `POST /api/v1/overheat/reset`).
- A browser on another origin cannot change anything. There is no CORS
  preflight answer, on purpose, and since v0.1.58 every request but GET and
  HEAD that a browser sends from a page on another site (its `Origin`
  header names a host other than the one in `Host`) is refused with 403:
  PATCH, every POST, PUT and DELETE, and the firmware upload, which a
  page could otherwise send with `fetch` and `mode: "no-cors"` without
  any preflight. A request without `Origin` (curl, WarpTune, scripts,
  tools that run on a server) and the miner's own web UI are not
  affected. Reading stays open: GET replies carry
  `Access-Control-Allow-Origin: *` for the swarm page of another miner.
  Not covered: a page that makes its own host name point at the miner
  (DNS rebinding; many routers block it). Side effects: the web UI
  behind an HTTPS reverse proxy cannot save, as its `Origin` names port
  443 while the miner sees port 80, so every write gets 403. Have the
  proxy send as `Host` the host name the browser uses, with the port
  (`<name>:443`; nginx: `proxy_set_header Host $host:443`). Many
  proxies send the miner's own address instead, which does not match.
  Or open the miner directly. Another
  miner's AxeOS swarm page can no longer restart a WarpAxe.
  The miner's API is meant for the local network; it has no login, as
  AxeOS's.
- A safety limit counts as a fix: a 1.x release may refuse a clock or
  core voltage beyond what a board's chips or regulator can stand,
  even when an earlier 1.x took it (the boards without a ceiling of
  their own, the Bitaxe Gamma among them, take AxeOS's range).

## The stored settings

One JSON document in NVS (namespace `warpaxe`, key `config`, at most
4,096 bytes). Rules for every release after 1.0:

- A key's type never changes. A new meaning gets a new key.
- Since v0.1.57 a document that does not read as a whole is read key by
  key (`warpaxe_jsonval::settings::read_lenient`): a key that no longer
  fits goes back to its default and is named in the log, every other
  key is kept. Before, the whole document went back to the defaults,
  Wi-Fi and pool included.
- New keys count against the 4,096 bytes; the release script's checks
  do not cover this, the reviewer does.
- Migrations (`config::migrate`) run after reading and are kept for
  every 1.x release.

## What the review changed (v0.1.57)

| Finding | Change |
|---|---|
| `manualFanSpeed` and `temptarget` shown in the status, ignored in a PATCH (200, nothing done). | Taken as aliases. |
| `frequency: 525.0` refused with 400; AxeOS stores the clock as a float. | Rounded. |
| `displayTimeout: -1` refused with 400. | Taken as never off. |
| `ipv6` a boolean, AxeOS's an address. | `ipv6` is the address (`""` without one), `ipv6Enabled` the switch; a PATCH takes both, an address sent back is dropped and does not hide `ipv6Enabled` in the same body. |
| No promised route for the settings. | `GET /api/v1/config`. |
| `fans[1].mode` ignored `linkFans`: linked fans showed as manual, a fan on its own loop as linked. | 3 linked, 2 own loop, 0 manual, as the fan loop decides. |
| `GET /bootloader` restarted the miner into download mode on any GET (a prefetch, a link preview). | The page shows a button that posts; the handbook's address stays. |
| One stored key of the wrong type reset all settings. | Read key by key. |
| The fallback probe's 4 KB stack had 372 bytes left (v0.1.56). | 8 KB in PSRAM (docs/16). |

Looked at and left as they are, with the reason in the tables above:
`hashRate` as the 10-minute figure, the board profile names, the
"no reading" forms, `power_fault` always present, the reset reasons'
codes, no CORS preflight, f64 difficulties printed with a fraction.
