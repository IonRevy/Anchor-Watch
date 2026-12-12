# Anchor Watch: reaching friends with no server in the middle

This is the design for reaching friends anywhere, with no server of ours in the middle
and no port forwarding by hand, and what of it is built. All six steps of its roadmap
(section 5) are built. Not built: the birthday fallback for two routers that give every
connection an unrelated port, and TURN over TCP. Not yet measured between real networks:
a hole punch passed on by a third party, IPv6, and a friend's relay (`TESTING.md`).

`docs/networking.md` describes the same code in full, with every constant. `PLAN.md`
describes the app as a whole.

---

## 1. Where we are

- Every running app is a **node**: a plain-HTTP signaling server on TCP 47800 and a
  media socket on UDP 47800 (WebRTC, and the same requests as datagrams). Friends and
  groups live in the app (`aw-social`). Everything between friends is a **sealed
  envelope** (ECDH P-256 → AES-256-GCM, sender and recipient bound in, a five-minute
  clock window, a replay check), sent as a `peer` request.
- A request reaches a friend's node four ways: over TCP to their signaling port, as
  datagrams on their media socket, through a friend both know who passes it on, or
  through a rendezvous server when both have set the same one (none is set by default).
- A friend is reached at the addresses in their **card** and their signed **address
  record**: the LAN address, the public address a STUN server saw (learned from node
  start, whatever the switch below says), an IPv6 address on the internet when the PC
  has one, and the forwarded address while a forward is open.
- Settings › System › Network has the switches: let friends reach this PC from other
  networks (asks the router for a forward; off by default), the DHT (on by default),
  "Help friends connect" (this PC as a relay; off by default) with its cap, and the
  rendezvous server's address (empty by default).

**Signaling over inbound TCP alone cannot work between two homes.** TCP cannot be
hole-punched with STUN, and a friend behind a plain NAT, or behind a provider's shared
address (CGNAT), can never accept it. So requests also ride the media socket, where a
hole punch works, and the whole app needs one thing to be true: at least one UDP path
between the two PCs, direct or through a friend.

The parts this rests on:

| Piece | Where | Used for |
|---|---|---|
| STUN client, asked every 20 s on the media socket | `aw-transport/src/nat/stun.rs`, `host.rs` (`REFLEXIVE_EVERY`) | learning our public UDP address, keeping the router's mapping |
| Full ICE with host, server-reflexive and relayed candidates (str0m) | `aw-transport/src/host.rs`, `viewer.rs` | hole punching for media |
| Requests as datagrams on the media socket | `aw-transport/src/udpsig.rs` | signaling where TCP cannot get in |
| TURN server and client, time-limited credentials | `crates/aw-turn`, `aw-transport/src/relay.rs` | friends' relays |
| UPnP, PCP and NAT-PMP with lease renewal, verdicts (Open / Shared / NotForwarded / Offline) | `aw-transport/src/nat/` | the router forward |
| mDNS announce and browse | `aw-transport/src/discovery.rs` | the LAN |
| Sealed, replay-protected envelopes, sessions, the trust gate per message type | `aw-social/src/identity.rs`, the app's `social.rs` (`handle`) | every message kind rides them |
| Node ID = hash of the profile's keys; a request token per member, per run | `aw-social/src/identity.rs`, `aw-transport/src/node.rs` | nobody can claim an ID or a seat without the keys |
| Signed address records | `aw-social/src/social.rs` (`AddressRecord`, `Reach`) | where a member is, told by anyone, forged by no one |
| Groups as logs of signed events | `aw-social/src/group.rs` | who is in a group, with no owner and no server |
| Invite links and friend codes | `aw-social/src/social.rs`, `friendcode.rs` | adding a friend when no mutual friend is online |
| The Mainline DHT client | `crates/aw-dht`, the app's `dht.rs` | records and mailboxes when nobody can pass word on |
| Network-change watcher | `aw-transport/src/netwatch.rs`, the app's `host.rs` (`follow_network`) | trying everyone again after a new address or sleep |

---

## 2. Goals and non-goals

Goals, in order:

1. **Two friends on different home networks connect without doing anything**: no port
   forward, no server to set up, no account. Adding a friend stays as easy as pasting a
   link or a code; joining a group stays one click.
