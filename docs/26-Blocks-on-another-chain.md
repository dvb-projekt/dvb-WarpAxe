# Blocks on another chain

Status: built on branch `claude/v0154-coin-check-fd0dd6` (cut from
`feat/adaptive-ticket-mask` at 8a71728), for v0.1.54: the offline check
and the opt-in explorer lookup. Host tests only. No device test yet.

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
  - No PR exists. PR #1741 (report blocks only after the pool accepts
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
  switching shows. But the find is named as what it is and kept apart
  from the coin's blocks.
- **Use the difficulty, not only the height.** Height cannot tell BCH,
  BSV or eCash from Bitcoin. The difficulty can: BCH is at about 1/270 of
  Bitcoin's.

## Telling the chain from the job

`warpaxe_stratum::coin` reads each job offline, for every job. It needs
no setting and no network access.

1. **Bitcoin or not: the difficulty.**
   - A job at or above `BTC_FLOOR` (10 T) is Bitcoin. Bitcoin passed
     10 T in 2019; BCH, the largest of the others, is at about 0.5 T.
   - mutatrum's quarter rule is an extra test: a job below a quarter of
     the highest difficulty seen on this connection is not Bitcoin.
     The classifier starts over with each connection.
   - The rule only matters for a chain between 10 T and a quarter of
     Bitcoin's. No such chain exists today.
   - A difficulty above `MAX_DIFFICULTY` (1e18, about 7,000 times
     Bitcoin's) is not believed: the job is `unknown` and does not raise
     the highest seen, so one bogus nbits from a pool cannot turn every
     real Bitcoin job after it into "not Bitcoin".
   - A coinbase that pays the miner's own address on a Bitcoin test
     network (`tb1…`, `bcrt1…`, `m…`/`n…`/`2…`) is Bitcoin whatever its
     difficulty (`Marks::test_net`): testnet4, signet and regtest.
2. **The family, for a job that is not Bitcoin: the coinbase.** This
   comes from the outputs `payout.rs` already decodes; `Payout::marks`
   carries it.
   - eCash's miner-fund output (P2SH `d37c4c80…6c60`, consensus-enforced,
     about 32 % of every eCash coinbase in late 2026) means **eCash**.
   - A segwit witness commitment (`OP_RETURN aa21a9ed…`) means a segwit
     chain: **DigiByte, Qbit or a test network** (label `DGB/QBIT`).
   - Neither means the **Bitcoin Cash line: BCH, BSV or eCash** (label
     `BCH/BSV/XEC`).
   - A coinbase that does not parse means only "not Bitcoin" (label `?`).

The witness commitment alone proves nothing, which is why the
difficulty decides. Qbit carries a commitment. A Bitcoin job for an
empty block may lack one.

BCH and BSV cannot be told apart from a job. That needs the explorer
lookup below.

| Chain (6 Dec 2026) | Difficulty | Commitment | Class |
|---|---|---|---|
| BTC | 145 T | yes (usually) | `btc` |
| BCH | 535 G | no | `cash` |
| BSV | 42 G | no | `cash` |
| XEC | 7.5 G | no, miner fund | `xec` |
| Qbit | ~2 G | yes | `segwit` |
| DGB (SHA-256) | far below 1 G | yes | `segwit` |
| FIX (FixedCoin) | ~122 M | depends on the pool | `cash` or `segwit` |
| testnet4 / signet / regtest | low | yes | `btc` when the coinbase pays the miner's test address, else `segwit` |

### FixedCoin (checked 2026-12-06)

FixedCoin is a Bitcoin Core fork (repository `Fixed-Blockchain/fixedcoin`,
v30 of 27 Sep 2026): segwit and taproot active from block 0, bech32
prefix `fix`, P2PKH version byte 1, P2SH version byte 0, 600 s blocks,
ASERT difficulty (one-day half-life since height 52,560), no dev-fund
output in its consensus rules.

