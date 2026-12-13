# IPv6 for pool connections

Until v0.1.45 WarpAxe mined over IPv4 only: lwIP was built with IPv6, but
the station never asked the router for an IPv6 address, and the pool
connection took the first address `getaddrinfo` returned. With
`AF_UNSPEC`, lwIP returns only the A records of a name that has both.

The trigger was ESP-Miner PR #2105 ("Prefer IPv6 for mining with IPv4
fallback", Vortex Radar), which we tested on our native dual-stack
line on 2026-11-17 and commented on
(bitaxeorg/ESP-Miner#2105, issuecomment-6943665366). What we learned
there went into this design: the PR tries each address one after the
other with a 5 s connect timeout each, asks for AAAA even on IPv4-only
networks, does not accept `[addr]` literals, and counts a dropped long
session as a failed attempt. (WarpAxe's own fallback rule does not have
that last bug: a session that ran a minute and brought work resets the
counter, `stratum.rs`.)

Decision (2026-11-17): IPv6 in v0.1.46, with a switch in the web
UI, on by default.

## The rule

1. **SLAAC on association.** With the `ipv6` setting on (default), the
   station creates its link-local address as soon as it is associated,
   before DHCP (`net/wifi.rs` `start_ip6`; `CONFIG_LWIP_IPV6_AUTOCONFIG`).
   The router's advertisement adds the global and unique-local
   addresses: on a FRITZ!Box about 3 s after the link-local address
   (logged at 2 s granularity), about 2 s after the IPv4 address. Retried while the netif is not up yet;
   also started when the switch is turned on later, without a restart.
2. **IPv4 first, AAAA only when it can help.** For a pool name, the A
   records are looked up first. AAAA is asked for only when the setting is
   on and the station holds a global or unique-local address. A name whose
   AAAA lookup is empty or takes longer than 2 s is not asked again for 30
   minutes, so a resolver that drops AAAA queries costs one wait, not one
   per reconnect. A station with only a unique-local address (a router
   without IPv6 upstream) tries IPv6 for unique-local pools only.
3. **Happy Eyeballs (RFC 8305).** IPv6 and IPv4 addresses alternate,
   IPv6 first. The next address starts 250 ms after the previous one, or
   at once when the previous one was refused; the first connection that
   completes wins, the others are closed (`net/dial.rs`, timing in
   `warpaxe_stratum::dial::Race`, host-tested). A route that drops packets
   silently costs a quarter second, not a connect timeout per address.
   lwIP keeps one address per name (`CONFIG_LWIP_DNS_MAX_HOST_IP=1`), so
   in practice it is one IPv6 against one IPv4 address.
4. **The first connection waits briefly for the prefix.** Right after
   joining, the first pool connection follows the IPv4 address within a
   fraction of a second, while the prefix is still on its way (3 to 7 s
   after SLAAC starts on a FRITZ!Box). Connections within the first 10 s
   of SLAAC wait for a global or unique-local address; later ones never
   wait. On an IPv4-only network this costs up to 10 s once per
   association. Until v0.1.49 the window was 4 s, and a prefix that took
   7 s sent the first connection over IPv4 (the .41, 2026-11-24). The
   first race on a fresh address also gives IPv6 a 1 s head start instead
   of 250 ms: the first IPv6 packets answer late.
5. **TLS.** esp-tls resolves names itself with `AF_UNSPEC` (A records
   only), so WarpAxe picks the address and hands esp-tls the literal, with
   the pool's name as `common_name`: it still goes out as SNI and the
   certificate is still checked against it. With one address (every
   IPv4-only network, every literal) no extra connection is made; with
   several, the race decides and its connection is closed again before
   esp-tls opens its own (one extra TCP handshake, no data). Key pinning
   (docs/14) never used the host name and is unchanged.
6. **Literals.** A pool address may be an IPv6 literal, with or without
   brackets (`[2001:db8::1]` or `2001:db8::1`). It is used as typed, also
   with the switch off. Displays and logs write IPv6 literals in brackets
   so the port stays readable.
7. **The web UI stays local.** The web UI and the API have no login. With
   IPv4 the router's NAT keeps the internet out; a global IPv6 address has
   no NAT in front, only the router's firewall (most block incoming IPv6
   by default, not all). So the HTTP server's open function refuses IPv6
   peers outside the link (fe80::/10), unique local (fc00::/7), loopback
   and the miner's own /64; IPv4 is always served (also as `::ffff:a.b.c.d` on the
   dual-stack socket). Refusals are counted (`ipv6Refused`); the first ten
   and every hundredth are logged. This needed `open_fn` in esp-idf-svc's server configuration
   (vendor patch 3, `vendor/esp-idf-svc/WARPAXE-PATCH.md`).