2. **No service of ours in the path.** Nothing Anchor Watch depends on may be a host we
   run. Public, decentralized infrastructure that nobody owns (the BitTorrent Mainline
   DHT, public STUN) is acceptable; a hosted signaling service or rendezvous is not.
3. **Secure by default**: every message authenticated and encrypted end to end; nothing
   a stranger can learn or trigger; nothing a removed member can undo; keys that leak do
   not expose past messages on the wire.
4. **Reliable and quiet**: a connection that drops comes back when something changes
   (this PC's network, the other side's hello, the user opening a chat), and the app
   says in words which path it is using. Nothing is retried on a timer toward someone
   who does not answer.
5. Everything stays local-first: chats, groups and clips live on the members' PCs.

Non-goals: content discovery beyond your friends, federation with other apps, mobile
clients, and getting through a network that blocks UDP entirely (that needs TURN over
TCP, which is not built).

---

## 3. Design in one picture

```
 you ──┬── LAN (mDNS)  ─────────────────────────────────────────────► friend
       ├── last known addresses (private, public, IPv6) ──────────────► friend
       ├── mutual friends: signed address records + "punch now" ──────► friend
       ├── Mainline DHT: your signed, sealed address record + mailbox ► friend
       │
       │   then, with both public UDP addresses known:
       ├── direct UDP (hole punched, full ICE)
       ├── IPv6 direct (no NAT at all)
       ├── a router forward: UPnP / PCP / NAT-PMP (one side suffices)
       ├── requests passed on by a friend who reaches both
       └── media through a friend's relay (aw-turn) ◄─────────────────── last resort
```

Four ways to *find* a friend's address and several ways to *carry* traffic. Every
address a contact has is tried at once and the first that answers is the route. Member
signaling (the sealed envelopes) rides the same hole-punched UDP path as media.

---

## 4. The pieces

### 4.1 Identity and the discovery key

Each profile has two P-256 keys (Windows CNG), kept in `identity.bin`, sealed for this
Windows account (DPAPI). Beside them is the seed of a third key, an **ed25519 discovery
key**, because the DHT (BEP 44) signs records with ed25519 only. Its public half is
named in the address record (`find`), under the record's P-256 signature, so a friend
who holds the record can look the node up on the DHT and check that what they find is
the node's.

The node ID is the hash of the keys. Request tokens are per run, per member.

### 4.2 The address record

One small record per node (`AddressRecord`), signed with the node's P-256 signing key:

```
{ seq, tsMs,
  reach: { addresses: ["203.0.113.7:47800", "192.168.1.20:47800"],   TCP signaling
           media:     ["203.0.113.7:47800", "[2001:db8::1]:47800"],  the UDP media socket
           rendezvous,                                               a server's URL, if one is set
           relays:    ["a1b2…"] },                                   friends who relay for us
  find,                                                              the discovery public key
  dht,                                                               the key the DHT copy is sealed with
  sig }
```

- `seq` goes up with every change and is never below the time, so a lost `social.bin`
  cannot make it go back. A later `seq` wins everywhere.
- A record is believed only if the node signed it and it is one an honest node makes:
  real addresses, at most four media sockets, no time more than a day ahead.
- `dht` is 32 random bytes (the **DHT key**), not under the signature, and given only to
  friends and group members. Someone who only got a friend request sees the record
  without it. Removing a friend, blocking someone, or losing the last group shared with
  someone makes a new key, so they can no longer open the DHT copy.
- The record travels in every `hi`, in group entries, in `where` answers, in punches and
  on the DHT.

### 4.3 Finding a friend (discovery)

1. **LAN**: mDNS. The announcement names the node ID; identity is proven by the sealed
   hello that follows, never by the announcement.
2. **Last known**: every address in the last record we hold.
3. **Mutual friends**: `where`, asked of up to five online contacts. Answered only about
   someone in a group with both, and only with what that person signed.
4. **Mainline DHT**: the record, sealed with the DHT key (AES-GCM, the discovery key
   bound in), sits under the discovery key. It is published when it changes and every
   hour, and tried again 30 s after a failed publish. It is cut down to fit the DHT's
   value limit (996 bytes) before it is signed. Anyone can fetch it; only contacts can
   open it.