Its coinbases do not tell it apart:

- The witness commitment depends on the pool. Blocks 60,302–60,308 read
  from its public explorer: the Mining-Dutch blocks (about half of all,
  per miningboard) pay one P2PKH output and carry no commitment when
  the block has no witness transaction. The ckpool-based pool
  (heliospool) and an unnamed one always carry it.
- Mining-Dutch coinbases carry a merged-mining marker (`fabe6d6d`), which
  Bitcoin pools that merge-mine carry too.
- No fixed output (like eCash's miner fund) and no address form that
  shows in a script.

Its difficulty, about 122 M at height 60,340 (6 Dec 2026; 18 M to 570 M
over the past year), is around a million times below Bitcoin's, so it is
never taken for Bitcoin, but it overlaps DigiByte's range, and its peak
was only about 13 times below eCash's current difficulty. A difficulty
band would break with the next swing.

So the classifier keeps FIX as "fits any class that is not Bitcoin"
(`Family::AnyAlt`). With the coin set to FIX that is right. With
another coin set, a FIX job is "not Bitcoin" (correct) but shows under
the label of the family its coinbase looks like.

## The coin setting

`coinTicker` used to be free text that only set the unit of the
coinbase amounts. It is now a select list: BTC, BCH, BSV, XEC (eCash),
DGB, FIX, and "Other" with a text field.

The stored value stays a plain ticker, so older firmware and AxeOS
tools read it as before. `coin::normalize` maps what was stored before:

- names and old tickers map to the listed coins (`bch`, `BCHN`,
  `Bitcoin Cash` → BCH; `eCash`, `BCHA` → XEC; `DigiByte` → DGB;
  `FixedCoin` → FIX; `XBT` → BTC);
- an empty value becomes BTC;
- anything else is kept, in upper case and cut to 12 characters. This
  is "Other". The API takes 1 to 12 letters or digits for it (the names
  above, up to 24 characters with spaces or dashes, are mapped first).

The mapping runs when the config is read at boot (in RAM; it is stored
with the next save) and on every PATCH, so a saved pool profile's coin
follows when it is used. The web UI shows saved pools under the mapped
ticker.

### The fallback pool's coin

The fallback pool has its own field, `fallbackCoinTicker`, with the same
list plus **"Same as main pool"** in first place (stored empty). The
check, the block records, the amounts' unit and the payout check use
the coin of the pool in use (`Config::pool_coin`, API `coinActive`).

A config from before v0.1.54 has no such field. It reads as empty, so
the fallback follows the main pool. That is the safer of the two
readings:

- Both pools on one coin is the common setup. A default of BTC would
  turn every block of a BCH user's BCH fallback into a "block on another
  chain".
- A block on Bitcoin work is a Bitcoin block whatever is set, so
  following the main pool can never hide a Bitcoin block. At worst a
  BTC main pool with a BCH fallback shows the mismatch notice until
  the fallback's coin is set, which is how the check behaved before the
  field was added.

The API takes an empty value (same as the main pool) or a ticker as for
`coinTicker`.

### What fits

The check compares the coin of the pool in use with the job's class:

| Set | Fits |
|---|---|
| BTC | `btc` only |
| BCH, BSV | `cash` |
| XEC | `cash`, `xec` (the fund could move) |
| DGB | `segwit` |
| FIX | anything that is not Bitcoin (its coinbase depends on the pool) |
| Other | not checked (`unchecked`, grey) |

There are four results: `match`, `mismatch`, `unknown` (no job yet, or a
job that is not Bitcoin but whose family cannot be read while a coin
other than BTC is set) and `unchecked`. Only `mismatch` is a warning.
`unknown` and `unchecked` are grey, never a warning.

## A block on another chain

A find on a job that is not Bitcoin and does not fit the coin set is a
block on another chain (`coin::other_chain`). A ticker typed by hand is
never contradicted. A find on Bitcoin work is a Bitcoin block whatever
the setting.

- **Stored apart.** It is kept under the chain's label, for example
  `BCH/BSV/XEC`, so its height never counts against the coin's. BCH's
  height being above Bitcoin's must not make the next Bitcoin block look
  like a leftover.
  - It is counted in `o` (stored only once there is one), not in `n`.
  - The last block's record carries `other: true`.
  - A downgrade keeps `n` unchanged, and older firmware drops `o` the
    next time it writes a block (it does not know the field; unknown
    fields are not refused, so the records still read). If `n` > 0, the
    older UI shows an other-chain last block as a normal block with the
    label as its coin.
  - A label may stand for several chains (`BCH/BSV/XEC`, `DGB/QBIT`,
    `?`), so an other-chain find is never dropped for its height, only
    for a parent already recorded.
- **Its status** stays `unknown`: `miner::watch_block` does not judge an
  other-chain block, because the pool's tip under the same label may be
  another chain's. Coin blocks are judged only on work of the same coin
  (`coin::block_coin` keys the tip), so BTC work never confirms or
  orphans a BCH block. A find on Bitcoin work is kept under `BTC` even
  when another listed coin is set.
- **Event**: `block_other` (height, chain), in place of `block_found`.
- **Discord**: "⚠️ block on another chain (BCH/BSV/XEC) at height …: the
  pool sent work that is not for the configured coin, so this is not a
  block of that coin". There is no confetti emoji and no network
  difficulty of whatever job is current.
- **API**: `lastBlock.otherChain`, `otherChainBlocksTotal` (stored) and
  `otherChainFound` (RAM, like `blockFound`). `blocksFoundTotal` and
  `blockFound` count only the coin's blocks.
- **Web UI, variant B**: a neutral banner, "Block on another chain",
  with a red "not Bitcoin" chip. A gold ₿ is struck through by a red
  line and wobbles three times.
  - Under `prefers-reduced-motion` it stays still, struck.
  - The page is redrawn with every poll, so the animation runs on from
    its first showing (negative delays) and plays once per block, not
    once per poll.
  - There is no explorer link. The hash is shown, not linked.
  - The chain is named as the job showed it.
  - The dashboard's block count adds "n on other chains".
  - The old height test stays as a fallback for blocks recorded before
    v0.1.54.
- **LCD** (`docs/screenshots/lcd-other-chain.png`):
  - In place of the warp jump, a gold ₿ is drawn with lines (the fonts
    have no ₿). A red strike grows across it in 0.6 s, then it wobbles
    ±0.18 rad, dying out over 1.6 s.
  - Beside it: "OTHER CHAIN", a red "not Bitcoin" chip, "Block <height>
    · <chain>" and "Not counted as a block".
  - The screen is in the display languages. A key closes it, as before.
- **OLED** (`docs/screenshots/oled-other-chain.png`):
  - A 1-bit ₿, 24 × 24 (a ring and the letter as a bitmap). The strike
    grows pixel by pixel, then it wobbles ±2 px.
  - Beside it: "OTHER CHAIN", "BLOCK <height>" and the chain.
  - The 5×7 font has no `!` or `?`, so "COIN ?" is not possible. A chain
    that cannot be read shows as "NOT BITCOIN".
- **Display demo**: `POST /api/v1/display/demo?event=otherblock`.

## While the pool's work does not fit

- **Dashboard**: the Pool card has a line "Set: BTC · pool sends:
  BCH/BSV/XEC". It is amber on a mismatch, grey when the result is
  unknown or unchecked.
- **Hint bar**: on a mismatch an amber bar sits above the cards and
  links to the Pool page.
- **LCD**: the Pool page's last row is "Coin · pool sends" (amber on a
  mismatch). The pool's tag moved beside the worker. Every page shows a
  3-px amber bar along the bottom (`docs/screenshots/lcd-coin-mismatch.png`).