8. **HTTP follows the pool (2026-11-23).** The online update, market data
   (price and fees) and Discord alerts use the same resolver and race as
   the pool (`net/http.rs` on top of `net/dial.rs` `pick`). Like esp-tls,
   the ESP-IDF HTTP client resolves names with `AF_UNSPEC` and gets the A
   record only, so an IPv6 winner goes to the client as a `[literal]` URL;
   the name goes in the `Host` header, as SNI and as the name the
   certificate is checked against (`common_name`, vendor patch 5), never
   the literal. An IPv4 winner, the switch off or no global or
   unique-local address: the URL goes to the client unchanged, without an
   AAAA query, as before. If the IPv6 attempt fails before an answer
   (connect, TLS), the request is made again over IPv4 at once; a GET
   also when no answer comes over IPv6 (a path that drops large packets),
   a POST only before its headers went out, so a Discord message is never
   sent twice. A GET whose IPv6 answer is 404 or a server error (an IPv6
   front end not bound to the site) is asked once more over IPv4. A host
   that failed over IPv6 in any of these ways, or whose body broke off
   over IPv6 (for a POST: its body or answer failed in transport after
   the headers went out, so the alert's one later retry takes IPv4), goes
   over IPv4 for 30 minutes, so a broken IPv6 path costs
   one failed attempt, not one per request; the update's third and last
   attempt is IPv4 only in any case. Redirects over IPv6 are followed hop by hop, each hop with
   its own name and its own choice of family (`warpaxe_stratum::url`,
   host-tested). On 2026-11-23 git.warppool.org (the update) and
   mempool.space had AAAA records, discord.com had none: alerts stay on
   IPv4 until Discord publishes one, at the cost of one AAAA lookup per
   half hour.

## The switch

Network page, "IPv6", on by default, with the addresses the miner holds
under it. Off: pool names go over IPv4 at once (the session is rebuilt);
the addresses themselves stay until the next start. On: SLAAC starts
within two seconds and the session is rebuilt. `PATCH /api/system`
`{"ipv6": false}`.

## API

`/api/system/info`: `ipv6Enabled` (the setting; until v0.1.56 it was
`ipv6`, which since v0.1.57 is the first address as in AxeOS, `""`
without one, docs/28), `ipv6Addresses` (global and
unique-local addresses of the station, of the Ethernet cable while IPv6
goes over it), `poolAddress` and
`poolAddressFamily` (`"IPv4"`/`"IPv6"`, null while no session is up),
`ipv6Refused` (web connections refused since boot). The pool cards show
the family next to V1/V2 and TLS. The update check, market data and
alerts have no field of their own: an IPv6 attempt that fell back to IPv4
is logged (`http: <name> over IPv6 failed (...): over IPv4`).

## What it costs

- Image: +12,352 B (2,847,264 B at a25db09 against 2,834,912 B at
  04643cf).
- Internal RAM, Gamma .42: `freeHeapInternal` 33,975 B and
  `largestFreeInternal` 25,600 B after 28 minutes on a25db09, against
  38,755 / 26,624 B after 92 minutes on 04643cf: about 5 KB less free and
  the largest block 1 KB smaller (the IPv6 addresses, neighbour and
  router state, the second address family in DNS). Not measured at the
  same uptime, so a rough figure. The tightest boards are the Naja Duo
  (.47: 24,799 / 14,848 B on 04643cf) and the Nerd boards (14,336 B
  largest block); check them after the fleet flash.
- An IPv4-only network: one A lookup and one connect as before, plus up
  to 4 s once per association (rule 4).

## Limits

- An IPv6-only network (no IPv4 at all) is not supported: the DNS
  servers come from DHCPv4 (`CONFIG_LWIP_IPV6_RDNSS_MAX_DNS_SERVERS` is 0).
- Pool connections, the online update, market data and Discord alerts use
  IPv6 (rules 2 to 5 and 8). NTP stays on IPv4: lwIP's SNTP client looks
  names up A first (`LWIP_DNS_ADDRTYPE_DEFAULT`), so a server with both
  records is always reached over IPv4; going over IPv6 would mean
  resolving each server ourselves and pinning the literal, and NTP is UDP,
  with no connect to race and nothing to fall back on when the IPv6 route
  drops packets. A network with IPv6 has IPv4 too (first limit), so
  nothing is lost.
- The swarm search walks the own IPv4 /24 only.
- The web UI and API answer IPv6 peers on the link, unique-local ones and
  the miner's own /64 (rule 7); global peers elsewhere stay refused.
- mDNS: the ESP-IDF mDNS component answers on IPv6 as well once the
  station has its link-local address (`CONFIG_MDNS_PREDEF_NETIF_STA` with
  `CONFIG_LWIP_IPV6`). It judges an IPv6 answer for its hostname against
  the link-local address of the interface the answer came in on, and loses
  every such answer on an interface that has none yet (still in its
  duplicate check) or none at all. A FRITZ!Box answers `<DHCP name>.local`
  for its clients, with their IPv6 addresses, so the miner was renamed
  (`name-2`): four of six fleet devices after the update of 2026-12-07,
  most likely at a Wi-Fi reconnect. Since then (`net::mdns`): the start
  waits up to 10 s in all for the link-local addresses of the links with
  an IPv4 address, a renamed miner asks for its own name again after 2 min
  (doubling up to an hour), and the Ethernet cable gets a link-local
  address too (`net::eth`, once per link-up, with the switch on) and asks
  DHCP as `<name>-eth`, so the router's own answer for the miner's name
  never carries the cable's address (on the .41 it still did minutes
  after the cable was pulled, and the miner lost its name to it). The
  router also keeps what it heard the miner announce over mDNS: after the
  cable was pulled it answered the name with the cable's addresses for
  over an hour (.41, 2026-12-09). So when the cable loses its address the
  miner sends a goodbye for them (RFC 6762 10.1, TTL 0) over the link
  that is left, under its name and the first renames (`-2` to `-4`: the
  station is renamed the moment the cable drops, so the name now is not
  the one the router holds the records under), three times within a
  second, and asks for its name again three seconds later; a goodbye
  sent by hand cleared the router's and the Pi's caches at once.

