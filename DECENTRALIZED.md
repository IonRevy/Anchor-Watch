# Anchor Watch — Plan for a reliable, secure, decentralized social platform

Written 2026-11-09 after an audit of the whole repository (144 confirmed findings; the
fixes that keep the current architecture are in the code now). This document is the
plan for the part that needs a redesign: reaching friends anywhere, with no server of
ours in the middle, and no port forwarding by hand.

It was written as a proposal and is kept as the record of that design. Steps 1 to 6 of
its roadmap (section 5) are built, each marked with its date and what changed on the
way; what is still open is measuring the hole punch, IPv6 and a friend's relay between
real networks (`TESTING.md`). `PLAN.md` describes the app as it is now.

---

## 1. Where we are

What works today, and why connections are "weird" over the internet:

- Every running app is a **node**: a plain-HTTP signaling server on TCP 47800 and a
  WebRTC media socket on UDP 47800. Friends and groups live in the app (`aw-social`);
  everything between friends is a **sealed envelope** (ECDH P-256 → AES-256-GCM, sender
  and recipient bound in, a five-minute clock window, a replay check) carried as
  `POST /v1/peer` to the friend's TCP port.
- A friend is reached at the addresses in their **card**. Until this audit the card
  only ever carried the node's **private LAN address**; the public one was added only
  while the user was live *and* the router accepted UPnP/NAT-PMP, and nothing in the UI
  could switch that on. So on another network the app dialed `192.168.x.x:47800`
  forever (often hitting the user's own PC, which answered "wrong code"), backing off
  to once a minute. That is the bug the user saw.
- After the fixes: the switch exists again (Settings → System → Network, off by default), it
  works whether or not you are live, the public address is advertised whenever STUN
  learned it (so a forward made by hand works too), the poller no longer gives up on
  the first wrong answer, and linked friends are no longer forgotten after two
  minutes offline. **This restores the documented behaviour (works with UPnP/NAT-PMP or
  a manual forward). It does not connect two homes whose routers forward nothing.**

The reason is structural: **signaling is an inbound TCP connection**. TCP cannot be
hole-punched with STUN, and a friend behind a plain NAT, or behind a provider's shared
address (CGNAT), can never accept it. The only way the current code offers around that
is a rendezvous server someone runs, which the project has ruled out.

What the code already has that the new design reuses (all in the tree today):

| Piece | Where | Reused for |
|---|---|---|
| STUN client, 20 s reflexive refresh on the media socket | `aw-transport/src/nat/stun.rs`, `host.rs::refresh_reflexive` | learning our public UDP address, NAT keepalive |
| Full ICE with host, server-reflexive and relayed candidates (str0m 0.25) | `host.rs` (`Ice::Full`), `viewer.rs` | hole punching for media |
| TURN server and client, time-limited credentials | `crates/aw-turn`, `aw-transport/src/relay.rs` | **friend-hosted** relays |
| UPnP / NAT-PMP with lease renewal, verdicts (Open / Shared / NotForwarded / Offline) | `aw-transport/src/nat/` | the "upgrade to direct" path |
| mDNS announce and browse | `aw-transport/src/discovery.rs` | the LAN fast path |
| Sealed, replay-protected envelopes; the trust gate per message type | `aw-social/src/identity.rs`, app `social.rs::handle` | every new message kind below rides them unchanged |
| Node ID = hash of the profile's keys; per-peer request tokens (new) | `aw-social/src/identity.rs`, `aw-transport/src/node.rs` | nobody can claim an ID or a seat without the keys |
| Lamport-merged groups with a stamped `reach` per member (new) | `aw-social/src/social.rs` | address gossip through groups |
| Invite links (keys, addresses, 7-day token with use count) | `aw-social/src/social.rs` | bootstrap when no mutual friend is online |
| Network-change watcher → rebind / woke | `aw-transport/src/netwatch.rs`, app `host.rs::follow_network` | re-announcing after Wi-Fi/Ethernet/sleep |

---

## 2. Goals and non-goals

Goals, in order:

1. **Two friends on different home networks connect without doing anything**: no port
   forward, no server to set up, no account. Adding a friend stays as easy as pasting a
   link; joining a group stays one click.
2. **No service of ours in the path.** Nothing Anchor Watch depends on may be a host we
   run. Public, decentralized infrastructure that nobody owns (the BitTorrent Mainline
   DHT, public STUN) is acceptable; a hosted PeerJS or rendezvous is not.
3. **Secure by default**: every message authenticated and encrypted end to end; nothing
   a stranger can learn or trigger; nothing a kicked member can undo; keys that leak do
   not expose past chats.
4. **Reliable**: a connection that drops comes back by itself, across address changes
   and sleep, and the app says in words what path it is using and why.
5. Everything stays local-first: chats, groups and clips live on the members' PCs.

Non-goals for this plan: content discovery beyond your friends, federation with other
apps, mobile clients, and defeating a network that blocks UDP entirely (that needs a
TCP relay, which a friend with an open port can still provide; see 4.5).

---

## 3. Design in one picture

```
 you ──┬── LAN (mDNS)  ─────────────────────────────────────────────► friend
       ├── last known addresses (private, public, IPv6) ──────────────► friend
       ├── mutual friends: signed address records + "punch now" relay ─► friend
       ├── Mainline DHT: your signed, friends-encrypted address record ► friend
       │
       │   then, with both public UDP addresses known:
       ├── direct UDP (hole punched, full ICE) ◄──────────────────────── preferred
       ├── IPv6 direct (no NAT at all) ◄──────────────────────────────── preferred
       ├── UPnP / NAT-PMP / PCP forward (one side suffices) ◄─────────── upgrade
       └── relay through a friend who is reachable (aw-turn) ◄────────── last resort
```

Four ways to *find* a friend's address, four ways to *carry* traffic, tried in
parallel, best one wins, re-evaluated when the network changes. Member signaling (the
sealed envelopes) moves off inbound TCP onto the same hole-punched UDP path as media,
so the whole app needs exactly one thing to be true: at least one UDP path between the
two PCs, direct or through a friend.

---

## 4. The pieces

### 4.1 Identity and the discovery key

Keep the two P-256 keys per profile (Windows CNG, DPAPI-protected `identity.bin`). Add
a third, an **ed25519 discovery key**, because the DHT (BEP 44) signs records with
ed25519 only. Its public key is signed by the profile's P-256 signing key and carried
in the invite link and in the card, so a friend who holds your card can look you up
and verify that the record is yours. The `mainline` crate brings `ed25519-dalek`; no
other crypto library is needed.

Node IDs stay as they are (hash of the keys). Request tokens stay per run, per peer.

### 4.2 The address record

One small record per node, signed with the discovery key:

```
{ v: 1, id, seq, ts,
  udp:   ["203.0.113.7:47800"],         server-reflexive (STUN), refreshed
  tcp:   ["203.0.113.7:47800"],         only while a forward is open
  v6:    ["[2001:db8::1]:47800"],       global IPv6, if any
  lan:   ["192.168.1.20:47800"],        for friends on the same LAN
  relays: ["a1b2…", "c3d4…"],           friends who offered to relay for us
  nat:   "open" | "cone" | "symmetric" | "cgnat" }
```

About 300 bytes; the DHT allows 1000. The record is **encrypted for friends**: each
profile keeps a 32-byte "friends key" that it hands to every friend inside the sealed
channel (and rotates when it blocks someone). Anyone can fetch the record from the
DHT, but only friends can read the addresses. The DHT item's `seq` is the record's
`seq`, so stale copies lose.

The same record travels three other ways, unchanged: in the sealed `hi`, inside the
group's merged member list (the stamped `reach` added in this audit becomes this
record), and as a "here is X's latest record" message between mutual friends.