Bootstrapping uses the `mainline` library's own defaults: the public BitTorrent
bootstrap nodes. They are not ours.

Invites carry the keys and the addresses. A **link** holds everything (good for 7 days,
with a use count); a **friend code** is twelve characters, good for 24 hours, and the
invite itself waits on the DHT, sealed with a key made from the code.

### 4.4 Signaling over UDP

The node's requests (`info`, `join`, `leave`, `node`, `thumb`, `sound`, `bite`, `peer`)
travel as datagrams on the **media socket** (`udpsig.rs`), told apart by their first
byte as RFC 7983 does: STUN is 0–3, DTLS 20–63, RTP/RTCP 128–191, and signaling takes
**64–79**. A message is cut into 1150-byte fragments, each acknowledged, lost ones sent
again, with a window that grows from 32 fragments to 512 while nothing is lost and
halves on a loss.

A stranger's return address can be forged, so the first datagram from an address gets
only a 16-byte cookie back, never more bytes than it sent, and nothing is kept for it. A
request is read and answered only once it carries the cookie.

The TCP server stays for the LAN and for anyone whose router forwards. From outside the
LAN, a request is answered only with the join code or a member's token.

A join from any address not on our network runs **full ICE** on both sides: the host
offers its reflexive, public, IPv6 and relayed candidates, the viewer a server-reflexive
one. So watching a channel needs no TCP at all.

### 4.5 Getting a UDP path (traversal)

1. **IPv6 direct.** When the PC has an IPv6 address on the internet, the node opens a
   second media socket and a second signaling listener on it and puts both in the
   record. Tunnel addresses (Teredo, 6to4) are never used.
2. **Hole punch.** Each side knows its own reflexive UDP address (STUN). When A wants B
   and B's media socket did not answer, A asks up to three contacts it reaches, who
   share a group with both, to pass a **punch** on (`relay-punch`, carrying A's signed
   record). B checks the record and sends hellos to A's media addresses at once, plus
   the next four ports of the first public IPv4 one (routers that give every connection
   a new port often hand out the next). A's own first round has already opened A's
   router toward B. When nobody can pass the punch on, A leaves a note in a **mailbox**
   on the DHT (below).
3. **A punch cannot be aimed.** A go-between passes one on only when every public IPv4
   address in the asker's record is the address the request came from, at most once per
   pair per 10 s and for three targets per asker per 10 s. The receiving side punches
   toward a contact at most once per 10 s and sends at most ten hellos.
4. **Router forward.** UPnP, then PCP, then NAT-PMP. Off by default, one switch. When
   on, the forwarded address goes in the record and friends come straight in. One side
   forwarding is enough for the pair.
5. **Through a friend.** A contact who reaches both passes requests on (`fwd` /
   `fwd-in`, `Route::Via`), within a budget per asker (60 requests and 4 MB per 10 s,
   none over 512 KB), never on to someone it only reaches through a third, and never
   twice. A `peer` message stays sealed for its recipient.
6. **A friend's relay.** A friend whose router forwards (verdict Open, pool ports
   included) can turn on **"Help friends connect"** and run the relay (`aw-turn`,
   embedded on the media socket, eight relayed ports, so eight friends at once). It
   hands friends and group members credentials good for two hours over the sealed
   channel; the record lists which friends relay for a node. Relayed media costs the
   relaying friend its bit rate, so there is a cap (8 Mbit/s unless changed, 1 to 100)
   and a live list of who uses it.

Not built: the birthday approach for two routers that both give every connection an
unrelated port. That pair needs one side's router switch, or a friend who reaches both.

The page's own WebRTC (voice, the tunnel) gets the two STUN servers and every usable
friend relay as its ICE servers, and restarts ICE once before giving a call up.

The STUN servers are two public ones (`stun.cloudflare.com`, `stun.l.google.com`), fixed
in the code. They are stateless and interchangeable. A friend's relay answers STUN
binding requests too.

