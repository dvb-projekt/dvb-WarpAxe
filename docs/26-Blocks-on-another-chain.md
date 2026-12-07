# Blocks on another chain

Status: built on branch `claude/v0154-coin-check-fd0dd6` (cut from
`feat/adaptive-ticket-mask` at 8a71728), for v0.1.54: **Bitcoin only**
(decision of 6 Dec 2026, below). Host tests, and the device tests of 6 Dec
(below, under Open points).

## The problem

WarpAxe calls a nonce a block when its header hash meets the target in
the job's own `nbits` (`warpaxe_stratum::block::meets_target`). That is
exact, but Stratum says nothing about which chain a job belongs to. A
pool can hand out work of another SHA-256 chain on a Bitcoin connection.
Such a job has a far lower difficulty. A share that meets it is a block
on that chain, but the miner showed the banner, the confetti, the event,
the Discord message and the display's warp jump as for a Bitcoin block.
Owners posted these "blocks" on X. The topic came up in the OSMU
#bitaxe channel on 4–6 December 2026 and in ESP-Miner#1688.

The web UI's only guard was a height test: a block below height 900,000
with the coin set to BTC was marked "probably another coin". This does
not catch BCH, BSV or eCash, whose heights are within about 1,600
blocks of Bitcoin's (6 Dec 2026: BTC 979,012, BCH 980,524, BSV 978,660,
XEC 978,752).

## What the others do (checked 2026-12-06)