### 4.3 Finding a friend (discovery)

Run all of these at once when a friend is not linked; stop when one path connects:

1. **LAN**: mDNS as today. The announcement names the node ID; identity is proven by
   the sealed hello that follows, never by the TXT record.
2. **Last known**: every address in the last record we hold, including the public UDP
   one. Cheap; often enough when nothing changed.
3. **Mutual friends**: ask every online friend "do you have a newer record for X?"
   (one sealed request; they answer from their own copy). Groups do this passively
   through the merge.
4. **Mainline DHT**: `get_mutable_most_recent(discovery_key_of_X)`; typically
   1–3 seconds. The DHT is the path of last resort for discovery and the only one
   that works when no mutual friend is online and the address changed.

Publishing: put our record on the DHT at start, whenever it changes (new reflexive
address, forward opened, relay friend changed) and every hour (DHT nodes keep items a
few hours; `pkarr`, which does exactly this, republishes hourly). Writes use the
previous `seq` as the compare-and-swap. The DHT client runs in *client mode* behind
NAT (it stores and queries but does not serve); `mainline` does this by default and
needs no tokio. Bootstrapping uses the public BitTorrent bootstrap nodes that every
torrent client uses; they are not ours and there are many.

Invite links carry the record too, so a link made today works tomorrow even if the
address changed: the receiver redeems it by any of the four paths.

