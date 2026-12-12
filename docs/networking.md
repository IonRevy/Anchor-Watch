# Networking: the node, signaling, finding and reaching friends

This chapter describes how one copy of Anchor Watch finds and talks to another. It is written from the code as it stands. File names, types, functions and constants are given so each statement can be checked.

Media itself (how a picture gets to a viewer, the relay tree between viewers, outputs and ingests) belongs to other chapters. They are listed in one line each at the end.

## 1. Overview

Every running copy of the app is a **node**. A node is server and client at once. It has:

- a node ID: 16 lowercase hex characters, the hash of the profile's keys, the same on every run (`aw_proto::node::is_node_id`),
- a join code: 6 characters, new on every run (`aw_transport::code::JoinCode::random`),
- a TCP signaling port and a UDP media socket, both asked for at 47800 (`signal::DEFAULT_PORT`),
- one token per linked member: 32 lowercase hex characters, made once per run per member (`Node::token_for`).

Requests between nodes are small JSON messages. The same eight request kinds travel four ways:

1. HTTP/1.1 over TCP to the signaling port (`crates/aw-transport/src/signal.rs`).
2. Datagrams on the media socket (`crates/aw-transport/src/udpsig.rs`).
3. Through a rendezvous server that both sides have set (`route.rs`, `crates/aw-rendezvous`).
4. Through a friend both sides know, who passes the request on (`Route::Via`, the `Forward` trait, the app's `fwd` and `fwd-in` messages).

Above the node sits the app's `social` module (`apps/desktop/src-tauri/src/social.rs`). It knows who the friends and group members are, seals every message between them, decides when to try to reach someone, and keeps what could not be delivered.

The parts:

| Part | Where | Role |
|---|---|---|
| Wire types | `crates/aw-proto/src/lib.rs`, `node.rs`, `limit.rs` | Request and answer types, refusal reasons, protocol version |
| Node | `crates/aw-transport/src/node.rs` | Answers requests, checks who asks, tracks members, polls them |
| TCP signaling | `crates/aw-transport/src/signal.rs` | HTTP server and client |
| UDP signaling | `crates/aw-transport/src/udpsig.rs` | Requests over the media socket |
| Routes | `crates/aw-transport/src/route.rs` | `Route`, the rendezvous client and the registered host |
| Media socket | `crates/aw-transport/src/host.rs` | The UDP socket, datagram dispatch, STUN keepalive |
| LAN discovery | `crates/aw-transport/src/discovery.rs` | mDNS announcement and browser |
| Join codes | `crates/aw-transport/src/code.rs` | Code alphabet, parsing, links |
| NAT | `crates/aw-transport/src/nat/` | STUN, UPnP, PCP, NAT-PMP, the verdict |
| Network watch | `crates/aw-transport/src/netwatch.rs` | Address change, loss, return, wake |
| Relay client | `crates/aw-transport/src/relay.rs` | Wraps the TURN client |
| TURN | `crates/aw-turn` | Relay server (standalone and embedded), client, credentials |
| DHT | `crates/aw-dht`, `apps/desktop/src-tauri/src/dht.rs` | Records and mailboxes on the BitTorrent Mainline DHT |
| Rendezvous server | `crates/aw-rendezvous` | Optional server a user may run |
| Records | `crates/aw-social/src/social.rs` | `Reach`, `AddressRecord`, the DHT key |
| Reaching friends | `apps/desktop/src-tauri/src/social.rs` | Hello rounds, punches, forwarding, presence, outbox |
| Wiring | `apps/desktop/src-tauri/src/host.rs`, `main.rs`, `settings.rs` | Starts the node, follows the network, settings |

## 2. The node

### 2.1 Start

`start_node` in `apps/desktop/src-tauri/src/host.rs` calls `Node::start` with this `NodeConfig`:

| Field | Value |
|---|---|
| `id` | The identity's ID (from `identity.bin`) |
| `name` | The user's name, or "Anchor Watch user" |
| `code` | `JoinCode::random()` |
| `preferred_port` | `DEFAULT_PORT` (47800) |
| `max_viewers` | `MAX_VIEWERS` = 8 (`host.rs` of the app) |
| `advertise` | `true` |
| `internet` | `false` at start; turned on afterwards if the setting says so |
| `forward_ports` | `true` unless the debug variable `AW_NO_PORT_FORWARD` is set |
| `rendezvous` | `rendezvous_url(settings)` |
| `relay_only` | `true` only with the debug variable `AW_FORCE_RELAY` |
| `stun_servers` | `nat::stun::DEFAULT_SERVERS` |
| `relay_slots` | `DEFAULT_RELAY_SLOTS` = 2 |
| `ipv6` | `true` |

`Node::start` then does, in order:

1. Starts the media socket (`RtcHost::start_dual`): UDP at `(local ip, 47800)`, or a port the system picks if that is taken. An IPv6 socket on the same port is opened when possible.
2. Makes a 32-byte random relay secret for this run.
3. Starts the signaling server (`SignalServer::start`): TCP `0.0.0.0:47800`, or port 0 if taken, and `[::]` on the same port if possible.
4. Gives the media socket its handler for UDP requests.
5. Starts a "stun lookup" thread that resolves the first STUN server (IPv4 only, `first_stun_server`).
6. Starts the mDNS `Advertiser`.
7. Starts the "node poller" thread.
8. Calls `set_rendezvous`, and `set_internet` if configured.

The app calls `node.set_internet(true)` on its own thread ("internet on") when the setting `live.internet` is true, because resolving the STUN server's name can take seconds and the caller is Tauri's setup hook.

### 2.2 The card and the status

A node describes itself with a `NodeCard` (`aw-proto/src/node.rs`):

| Field | Meaning |
|---|---|
| `id` | Node ID |
| `name` | User's name |
| `code` | This run's join code |
| `addresses` | TCP signaling addresses (`ip:port`) |
| `rendezvous` | The rendezvous server's URL, if set |
| `media` | UDP media socket addresses |

`NodeStatus` is the answer to a `node` request: `version`, `node` (the card), `channels`, `relays`, `showsHevc`, `sharesHevc`, `sounds`, `hostTimeMs`.

`PROTOCOL_VERSION` is 3 (`aw-proto/src/lib.rs`). A node of another version is refused.

### 2.3 Join codes

`crates/aw-transport/src/code.rs`:

- Alphabet: `23456789ABCDEFGHJKMNPQRSTVWXYZ` (30 characters).
- Length: `LEN` = 6, so 729 million codes.
- Made with rejection sampling (bytes below 240 only), so each character is equally likely.
- Shown as `K7Q-4MZ`. Parsing ignores case, dashes and spaces.
- Link form: `anchorwatch://join/K7Q4MZ?at=192.168.1.20:47800`.

The code is new on every run. A member who holds an old code gets `WrongCode`; the poller reads that from every route as "they restarted".

## 3. Request types and who may make them

### 3.1 The eight kinds

| Kind | TCP route | Body type | Answer | Who may ask |
|---|---|---|---|---|
| `info` | `GET /v1/info?code=&channel=&streamer=` | query | `HostInfo` | On the LAN: anyone, without the code. From outside: only with the code. A scoped channel shows only its track count. |
| `join` | `POST /v1/join` | `JoinRequest` | `JoinResponse` | Needs matching version and code. A request that names a member must carry that member's token. Scope, seats and room membership are checked. |
| `leave` | `POST /v1/leave` | `LeaveRequest` | empty | Needs the session token from the join. |
| `node` | `POST /v1/node` | `NodeAsk` | `NodeStatus` | Needs the code. A member with a valid token sees the channels it may see; a stranger sees only unscoped ones. |
| `thumb` | `POST /v1/thumb` | `ThumbAsk` | `Blob` | Needs the code. Checked with `may_watch`. |
| `sound` | `POST /v1/sound` | `SoundPlay` | empty | Needs the code. Members only; `token` is a required field. |
| `bite` | `POST /v1/bite` | `BiteAsk` | `Blob` | Needs the code. Members only. With `copy`, one per 10 seconds per person (`aw_proto::limit::EVERY`). |
| `peer` | `POST /v1/peer` | sealed envelope | sealed envelope | Handed to the app's `PeerHandler`. The seal says who sent it. No code needed (the UDP call sends code `""`). |

Any other path answers 404. `signal::relayed(kind, body, code)` maps the same eight kinds when they arrive over UDP, from the rendezvous server, or passed on by a friend.

### 3.2 Who is asking

`Node::asker()` sorts every request that names a sender (`from`, `token`):

| `Asker` | When |
|---|---|
| `Member` | `from` is a linked member and `token` equals the one issued to it (compared in constant time) |
| `Stranger` | no `from`, or an ID the node does not know |
| `Unproven` | a known member's ID with no token or a wrong one |
| `Impostor` | `from` is the node's own ID |

For `join`, `Unproven` and `Impostor` are refused with `BadRequest` ("did not show the token") and counted as a wrong code (`bad_proof`).

Where a request came from is kept as an `Origin`: `Direct` (TCP), `Udp`, `Rendezvous` or `Forwarded`. The app's handler gets a `PeerFrom { ip, rendezvous, via, udp }`.

### 3.3 Outsiders, guessing and the request budget

`handle_from` treats a request as coming from an **outsider** when its address is not on a local network, or when it came through the rendezvous server or a friend.

| Constant (`node.rs`) | Value | Meaning |
|---|---|---|
| `MAX_GUESSES` | 10 | Wrong codes from one address per window before it is refused ("Wait ten minutes") |
| `MAX_GUESSES_WITHOUT_ADDRESS` | 100 | The same for requests with no address (rendezvous), counted together |
| `GUESS_WINDOW` | 600 s | The window for both |
| `MAX_GUESSERS` | 4096 | Addresses tracked |
| `MAX_REQUESTS` | 2000 | Requests from one outside address per window; over it the answer is `Busy` |
| `MAX_REQUESTS_WITHOUT_ADDRESS` | 5000 | The same for requests with no address |
| `REQUEST_WINDOW` | 10 s | The window for the request budget |

IPv6 addresses are counted by their /64. Requests passed on by a friend (`Origin::Forwarded`) are not counted here; the forwarding friend has its own budget (section 9). A `peer` message the app refuses with `WrongCode` counts as a guess.

### 3.4 Refusals

`RefusalReason` and the HTTP status each maps to (`signal::status_of`):

| Reason | Status |
|---|---|
| `WrongCode` | 403 |
| `Full` | 503 |
| `Busy` | 503 |
| `Ended` | 410 |
| `TooOld` | 426 |
| `BadRequest` | 400 |

### 3.5 Join details that concern reaching

- The join calls `rtc.offer(.., 5 s)`.
- Outsiders get the full ICE treatment (`full_ice`).
- Seats come from `ChannelLimit::Direct` or `ChannelLimit::Relay` (`DEFAULT_DIRECT_SLOTS` = 1, `DEFAULT_RELAY_SLOTS` = 2).
- A join into a room (voice channel or call) may wait up to `ROOM_WORD_WAIT` = 1500 ms for the room's membership to arrive. At most `MAX_ROOM_WAITERS` = 4 wait at once, and never on the rendezvous poll thread.

The rest of the join (tracks, passing a channel on between viewers, `FIRST_TRIES`, `DEDICATED_AFTER`, `SEND_ON_AFTER`, the `REORDER_*` constants) belongs to the media chapter (`video-pipeline.md`, section 7.4).

## 4. Signaling over TCP

`crates/aw-transport/src/signal.rs`. Plain HTTP/1.1, one request per connection (`Connection: close`), one thread per connection.

| Constant | Value |
|---|---|
| `DEFAULT_PORT` | 47800 |
| `MAX_BODY` | 1 MiB |
| `MAX_RESPONSE` | 4 MiB |
| `MAX_HEAD` | 8 KiB |
| `CONNECTION_TIMEOUT` | 5 s |
| `REQUEST_DEADLINE` | 10 s |
| `MAX_IN_FLIGHT` | 32 |
| `MAX_IN_FLIGHT_PER_ADDRESS` | 8 |
| `ACCEPT_POLL` | 50 ms |

Server-side errors before the handler runs: 400 (malformed), 408 (too slow), 413 (body too large, refused before it is read), 431 (head too large). Chunked bodies are refused.

Client functions: `info` (three samples; the one with the best round trip also gives the clock offset), `probe`, `join`, `call`, `leave` (500 ms). Errors are `SignalError::Unreachable`, `Refused` or `Protocol`.

Nothing on this path is encrypted by the transport. `peer` bodies are sealed by the app; `info`, `join`, `node`, `thumb`, `sound` and `bite` are readable on the wire.

## 5. Signaling over UDP

`crates/aw-transport/src/udpsig.rs`. The same requests, carried on the media socket, so a node whose TCP port is closed can still be asked once its router lets UDP through.

### 5.1 Datagram format

The first byte tells signaling from everything else on the socket. `is_signal` reserves 64 to 79.

| Kind | Byte |
|---|---|
| `REQUEST` | 64 |
| `REPLY` | 65 |
| `ACK` | 66 |
| `CHALLENGE` | 67 |
| `REQUEST_WITH_COOKIE` | 68 |

Header, `HEADER` = 14 bytes, big endian: kind (1), `VERSION` = 1 (1), message ID (8), fragment index (u16), fragment count (u16). A request with cookie carries `COOKIE_LEN` = 16 bytes after the header.

Payload JSON: a request is `{"k": kind, "c": code, "b": body}`; a reply is `{"s": status, "b": body}`.

### 5.2 Constants

| Constant | Value | Meaning |
|---|---|---|
| `FRAGMENT` | 1150 bytes | Payload per datagram |
| `MAX_REQUEST` | 1 MiB | Largest request |
| `MAX_REPLY` | 4 MiB | Largest reply |
| `MAX_FRAGMENTS` | `MAX_REPLY / FRAGMENT`, rounded up | Fragment count limit |
| `WINDOW` | 32 | Starting window, and the floor after a loss |
| `MAX_WINDOW` | 512 | Largest window |
| `KEPT_WINDOW` | 128 | Largest window remembered for an address |
| `WINDOW_KEPT` | 10 s | How long a window is remembered |
| `RESEND` | 250 ms, 500 ms, 1 s, 2 s, then every 2 s | Resend timer |
| `REPLY_KEEP` | 10 s | A finished reply is kept this long for duplicates |
| `ASSEMBLY_LIMIT` | 15 s | A half-received message is dropped after this |
| `MAX_IN_FLIGHT` | 32 | Requests being answered at once |
| `MAX_ASSEMBLING` | 256 | Messages being put together at once |
| `MAX_ASSEMBLING_PER_SENDER` | 4 | The same, per sender |
| `MAX_OUTGOING` | 1024 | Outgoing messages held |
| `MAX_PROVEN` | 4096 | Addresses remembered as proven |
| `PROVEN_FOR` | 600 s | How long an address stays proven |
| `MAX_CHALLENGED` | 4096 | Challenge entries held |

### 5.3 Proof of receipt and the amplification limit

A stranger's address in a UDP datagram can be forged. Before a node keeps anything or sends anything large, the sender must show it receives at the address it claims.

1. The caller sends its request fragments (`call()`), with a cookie if it already holds one for that address.
2. A request from an address that is not proven gets one `CHALLENGE` per datagram. A challenge is 30 bytes (header plus cookie), never larger than the datagram that caused it. Nothing of the request is kept; only a cookie entry is made. Entries that are never used expire after `ASSEMBLY_LIMIT` in `tick`.
3. The caller's `on_challenge` stores the cookie, rewrites its fragments as `REQUEST_WITH_COOKIE` and sends them again. The window is not cut for this. A challenge is ignored if any fragment was already acknowledged or if it comes from another source than the request went to.
4. A request with the right cookie marks the address proven for `PROVEN_FOR` (600 s). Requests from it skip the cookie round until then.

So an unproven sender can make a node send at most as many bytes as it sent, to the address it named. The test "stranger gets one challenge per datagram and nothing kept" covers this.

### 5.4 The fragment window and retransmission

Sending (`Sending::advance`): fragments up to `acked_count + window` are sent. Every fragment is acknowledged on its own with an `ACK`.

- **Growth.** Each acknowledgment grows the window: by one while below the threshold (slow start), by one per window's worth above it. The ceiling is `MAX_WINDOW`.
- **Fast retransmit.** When a later fragment is acknowledged while earlier ones are not, the earlier ones are sent again once ("hurried"), and `lost()` halves the window, to no less than `WINDOW`. This happens once per burst (`cut_before`).
- **Timer.** If nothing is acknowledged, `resend` sends every sent and unacknowledged fragment again and halves the window. The timer follows `RESEND`. Any progress sets it back to 250 ms.
- **Memory.** The window reached at the end of a reply longer than `WINDOW` fragments is remembered for that address (`state.windows`), capped at `KEPT_WINDOW`, for `WINDOW_KEPT`. The next reply to that address starts there. The window is learned from outgoing replies only, not from requests.

Receiving:

- A reply is acknowledged only if it matches a pending request's ID and source address.
- A duplicate request that arrives after its reply was made gets the reply again (`send_all` if the reply was fully acknowledged, else `resend`). While a request is still being handled, duplicates are suppressed (the `answering` set).
- Requests are answered on a thread named "udp signaling". Over `MAX_IN_FLIGHT` the answer is a `Busy` refusal. Before the node has set its handler the answer is `Busy`, "This node is still starting." A reply larger than `MAX_REPLY` becomes `BadRequest`.

`tick` runs about every 100 ms from the media session's loop. IPv6 destinations go out on the IPv6 socket (`socket6`).

### 5.5 Knocks

`knock(to)` sends an `ACK` with ID 0 and index 0. It carries nothing. Its only use is to make or keep a mapping in the sender's router toward `to`.

### 5.6 The media socket's dispatch order

`crates/aw-transport/src/host.rs` reads every datagram and tries, in this order:

1. From the relay server this node is a client of: unwrap it (`through_relay`).
2. First byte 64 to 79: `udp.receive` (signaling).
3. From the STUN server while an answer is pending: the STUN answer.
4. STUN-shaped, on the IPv4 socket, and the embedded relay runs: `relay.handle`.
5. Everything else: the WebRTC sessions (str0m).

Other constants there: `REFLEXIVE_EVERY` = 20 s (every 2 s until the first answer), `VIEWER_SILENCE_LIMIT` = 6 s, `CONNECT_LIMIT` = 15 s, `SEAT_GRACE` = 120 s, `RELAY_RETRY_MIN` = 5 s, `RELAY_RETRY_MAX` = 60 s. The loop wakes at least every 100 ms.

## 6. Routes and members

### 6.1 Routes

`Route` (`route.rs`) is one way to send requests to one node:

| Variant | `describe()` | Carries |
|---|---|---|
| `Direct` | `addr` | TCP |
| `Udp` | `addr (udp)` | The media socket |
| `Rendezvous` | `name (rendezvous)` | The rendezvous server |
| `Via` | `via <id>` | A friend who forwards (`Forward` trait) |

The app names a route for the page with `path_name` in `social.rs`: `lan`, `direct`, `udp`, `rendezvous` or `via`. An IPv6 address over the media socket is named `direct`.

### 6.2 Linking

A member is linked with `Node::link_peer_reached(card, token, reached)`. It adds or refreshes the member, stores the token the member issued (if it is a valid token), sets the route that just worked, marks the member as heard from, and wakes the poller. A `Via` route never replaces a direct route that works.

`Node::forget(id)` removes the member and its token and evicts its viewers.

Tokens are exchanged inside sealed `hi` messages (`nodeToken` in `hi_payload`). They last for the run. After a restart the other side's requests fail until a new hello.

### 6.3 The poller

The "node poller" thread asks each linked member for its status.

| Constant (`node.rs`) | Value | Meaning |
|---|---|---|
| `POLL_EVERY` | 2 s | Round interval |
| `POLL_TIMEOUT` | 1500 ms | Per request |
| `AWAY_AFTER` | 10 s | `online()` is false after this long without an answer |
| `QUIET_AFTER` | 120 s | `stale()`: no more polls and no more knocks |
| `KNOCK_EVERY_ROUNDS` | 7 | A knock about every 14 s |
| `MAX_CARD_ADDRESSES` | 8 | Addresses kept from a member's card, per list |

`routes_for` gives a member's possible routes: `Direct` for each address on its card, `Udp` for each media address, and `Rendezvous` only when the member's rendezvous URL equals this node's.

`poll_one`:

1. The route that worked last is asked alone.
2. If it fails, all other routes are asked in parallel.
3. `WrongCode` from every route means the member restarted with a new code.
4. An answer counts only if its version matches and `status.node.id` equals the member's ID.
5. On success the member's card is replaced by the one it sent (cut to 8 addresses per list), with the address that answered first.

Round-trip time is the minimum of the last five samples.

`knock_members` sends a knock to the non-local media addresses of every member that is not stale. This keeps the router's mapping toward them open.

A member that stops answering is therefore asked every 2 s on all its routes for up to 120 s, then left alone until something links it again.

## 7. Finding nodes on the same network

`crates/aw-transport/src/discovery.rs`, using mDNS.

- Service type: `SERVICE_TYPE` = `_anchorwatch._tcp.local.` with TXT keys `v`, `name`, `code`, `node`.
- Instance name `anchorwatch-<CODE>`, host name `anchorwatch-<code>.local.`
- One mDNS daemon is shared by the `Advertiser` and the `LanBrowser`.
- The browser accepts only local-network IPv4 addresses and only `v` equal to `PROTOCOL_VERSION`.
- It probes what it finds: `PROBE_EVERY` = 3 s, `PROBE_TIMEOUT` = 600 ms, at most `MAX_CANDIDATES` = 64.

A `LanHost { name, code, address, node }` is a hint. The announcement is not signed. The hello that follows is sealed, so a false announcement can waste a try and nothing more.

The app's tick (section 10.2) compares the set of node IDs seen on the LAN with the last set. A contact that newly appears is tried at once.

## 8. Being reachable from other networks

### 8.1 The reflexive address

The media socket sends a STUN binding request to the first server of `nat::stun::DEFAULT_SERVERS` (`stun.cloudflare.com:3478`, then `stun.l.google.com:19302`): every 2 s until the first answer, then every `REFLEXIVE_EVERY` = 20 s. The address that comes back is put on the card's `media` list. This runs whether or not "let friends in" is on. The 20 s request also keeps the router's mapping to the STUN server open, and `Node::internet_heard()` (time of the last answer) is how the app tells that the internet is there.

`rtc::host_ip()` finds the local address by asking the system for the route to `8.8.8.8:80` on a UDP socket; no packet is sent. `host_ip6()` does the same toward `2001:4860:4860::8888` and leaves out local addresses, Teredo (`2001:0::/32`) and 6to4 (`2002::/16`).

### 8.2 Letting friends in (`set_internet`)

`Node::set_internet(true)` (`turn_on`):

1. Registers on the rendezvous server, if one is set.
2. If "Help friends connect" is on, binds `RELAY_POOL` = 8 extra UDP sockets for the relay.
3. On a thread named "internet", calls `nat::open(ip, signal_port, media_port, pool_ports, stun, Routers::default())`.
4. A generation counter drops the result if the switch was turned again meanwhile.

`nat::open` returns a `Verdict`:

| Verdict | Meaning | What the node does |
|---|---|---|
| `Open { signal, media, method, pool }` | The router forwards, and STUN confirms the router's external address is public | Sets `public_media` and `public_signal`; starts the relay if wanted |
| `Shared { router_ip, public_ip }` | The router's own address is not public (a provider's shared address, or a second router) | Nothing is published |
| `NotForwarded { public_ip, local_ip, reason }` | No router answered or it refused | The public IP is still published with the local port numbers, for a forward made by hand |
| `Offline { reason }` | No answer from STUN | Nothing |