- **ESP-Miner** ([#1688](https://github.com/bitaxeorg/ESP-Miner/issues/1688),
  open). On 4 Dec skot captured 21 Qbit mainnet jobs on
  `stratum.braiins.com:3443`, with Bitcoin jobs before and after on the
  same connection. The Qbit jobs had nbits around `0x19021f73`, about 2 G,
  against about 145 T for Bitcoin. They carried a segwit witness
  commitment and a ckpool tag, and Braiins accepted 36 shares on them.
  - mutatrum proposed a rule: a job more than 75 % below the highest
    difficulty seen on the connection breaks Bitcoin's retarget limit,
    so it gets no block notification. 1837Wine asked for that to be an
    option, so the miner stays honest about what the pool sends.
  - [PR #2160](https://github.com/bitaxeorg/ESP-Miner/pull/2160)
    "Bitcoin only" (opened 6 Dec, open) adds an opt-in setting. A job
    counts as Bitcoin when its difficulty is at least 10 T (our floor
    too) and the previous block hash meets a quarter of it, a check
    that needs no history and catches a pool that fakes a Bitcoin
    nbits. A share on any other job is withheld: it is not submitted
    and gives no block notice. Testnet work is withheld too when the
    setting is on. On Discord skot asked for "a VERY CLEAR warning" and
    floated withholding; johnny9 asked for testnet detection.
  - PR #1741 (report blocks only after the pool accepts
    them) was closed; it would not have helped, since Braiins accepts
    such shares. PR #2002 compares the hash against the target exactly
    but has no chain check. In #1540 mutatrum notes that Stratum carries
    no information on the chain.
- **nerd-os-rs** ([PR #143](https://github.com/shufps/nerd-os-rs/pull/143),
  merged 5 Dec 2026). This is the only shipped fix.
  - `pool/chain_guard.rs` keeps the BIP34 heights of the last 32 jobs per
    pool. A job more than 3 blocks below or 6 above their median counts
    as foreign.
  - A share on a foreign job is logged but not counted as a block. It
    still counts for best difficulty.
  - There is a warm-up of 8 jobs, and the window starts over on every
    reconnect, so a foreign job right after connecting still gets through.
  - It does not catch BCH, BSV or eCash on the height alone if the pool
    sends them for long stretches.
  - [PR #147](https://github.com/shufps/nerd-os-rs/pull/147) moves the
    work to the other pool in dual-pool mode while one pool's job is
    foreign. The PR names Qbit and BCH from Braiins' hashrate market as
    the cause, seen "every one to two months".
- **NerdQAxePlus**: no chain check. It is in a feature freeze; nerd-os-rs
  is its successor.
- **ForgeOS**: no public issue or PR found. The source was not read.
- **Mujina**: nbits is only a header field. There is no block
  notification and no chain detection.
- **Braiins**: its FAQ says it mines Bitcoin only. The likely route is
  its hashrate market (Braiins Hashpower), which points bought hashrate
  at the buyer's pool. Braiins does not document this.

What we do differently (decided on 6 Dec):

- **Label, never suppress.** The share still goes to the pool and the
  find stays visible, as Hexfox and johnny9 asked, so a pool's chain
  switching shows. But the find is called "not Bitcoin" and kept apart
  from the Bitcoin blocks.
- **Use the difficulty, not only the height.** Height cannot tell BCH,
  BSV or eCash from Bitcoin. The difficulty can: BCH is at about 1/270 of
  Bitcoin's.
- **No withholding.** Oliver decided on 6 Dec, after PR #2160, that
  v0.1.54 only labels. The share still goes to the pool; a switch that
  withholds shares on non-Bitcoin work is not built. The prevhash check
  of #2160 is only worth having together with such a switch.
- **Bitcoin only, no chain named.** The check runs only while the coin
  of the pool in use is BTC. It says "Bitcoin" or "not Bitcoin", never
  which other chain the work is for.

## Decision of 6 Dec 2026: Bitcoin only (variant A)

The branch first had more: a coin select list (BTC, BCH, BSV, XEC, DGB,
FIX, Other) with a mapping of old tickers onto it, rules per chain family
(the Bitcoin Cash line, eCash's miner fund, segwit chains, FixedCoin)
and an opt-in explorer lookup that asked an internet service per new
block of non-Bitcoin work to name the chain ("Pool sends: BCH").

Oliver decided against all of that (via WarpAxe #2, 6 Dec):

- **Bitcoin only.** WarpAxe is a Bitcoin miner. With any other ticker
  the firmware behaves as v0.1.53: the ticker is the unit of the amounts
  and nothing is checked.
- **No internet lookup.** The explorer lookup was built (commits
  c32449d to 43e4d9e) and removed again in d46172d. It needed one TLS
  session per lookup (about 40–45 KB of internal RAM), told explorers
  the miner's IP and what it mines, and cost about 36 KB of image.
- **No chain named.** What the job alone tells about the family (BCH,
  BSV and eCash look alike, Qbit and DigiByte look alike, FixedCoin
  looks like either) was never enough to name a chain, so it is not
  shown at all.

## Telling Bitcoin from the job

`warpaxe_stratum::coin` reads each job offline, for every job, by its
network difficulty (from nbits). It needs no network access.

- A job at or above `BTC_FLOOR` (10 T) is Bitcoin. Bitcoin passed 10 T in
  2019; BCH, the largest of the others, is at about 0.5 T.
- mutatrum's quarter rule is an extra test: a job below a quarter of the
  highest difficulty seen on this connection (among jobs of 10 T and
  more) is `unknown`, not "not Bitcoin". The classifier starts over with
  each connection. No chain between 10 T and a quarter of Bitcoin's
  exists today, and the first job of a connection has no rise check
  (below): one bogus first nbits would otherwise have made every real
  Bitcoin job after it "not Bitcoin" until the next reconnect (audit of
  7 Dec). So no job of 10 T or more is ever called another chain's.
- Bitcoin's difficulty rises by at most four times per retarget. A job
  more than four times above the highest seen is `unknown` and changes
  nothing; only a second such job in a row is believed and sets the new
  level. One bad nbits from a pool or proxy therefore cannot turn every
  Bitcoin job after it into "not Bitcoin".
- A difficulty above `MAX_DIFFICULTY` (1e18, about 7,000 times
  Bitcoin's) is not believed: the job is `unknown` and does not raise the
  highest seen, so one bogus nbits from a pool cannot turn every real
  Bitcoin job after it into "not Bitcoin".
- A coinbase that pays the miner's own address on a Bitcoin test network
  (`tb1…`, `bcrt1…`, `m…`/`n…`/`2…`) is Bitcoin whatever its difficulty
  (`Payout::test_net`): testnet4, signet and regtest.
- **Job memory.** Each job id the miner takes is kept with its class and
  its nbits (64 per session). A block is judged by the class of its own
  job, not of whatever job is current. A job not on record (an earlier
  session's, or an id the new session reuses with other nbits) goes by
  its difficulty alone (`coin::by_difficulty`).

The coinbase's segwit witness commitment is not used. It cannot tell
Bitcoin from another chain: Qbit carries one, and a Bitcoin job for an
empty block may lack one. The difficulty decides.

| Chain (6 Dec 2026) | Difficulty | Class |
|---|---|---|
| BTC | 145 T | `btc` |
| BCH | 535 G | `notbtc` |
| BSV | 42 G | `notbtc` |
| XEC | 7.5 G | `notbtc` |
| Qbit | ~2 G | `notbtc` |
| DGB (SHA-256), FIX | far below 1 G | `notbtc` |
| testnet4 / signet / regtest | low | `btc` when the coinbase pays the miner's test address, else `notbtc` |

## The coin setting

`coinTicker` stays free text, as before v0.1.54: 1 to 8 letters or
digits, stored in upper case, empty read as BTC. It is the unit of the
coinbase amounts. The check runs only while the coin of the pool in use
is BTC (`coin::checks`: trimmed, any case; empty counts as BTC). Any
other ticker behaves exactly as in v0.1.53: no check, no hint, a block
is a block under that ticker.

### The fallback pool's coin

The fallback pool has its own field, `fallbackCoinTicker`, with the same
rules. The check, the block records, the amounts' unit and the payout
check use the coin of the pool in use (`Config::pool_coin`, API
`coinActive`).

A config from before v0.1.54 has no such field (no firmware before
v0.1.54 stored one), so it reads as **BTC**, the default. Why BTC and
not "as the main pool":

- WarpAxe is for Bitcoin. A BTC user's fallback is checked from the
  first start, without a setting to touch.
- A BCH user with a BCH fallback sees, while on the fallback, the hint
  "Pool sends no Bitcoin work" and a block there as "not Bitcoin", until
  the fallback's coin is set. Both are true, nothing is hidden, and a
  block is still recorded. The amounts show without a unit (a CashAddr
  worker with BTC set), and the payout check (docs/23) stays out while
  on the fallback, because a BCH address does not count on BTC.

## A block that is not Bitcoin

A find on a job that is not Bitcoin while BTC is set (`coin::other_chain`)
is a block on another chain.

- **Stored apart.** It is counted in `o` (in the count record, written
  only once there is one), not in `n`, and kept in a record of its own
  (NVS `blockother`: height, time, hash, parent). The last Bitcoin
  block's record (`h`, `t`, `coin`, hash, status) stays as it is, so a
  Qbit find after a real Bitcoin block never hides that block or stops
  its status from being judged.
  - Its coin key is `not BTC` (`coin::NOT_BTC`), never a ticker.
  - "not BTC" stands for any chain, so such a find is never dropped for
    its height, only for a parent already seen: the last few in RAM, and
    the stored record's after a reboot.
  - A downgrade keeps `n` and the last Bitcoin block unchanged; older
    firmware does not read `blockother` and drops `o` the next time it
    writes a block (unknown fields are not refused, so the records
    still read). It never shows a block that is not Bitcoin.
- **Its status** is not judged: the pool's tip says nothing about
  another chain. A Bitcoin block is judged only on work classed
  Bitcoin (`coin::block_coin` keys the tip; work that is not Bitcoin or
  cannot be told is skipped), so such work never confirms or orphans a
  Bitcoin block.
- **Event**: `block_other` (height, the job's network difficulty), in
  place of `block_found`: "block … found on work that is not Bitcoin
  (network difficulty 2.10G), counted separately".
- **Discord**: "⚠️ block on another chain at height …, difficulty …
  (network …): the pool sent work that is not Bitcoin, so this is not a
  Bitcoin block". The network difficulty is the job's own, not the
  current job's. No confetti emoji.
- **API**: `lastOtherBlock` (`height`, `time`, `hash`; null until the
  first), `otherChainBlocksTotal` (stored) and `otherChainFound` (RAM,
  like `blockFound`). `lastBlock` stays the last Bitcoin block. `blocksFoundTotal` and
  `blockFound` count only the Bitcoin blocks (with another ticker set:
  every block, as before).
- **Web UI, variant B**: a neutral banner, "Block on another chain",
  with a red "not Bitcoin" chip, the height and the time, above the
  Bitcoin block's banner and dismissed on its own. A gold ₿ is
  struck through by a red line and wobbles three times.
  - Under `prefers-reduced-motion` it stays still, struck.
  - The page is redrawn with every poll, so the animation runs on from
    its first showing (negative delays) and plays once per block, not
    once per poll.
  - There is no explorer link. The hash is shown, not linked.
  - The dashboard's block count adds "n on other chains".
  - The old height test stays for blocks recorded before v0.1.54.
- **LCD** (`docs/screenshots/lcd-other-chain.png`):
  - In place of the warp jump, a gold ₿ is drawn with lines (the fonts
    have no ₿). A red strike grows across it in 0.6 s, then it wobbles
    ±0.18 rad, dying out over 1.6 s.
  - Beside it: "OTHER CHAIN", a red "not Bitcoin" chip, "Block <height>"
    and "Not counted as a block".
  - The screen is in the display languages. A key closes it, as before.
- **OLED** (`docs/screenshots/oled-other-chain.png`):
  - A 1-bit ₿, 24 × 24 (a ring and the letter as a bitmap). The strike
    grows pixel by pixel, then it wobbles ±2 px.
  - Beside it: "OTHER CHAIN", "BLOCK <height>" and "NOT BITCOIN".
- **Display demo**: `POST /api/v1/display/demo?event=otherblock`.

## While the pool's work is not Bitcoin

- **Dashboard**: an amber hint above the cards, "Pool sends no Bitcoin
  work", with the job's network difficulty; it links to the Pool page.
- **LCD**: the Pool page's last row reads "Pool sends: no Bitcoin work"
  in amber, in place of the pool's scriptsig. Every page shows a 3-px
  amber bar along the bottom (`docs/screenshots/lcd-coin-mismatch.png`).
- **OLED**: the pool and block slides show "POOL NOT BTC" in their
  second line.
- **Events**: `coin_mismatch` (the job's network difficulty) when a
  stretch starts and `coin_match` when the work is Bitcoin again.
  - They are written at most once per 10 minutes (`MISMATCH_EVENT_S`).
  - A stretch whose start was not written writes no end either.
  - A switch to a pool whose coin is not BTC ends the stretch in the
    log only; the pool switch's own event says what happened.
  - The dashboard follows every job, so the hint shows even when no
    event is written.
  - There is no Discord message for it.
- **API** (`/api/system/info`): `coinSeen` (`btc`, `notbtc` or empty)
  and `coinCheck` (`match`, `mismatch`, `unknown`, `unchecked`), both
  emptied when the pool session ends; `coinActive` (the coin of the
  pool in use) and `fallbackCoinTicker`.

Braiins' Qbit jobs come in short runs among Bitcoin jobs, so the hint
can come and go within a minute. That is what the pool sends, and it is
shown as such.

## Cost

- **Image**: +21.2 KB (below).
- **RAM**: one `Seen` (1 byte) per notify and, with its nbits, per job
  id kept (64), the classifier (8 bytes), the mismatch watch (about
  24 bytes) and two `&'static str` in the stratum state.
- **CPU**: one comparison per notify.

## Image size

Measured with the release build and the release checks (CA bundle,
printf and stack realign all pass), `espflash save-image`:

| | Image | Below 0x2F0000 |
|---|---|---|
| 8a71728 (v0.1.53 cut) | 2,987,408 B | 92,784 B |
| 734230b (first offline version) | 3,008,224 B | 71,968 B |
| cccf507 (Bitcoin only) | 3,006,032 B | 74,160 B |
| cbb2ff1 (with the audit fixes) | 3,008,624 B | 71,568 B |
| difference to 8a71728 | +21,216 B | |

Against 4dfd279, the offline version with the coin list and families
before the lookup, cccf507 was 8.6 KB smaller in the sections
(`tools/image-breakdown.py`: 3,014,536 → 3,005,912 B): most of it the
workspace crates' code (−3.1 KB) and Rust's Unicode case tables
(−2.2 KB), which the ticker mapping's `to_uppercase` pulled in. The
audit fixes (a record of its own for a block that is not Bitcoin, its
own banner, the rise rule) added 2.6 KB back (3,008,496 B in the
sections). Most of what remains is the two display screens and the web
UI's banner.

## Open points

- **Test networks** on a pool account (the worker name is not an
  address, so the coinbase does not show a test address): with BTC set,
  testnet4 or regtest work is "not Bitcoin". Set the ticker to `TBTC`
  (or anything other than BTC) for such a setup.
- **A job not on record** (a find for an earlier session's job) goes by
  its difficulty alone, without the test-network mark: on a test network
  such a find is "not Bitcoin".
- **A find right after a pool switch** is judged against the coin of
  the pool in use when it is found, not when its job came. With two
  pools on different tickers, a late find on the old pool's job can land
  under the new pool's coin. A window of a second or so.
- **Translations**: the strings in ES, FR, IT, PT, JA and ZH (web UI) and
  ES, FR, IT, PT (display) were written without a native-speaker
  review, which `tools/i18n-apply.py` asks for.
- **Device tests, 6 Dec 2026** (ba9ec71, on a T-Display-S3 devkit and a
  Bitaxe Gamma):
  - The display demo `otherblock` runs on the LCD (English) and the OLED
    (German): the strike grows, then the ₿ wobbles.
  - A Stratum V1 stub sent jobs at network difficulty 0.001 with the
    coin set to BTC. With a plain account name the work read `notbtc` /
    `mismatch`; the dashboard showed the hint and the banner, the LCD
    its amber bar; the events `coin_mismatch` and `block_other` were
    written; finds went to `lastOtherBlock`, the Bitcoin count stayed 0.
  - The same stub at difficulty 1000, its coinbase paying the worker's
    own `tb1…` address, read `btc` / `match`. WarpPool over SV2 read
    `btc` / `match`.
  - A downgrade to v0.1.53 with the stored record: it boots without a
    core dump, `lastBlock` stays empty and the dashboard shows nothing
    of it.
  - Not tested on a device: a fallback pool with another ticker (host
    tests only).
  - Found: below difficulty 1 the event and the hint print the network
    difficulty as "0" (SI formatting). Only regtest-like work gets
    there; testnet4's minimum is 1. Cosmetic, left as is.
- **Manual and README**: the fallback pool's coin, the banner and the new
  API fields still need to go into the manual at the cut.