### 4.4 Carrying signaling over UDP (the structural fix)

Today a sealed envelope is an HTTP POST to the friend's TCP port. In the new design it
is a datagram on the **media socket** (UDP 47800), multiplexed by first byte as
RFC 7983 does: STUN is 0–3, DTLS 20–63, RTP/RTCP 128–191; envelopes take **64–79**,
which nothing else uses. A small reliable layer on top: a request ID, acknowledgement,
three retries with backoff, fragments for envelopes over ~1200 bytes (a thumbnail or a
sound bite goes in 256 KB pieces, as files do already). Nothing about the envelope
itself changes, so every message type (`hi`, `friend`, `group`, `msg`, `rtc`, …) works
over either carrier.

The TCP server stays for the LAN (fast, no punching) and for anyone who still forwards
a port. From outside the LAN, TCP is answered only with the join code or a token, as
now.

Once envelopes ride UDP, the WebRTC offer/answer for watching a channel or joining a
call also rides them, so **media joins need no TCP at all**, and the node hands outside
viewers **full ICE** (today: ICE-lite with host candidates only), giving them its
reflexive, IPv6 and relayed candidates. str0m already does this when a join comes
through the rendezvous server; the change is to do it for every join whose source is
not on our LAN.

### 4.5 Getting a UDP path (traversal), best to worst

1. **IPv6 direct.** Both PCs with a global IPv6 address talk directly (most home
   connections in the US and Europe have one; Windows prefers it). Bind the media and
   signaling sockets dual-stack; put the v6 address in the record. Nothing to punch.
2. **Hole punch.** Each side knows its own reflexive UDP address (STUN, refreshed every
   20 s, which doubles as the NAT keepalive). When A wants B and holds B's record, A
   sends a sealed **punch** to B through a path that already works (a mutual friend
   online, or a DHT mailbox: a BEP 44 item under a salt both sides derive from their
   IDs, polled while waiting). Both then send to each other's reflexive address at
   once; most home NATs (full cone, address- and port-restricted) open. Published
   figures put UDP punching at roughly 80–95 % of pairs; the rest are symmetric NATs.
3. **Symmetric NAT on one side**: port prediction (many routers hand out sequential
   ports) and, failing that, the birthday approach (the open side listens on ~256
   ports while the symmetric side sends to ~256 guesses; a collision is likely within a
   few seconds). Worth doing because it turns a relay case into a direct one.
4. **Router forward (upgrade).** UPnP and NAT-PMP as today, plus **PCP** (RFC 6887,
   the successor, common on newer routers and the only one that works on some CGNAT
   deployments). Off by default as now, one switch; when on, the forwarded address
   goes in the record and friends come straight in. One side forwarding is enough for
   the pair.
5. **Friend relay.** A friend whose node is reachable (verdict Open, or global IPv6,
   or on a connection with no NAT) can turn on **"Help friends connect"** and run the
   relay server that already exists (`aw-turn`). It hands each friend time-limited
   credentials over the sealed channel; the record lists which friends relay for you.
   A relayed stream costs the relaying friend the stream's bitrate, so the app shows
   it and lets them cap it. Two friends with no mutual reachable friend and both behind
   symmetric NAT or CGNAT cannot connect; the app says so plainly, and says which of
   them turning on the router switch would fix it.

Everything above also applies to the page's own WebRTC (voice, the tunnel): Rust hands
the page the STUN list and the friend-relay TURN credentials as ICE servers, and the
page restarts ICE on failure.

STUN servers: today's public ones (Cloudflare, Google) are stateless and interchangeable
and stay as the default list, with two changes: any friend whose relay is on also
answers STUN (the TURN server already does), and the list is a setting, so nobody is
tied to one provider.

### 4.6 Reliability

- **One connection manager per friend**, a state machine with the states Idle →
  Discovering → Punching → Connected(path) → Degraded → Reconnecting, and the
  current path in words ("direct", "through Ana", "on your network", "IPv6").
- **Keepalives** every 20 s on every UDP path (STUN binding to the peer, as ICE does);
  three misses mark Degraded and start Reconnecting without dropping the session.
- **Network change** (the watcher we have): re-STUN, re-publish the record, ICE
  restart on every live session, tell friends over any path that still works.