- **OLED**: the pool and block slides show "POOL BCH/BSV/XEC" in their
  second line ("POOL NOT BTC" when the family cannot be read).
- **Events**: `coin_mismatch` (set, seen) when a stretch starts and
  `coin_match` when the work fits again, or the setting moves to Other.
  - They are written at most once per 10 minutes (`MISMATCH_EVENT_S`).
  - A stretch whose start was not written writes no end either.
  - The dashboard follows every job, so the hint shows even when no
    event is written.
  - There is no Discord message for a mismatch.
- **API** (`/api/system/info`): `coinSeen` (`btc`, `cash`, `xec`,
  `segwit`, `other` or empty), `coinSeenLabel` and `coinCheck`, all
  emptied when the pool session ends; `coinActive` (the coin of the pool
  in use) and `fallbackCoinTicker`.

Braiins' Qbit jobs come in short runs among Bitcoin jobs, so the hint
can come and go within a minute. That is what the pool sends, and it is
shown as such.

## Cost

- **Image**: +20.8 KB for the offline check, +36.2 KB for the explorer
  lookup with its audit fixes (below).
- **RAM**: one `Seen` (1 byte) per notify and per job id kept (64), the
  classifier (8 bytes), the mismatch watch (about 24 bytes) and three
  `&'static str` in the stratum state.