`is_public` treats the shared range `100.64.0.0/10` as neither public nor local.

### 8.3 Port forwarding

`crates/aw-transport/src/nat/portmap.rs`. Tried in order: UPnP IGD, then PCP, then NAT-PMP.

| Constant | Value |
|---|---|
| `LEASE` | 3600 s |
| Renewal | at half the lease, at least 30 s |
| `ALTERNATIVES` | 10 external ports tried (never below 1024) |
| `RETRY_AFTER` | 60 s |
| `LOST_AFTER_FAILURES` | 2 |
| `Routers::default()` timeout | 3 s |

- UPnP is found by SSDP at `239.255.255.250:1900`. A device description on another machine than the one that answered is not followed. Error 725 (only permanent leases) makes a forward with lease 0 and no renewal thread. Error 718 (conflict) moves to the next external port.
- PCP and NAT-PMP go to the default gateway on port 5351.
- The signaling port (TCP) and the media port (UDP) are forwarded. The eight relay pool ports are extra and optional.
- Dropping the forward removes it from the router, unless `leave_in_place` is set (used when a newer attempt has taken over).
- `on_lost` tells the node when renewals fail twice; the node then withdraws its public addresses.

`Node::rebind(ip)` (address changed) and `Node::woke()` (the PC woke) both run `restart_internet`.