## Over the Ethernet cable

Until v0.1.54 only the station had IPv6: a pool session over IPv6 stayed
on Wi-Fi with the cable in. Since v0.1.55 the cable's link-local address
starts SLAAC there too, and while the cable holds an IPv4 and an IPv6
address beyond the link, IPv6 goes over the cable (`net::ip6route`):

- the rules above decide on the cable's addresses (`dial::global_ipv6`,
  also `ipv6Addresses` in the API); the web UI's own-/64 check takes both
  links' addresses;
- lwIP's route hook (`CONFIG_LWIP_HOOK_IP6_ROUTE_CUSTOM`) sends a
  connection with no source address yet, or one from a cable address, out
  of the cable. Without it lwIP takes the first netif on the prefix or the
  first router it learned, usually the station's;
- a pool session that left from a station address moves to the cable
  as over IPv4 (`net::eth`, 30 s after the cable's IPv4 address, or at
  once when the cable's IPv6 addresses come later); one on a cable IPv6
  address is ended when those addresses go, and the next session goes
  over Wi-Fi. A session over IPv6 stays on the station while the cable
  has no IPv6 address of its own;
- limits: a board on the cable alone does not wait for the cable's
  prefix (the wait above follows the station's SLAAC), so its first pool
  session after boot goes over IPv4 and stays there until it reconnects;
  a cable with a link but no DHCPv4 still takes SLAAC addresses, and
  lwIP's own routes may use them until the driver restart after 60 s
  without an IPv4 address (only matters on an IPv6-only cable network).

## Privacy

lwIP has no privacy extensions (RFC 4941). The global address is the
EUI-64 one, built from the MAC, so its last 64 bits are the same in every
network and every IPv6 pool sees the miner's MAC. Pools see the public IPv4
address under NAT anyway, but not the MAC. Users who mind turn the switch
off.

## Tested (Gamma .42, 2026-11-17, b63c163 to a25db09)

| Case | Result |
|---|---|
| Dual-stack pool (solo.atlaspool.io:3333) | IPv6, shares accepted |
| IPv4-only pool (public-pool.io:21496) | IPv4, subscribed and authorized |
| AAAA present, IPv6 refused (solo.ckpool.org:3333) | IPv6 reset, IPv4 won after 355 ms |
| `[ULA literal]` of a relay that accepts IPv6 only | IPv6 |
| Local name with A + AAAA, same IPv6-only relay | IPv6 (global address), shares |
| Switch off, dual-stack pool | IPv4 at once, shares |
| Switch on again | IPv6, shares |
| TLS, dual-stack (solo.atlaspool.io:4333) | IPv6, certificate verified for the name |
| TLS, IPv4-only (public-pool.io:4333) | IPv4, no probe, certificate verified |
| First connection after boot, dual-stack pool | IPv6 (prefix 3 to 7 s after link-local) |
| Stratum V2 to warppool through the IPv6-only relay (`[ULA literal]`) | IPv6, Noise handshake and certificate verified, shares accepted |
| Web UI over the global address from the same /64, and over the ULA | served |

HTTP over IPv6 (rule 8, branch feat/ipv6-everywhere, 2026-11-23): host
tests only (`warpaxe_stratum::url`) and the firmware build; not run on a
device yet. To check: an update check and download, the price card and a
Discord test message on a dual-stack network (log and the router's
connection list show the family), an IPv6 host that answers 404 or
breaks off (IPv4 at once, then for 30 minutes), the same with the switch off (no AAAA
query, IPv4 as before), and a certificate error for a wrong name still
refused.

Not tested on hardware: an IPv6 route that drops packets silently (the
timing is host-tested), a refused web connection from outside the /64
(the rule is host-tested).