**The DHT mailbox.** A note (`{time, record}`, sealed with our DHT key) is stored under
our discovery key and a salt made from the other's ID and our DHT key, so an outsider
cannot tell whose mailbox is whose. A contact who cannot reach us reads its mailboxes
every two minutes, one lookup at a time, uses a note less than five minutes old, and
punches toward us. After leaving a note, the node keeps its router open toward the
contact for two and a half minutes (a small datagram every 15 s).

### 4.6 Reliability: one try, then quiet

- **One try per contact** (`Social::attempt`) when the app starts, and for everyone
  again when this PC's connection changed (a new address, a wake from sleep, the
  internet back). In order: a hello on every address at once; a punch asked for (or a
  mailbox note); a second round over UDP and through friends; a newer record looked for
  among contacts and on the DHT; and a last round if one turns up. Eight tries run at
  once.
- **After that, nothing more goes to someone who did not answer** until the user opens
  their chat or writes to them (20 s apart at most), they appear on the LAN, or word
  from them arrives: their hello, a punch a friend passes on, a note in their mailbox.
- **While linked**, the node polls each member every 2 s on the route that worked last
  (all others at once when it fails), and knocks on every member's media socket on the
  internet about every 14 s so both routers' mappings stay open. A member who stops
  answering is polled for two minutes, then left alone.
- **One-way reachability.** A contact we reach but who cannot reach us is said hello to
  once a minute, because the answer is the only way for what they keep for us to arrive.
- **A way through a friend never replaces a direct one that works.**
- **Store and forward for chat.** A chat message for a member we cannot reach waits in
  the outbox (`outbox.bin`, 200 per contact, 2000 in all, kept across restarts) and goes
  when they are linked. For a contact who reaches us but whom we cannot reach, copies
  ride back in the answer to their hello and leave the queue once they say they got
  them. Presence is not queued.
- **What the app shows**: the path in words on a friend's card (on your network,
  straight to their internet address, over the media port through both routers, through
  a named friend, through the rendezvous server), and whether it is one way.

### 4.7 Security

- **Sealed envelopes** with sender and recipient bound in and replay protection. Group
  changes count only from members; a removed member cannot return by themselves or by an
  old link.
- **Tokens.** A member shows the token our node gave it with each request, so
  thumbnails, sound bites, sound plays and scoped channels go only to the member they
  are scoped to.
- **Signed records.** A DHT node or a mutual friend cannot forge one or roll one back.
- **Sealed records.** Addresses on the DHT are readable by contacts only; blocking
  someone makes a new key.
- **Forward secrecy.** Two nodes that know each other set up a **session**: each makes a
  short-lived P-256 key, the session key comes from the long-lived secret and both
  short-lived ones, and every message after that goes under it, with a numbered nonce
  and a 64-message replay window. A session lasts twelve hours. The short-lived private
  keys are never written down, so a stolen `identity.bin` exposes the identity, not past
  messages on the wire.
- **What is readable on the wire.** What friends say to each other is sealed, and
  media is DTLS-SRTP. The node's own requests (`info`, `join`, `node`, `thumb`, `sound`,
  `bite`) are not encrypted by the transport; from outside the LAN they are answered
  only with the join code or a member's token.
- **Relay abuse.** A friend's relay gives credentials only to friends and group members,
  for a fixed time, under one cap; it sends only to public addresses, never to private
  or loopback ones.
- **DHT privacy.** Looking a friend up shows the DHT that someone asked for that key,
  not who. Publishing shows that a sealed record exists under a key only contacts can
  tie to a person.
- **Budgets.** Wrong codes: 10 per address per ten minutes. Requests: 2000 per outside
  address per 10 s (5000 for those with no address), answered Busy past that. IPv6 is
  counted per /64. Every parser that takes bytes or JSON off the network has
  generated-input tests (`fuzz_tests.rs` in `aw-turn`, `aw-transport`, `aw-social` and
  the app).

### 4.8 Passing a stream on between viewers

A streamer's upload stays at one copy of each channel, however many watch:

- The streamer sends a channel to **one** viewer directly. Each viewer can pass it on to
  **two** more. (A game share's stream is dedicated: straight from the streamer, outside
  this.)