- **Parallel attempts, best wins** (happy eyeballs): direct IPv6, punched IPv4 and relay
  are tried together; the first to complete carries traffic, the others are kept warm
  for a minute as fallbacks, and a direct path replaces a relayed one as soon as it
  works.
- **Store and forward for chat**: messages to an unreachable member are queued (bounded)
  and delivered by the first member who sees them, as saved history already is. Presence
  is not queued.
- **Measurements the app shows**: round trip, loss, path, and why a path was not used
  ("their router gives every connection a new port").

### 4.7 Security

Done in this audit (kept): sealed envelopes with sender/recipient binding and replay
protection keyed on nonce bytes; group changes accepted only from members, kicked
members cannot return by themselves or by an old link; bounded Lamport clocks and
caches; per-peer request tokens so thumbnails, sound bites, sound plays and scoped
channels go only to the member they are scoped to; bounded parsers on every network
input; tunnel and voice limited to the offered group.

For the new design:

- **Signed records.** Address records are signed with the discovery key and carry
  `seq`; a DHT node or a mutual friend cannot forge or roll back one.
- **Encrypted records.** Addresses are readable by friends only (the friends key);
  blocking someone rotates the key, so a blocked person loses your address.
- **Forward secrecy.** Each UDP control link starts with an ephemeral ECDH over the
  static-static secret (a two-step handshake, as Noise `XX`/`IK` do); envelopes inside
  a link use the session key, with a new one each connection. A stolen `identity.bin`
  then exposes identity, not past chats.
- **Signaling confidentiality.** Nothing from outside the LAN is plaintext any more:
  envelopes are sealed, media is DTLS-SRTP, ICE credentials travel inside envelopes.
- **Relay abuse.** A friend's relay issues credentials only to friends, for a fixed
  time, with a bandwidth cap; permissions never target private or loopback addresses
  (fixed in `aw-turn` in this audit).
- **DHT privacy.** Looking up a friend reveals to the DHT that someone asked for that
  key, not who. Publishing reveals a (encrypted) record exists under a key only friends
  can tie to a person. Acceptable for a friends-only app; documented in the README.
- **Rate limits** per source address on every unauthenticated entry point (STUN, punch,
  DHT mailbox polling, LAN info).

### 4.8 Choices considered and not taken

- **A hosted rendezvous or PeerJS**: ruled out by the project; everything above
  replaces `aw-rendezvous` as a runtime dependency (it stays as an optional
  self-hosted accelerator and for tests).
- **libp2p / iroh**: both solve this, both bring a large dependency tree and their own
  identity and transport (QUIC) that would replace str0m and the sealed channel. iroh's
  default discovery is also a relay service its authors run. Taking only the idea (DHT
  records + hole punching + friend relays) keeps the app's code and its Windows-native
  crypto.
- **Tor / I2P hidden services**: strong anonymity, far too much latency for 60 fps.
- **A friends-only mesh with no DHT**: works until two friends both change address with
  no mutual friend online; the DHT closes that gap for ~1–3 s of lookup.

---

## 5. Roadmap

Each step is usable on its own and keeps everything before it working. Sizes are for
one person. The self-test scripts the steps name were removed on 2026-11-12, with the
screens they drove; the checks now are the crates' tests and `TESTING.md`.

### Step 0 — Already done (this audit)
Settings → System → Network switch, public address on any STUN answer, poller fixes, friends
not forgotten, per-peer tokens, group-merge authentication, bounded parsers, invite
use counts and revoking. Checked with the crates' own tests (the transport's host,
viewer, relay and rendezvous tests run in one process); not yet tried between two PCs.

### Step 1 — Envelopes over UDP, full ICE for outsiders — **done 2026-11-09**
`aw-transport/src/udpsig.rs`: the group's requests and sealed messages ride the media
socket as datagrams with first byte 64–79 (the range RFC 7983 leaves for TURN channel
data, which the relay client takes out first), cut into 1150-byte fragments, each
acknowledged, lost ones sent again (a 300 KB message with every 7th datagram lost
arrives in about 0.6 s); the first datagram from an address gets only a 16-byte cookie
back, and a request is read, answered or counted only once it carries that cookie, so a
spoofed return address gets one datagram no bigger than its own and nothing is kept for
it; assemblies, replies and the guess table are bounded per sender and overall. `Route::Udp` beside `Direct` and
`Rendezvous`; the card carries the media socket's addresses (`media`: LAN, STUN
reflexive, forwarded); the STUN lookup runs from node start and stays on when the
Settings switch is off; a join from any address not on our network runs full ICE on
both sides (host: reflexive, public and relayed candidates; viewer: a server-reflexive
candidate). `social.rs`: every way to a contact is tried at once (LAN, the TCP
addresses, the UDP media addresses), tries are at most 20 s apart while a UDP way is
known, and `Reach` keeps `media` too. Test: `friends_link_and_watch_over_the_media_socket_alone`
(Ana's TCP port closed; Chris links over UDP in ~20 ms, a sealed message is answered,
a channel streams). Not yet tried between two real routers; the hole punch here relies
on both sides trying each other every few seconds (see 4.5), without a coordinated
"punch now", which Step 3 adds.