### 8.4 Network changes

`netwatch.rs` (Windows only) looks every `LOOK_EVERY` = 1 s and emits `NetEvent`:

| Event | When |
|---|---|
| `AddressChanged { to, .. }` | The local address is another one |
| `Lost` | No address |
| `Back(to)` | An address again |
| `Woke` | `GetTickCount64` and `QueryUnbiasedInterruptTime` drifted apart: a gap over `WAKE_GAP` = 5 s with at least `SLEPT_AT_LEAST` = 2 s asleep |

`follow_network` in the app's `host.rs` subscribes: `AddressChanged` and `Back` call `node.rebind(to)`; `Woke` calls `node.woke()`; `Lost` does nothing.

### 8.5 Ports and the firewall

| Port | Protocol | Use |
|---|---|---|
| 47800 (or a free one) | TCP | Signaling |
| 47800 (or a free one) | UDP | Media socket: WebRTC, UDP signaling, STUN, the embedded relay's control |
| 8 ports the system picks | UDP | Relay pool, only while "Help friends connect" is on |
| 5353 | UDP | mDNS |
| a port the library picks | UDP | The DHT, while it is on (not determined from the app's code; `DhtSettings::default()` sets none) |
| 47900 | TCP | `aw-rendezvous` default listen address (`--listen 0.0.0.0:47900`) |
| 3478 | UDP | `aw-rendezvous --relay` (`--relay-port` changes it) |

The app's code contains no firewall rule handling. It relies on the Windows Defender Firewall prompt the first time it listens. Outgoing traffic needs no rule; hole punching works through the answers to outgoing datagrams.

## 9. Reaching a friend

All of this is in `apps/desktop/src-tauri/src/social.rs` unless said otherwise.

### 9.1 What is known about a contact

`Reach` (`aw-social/src/social.rs`): `addresses` (TCP), `rendezvous`, `media` (UDP), `relays` (IDs of friends who relay for the node). `Reach::sanitized` keeps only real `ip:port` values (no duplicates, no unspecified or multicast address, no port 0), at most `MAX_ADDRESSES` = 8 per list, a rendezvous URL of at most `MAX_RENDEZVOUS` = 256 characters, and at most `MAX_RELAYS` = 8 relay IDs. Everything a peer says about where someone is goes through it.

Contacts are friends, the other members of the user's groups, and people the user sent a friend request to (`SocialData::contacts`), without blocked people.

### 9.2 The ways

`Way` is `Tcp(addr)`, `Udp(addr)` or `Via(friend id)`. `ways_to(id, reach)` lists, in order:

1. the contact's node as seen on the LAN, when an mDNS host carries its node ID,
2. each TCP address in its reach,
3. each UDP media address in its reach.

The rendezvous server is not one of the hello's ways. It is used only by the node's poller and by joins, and only when both sides set the same URL.

### 9.3 The hello

`hello_at(id, keys, way, first)` sends a sealed `hi` (`hi_payload`) with a timeout of 2500 ms. The payload holds:

| Key | Content |
|---|---|
| `card` | This node's `NodeCard` |
| `nodeToken` | The token the other side must show this node |
| `presence` | What this user shows now |
| `groups` | Shared groups and their versions |
| `record` | This node's signed `AddressRecord`; with the DHT key only for a friend or group member |
| `got` | IDs of messages they kept for us that have arrived |
| `relay` | Credentials for this node's relay, or null |

The answer is the other side's `hi_payload`, plus `queued` (copies of messages that waited for us). On an answer the caller checks `card.id`, takes queued messages, links the node (`take_card`), takes the record, relay and presence, clears `presence_told` for them, merges differing groups, flushes its own outbox for them, and sends a `got` message for what the answer brought.

On the receiving side (`on_hi`): `fix_card` puts the address the request came from first on the card (not when it came through a server or a friend). A hello that came over UDP from another network makes that source address the route back (`Way::Udp`), because the sender's router has just opened toward us. A hello that came through a friend makes that friend the route back.

### 9.4 One attempt, in order

`attempt(id)` is the whole try at one contact. Timing is as the code has it.

1. **Already linked.** If the node counts them online, one hello goes out so they get the current card: by our own direct route alone if it answers, else by every way. The attempt ends here.
2. **First round** (`Round::First`). A hello on every way from `ways_to`, all at once, each on its own thread, each with the 2500 ms timeout. The first answer links; the others are ignored. No friends are used in this round.
3. **Ask for a punch.** Only if the contact has media addresses. `ask_punch` asks up to three go-betweens (`go_betweens`: contacts online, in a group with both, and not themselves reached through someone) to pass a `relay-punch` on. If none passed it, a note is left in the DHT mailbox (`dht_leave_note`). Then the attempt sleeps 2 s.
4. **Second round** (`Round::AfterPunch`). UDP ways only (the TCP addresses have just timed out), plus up to two go-betweens as `Way::Via`.
5. **Look for a newer record.** `ask_around` asks up to five online contacts `{"t":"where","id":id}`. If that brings nothing newer, `dht_lookup` reads their record from the DHT.
6. **Third round** (`Round::NewRecord`). Only if step 5 found a newer record: every way of the new reach, plus up to two go-betweens.
7. **Hold open.** If a note was left in step 3 and they are still not linked, `hold_open` knocks on their non-local media addresses every `HOLD_OPEN_EVERY` = 15 s for `HOLD_OPEN_FOR` = 150 s, or until they are linked.

After that nothing more is sent to them until one of the triggers in section 10.

A full failed attempt therefore takes about 2.5 s + 2 s + 2.5 s, plus the `where` and DHT lookups, plus another 2.5 s if a newer record turned up.

### 9.5 Limits on attempts

| Constant | Value | Meaning |
|---|---|---|
| `MAX_RECONNECTS` | 8 | Attempts running at once; the rest wait in `reconnect_queue` |
| `RECONNECT_COOLDOWN` | 20 s | A contact tried this recently is skipped (for `Try::Launch` and `Try::Asked`) |
| `MAX_TRIES_IN_FLIGHT` | 64 | Hellos in flight from punches |
| `CALL_TIMEOUT` | 3 s | An ordinary sealed request |
| `FORWARD_TIMEOUT` | 8 s | A forwarded request's second hop |

`Try` says why contacts are being tried: `Launch` (skips linked or recently tried), `Asked` (the same, and moves the contact to the front of the queue), `Again` (skips linked), `Everyone` (skips nobody). A worker that panics is caught (`catch_unwind`) and neither the worker nor its count is lost.

### 9.6 The hole punch

Two routers that forward nothing let a datagram in only from an address their own PC has just sent to. A punch makes both sides send at about the same moment.

Passing a punch on (`on_relay_punch`, at the go-between):

1. The asker and the target must share a group with the go-between (`mutual`).
2. The asker's record must be signed by the asker.
3. Every public IPv4 address in the record must be the asker's own (`public_addresses_are_own`): the address the request came from, or one of the go-between's own when the asker is on its LAN. Through the rendezvous server the source is unknown and nothing passes.
4. The target must be online from the go-between.
5. Rate: one per (asker, target) pair per `RELAY_PUNCH_EVERY` = 10 s, and at most `RELAY_PUNCHES_PER_ASKER` = 3 targets per asker in that time.
6. The go-between sends `{"t":"punch","from":asker,"record":record}` to the target on a thread and answers `{"passed": true}`.

Receiving a punch (`on_punch`): the sender and `from` must share a group with us, the record must be signed by `from`. Then `punch_toward(from, keys, record)`.

`punch_toward`:

- does nothing if they are already online,
- runs at most once per `PUNCH_ACCEPT_EVERY` = 10 s per contact,
- builds its targets with `spray(reach, ipv6)`: each media address (IPv6 only if this node has IPv6), and for the first public IPv4 address also the next `PORT_SPRAY` = 4 port numbers, at most `MAX_PUNCH_WAYS` = 10 in all,
- sends a hello to each target in parallel.

The port spray is for routers that give each destination the next port number. Two routers that give every destination an unrelated port are not handled; there is no further fallback in the code.

Timing as built: the asker's first round has already sent to the target's media addresses, which opened the asker's router. The target's hellos then arrive through that opening. The asker's own second round starts after the fixed 2 s sleep. There is no clock agreement between the two sides.

### 9.7 Through a friend (forwarding)

When none of a contact's addresses answers, a friend who reaches them carries requests both ways.

- The asker sends `{"t":"fwd","to":id,"kind":kind,"body":body}` to the friend (`forward`), with the caller's timeout plus 2 s.
- The friend (`on_fwd`) checks: `to` is a node ID and not itself; `kind` is one of the eight; asker and target share a group with it; the target is online; the target is not itself reached through someone ("nothing goes round in circles"); the body is at most `MAX_FORWARD_BYTES` = 512 KiB; the asker's budget holds.
- The friend sends `{"t":"fwd-in","from":asker,"kind":kind,"body":body}` to the target with `FORWARD_TIMEOUT` = 8 s.
- The target (`on_fwd_in`) checks that sender and `from` share a group with it. A `peer` body must name `from` as its sealed sender, and is then handled with `PeerFrom { via: Some(friend) }`. Any other kind goes to `Node::carried_in`, as a request from the rendezvous server would.
- A message that arrived through a friend may not itself be `fwd` or `fwd-in` ("not passed on twice").

Budget per asking contact (`forward_budget`): `FORWARD_PER_WINDOW` = 60 requests and `FORWARD_BYTES_PER_WINDOW` = 4 MiB per `FORWARD_WINDOW` = 10 s. Answer bytes are charged to the same budget after the fact.

The node uses such a friend as `Route::Via` through `ViaFriend`, which implements `Forward`. So polls, joins and thumbnails also travel this way.

Call signaling (`rtc`) has its own use of this: `Social::rtc` tries the remembered go-between first, then the direct request, then every go-between at once with `RTC_VIA_TIMEOUT` = 4 s. With no way at all the signal waits up to `RTC_WAITS` = 15 s (at most `RTC_WAITING_MOST` = 8) and goes back in the answer to the other side's next signal.

### 9.8 Asking where someone is

`on_where` answers `{"record": ...}` with the latest signed record it holds, only when the asker and the person asked about share a group with it. Otherwise the record is null, with no sign of whether the person is known.

## 10. What triggers a reconnect, and what never does

### 10.1 The rule

The module's documentation states it: contacts are tried once at start and when this PC's connection changed. After that, nothing more goes to someone who did not answer until the user acts or the contact reconnects.

### 10.2 The tick

`Social::run` loops every `TICK_EVERY` = 3 s. Each tick:

1. `tell_presence` (section 12).
2. `note_my_reach` (section 11.2).
3. Works out `moved` (the node's local IP differs from last tick), `woke` (more than 30 s since the last tick by the wall clock) and `internet` (`node.internet_heard()` less than 45 s ago).
4. Runs the triggers below.
5. `flush_outboxes`, saves the outbox, `refresh_relays`, `refresh_codes`.
6. Every 60 s: expires old chat entries.

### 10.3 Triggers

| Trigger | What runs | Who is tried |
|---|---|---|
| App start, after `LAUNCH_DELAY` = 6 s | `reconnect_all(false)` (`Try::Launch`) | Every contact not linked |
| This PC's address changed | `reconnect_all(true)` (`Try::Everyone`) | Every contact, linked or not |
| This PC woke | the same | the same |
| The internet came back (STUN answers again after it had not) | the same | the same |
| Second pass after any of the above | `Try::Again`, once the queue is empty or after 180 s | Contacts still not reached, if a go-between is now online |
| A contact's node appears on the LAN | `reconnect_with(.., Try::Asked)` | That contact |
| The user opens a chat or writes in it | `reconnect_room` (`Try::Asked`) | A friend's chat: that friend. A group: its members, only when none of them is online. |
| Every `ONE_WAY_HELLO_EVERY` = 60 s | `hello_one_way` (`Try::Everyone`) | Only contacts who answer us but whose requests never reach us (`reachability == (true, false)`) |
| A punch passed on by a friend | `punch_toward` | The contact who asked |
| Every `MAILBOX_EVERY` = 120 s | `read_mailboxes` | DHT lookups only; a fresh note leads to `punch_toward` |
| Their hello arrives | `on_hi` | They are linked from their request |

### 10.4 What never triggers one

- No timer retries a contact who did not answer. The only repeating traffic toward an unreachable contact is: the node's polls for the first 120 s after it stopped answering (`QUIET_AFTER`), the knocks of `hold_open` for 150 s after a note was left, and the DHT mailbox lookups, which go to the DHT and not to the contact.
- A queued message does not start an attempt by itself. Writing it does (through the chat), once.
- Presence changes never try anyone out of reach.
- `Lost` from the network watch does nothing.

Whether a newly learned record of a contact (from a group merge or a `where` answer outside an attempt) starts an attempt was not found in the code read for this chapter; inside `attempt` it leads to the third round only.

## 11. The address record and the DHT

### 11.1 The record

`AddressRecord` (`crates/aw-social/src/social.rs`), serialized in camelCase:

| Field | Meaning |
|---|---|
| `seq` | Counts up with every change. `next_record_seq` is one past the last and never below the time in ms, so a lost `social.bin` cannot make it go back. |
| `tsMs` | When the node made it, by its clock |
| `reach` | The sanitized `Reach` |
| `find` | Base64 of the node's 32-byte discovery public key (ed25519) |
| `dht` | Base64 of the 32-byte key the DHT copy is sealed with. Optional, and not under the signature. |
| `sig` | The node's signature over `{id, seq, ts, reach, find}` in that order |

`is_sound` requires: the reach equals its sanitized form, at most `MAX_RECORD_MEDIA` = 4 media addresses, a whole-number time not more than `REACH_AHEAD_MS` = 24 h in the future, and well-formed keys. `is_signed_by(id, keys)` requires soundness and a valid signature. A later `seq` wins everywhere (`newer_than`, `take_record`).

Records travel in `hi` messages, in group entries, in `where` answers, in punches and on the DHT. `for_dht()` is the same record without the `dht` key; it still verifies. Someone who only received a friend request gets the `for_dht()` form.

### 11.2 When a record is made and published

`note_my_reach` runs every tick. `reach()` collects the card's addresses, rendezvous and media, plus the IDs of friends whose relay credentials are fresh. When the reach or the keys changed, a new record is made with `AddressRecord::make(me, next_record_seq, dht::fitting(reach), find, Some(dht_key))`.

It is published on the DHT, on a thread:

- when it is new,
- every `DHT_REPUBLISH_EVERY` = 1 h,
- `DHT_RETRY_AFTER` = 30 s after a failed publish.

`aw-dht` has `REPUBLISH_EVERY` = 3600 s with the same meaning.

### 11.3 Keys and sealing

There are two keys.

- The **discovery key** is an ed25519 key pair made from the identity's `find_seed` (`DiscoveryKey::from_seed`). Its public half is the record's `find` and the DHT address the record sits under. It is not the node ID.
- The **DHT key** is 32 random bytes kept in `social.bin` (`SocialData::my_dht_key`). It goes only to friends and group members.

What is stored (`DhtClient::publish` in the app's `dht.rs`): the `for_dht()` record as JSON, sealed with AES-GCM under the DHT key, with a random nonce and the owner's discovery public key as associated data. So a value copied to another key does not open. `SEAL_OVERHEAD` is the nonce length plus 16.

It is a BEP 44 mutable item under the discovery key, with no salt, and `seq` equal to the record's. The same `seq` and key are republished as identical bytes. `aw-dht`'s `publish` does not use compare-and-swap.

The DHT value limit is `MAX_VALUE` = 996 bytes. `dht::fitting` cuts a reach to fit before it is signed: the rendezvous URL goes first, then addresses and media are cut to (4, 4), (2, 3), (1, 2), (1, 1).

Reading (`DhtClient::lookup(find, dht_key)`): the newest value under the key is fetched (`get_mutable_most_recent`), opened with the DHT key, and its signature is checked by the caller. The return type tells "nothing there" from "there, but it does not open".

### 11.4 Rotation

`SocialData::rotate_dht_key` makes a new random DHT key. It is called from five places in the app's `social.rs`:

- a contact unfriends us (`handle`, the `unfriend` case), unless a group still ties us to them,
- `remove_friend`, unless they are still in a group with us,
- `block`, always,
- `kick_from_group`, unless the member taken out is still a friend or in another group with us,
- `forget_group` (we left a group or were taken out), unless each of its members is still a friend or in another group with us.

The next record carries the new key to the remaining contacts. Until a contact has it, that contact cannot open our DHT copy.

The discovery key does not rotate.

### 11.5 Mailboxes

A mailbox is where a note waits for one contact when nobody can pass a punch on.

- `leave_note`: `{ts_ms, record}` sealed with our DHT key, stored under our discovery key with a salt: the first 16 bytes of SHA-256 of `"anchor-watch punch <for_id> "` followed by the DHT key. `seq` is the larger of the time in seconds and the last `seq` plus one.
- `read_note`: the contact computes the same salt from its own ID and our DHT key, reads, opens. A note is used only if its age is under `NOTE_FRESH` = 300 s.
- `read_mailboxes` runs every `MAILBOX_EVERY` = 120 s, for contacts who have media addresses and are not online, one lookup at a time on one thread (`mailboxes_busy`).
- `dht_read_note` checks the record's signature and calls `punch_toward`.

Because the salt needs the DHT key, an outsider cannot tell whose mailbox a salted item is.

### 11.6 Friend codes on the DHT

`publish_code` and `lookup_code` keep an invite under a key made from a friend code (`CODE_SALT` = `"anchor-watch invite"`, `CODE_INVITE_MAX` = 996 minus the seal overhead, `CODE_GONE` = `"-"` once used). `refresh_codes` republishes every `CODE_REPUBLISH_EVERY` = 1 h and retries after `CODE_RETRY_AFTER` = 60 s. The friend code itself belongs to the chapter on friends.

### 11.7 Joining the DHT

`DhtClient::start` joins on a thread named "dht start" with `DhtSettings::default()`: no bootstrap list and no bind address of the app's own, so the `mainline` library's defaults apply. Which bootstrap hosts those are was not determined from this repository. The library may change from client to server mode on its own; the app has no setting for that. `stop` leaves the network.

## 12. Presence

`Presence` is a state, not an event: `status`, `voice`, `muted`, `deafened`, `live`, `intro`, `avatar`, `header`, `tunnel`.

Sending (`tell_presence`):

1. For every contact: skip if not online, skip if `presence_told[id]` equals the current presence, skip if a send to them is already in flight (`presence_going`).
2. Otherwise send `{"t":"presence","presence":p}` on a thread with `CALL_TIMEOUT` = 3 s.
3. On an answer, `presence_told[id] = p` (the value that was sent). On failure nothing is recorded.
4. Either way the contact is taken out of `presence_going`.

It is called from `set_presence` when the value changed (through `share_presence`) and on every tick.

Consequences:

- A contact who did not answer is told again on a later tick while they are online. There is no retry counter and no backoff; the interval is the 3 s tick.
- A contact who is not online gets nothing. They receive the current presence in the next `hi` exchange, and both `on_hi` and `hello_at` clear `presence_told` for them so they are told afresh.
- **A quick second change.** If the presence changes again while the first send to a contact is still in flight, that contact is skipped for the second change. When the first send completes, `presence_told` holds the old value. Nothing sends the new value at that moment; the next tick does. The second change therefore reaches that contact up to 3 s later (plus whatever remained of the first request).

Receiving (`take_presence`): the tunnel offer is cleaned, picture hashes are checked, missing pictures are fetched on a thread, and voice rooms are worked out again (`update_rooms`), which decides who may watch what is shared in a room.

## 13. The outbox

`Outbox` in the app's `social.rs`, saved as `outbox.bin` in the profile folder (written to a temporary file, then renamed). The tick saves it every 3 s.

| Constant | Value | Meaning |
|---|---|---|
| `MAX_QUEUED_PER_PEER` | 200 | Per contact; the oldest is dropped |
| `MAX_QUEUED` | 2000 | In all; the oldest of the longest queue is dropped |
| `MAX_REFUSALS` | 3 | A message refused this often by its reader is given up |

Rules:

- Only chat messages (`"t":"msg"`) are kept across runs. On load, entries filed under something that is not a node ID, and payloads that are not `msg`, are left out.
- The same message ID waits once per contact.
- `broadcast(ids, payload, keep)` sends to everyone online, each on its own thread. With `keep`, a contact who is not online, or whose request failed, gets the payload queued.
- `flush_outbox(id)` sends a contact's queue one message after another with `request`. It stops if they go offline, and drops a message after three refusals or when the contact is no longer in the message's room.
- `flush_outboxes` runs every tick for contacts who are online. `hello_at` flushes right after linking.
- **One-way contacts.** Someone who reaches us but whom we cannot reach gets copies in the answer to their hello (`queued`). The copies stay queued until their next hello's `got` list, or a `got` message, names them. An answer can be lost, so nothing is removed on sending.
- `restore_waiting` at start puts our own messages that reached no one back into their chats, and drops any whose attached file is no longer in the cache.

## 14. Relays

### 14.1 Credentials

`crates/aw-turn/src/lib.rs`. The username is `<expiry>:<tag>`; the password is base64 of HMAC-SHA1 over the username with the relay's secret. The long-term key is MD5 of `username:realm:password`. The realm is `RELAY_REALM` = `"anchorwatch"`. `unexpired` reads the expiry from the username.

The node gives out credentials with `relay_credentials_for(tag)`, where the tag is the friend's node ID and the lifetime is `RELAY_CREDENTIALS_TTL` = 2 h. The secret is the 32 random bytes made at start, so credentials die with the run.

### 14.2 A friend's relay ("Help friends connect")

The embedded relay (`aw-turn/src/embedded.rs`) runs on the node's own media socket. It starts only when:

- "let friends in" is on,
- the verdict is `Open`,
- the router also forwarded pool ports.

`relay_status().why` gives the reason when it does not run.

Behavior:

- Control messages (Allocate, Refresh, CreatePermission, Send indications, and a plain binding request without `USERNAME`) arrive on the media socket's IPv4 side and are picked out by `handle(from, raw)`.
- One allocation per pool port: `RELAY_POOL` = 8 at once.
- `PeerPolicy::InternetOnly`: it sends only to public addresses, and never to its own. (`Any` is used only with `relay_only` in a debug build.)
- A byte cap for all relayed traffic together, both directions: a token bucket holding one second's worth. A datagram that does not fit is dropped, not delayed. Default `DEFAULT_RELAY_CAP` = 1,000,000 bytes per second (8 Mbit/s). `set_relay_cap` in the app clamps to 1 to 100 Mbit/s.
- `Usage { tag, client, relayed, bytes, rate, expires_in }` feeds the Settings page; the rate is averaged over `RATE_WINDOW` = 5.

Protocol limits (`aw-turn/src/auth.rs`):

| Constant | Value |
|---|---|
| `DEFAULT_LIFETIME` | 600 s |
| `MAX_LIFETIME` | 3600 s (a requested lifetime is clamped to 60..3600) |
| `PERMISSION_LIFETIME` | 300 s |
| `MAX_PERMISSIONS` | 64 per allocation |
| `NONCE_LIFETIME` | 600 s |
| `MAX_CHALLENGES_PER_ADDRESS` | 60 per `CHALLENGE_WINDOW` = 10 s |
| `MAX_CHALLENGED_ADDRESSES` | 4096 |

The nonce is stateless: 16 hex characters of time and 16 hex characters of an HMAC tag bound to the sender's address.

### 14.3 Who gets credentials, and renewal

- `relay_offer(to, trusted)` gives credentials only to a friend or group member. Someone with an unanswered friend request gets null.
- Credentials travel in `hi` (the `relay` key), and in `relay` and `relay-creds` messages, which are answered with the other side's offer.
- `take_relay_from` stores them with the time; a null removes them.
- `usable_relays`: credentials younger than `RELAY_CREDS_FRESH` = 115 min, not expired, and the friend online.
- `refresh_relays` (every tick): asks for new ones after `RELAY_CREDS_RENEW` = 90 min, at most once per `RELAY_CREDS_ASK_EVERY` = 5 min per friend; picks the relay again; and when this node's own relay came up or went, tells every trusted online contact with a `relay` message.
- `pick_relay`: the relay in use stays while it is usable; else the one with the freshest credentials; else none. The choice goes to `Node::set_friend_relay`.

`Node::apply_relay` prefers the rendezvous server's relay when there is one, else the friend's.

`ice_servers()` gives the page's own WebRTC connections (voice, the tunnel) the two STUN servers and every usable friend relay as `turn:<server>?transport=udp`. The page is told by an `ice-servers` event when the list changes.

### 14.4 The relay client

`aw-turn/src/client.rs`, wrapped by `aw-transport/src/relay.rs` (`RelayLink`):

| Constant | Value |
|---|---|
| `RETRY_AFTER` | 500 ms, doubling, capped at 16 times |
| `MAX_TRIES` | 5 |
| `PERMISSION_REFRESH` | 240 s |
| `PEER_IDLE` | 300 s |
| Allocation refresh | at 4/5 of the lifetime |

`close` sends a Refresh with lifetime 0. A failed relay link is retried by the media socket between `RELAY_RETRY_MIN` = 5 s and `RELAY_RETRY_MAX` = 60 s.

Only UDP is built. There is no TURN over TCP.

### 14.5 The standalone relay

`aw-turn/src/server.rs` (`RelayServer`): a socket per allocation, `max_allocations`, the same peer policy, and it answers plain STUN binding requests. Error codes used: 400, 401, 403, 437, 438, 441, 442, 486, 508. `aw-rendezvous --relay <public-ip>` runs it on UDP 3478 with `max_allocations: 200` and `InternetOnly`.

## 15. The rendezvous server

Optional. Unset by default. `crates/aw-rendezvous`; client side in `aw-transport/src/route.rs`, using WinHTTP (`web.rs`). A URL must start with `https://` or `http://`; the app's `check_rendezvous_url` also refuses a user name or password, a query and a fragment.

### 15.1 Endpoints

| Endpoint | From | Meaning |
|---|---|---|
| `GET /v1/health` | anyone | Liveness |
| `POST /v1/hosts` `{code, secret}` | node | Register a code. Secret 16 to 128 characters. 409 if the code is held with another secret; 429 over the per-address limit. |
| `POST /v1/hosts/<code>/poll` | node | Long poll; returns up to 16 waiting requests |
| `POST /v1/hosts/<code>/reply` `{secret, id, status, body}` | node | The answer to one request |
| `POST /v1/hosts/<code>/end` | node | Unregister |
| `POST /v1/codes/<code>/relay` | asker | Relay credentials, when the server runs a relay |
| `POST /v1/codes/<code>/<kind>` | asker | One of `info`, `join`, `leave`, `node`, `thumb`, `sound`, `bite`, `peer` |

Statuses to an asker: 404 for an unknown code (counted as a miss), 429, 503, 504 (the node did not answer in time), 410.

### 15.2 Limits (`aw-rendezvous`)

| Constant | Value |
|---|---|
| `POLL_WAIT` | 20 s |
| `ANSWER_WAIT` | 10 s |
| `HOST_TIMEOUT` | 45 s without a poll |
| `MAX_BODY` | 64 KiB |
| `MAX_REPLY_BODY` | 1 MiB |
| `MAX_HOSTS` | 10,000 |
| `MAX_CODES_PER_ADDRESS` | 5 |
| `MAX_WAITING_PER_HOST` | 32 |
| `MAX_WAITING_PER_ADDRESS` | 8 |
| `DUPLICATE_WAIT` | 3 s (applies from the third identical copy) |
| `MAX_HANDLERS` | 1024 |
| `MAX_POLLS_PER_HOST` | 3 |
| `MAX_MISSES` | 20 per `MISS_WINDOW` = 600 s |
| `HOST_RELAY_TTL` | 24 h |
| `VIEWER_RELAY_TTL` | 1 h |

Options: `--listen` (default `0.0.0.0:47900`), `--trust-proxy` (the asker's address is the last `X-Forwarded-For` entry), `--relay <public-ip>`, `--relay-port`, or `--turn <host:port>` with `--turn-secret` for another TURN server that uses the same shared-secret credentials.

Note the size limits are smaller than the node's own (1 MiB request, 4 MiB reply). A request over 64 KiB or an answer over 1 MiB does not pass through the server.

### 15.3 The node's side (`RendezvousHost`)

1. Registers with `POST /v1/hosts` (10 s timeout) using a secret from `new_secret()` (32 hex characters).
2. Long-polls (`POLL_TIMEOUT` = 30 s on the client).
3. Answers each request with `/reply` (5 s). Requests are answered one after another on the poll thread.
4. A 404 on a poll means the server forgot the code: register again.
5. On failure it waits `BACKOFF` = 1, 2, 5, 10 s.
6. On drop it sends `/end` (2 s), unless `keep_registered`.

Status for the page: `RendezvousStatus::Connecting`, `Registered` or `Trouble(message)`.

The node registers only while "let friends in" is on. A member is polled or joined through the server only if both have the same URL set.

## 16. Settings

Stored in the SQLite database `%APPDATA%\Anchor Watch\anchor-watch.db` (`settings.rs`). The folder can be moved with `AW_DATA_DIR`.

| Key | Constant | Default | Meaning | Command |
|---|---|---|---|---|
| `live.internet` | `LIVE_INTERNET` | off | "Let friends reach me from other networks": port forwarding and rendezvous registration | `set_internet` |
| `net.rendezvous` | `NET_RENDEZVOUS` | unset | The rendezvous server's URL | `set_rendezvous_server`, `rendezvous_server` |
| `net.dht` | `NET_DHT` | on | Publish and look up on the DHT | `set_dht_enabled`, `dht_enabled` |
| `net.relay` | `NET_RELAY` | off | "Help friends connect" | `set_help_friends`, `relay_status` |
| `net.relay_cap` | `NET_RELAY_CAP` | 8 (Mbit/s) | The relay's cap, 1 to 100 | `set_relay_cap` |
| `net.file_limit` | `NET_FILE_LIMIT` | see the files chapter | Sender's file size limit | `set_file_limit` |

`set_rendezvous_server` checks the URL, asks `/v1/health` with a 4 s timeout, saves the URL even when the server did not answer, and gives it to the node at once.

Debug-build variables (`crate::dev_var`): `AW_RENDEZVOUS` overrides the rendezvous URL, `AW_NO_PORT_FORWARD` turns router forwarding off, `AW_FORCE_RELAY` offers viewers nothing but the relay.

A debug build also runs a "reach report" thread that prints the card's addresses to the console whenever they change.

## 17. What the tests cover

None of these were run for this chapter. The list is what exists in the code.

| Area | Tests |
|---|---|
| `aw-proto` | Base64 round trip, ID and token shape, stranger requests parse without `from` and `token`, `SoundPlay` needs a token; three tests for the 10 s download limit |
| `signal.rs` | Info, join and refusal round trip; slow and oversized requests; prompt stop; unreachable |
| `udpsig.rs` | A small request, and a second that needs no cookie round; 300 KB with every seventh datagram lost on both sides; four 256 KB pieces at 40 ms round trip in under 1300 ms; timeout and refusal; a stranger gets one challenge per datagram and nothing is kept; IPv6 socket choice; media and STUN are not mistaken for signaling, parse limits, the cookie is inserted once |
| `code.rs` | Four tests: making, parsing, display, links |
| `netwatch.rs` | Three tests |
| `nat/` | Five tests of the verdict with a fake router and STUN server; two STUN; eight port mapping (UPnP both ports and removal, permanent-only routers, PCP fallback, NAT-PMP fallback, NAT-PMP-only router, a forward moved at renewal, lost forwards noticed, no router); four UPnP; two NAT-PMP; four PCP; two HTTP |
| `node.rs` | Answers from the internet only with the code and guessers stopped; the request budget per address; guesses without an address; a relayed channel follows its streamer's scope; the poller passes over strangers at a member's address; channel zero; a member of another version is refused; sounds only from members; members prove themselves with their token; nearest way to a channel |
| `lib.rs` (in-process, loopback) | A member watched through a rendezvous server; both sides offer the STUN address; the stream through the relay when nothing else works; reconnect after an outage; a restart with a new code; the host moves and seats are kept; friends link and watch over the media socket alone; a friend's relay; a friend passes requests on; peers link by peer message and scoped channels stay in their group; the relay tree |
| `fuzz_tests.rs` | Generated-input tests for udpsig parsing and receive, STUN responses, PCP and NAT-PMP replies, relayed requests and HTTP responses, SDP candidate lines, join codes |
| `aw-turn` | Seven standalone and six embedded relay tests, five generated-input tests, message and crypto vectors, the nonce, peer policy |
| `aw-dht` | One test: publish and look up on a local test network |
| app `dht.rs` | An invite opens only with its code; a record opens only with its key and verifies; a note is used only while fresh |
| `aw-rendezvous` | Nine tests |
| app `social.rs` | The outbox across runs; the port spray; a punch passed on only for the asker's own addresses; route names |
| app `host.rs` | Rendezvous URLs are checked before use |

Ignored tests (need the real network or hardware): `lan_discovery_finds_a_node` (multicast), one real-DHT test in the app's `dht.rs`, and three tests in `aw-transport` against external programs.

Not covered by any test found: the `attempt` sequence as a whole, `tell_presence`, the tick's triggers, `hold_open`, mailbox reading end to end, `refresh_relays`, and the rendezvous host's backoff. The root documents say the hole punch, IPv6 and a friend's relay have not been measured between real networks.

## 18. Related code in other chapters

- `crates/aw-transport/src/viewer.rs`, the watch and relay-tree code in `node.rs`: sending media to viewers.
- `crates/aw-transport/src/ingest/`: external sources coming in.
- `crates/aw-transport/src/rtmp.rs`, `rtmp_sink.rs`, `amf.rs`: RTMP output.
- `crates/aw-transport/src/srt/`, `srt_sink.rs`, `ts.rs`: SRT output.
- `crates/aw-transport/src/whip.rs`, `whip_sink.rs`: WHIP output.
- `crates/aw-transport/src/output.rs`, `tls.rs`, `ws.rs`: shared by the outputs and services.