- A viewer picks where to watch from by measured delay: for each node that has a free
  place, the delay from capture to that node plus half the round trip to it. The nearest
  wins.
- A node whose own stream dropped takes nobody in. Once it has been without the channel
  for **2 seconds**, it sends its viewers on to find another way.
- A viewer told "no room here" chooses again, and for its first **ten** such answers in
  a row waits at most **1 second** before the next try.
- While watching, a viewer moves to a nearer node only when that node is at least **25
  ms** nearer, has been on every look for **20 s**, and the watch has been where it is
  for **60 s**. Two nodes do not trade places.

`docs/video-pipeline.md`, section 7.4, has the code's side (`node.rs`, `viewer.rs`).

### 4.9 Transfers are asked for, never pushed

A message never carries a file's bytes: it names the file, its size and its hash. The
one who wants it asks a member who has it, piece by piece (256 KB each, up to four at
once), and checks the result against the hash. The same holds for profile pictures,
sounds, a clip's video, and plugins with the games and apps in them (`plugin-offer`,
`plugin-piece`): the receiver asks, the holder answers. Nothing is sent unasked.

### 4.10 What is kept on this PC

Everything is in the profile's folder, sealed. Nothing is kept as plain JSON.

| File | Holds | Sealed with |
|---|---|---|
| `identity.bin` | the profile's keys | this Windows account (DPAPI) |
| `social.bin` | friends, invites, last records, the DHT key | DPAPI |
| `groups.bin` | the groups' logs and keys | DPAPI |
| `outbox.bin` | messages waiting for someone unreachable | DPAPI |
| `reads.bin` | how far each chat was read | DPAPI |
| `chats.key` | this PC's chat key | DPAPI |
| `chats\<room>\<number>.lines` | a saved chat's messages, one sealed line each | the chat key |
| `chats\<room>\saved.bin` | until when the room is kept | DPAPI |
| `cache\chats\<room>\<number>.lines` | the messages of chats that are not saved; cleared when the app closes | the chat key |

### 4.11 Choices considered and not taken

- **A hosted rendezvous or signaling service**: ruled out by the project.
  `aw-rendezvous` stays as an optional server a user may run themselves, and for tests;
  nothing uses one unless Settings names it.