### Step 2 — Address records, gossip, bidirectional liveness — **done 2026-11-09**
`aw-social`: `AddressRecord` (seq, time, reach, the node's P-256 signature over its ID
and all of it); every friend and group entry carries the member's latest record, a
later `seq` wins in merges, a record that the member did not sign is dropped, and the
reach follows the record. The node makes a new record whenever its places change
(`seq` never goes back, even with `social.json` lost: it is at least the time). It goes
in every `hi`, and a contact not reached after two rounds is asked after among the
contacts we do reach (`where`, answered only about someone both know, only with what
they signed; only about someone in a group with both of us). Chat messages for members we
cannot reach wait in a bounded outbox and go when we link them again, or copies ride
back in the answer to their next `hi` and leave the queue once their following `hi`
says they got them (so one-way reachability still delivers both ways, and a lost answer
loses nothing). A record must be one an honest node makes (sanitized reach, no
far-future time) to be believed at all, and a copy that re-adds a member cannot slip
in an unsigned record. The node tells apart "our polls are answered"
from "their messages arrive"; the friend card says so when it is one way. Test:
`a_signed_record_of_where_a_member_is_spreads_and_cannot_be_forged` (A moves twice,
C learns through B, B learns the second move through C, forged and stale records go
nowhere). The ed25519 discovery key for the DHT (Step 4) will sign the same record.

### Step 3 — Hole punching and IPv6 — **code done 2026-11-09, measurements open**
Built: the node opens a second media socket and a second signaling listener on this
PC's IPv6 address on the internet when it has one (`rtc::host_ip6`,
`RtcHost::start_dual`, `SignalServer` on `[::]`), puts both on the card (`media`,
`addresses`), offers the IPv6 socket as a host candidate, and the UDP signaling sends
on the socket of the destination's family; `route_to` works for either family, so the
viewer binds the right kind of socket. The **punch**: a contact whose media socket did
not answer once is asked for, through up to three contacts we reach who also share a
group with them (`relay-punch`, carrying our signed record, passed on at most once per
10 s per pair and only between members of one group); the other side (`punch`) checks
the record against the asker's keys, takes it, and sends hello to the asker's media
addresses at once, plus the next four ports of each public one (routers that give every
connection a new port often hand out the next). Both sides sending within a second of
each other is the simultaneous open; the tries that follow every ≤20 s keep it up. A
punch cannot be aimed: a relay passes one on only when every public IPv4 address in
the asker's record is the address the request came from (or ours, for an asker on our
own network), at most three per asker per 10 s; the receiving side punches toward a
contact at most once per 10 s, sprays the first public IPv4 address only, at most ten
knocks, and a record names at most four media sockets. The IPv6 socket and address
follow network changes (`rebind6`), tunnel addresses (Teredo, 6to4) are never used, and
wrong-code guesses from IPv6 count per /64.
Keepalives come free: the poll every 2 s over the UDP route refreshes both routers'
mappings. The friend card now says the path in words (on your network, straight to
their internet address, over the media port through both routers, through the
rendezvous server). Tests: UDP signaling to an IPv6 address goes on the IPv6 socket;
`route_to` and `host_ip6` by family; the spray and the path names.