- **CPU**: per notify, two byte compares per coinbase output. The
  outputs are already walked for the payout.

## Image size

Measured with the release build and the release checks (CA bundle,
printf and stack realign all pass), `espflash save-image`:

| | Image | Below 0x2F0000 |
|---|---|---|
| 8a71728 (v0.1.53 cut) | 2,987,408 B | 92,784 B |
| this branch (734230b) | 3,008,224 B | 71,968 B |
| difference | +20,816 B | |

Where it went (`tools/image-breakdown.py`):

| Part | Increase |
|---|---|
| Web UI, gzip | +4.3 KB |
| Firmware crate code | +8.8 KB |
| Workspace crates (`coin`, events, alerts) | +4.4 KB |
| Strings, other rodata and the audit fixes | about +3.3 KB |

Most of the firmware code is the two display screens, inlined into
`Ui::lcd` (+3.5 KB) and `Ui::frame` (+1.3 KB). The total is more than the
5–10 KB estimated beforehand. If room gets short, the LCD ₿ could become a
sprite in place of the polylines; that was not tried.

The explorer lookup (617e3d8 against 4dfd279; sections in the image,
as `espflash` pads segments to 64 KB pages, which hides small changes in
the image size):

| | Sections in the image | Image | Below 0x2F0000 |
|---|---|---|---|
| 4dfd279 (offline check) | 3,014,536 B | 3,014,656 B | 65,536 B |
| 617e3d8 (with the lookup) | 3,048,548 B | 3,048,672 B | 31,520 B |
| with the audit fixes | 3,050,780 B | 3,050,896 B | 29,296 B |
| difference to 4dfd279 | +36,244 B | | |