- **A general peer-to-peer library**: the ones looked at solve this, but bring a large
  dependency tree and their own identity and transport, which would replace str0m and
  the sealed channel, and some default to a relay service their authors run. Taking only
  the idea (DHT records, hole punching, friends' relays) keeps the app's code and its
  Windows-native crypto.
- **An anonymity network**: strong anonymity, far too much delay for 60 pictures a
  second.
- **A friends-only mesh with no DHT**: works until two friends both change address with
  no mutual friend online; the DHT closes that gap.

---

## 5. What is built, step by step

`TESTING.md` is the plan for trying these between real PCs. The crates' own tests are
named with each step.

### Step 0: the base
The Settings › System › Network switch, the public address on any STUN answer, tokens
per member, group changes only from members, bounded parsers, invite use counts and
revoking.

### Step 1: envelopes over UDP, full ICE for outsiders (built)
`aw-transport/src/udpsig.rs`, as 4.4 says. `Route::Udp` beside `Direct`, `Rendezvous`
and `Via`; the card carries the media socket's addresses (`media`). Test:
`friends_link_and_watch_over_the_media_socket_alone` (one side's TCP port closed; the
other links over UDP, a sealed message is answered, a channel streams).

### Step 2: address records, asking around, one-way delivery (built)
`AddressRecord` in `aw-social`, as 4.2 says; `where`; the outbox and the copies that
ride back in a hello's answer. The node tells "our polls are answered" from "their
messages arrive", and the friend card says so when it is one way. Test:
`a_signed_record_of_where_a_member_is_spreads_and_cannot_be_forged`.

### Step 3: hole punching and IPv6 (built; the punch and IPv6 not measured)
The IPv6 socket and listener (`rtc::host_ip6`, `RtcHost::start_dual`), `relay-punch` and
`punch`, the port spray, the limits of 4.5. Tests: UDP signaling to an IPv6 address goes
out on the IPv6 socket; `route_to` and `host_ip6` by family; the spray; a punch passed
on only for the asker's own addresses; the path names.

Tried between two PCs on two networks (one with the router switch on, one with nothing
forwarded): the first is linked straight at its forwarded address over TCP, the second
over the media socket through both routers, and files go both ways. Not measured: a
punch passed on by a third party, IPv6, two routers that give every connection a new
port.

### Step 4: the Mainline DHT (built; not tried between two PCs on the real network)
`crates/aw-dht` wraps the `mainline` crate (no tokio). The app's `dht.rs` seals,
publishes and looks up records, mailbox notes and friend-code invites. The library
starts in client mode and may begin serving other nodes' queries when it finds the PC
reachable from the internet; the app has no setting for that. The switch is in Settings
› System › Network, on by default; off, friends are found only on the LAN, at last
addresses and through mutual contacts. Tests: `aw-dht` publishes and finds a record on
an in-process test network, the latest `seq` winning; the app's `dht.rs` checks that a
record opens only with its key and verifies, an invite opens only with its code, and a
note is used only while fresh.

### Step 5: friends' relays, PCP, requests through a friend (built; the relay not tried between real PCs)
`aw_turn::embedded` (the relay core on the node's media socket, a pool of eight relayed
ports the router is asked to forward as well, a token-bucket cap, per-user counts),
`Node::set_help_friends`, `relay_credentials_for`, `relay_status`, `set_relay_cap`,
`set_friend_relay`, `Reach.relays`. Each allocation has a port of its own because a
relay on one socket cannot tell "friend C sends to us" from "friend C sends to someone
else through us". The relay needs the verdict Open; an IPv6 address alone does not make
one. The relay carries friends' media, not their signaling: that goes through a friend's
node as `fwd`. PCP is `nat/pcp.rs`. Tests: `aw-turn` (data both ways through the pool,
the pool limit, the cap, users and bytes, a closed allocation freeing its port), `nat`
(PCP maps and unmaps, the order of the three, a moved forward noticed), and
`aw-transport` (a channel watched through a friend's relay with nothing but the relayed
address; polls and a watch through a friend who passes requests on).

### Step 6: forward secrecy and hardening (built)
Sessions (`aw-social/src/identity.rs`), the request budget, the generated-input tests,
and the threat model in `README.md`. The card says "Session key in use" while messages
with a friend go that way. A reader that lost a session (it restarted) answers "unknown
session"; the sender forgets it and sends once more under the long-lived secret, which
starts a new one.

### The quiet reconnect (built)
As 4.6 says. What still runs in the background toward people who are not linked: the
look at their DHT mailboxes every two minutes (which goes to the DHT, not to them), and
the hello once a minute to someone who answers us but cannot reach us. The cost of
quiet: two routers that forward nothing, with no mutual friend online, link within about
two and a half minutes of one side's try, or not until the next try.

---

## 6. Risks and what we do about them

| Risk | Answer |
|---|---|
| Both friends behind routers that give every connection a new port, or behind a provider's shared address, and no mutual friend who reaches both | One router switch on either side fixes it; IPv6 fixes it where both have it; a friend who reaches both carries requests and, with the relay on, media |
| The Mainline DHT is slow or unreachable | It is the fourth way to find someone, not the first; the others do not wait for it |
| A relaying friend's upload is eaten by someone's stream | One cap for the relay (8 Mbit/s unless changed), shown live; the friend can turn it off at any time; what the cap cannot carry is dropped and the viewer's quality adapts |
| Public STUN as an outside dependency | Stateless and interchangeable; two are listed; a friend's relay answers STUN too |
| Punching fails on some routers | Requests through a friend and a friend's relay are the fallback |
| A key file leaks | Sessions limit it to the identity; the README says how to make a new profile |
| A network that lets no UDP out | Not handled: TURN over TCP is not built |

---

## 7. What was decided

1. **The approach** (envelopes over UDP and full ICE, records through friends and the
   Mainline DHT, friends' relays) was approved and is built.
2. **The DHT** is on by default, with a switch: without it, "both changed address,
   nobody online" has no answer.
3. **A friend's relay** is a switch, off by default, because it costs the friend upload.
4. **Reconnects are quiet**: one try, then only on an event.