**Measured 2026-11-09, two PCs on two networks** (A: home router with the Settings
switch on; B: another network, nothing forwarded): A linked B straight at B's forwarded
address over TCP ("straight to their address on the internet"); B linked A over the
media socket through both routers ("over the media port, through both routers"), A's
router keeping port 47800 as the STUN server saw it; files went both ways. Found and
fixed from B's console: after linking over UDP the node still used the first address
on A's card (A's LAN address) for requests until a poll succeeded, so messages timed
out (the way that answered the hello is now the route); a PC without IPv6 tried A's
IPv6 signaling address every round (skipped now); and once A reached B over TCP it
stopped sending UDP toward B, so its router's UDP mapping expired and B lost its way
to A (every node now knocks every member's media socket on the internet every ~14 s,
and a member's authenticated poll counts as hearing from it). Not yet measured: the
punch (needs a third party both reach), IPv6 (neither PC had it), two symmetric NATs.

Not built: the birthday fallback for two symmetric NATs (left behind a future flag;
today that pair needs one side's router switch or a relay).

### Step 4 — Mainline DHT — **done 2026-11-09**
`crates/aw-dht` wraps the `mainline` crate (pubky's Mainline DHT client, 8.0.1; no
tokio). It starts in client mode; the library may switch to serving other nodes'
queries after a while when it finds this PC reachable from the internet (there is no
setting against that in it today; a PC behind a home router is usually not). Each profile has an
**ed25519 discovery key** made from a seed kept in `identity.bin` beside the P-256 keys
(an older key file gets one on first start). The address record now names the
discovery key (`find`) and carries the **DHT key** (`dht`, 32 random bytes), both only
to contacts; `find` is under the record's signature, `dht` is not, so the copy that
goes on the DHT (which leaves the key out) still verifies, and a tampered key can only
make the DHT copy unreadable. The app (`src-tauri/src/dht.rs`) publishes the record,
sealed with the DHT key (AES-GCM, the discovery key bound in), whenever it changes and
every hour; a contact not reached after the rounds of hellos, the mutual contacts and
`where` is looked up by the discovery key in their last record and their DHT key; and
when no mutual contact is online to pass a punch, a note (our record, time-stamped,
good for two minutes) is left in a **mailbox** under our key and a salt made from the
other's ID, where they look every 20 s while they cannot reach us, and punch toward
us. The record goes out cut down to what fits the DHT's 1000 bytes before it is signed, so
the copy off the DHT verifies; publishes run one at a time with the previous record's
number as the compare-and-swap, and a failed one is tried again after 30 s. The DHT
key goes only to friends and group members (someone who merely got a friend request
sees the record without it); removing a friend, blocking someone, or taking them out
of their only group with us rotates the key, so the next record carries a new one to
the rest (until a contact gets it, they cannot open our DHT copy; the console says so).
The mailbox salt is made from the other's ID and our DHT key, so outsiders cannot tell
whose mailbox is whose; mailboxes are read every 20 s for the first rounds, then every
two minutes, one lookup at a time. Settings → System → Network has the
switch (on by default; off, friends are found only on the LAN, at last addresses and
through mutual contacts). Tests: `aw-dht` publishes and finds records and mailbox
notes on an in-process four-node test network, the latest `seq` winning; the app seals
and opens records, cuts an oversized one down to fit the 1000-byte limit, and binds the
value to its key. Not yet tried on the real network between two PCs; a console build here joined the
DHT within seconds. Known limit: during a mixed rollout, a record passed through an
older copy of the app loses its `find` and fails to verify (both fall back to the
observed addresses), since `find` is under the signature.

### Step 5 — Friend relays and PCP — **done 2026-11-09**
Built as planned, with two changes of design. **The relay's control traffic rides the
media socket, but each allocation gets a port of its own** from a pool of eight UDP
sockets the router is asked to forward along with the app's two ports (best effort:
those it refuses are left out). A relay on one socket alone cannot tell "friend C
sends to us" from "friend C sends to someone else through us" once both are DTLS on
the same five-tuple, which is the common case (C watches our stream and reaches a
third friend through us). So "Help friends connect" needs the verdict Open; **global
IPv6 alone does not make a relay**, since a v6 relayed address serves only v6 peers,
who never need a relay to reach each other. The second change: **signaling through a
mutual friend** (`fwd` / `fwd-in`, `Route::Via` in the transport). Two friends with no
path at all (both symmetric NAT, say) had nobody to carry the join request; now a
contact who reaches both passes requests on, sealed hop by hop (a friend only ever
sees a node-level request such as a join, as the rendezvous server did; a `peer`
message stays sealed for its recipient), with a per-asker budget (60 requests, 4 MB
per 10 s, none over 512 KB), never on to someone that contact only reaches through a
third, and never twice. A contact is tried through mutual friends once its own
addresses failed a round, or at once when its record says a friend we reach relays
for it; while linked that way its own addresses are tried again every minute and
the first that answers takes over.

What was built: `aw_turn::embedded` (the relay core without a socket of its own, a
pool of relayed ports, a token-bucket cap on all relayed bytes, per-user byte counts
and rates; the auth shared with the server in `auth.rs`); `RtcHost::start_relay_server`
(datagrams no viewer's session claims go to it); `Node::set_help_friends` (the forwards
are made again with the pool), `relay_credentials_for` (two hours, tagged with the
friend's ID, signed with a per-run secret), `relay_status`, `set_relay_cap`,
`set_friend_relay` (the host offers the relayed address to every full-ICE join; a
viewer allocates on it for any host beyond our network, or through a friend);
`Reach.relays` in the record (who relays for us); the app hands credentials out in
every `hi` to friends and group members and on `relay-creds`, tells everyone online
when its relay comes up or goes (`relay`), asks for fresh ones after 90 minutes, picks
the relay of the freshest online friend for the node, and gives the page the STUN
list plus every friend relay's credentials as ICE servers (`ice_servers`, the
`ice-servers` event); the page restarts ICE once before giving a call up. PCP (RFC
6887) sits between UPnP and NAT-PMP in `nat/pcp.rs`. Settings → System → Network has the
switch, the cap (default 8 Mbit/s) and the live list of who uses the relay; a
friend's card says "Through Ana" when that is the path. Tests: `aw-turn` (data both
ways through the pool, what is not the relay's handed back, the pool limit, the cap
dropping what it cannot cover, users and bytes, a closed allocation freeing its
port), `nat` (PCP maps and unmaps, a NAT-PMP-only router told apart, renewals that
notice a moved forward, the order of the three), and `aw-transport`: Ana watches
Chris's channel through Kai's relay with credentials Kai made for her, offering
nothing but the relayed address (pictures after 0.7 s; Kai's status lists her and
the bytes), and Chris polls and watches Ana through Kai when none of her addresses
answers. On this PC, with the router forwarding by UPnP, the switch forwarded all eight
pool ports and the console printed `relay: helping friends connect at <public>:47800 (8
at once)`; not yet tried between two real PCs (TESTING.md, scenario 8 needs a third PC
whose router forwards). A review pass fixed: credentials went to people with an
unanswered friend request; a hello wiped the relays a record had named; records with
no relays now sign the same as before Step 5 (`relays` left out when empty); viewers
give their relay seat back on leaving; a switch toggled while the router was still
being asked took the new forwards down with the old (the superseded ones are now
left to expire); wrong codes in forwarded requests counted toward one shared bucket;
the forwarding budget ignored the answers' size; a forwarder's word on a sealed
message's sender is checked against the seal; TURN control from a viewer who is
also a direct viewer of the relaying host went to its session instead of the relay
(the relay now looks first at every STUN datagram); the any-peer policy is now
debug-only; stopping the relay no longer stalls the media thread; a stale ICE list
could overwrite a fresher one on the page. Known limits: the relayed streams cost the
relaying friend their bitrate up to the cap (what the cap cannot carry is dropped and
the viewer's quality adapts); the relay serves friends' media, not their signaling
(that goes through the friend's node as `fwd`); the pool's eight ports mean eight
friends at once; TURN over TCP is not built, so a network that blocks UDP out is not
helped.

### After the plan: a quiet reconnect (2026-11-09)
The steps above had the app try every unreachable contact every few seconds (hellos,
punch requests, mailbox reads, and the node's own polls). At the user's request that
is now one try per contact when the app starts and when the PC changes networks
(`Social::attempt`: every address at once; a punch asked for through a mutual contact
or a DHT note; a second round, through friends too; a newer record looked for among
contacts and on the DHT, and a last round if one turns up), and after that only when
the user opens a contact's chat or writes to them (20 s apart at most). A node whose
app keeps its friends no longer polls members gone quiet. Messages to someone
unreachable are kept (`outbox.json`), shown in the chat with a footnote, and go when
the contact is linked. What still runs in the background: a look at offline contacts'
DHT mailboxes every two minutes, because for two routers that forward nothing, with
no mutual friend online, that is the only place the other side's word can arrive.
A try that had to leave such a note keeps the router open toward the contact for two
and a half minutes (a small datagram every 15 s), so their answer finds a way in when
they read it. Everyone is also tried once more when something happens to this PC's own
connection: it woke from sleep, or the internet came back (the STUN server, asked
every 20 s anyway, answers again); those who still look linked are included then,
since they hold the old address. A contact seen on the local network is tried when it
appears. A contact we reach but who cannot reach us is said hello to once a minute,
because the answer is the only way for what they keep for us to arrive; that only
ever goes to someone who answers. The cost of quiet: two routers that forward
nothing, with no mutual friend online, link within about two and a half minutes of
one side's try, or not until the next try if the other side's mailbox round comes
later than that.

### Step 6 — Forward secrecy and hardening — **done 2026-11-09**
**Sessions** (`aw-social/src/identity.rs`): the first message between two nodes that
know each other still goes under the long-lived secret, but carries a short-lived P-256
public key (`_e` in the payload); the reader makes a short-lived key of its own, works
the session key out of the long-lived secret and the two short-lived ones (sha256 over
both), names the session after both public keys, and tells its key in its next
long-lived-sealed message (with `_p`, the key of the other side it paired with, so a
lost or doubled message, or both sides offering at once, still ends in one session: a
side keeps telling its key until the other has shown it has it); from then on every
message goes under the session key, with
a nonce made of the direction and the message's number, a 64-message replay window,
the session's name in the envelope (`sid`) and in the AES-GCM associated data. Sessions
last twelve hours, then a new one starts the same way; the short-lived private keys are
never written down. A reader that lost the session (it restarted) answers "unknown
session", which the app tells apart, forgets the session and sends once more under the
long-lived secret, which starts a new one; a copy of the app from before this step
ignores `_e` and is answered under the long-lived secret as before. The card says
"Session key in use" while messages with a friend go that way. **Request budget**: every
address on the internet (and all requests without one, together) gets 300 requests
per 10 s (1000 without an address) at the node, member or stranger, beyond the wrong-code
limit, answered Busy past that; requests a friend passed on count toward nobody (the
friend keeps its own budget per asker). **Garbage tests** for every parser that takes
bytes or JSON off the network (`fuzz_tests.rs` in `aw-turn`, `aw-transport`, `aw-social`
and the app): a deterministic generator feeds each one random bytes and mutated valid
samples, and nothing may panic or accept a changed authenticated input. They found one
real panic on the way: the PCP and NAT-PMP retry loops doubled their wait without a
cap and without sleeping when a read failed at once (a gateway answering port 5351
with ICMP port unreachable), and overflowed `Duration` within a millisecond; both now
stop at once on that answer and cap the wait. **Threat model**
in the README (what is protected from whom, the relay and the forwarding friend, the
DHT, what is not protected, a leaked key file). A review pass reworked the handshake
(the first cut could leave the two sides on different sessions after a doubled offer,
and sealed an answer under a session the asker did not have when the offer that would
have told them was lost), made forgetting a session name the one refused (so a thread
does not wipe a newer one), raised the request budget to a flood stop (2000 per 10 s;
a file's pieces at 256 KB each could hit 300) and counts a wrong token or a sealed
message not from who it says as a wrong code instead. The rendezvous server was already off
the default path (used only when Settings → System → Network names one); it stays as an option.
Not built: TURN over TCP; a fuzzing campaign proper.

Total: about 10–13 weeks of focused work, 6 shippable steps.

---

## 6. Risks and what we do about them

| Risk | Answer |
|---|---|
| Both friends behind symmetric NAT or CGNAT and no reachable mutual friend | Honest message; one router switch on either side fixes it; IPv6 fixes it for free where present |
| The Mainline DHT is slow or a bootstrap node is down | It is the fourth path, not the first; three bootstrap hosts are tried; lookups time out at 5 s and the other paths keep going |
| A relaying friend's upload is eaten by someone's 1440p stream | Cap per relay (default 8 Mbit/s, built in Step 5), shown live, the relaying friend can turn it off at any time; what the cap cannot carry is dropped and the viewer's quality adapts |
| Public STUN as an external dependency | Stateless and swappable; friends with open ports answer STUN too; the list is a setting |
| Punching fails on exotic routers | Measured in Step 3 with real pair types before Step 4 depends on it; relay is always the fallback |
| A key file leaks | Forward secrecy (Step 6) limits it to identity; the README tells how to make a new profile and re-invite |
| Complexity: four discovery paths, four carriers | One connection manager per friend owns all of it; its state is one enum shown in the UI and in the self-test reports |

---

## 7. What to decide now

1. **Approve the approach** (UDP envelopes + full ICE, records through friends and the
   Mainline DHT, friend relays), or strike any of the four discovery paths.
2. **DHT**: on by default with a switch, or off by default? Recommendation: on, because
   without it the "both changed address, nobody online" case has no answer.
3. **Friend relay**: automatic when a node is reachable, or an explicit switch?
   Recommendation: a switch, because it costs the friend upload.
4. Order: Steps 1–3 first (they alone fix most pairs), then 4, then 5 and 6.