| Part | Increase |
|---|---|
| Firmware crate code: the `lookup` thread with HTTP, Electrum and the planner inlined (11.0 KB), `main` (4.8 KB, the thread's start inlined), `lookup::one` (2.4 KB), the relabel in `watch_block` and config | +19.1 KB |
| Workspace crates (`lookup`: own-URL parser, Electrum and HTTP answers, verdict, planner; events) | +9.3 KB |
| Firmware rodata (web UI gzip, texts, service table) | +4.4 KB |
| Other | about +1.2 KB |

It is far more than the 5–10 KB estimated in the design: the Electrum
client could not reuse the pool's `Link` (its trust slot), the HTTP path
pulls in its own copy of the client generics, and the thread body is
inlined whole. The audit fixes (proof per service, deadlines, heap
guard, the correction message) added 2.2 KB. Room left below the limit:
29.3 KB. If that gets short,
the first things to try are `#[inline(never)]` on the thread body's
parts and one JSON reader for both answer kinds; neither was tried.

## The explorer lookup

What the job cannot tell: BCH against BSV (and against eCash without its
fund output), and DGB against Qbit or a test network. An opt-in lookup
can tell: it asks an explorer whether the job's previous-block hash is a
block on a chain.

**Decision (6 Dec 2026):** the maintainer chose to build it, per new
block while the switch is on, with the services below as the defaults
and an own URL as the override.

- **Rejected: a lookup only for a found block.** Drafted first, because
  it asks far less (one request per rare find rather than about 144 a
  day per miner on BCH) and tells the explorer less. Rejected because
  the maintainer wants the live display: the Pool card names the chain
  the pool sends while the miner works on it, not only after a find.

What was built (`warpaxe_stratum::lookup` for the rules, host-tested;
`firmware/warpaxe/src/lookup.rs` for the network part and the thread):

- **Switch**: `coinLookup` for the main pool and `fallbackCoinLookup`
  for the fallback pool (bool, default off), each in the Pool settings
  under that pool's coin select. The setting of the pool in use counts.
  The hint says what the explorer learns: the IP address, the chain and
  when the miner mines.
- **Own URL**: `coinLookupUrl` / `fallbackCoinLookupUrl` (empty, or up
  to 160 characters), under the switch. It replaces the built-in
  services (below).
- **What is asked**:
  - Never for Bitcoin work (class `btc`): Bitcoin is told offline.
  - For a `cash` job, or one that is only "not Bitcoin": BCH, BSV and
    eCash, the coin set first. For an `ecash` job: eCash only.
  - For a `segwit` job (DGB, Qbit, FIX, a test network): nothing, as no
    public service is known; only with an own URL. With DGB, FIX or
    "Other" set, cash work is still looked up on BCH, BSV and eCash (no
    service is known for those coins themselves).
  - With an own URL only the coin set is asked (the URL is that coin's
    node), and nothing when the coin set is BTC or "Other" (a hand-typed
    ticker is never checked).
  - The first chain that has the block names it; the rest are not
    asked.
- **When** (`lookup::Planner`):
  - Once per new previous-block hash of work that is looked up, while
    the switch is on; the verdicts of the last 8 are kept, so a pool
    switching back and forth is not asked about again.
  - For a block found on such work whose previous block has no clear
    verdict yet (none, or "not checkable"), even in a backoff.
  - From one background thread (`lookup`, 10 KB stack in PSRAM), one
    lookup at a time, never on the stratum or mining threads. None
    while an update checks, downloads or writes, while the self-test
    runs, or while less than 60 KB of internal heap is free or its
    largest piece is under 20 KB (the pool's own TLS must not run
    short); the lookup waits until it is over. An update that starts
    during a lookup is not waited for.
  - One service gets 10 s to connect, 10 s per read and 20 s in all.
  - A miss on a block first seen less than 60 s before is asked once
    more after 30 s, because explorers lag a little behind the network.
    Until then the miss is not a verdict: the Pool card keeps "asking
    the explorer…", and a block found in that window waits for the
    retry. A retry without a clear answer keeps the miss.
  - After a "not checkable" lookup the next one waits 60 s, doubling
    with each one in a row up to 30 minutes; a clear answer ends the
    backoff. A dead explorer is asked at most twice an hour.
  - A change of the coin, the switch or the URL in effect (also by
    moving to the other pool, when its settings differ) forgets every
    verdict.
- **Answer** (`Verdict`):
  - Found: the chain is named for sure ("BCH", "BSV").
  - Every chain asked says it does not know the block (after the
    retry): "not found". With the coin set among the chains asked, the
    work is not the coin's ("not BCH"); with a coin set that was not
    asked (BTC, DGB, FIX, Other), work on none of BCH, BSV and eCash is
    "on none of BCH, BSV, eCash".
  - An unreachable service, an error, a timeout, any other status or a
    body that does not match is "not checkable" for that service, and
    the next one is asked. "Not checkable" overall is grey, never a
    warning, and changes nothing.
  - **A service must prove itself** (`lookup::Proven`): its "not found"
    counts only once it has answered "found" at least once since the
    settings last changed; before that it is "not checkable". A
    mistyped own URL, a node of another coin or an API path that moved
    answers "not found" to everything, and must not turn the coin's own
    blocks into another chain's. Most work is on the coin set, so a
    working service proves itself with its first lookups.
  - An HTTP answer is found when the status is 2xx and the body holds
    an 80-byte header (160 hex characters) whose double SHA-256 is the
    hash, Chronik's protobuf (`0a 50` and that header), or the hash as
    a quoted JSON string (`"…"`, any case). An HTML page counts only
    with the header, as a page may echo the hash it was asked about.
    404 is "not found", and 400 too for WhatsOnChain. Bodies are read up
    to 4 KB.
  - An Electrum answer is found when `blockchain.header.get` returns a
    header whose double SHA-256 is the hash, and "not found" on its
    "not found" error. A server without that method is asked
    `blockchain.block.header` with the height from the coinbase (BIP34),
    and the hash compared: another block at that height is "not found".
- **Effect**:
  - The verdict replaces the family label: "Set: BCH · pool sends: BSV"
    (match or mismatch as for any coin). "Not found" with the coin set
    among the chains asked is a mismatch: "pool sends: not BCH" on the
    Pool card and the LCD, "POOL NOT BCH" on the OLED.
  - A found block takes the chain named as its coin: a block on BSV
    work with BCH set is kept as another chain's block under `BSV`, and
    one the lookup finds on the coin set is a coin block after all.
    "Not found" keeps it on another chain under the family label;
    "not checkable" keeps the offline verdict.
  - A block found before its lookup has a clear answer is recorded with
    the offline verdict first. When the answer comes and says
    otherwise, a mining thread moves it (counters `n` / `o`, the last
    block, its status) and writes the event `block_lookup_other`
    ("block {h}: the explorer lookup puts it on another chain
    ({chain}), counted separately") or `block_lookup_coin` ("… finds it
    on {chain}, counted with your blocks"), with a Discord message that
    starts "correction:" (not a second "BLOCK FOUND").
    - Only the last block stored can be moved; an earlier one keeps its
      label (a log line says so). Up to 4 blocks wait, each for at most
      an hour; "not checkable" ends the wait with the offline label.
  - It never holds back, changes or drops a share.
- **API** (`/api/system/info`): the four settings (also written with
  `PATCH /api/system`; an own URL that is none of the forms below is
  refused with the reason), `coinLookupState` (`""` when nothing is
  looked up, `pending`, `named`, `notfound`, `elsewhere`, `unclear`;
  `unclear` also while a backoff holds the lookups) and `coinLookupBy`
  (the service that answered, `own URL`, or empty). Both are emptied
  when the pool session ends.
- **Logs**: `lookup: <hash> is on BCH (bch.imaginary.cash)`, one line per
  service that gave no clear answer, and the backoff.

### Recommended services (checked live on 2026-12-06)

No single service covers the three chains well:

- **Blockchair** still lists BSV in its docs, but `/bitcoin-sv/stats`
  answered 404. Without a key it allows 1440 requests a day and 30 a
  minute per IP, asks constant users for a key, and blocked our test
  address (status 430) after about four requests. Not recommended.
- Trezor's Blockbook (BCH), the Bitcoin Unlimited explorer and
  fullstack.cash answer non-browser clients with a Cloudflare challenge
  or an HTML page. Not usable.

| Chain | Primary | Fallback |
|---|---|---|
| BCH | Fulcrum servers (Electrum-Cash protocol, TLS on 50002), a list of at least three volunteer servers, rotated | Bitcore (BitPay): `GET https://api.bitcore.io/api/BCH/mainnet/block/{hash}` |
| BSV | WhatsOnChain (BSV Association): `GET https://api.whatsonchain.com/v1/bsv/main/block/{hash}/header` | Bitails: `GET https://api.bitails.io/block/{hash}/header` |
| XEC | Chronik (in the Bitcoin ABC node): `GET https://chronik.e.cash/block-header/{hash}` | the ABC node's Electrum server, `electrum.bitcoinabc.org:50002`, or another Chronik instance |
| DGB, Qbit, FIX | none known; own URL only | – |

Why:

- **BCH, Fulcrum.** No key, no documented cap, several independent
  operators, and the smallest answer: after `server.version`,
  `blockchain.header.get ["<hash>"]` returns about 230 B (`height`,
  `hex`) or the error "Block not found". It is line-delimited JSON-RPC
  over TLS, the same framing as Stratum V1, so the firmware already has
  most of the client. The servers are run by volunteers with no stated
  privacy policy, hence several and rotation. Bitcore is the REST
  fallback (about 600 B JSON, 404 with 15 B when unknown; no documented
  limit). Blockchain.com's haskoin-store
  (`api.blockchain.info/haskoin-store/bch/block/{hash}?notx=true`) is a
  second REST option.
- **BSV, WhatsOnChain.** No key up to 3 requests a second; about 630 B
  JSON with a `hash` field. An unknown hash answers 400 with an empty
  body (not 404). Its privacy page says it collects IP addresses and
  browser details. Bitails as fallback: no key up to 1000 requests a
  day; about 320 B, the raw header without a hash field, so the
  firmware checks the header's double SHA-256; 404 when unknown.
- **eCash, Chronik.** Run by the eCash node itself; the header route
  answers 82 B of protobuf (`0a 50` and the 80-byte header), 404 with
  88 B when unknown. The smallest of all. No key; limits and privacy
  are not documented. The ABC Electrum server answers
  `blockchain.header.get` like Fulcrum.

**Roots.** Every service above chains to a root in the pinned bundle
(cacert 2026-10-20): ISRG Root X1 or X2 (Let's Encrypt, also behind
Cloudflare), GTS Root R4 (Bitcore, Bitails) or DigiCert Global Root G2
(Blockchain.com). Let's Encrypt now issues from its "Gen Y"
intermediates, whose roots (ISRG Root YR/YE) are not in the bundle;
the servers still send a cross-signature up to X1/X2, so verification
works today. When Mozilla adds the Y roots, the next bundle update
should take them in. The ECDSA chains need P-384 in mbedTLS, which the
release build has (`CONFIG_MBEDTLS_ECP_DP_SECP384R1_ENABLED=y`).

**Rate limits.** One lookup per new block is about 144 a day per miner
on BCH, BSV or eCash, far below every limit for one miner. A fleet
behind one address multiplies that: 10 miners on BSV reach Bitails'
1000 a day, but it is only the fallback; WhatsOnChain allows 3 a second.
The backoff keeps a refusing service from being hammered. Bitcoin work
is never looked up, so a BTC miner whose pool only sends Bitcoin asks
nothing.

**Own URL (override).** One field, two forms:

1. `electrums://host:port` (or `electrum://` without TLS, meant for a
   node on the LAN; a public host is not refused, but the request then
   travels unencrypted): a Fulcrum, ElectrumX or ABC node. `server.version` with `["1.4","1.6"]`,
   then `blockchain.header.get(hash)`. A server that does not know the
   method is asked `blockchain.block.header(height)` with the height
   from the coinbase (BIP34), and the hash compared. The port defaults
   to 50002 (TLS) or 50001; an IPv6 address goes in brackets.
   - With TLS the certificate is checked against the pinned bundle, so
     a home Fulcrum on its default self-signed certificate is always
     "not checkable"; use `electrum://` on the LAN or a certificate
     from a public authority.
   - The TLS path resolves names to IPv4 only (esp-tls), so a host
     with only an AAAA record is not reached; the plain path uses the
     firmware's dialer with IPv6.
2. An `https://` template with `{hash}` (`http://` for a node on the
   LAN). Read as above; 400 is "not checkable" here, as only
   WhatsOnChain uses it for "not found".

A set URL replaces the built-in services, and nothing else is asked.
It is checked against the coin set for that pool only. The diagnostics
file shows it without its query (which may hold a key).

- **Cost**:
  - One TLS session per lookup with the pinned CA bundle: HTTPS through
    the firmware's HTTP client (as the update check), Electrum through
    its own `EspTls` (not the pool's `Link`, whose trust slot it must
    not touch). During the handshake that is about 40–45 KB of internal
    RAM, as for an update check, once per new block while the switch is
    on. On boards with little free internal heap this needs a device
    check (see Open points).
  - The answer is read and dropped, at most 4 KB.
  - The thread's stack is 10 KB of PSRAM.
  - Image: see "Image size".
- **Privacy** (why it is off by default): the explorer learns the
  miner's IP address, that it mines (or is sent work of) that chain, and
  when. One request per block is a clear pattern; BCH's lookups go to
  one of three volunteer servers in turn, so no single one sees all of
  them. A home-run Fulcrum server, set as the own URL, avoids this.

## Open points

- **FIX under another coin's label**: with the coin set to BTC, a block
  on FixedCoin work shows as `BCH/BSV/XEC` (no commitment) or
  `DGB/QBIT` (with one); see "FixedCoin" above. It is still a block on
  another chain, never a Bitcoin block.
- **Test networks** on a pool account (the worker name is not an
  address, so the coinbase does not show a test address): testnet4 or
  regtest work is then "not Bitcoin", and a block shows as a block on
  another chain (`DGB/QBIT`). Set "Other: TBTC" for such a setup.
- **Translations**: the strings in ES, FR, IT, PT, JA and ZH (web UI) and
  ES, FR, IT, PT (display) were written without a native-speaker
  review, which `tools/i18n-apply.py` asks for.
- **Image room**: 29.3 KB left below 0x2F0000 after the lookup (see
  "Image size").
- **Read of the scope** (to confirm): "never for BTC" was built as
  "never for Bitcoin work". With the coin set to BTC and the switch on,
  cash work is still looked up on BCH, BSV and eCash, so the Pool card
  can name the chain the pool sends instead of `BCH/BSV/XEC`. With an
  own URL and BTC set nothing is asked. Lookups for a found block run
  only while the switch is on.
- **Pool profiles** (`/api/v1/pools`) carry the coin but not the lookup
  settings: picking a profile keeps the switch and URL as they are. A
  profile of another coin with an own URL of the old coin's node set
  would then ask that node; as that node never finds the new coin's
  blocks, it never proves itself and the lookup stays "not checkable"
  until the URL is changed by hand. Storing both in the profile is a
  possible follow-up.
- **Device test** by WarpAxe #2:
  - the display demo `otherblock` on an LCD and an OLED board;
  - the dashboard against a pool that sends another chain's work (for
    example a local ckpool on testnet4 with the coin set to BTC: with a
    `tb1…` worker it must read `btc`, with a plain account name
    `segwit`);
  - a downgrade to v0.1.53 with a stored other-chain block;
  - the explorer lookup with the switch on, against a pool sending BCH,
    BSV or eCash work (Pool card, LCD/OLED, a relabel after a find via
    a test pool), and with an own `electrums://` Fulcrum;
  - **RAM check** on the boards with the least free internal heap (the
    TLS handshake takes about 40–45 KB of internal RAM per lookup, once
    per new block): minimum free internal heap and largest free block
    over an hour with the switch on, compared with it off; also during
    an update check, which the lookup waits for but a pool reconnect
    does not.
- **Manual and README**: the coin select, the banner and the new API
  fields still need to go into the manual at the cut.
