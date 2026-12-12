# Identity, sealed messages, friends and groups

This chapter describes who a node is, how two nodes talk privately, how people become friends, and how groups work. It is written from the code. Where a file, type, function or constant is named, it is the place to look.

Source files covered:

| File | What it holds |
| --- | --- |
| `crates/aw-social/src/crypto.rs` | The primitives: SHA-256, PBKDF2, ECDSA and ECDH on P-256, AES-256-GCM, DPAPI. All through Windows CNG. |
| `crates/aw-social/src/identity.rs` | `Identity`, `PeerKeys`, `Envelope`, sealing and opening, sessions, safety words, the key file. |
| `crates/aw-social/src/friendcode.rs` | Friend codes: the alphabet, normalizing, and the key derivation. |
| `crates/aw-social/src/social.rs` | `SocialData` (friends, requests, blocked, invites), `InviteLink`, `Reach`, `AddressRecord`, `Member`, `Channel`, the data files. |
| `crates/aw-social/src/group.rs` | The group log: `Event`, `Action`, `Group`, the replay, group keys. |
| `crates/aw-social/src/group/tests.rs`, `fuzz_tests.rs` | Tests. |
| `apps/desktop/src-tauri/src/social.rs` | `Social`: the app's side. Message handling, friend and invite flows, group exchange, the profile folder, the Tauri commands. |
| `apps/desktop/src-tauri/src/pictures.rs` | Profile pictures, headers and group pictures: kinds, limits, the WebP header check. |
| `apps/desktop/src-tauri/src/secrets.rs` | Windows Credential Manager wrapper. Not used for identity keys (see section 13). |
| `apps/desktop/src-tauri/src/dht.rs` | Only the part used here: `publish_code`, `lookup_code`, `seal`, `open`. |
| `apps/desktop/src/lib/social.ts` | The page's wrappers around the Tauri commands. |
| `apps/desktop/src/components/` | `FriendCode`, `InviteDialog`, `InviteList`, `GroupLog`, `GroupOptions`, `AddGroup`, `GroupIconWindow`. |

Reachability (addresses, the DHT record, punching, relays), presence, chat and file transfer are other chapters. They are mentioned here only where these features touch them.

Note: `apps/desktop/src/lib/group.ts` is not about social groups. It wraps the node's member list and channel watching. Social groups on the page come from `social.ts` (`SocialState.groups`).

## 1. Overview

- A profile is three keys made on first run: a P-256 signing key, a P-256 agreeing key, and a 32-byte seed for an ed25519 discovery key (used by the DHT chapter). The node's ID is a hash of the two P-256 public keys.
- Everything between two people travels as an `Envelope`: JSON, encrypted with AES-256-GCM under a secret the two agreed with ECDH. The envelope proves who sent it and can only be opened by whom it is for.
- After a first exchange, two nodes that know each other switch to a session key made from short-lived keys. The short-lived private keys are never written to disk.
- People become friends through an invite link, a friend code, or a request to a fellow group member.
- A group has no owner and no server. Its members, channels, name, picture and current key are the result of replaying a log of signed events. Members exchange the events each lacks.
- On disk: `identity.bin`, `social.bin`, `groups.bin` and `outbox.bin` (chat chapter), each sealed for this Windows account with DPAPI.

## 2. Cryptographic primitives (`crypto.rs`)

All cryptography is Windows CNG (`BCrypt*`) and DPAPI. There is no other crypto library in this crate. Random bytes come from `getrandom::fill` (`crypto::random`).

| Purpose | Algorithm | Function | Notes |
| --- | --- | --- | --- |
| Hash | SHA-256 | `sha256`, streaming `Sha256` | `BCRYPT_SHA256_ALG_HANDLE` |
| Signature | ECDSA on P-256 over SHA-256 of the message | `KeyPair::sign`, `verify` | Signature is 64 bytes, r then s (`SIGNATURE_LEN`) |
| Key agreement | ECDH on P-256 | `KeyPair::agree` | Output is SHA-256(raw secret, then `context`) |
| Symmetric | AES-256-GCM | `seal`, `open` | 12-byte nonce (`NONCE_LEN`), 16-byte tag (`TAG_LEN`) appended to the ciphertext |
| Password KDF | PBKDF2-HMAC-SHA256 | `pbkdf2_sha256` | Used only for friend codes |
| At rest | DPAPI | `protect`, `unprotect` | `CryptProtectData` with `CRYPTPROTECT_UI_FORBIDDEN`, description `"Anchor Watch keys"`, no extra entropy |

Details that matter:

- **Public keys** travel as the 64-byte point, X then Y, big-endian (`PUBLIC_LEN = 64`). In JSON they are standard base64 with padding.
- **A saved key pair** is 96 bytes: the 64-byte public point, then the 32-byte private scalar (`KeyPair::save`, `restore_signing`, `restore_agreeing`). CNG keeps signing and agreeing keys apart, so the same curve is imported under different blob magics (`ECS1`/`ECS2` for ECDSA, `ECK1`/`ECK2` for ECDH).
- **The ECDH raw secret** is what CNG returns for `BCRYPT_KDF_RAW_SECRET`: the shared point's X coordinate in little-endian byte order. This is the reverse of what most other ECDH libraries return. Every node is a Windows node, so both sides agree. A node on another platform would have to reverse the 32 bytes before hashing.
- **`KeyPair::agree(peer, context)`** returns `SHA-256(raw || context)`. There is no HKDF. The context string separates the uses (see sections 4 and 5).
- **`valid_public`** checks that 64 bytes are a point on P-256 by importing them as an ECDSA public key.
- **`seal`** returns an error only if CNG itself fails. **`open`** returns `None` for a wrong key, a changed ciphertext, changed associated data, or input shorter than the tag.
- `KeyPair::sign` panics if called on an agreeing key and `agree` panics on a signing key (`assert!`). `sign` also panics if CNG refuses to sign with a valid key.

## 3. Identity (`identity.rs`)

### 3.1 Keys and the ID

`Identity` holds:

- `sign`: a P-256 ECDSA key pair. Signs group events, address records and chat messages (anything that other people pass on).
- `agree`: a P-256 ECDH key pair. Used to agree the long-lived secret with each peer.
- `find_seed`: 32 random bytes. `aw-dht` makes the ed25519 discovery key from it (`Identity::find_seed`).
- In memory only: `pairs` (long-lived secrets per peer), `seen` (replay memory), `sessions`, `offered` (short-lived keys offered and not yet answered).

`PeerKeys { sign, agree }` is the public half as everyone else stores it. Both fields are base64 of the 64-byte point.

**ID derivation** (`PeerKeys::id`):

```
id = lowercase hex of SHA-256(sign_public_64 || agree_public_64)[0..8]
```

The ID is 16 lowercase hex digits (64 bits). `aw_proto::node::is_node_id` checks that shape.

`PeerKeys::belong_to(id)` is true only if the ID matches and both keys are real P-256 points. The code comment is explicit that 64 bits stops anyone making keys for a chosen ID in practice (about 2^64 tries) but is not out of reach forever. For that reason every place that takes in a new ID with keys calls `belong_to` first and never trusts an ID alone: `Identity::open` for a stranger, `InviteLink::decode` and `from_bytes`, `Event::signed_by`, and the group replay for `Create` and `Add`.

**One spelling per key.** `point()` decodes the base64 and then re-encodes it and compares with the input. A key whose text is not exactly what the app writes (padding missing, for example) is rejected. Keys are also hashed as text for the safety words, so two spellings of one key must not both pass.

`random_id()` makes a random 16-hex-digit ID (8 random bytes). It is used for channel IDs and the nonce in a group's `Create` event.

### 3.2 The key file `identity.bin`

- Path: `<profile folder>\identity.bin` (see section 12 for the profile folder). Loaded in `main.rs` with `Identity::load_or_create`.
- Content before protection: JSON of `Saved { version, sign, agree, find }`. `sign` and `agree` are base64 of the 96-byte saved key pair. `find` is base64 of the 32-byte seed. `KEY_FILE_VERSION` is `1`.
- Protection: the JSON is passed through `crypto::protect` (DPAPI, current user). Only the same Windows account on the same PC can read it back.
- Writing (`save_to`): create the folder, write `identity.tmp`, rename over `identity.bin`.

Loading rules:

| Case | Result |
| --- | --- |
| File missing | New keys are generated, saved, and `(identity, true)` is returned. |
| DPAPI cannot open it | Error "the key file belongs to another Windows account". |
| JSON does not parse, or `version` is not `KEY_FILE_VERSION` | Error "the key file ... was made by another version of Anchor Watch". The file is not read and not replaced. |
| A field does not decode | Error "the key file is damaged". |

`main.rs` propagates these errors with `?` from the Tauri setup, so the app does not start with an unreadable key file. There is no recovery screen in this area of the code. (`reset.rs`, which can delete `identity.bin`, belongs to another chapter.)

`Identity::generate()` makes keys that are kept nowhere. Tests use it.

### 3.3 Safety words

`safety_words(a, b)` gives six words that both sides compute the same:

1. For each side, concatenate the base64 text of `sign` and `agree`.
2. Sort the two strings and concatenate them.
3. SHA-256 the result as bytes.
4. Each of the first 6 bytes selects a word: `WORDS[byte & 63]` from a fixed list of 64 words ("anchor" to "zebra").

That is 6 bits per word, 36 bits in all. The words are computed once in `Social::befriend` and stored in `Friend::safety`. The page shows them on the friend's card (`FriendCard.svelte`) from the `safety` field of `social_state`.

## 4. Sealed messages

### 4.1 The envelope

`Envelope` (JSON, camelCase):

| Field | Meaning |
| --- | --- |
| `from` | Sender's ID. |
| `to` | Reader's ID. |
| `keys` | Sender's `PeerKeys`. Present only on first contact (`introduce`). |
| `sid` | Session name. Present only when sealed under a session key. |
| `nonce` | Base64 of the 12-byte nonce. Exactly 16 characters, no padding. |
| `body` | Base64 of AES-256-GCM ciphertext plus tag of the JSON payload. |

`Identity::seal` always adds `ts` (from `now_ms()`, whole milliseconds since 1970) to the payload before encrypting. `now_ms` returns a whole number on purpose: these stamps are signed and compared after a JSON round trip, and a fractional `f64` may not read back identically.

### 4.2 The long-lived secret

`Identity::pair_key(peer, keys, cache)`:

```
context  = "anchor-watch pair {idA} {idB}"      (the two IDs sorted as strings)
pair_key = SHA-256( ECDH_raw(our agree key, their agree key) || context )
```

The result is cached in `pairs` (at most `MAX_PAIRS` = 4096 entries; when full and a new peer arrives, the whole cache is cleared, since working a secret out again is cheap). A message from a stranger does not fill the cache. A known peer's secret is cached only after one of their messages has actually opened.

A message under the long-lived secret:

- Nonce: 12 random bytes.
- Associated data: the ASCII string `"{from}>{to}"`. This binds the sender and reader into the ciphertext. Changing `from` or `to` in the envelope makes it fail to open.
- Key: `pair_key`.

### 4.3 Opening (`Identity::open`)

`open(envelope, known)` takes a function that returns the keys of a peer already known. In the app that is `SocialData::keys_of`: a friend, a member (current or past) of any group we hold, a member remembered in `Left::unheard`, or someone with a pending request. Steps, in order:

1. `to` must be our ID, else "that message is for another node".
2. Find the sender's keys. If `known` has them, use those (the envelope's `keys` field is ignored). Otherwise the envelope must carry `keys` that `belong_to(from)`; then the message is `introduced`. Otherwise "that message is from a node we do not know".
3. The nonce text must be exactly 16 characters with no `=`, and decode to 12 bytes. Otherwise "malformed nonce". This stops the same message being replayed with the nonce spelled differently.
4. If `sid` is present: a stranger may not use a session ("a stranger has no session with us"); otherwise go to session opening (section 5.3).
5. Work out `pair_key` (not cached yet), decrypt with associated data `"{from}>{to}"`. Failure gives "that message was changed on the way, or is not from who it says".
6. Clock rule: `|now_ms() - payload.ts|` must be at most `CLOCK_WINDOW` (300 seconds). A missing `ts` counts as 0 and fails. The error text is the constant `TOO_OLD`; `Identity::is_too_old` recognizes it.
7. Replay rule: the tag `"{from}:{hex(nonce bytes)}"` must not be in the `seen` set. Entries older than `2 * CLOCK_WINDOW` (600 seconds) are dropped, and so is the oldest entry whenever the set has reached `MAX_SEEN` (65,536). A repeat gives "that message was already received".
8. `_e` and `_p` are removed from the payload. If `_e` is present and the sender is not a stranger, `start_session` runs (section 5.2).

Returns `(sender keys, introduced, payload)`.

The replay memory is in RAM only. It is empty after a restart.

### 4.4 How the app maps errors (`Social::handle`)

The node hands every `POST /v1/peer` body to `Social::handle`. Before opening, a sender in `SocialData::blocked` is refused with `RefusalReason::WrongCode` and the text "No.". After `open`:

| Error from `open` | Refusal sent |
| --- | --- |
| Starts with `"unknown session"` | `BadRequest`, message exactly `UNKNOWN_SESSION` (`"unknown session"`). The sender forgets the session and retries. |
| Equals `TOO_OLD` | `BadRequest` with that text. Not `WrongCode`, which the node counts as a guess at being someone. |
| Anything else | `WrongCode` with the error text. |

A message that opens marks the sender online at the node (`node.heard_from`). Then the payload's type `t` is checked against who the sender is:

- A sender who is not `SocialData::trusted` (a friend, or in a group with us, and not blocked) may only send `friend`, `join` or `friend-ok` (first contact), or a `group` message that `may_ask_about_group` allows (section 9.6). Anything else is refused with `WrongCode` and `NOT_A_CONTACT` ("You are not friends or in a group together.").
- `fwd` and `fwd-in` that arrived through a forwarder are refused ("not passed on twice").

The answer of each handler gets `t: "ok"` if it has no `t`, and is sealed back to the sender with `introduce = false`.

`Social::exchange` is the sending side: seal, send, and if the peer answers `BadRequest` with `"unknown session"`, call `forget_session(to, sid)`, seal again (now under the long-lived secret) and send once more. `open_reply` checks that the reply's `from` is who was asked and forgets the session if the reply itself names an unknown session.

## 5. Session keys

Purpose: forward secrecy. A key file taken later opens the identity but not earlier session traffic, because the short-lived private keys were never stored.

### 5.1 Constants

| Constant | Value | Meaning |
| --- | --- | --- |
| `CLOCK_WINDOW` | 300 s | Largest clock difference accepted on any sealed message. |
| `MAX_SEEN` | 65,536 | Long-lived nonces remembered for replay refusal. |
| `MAX_PAIRS` | 4,096 | Cap on cached pair secrets, on sessions, and on outstanding offers. Each map is cleared when full and a new peer arrives. |
| `SESSION_LIFETIME` | 12 h | A session is used for sending this long. |
| `SESSION_ACCEPTED_FOR` | 13 h | Messages under a session are still accepted this long after it was made. |
| `OFFER_LIFETIME` | 300 s | An offered short-lived key is reused this long, then replaced. |
| `REPLAY_WINDOW` | 64 | Session messages may arrive this far out of order. |
| `EPHEMERAL_KEY` | `"_e"` | Payload key of the sender's short-lived public key. |
| `PAIRED_KEY` | `"_p"` | Payload key of the peer's short-lived key that ours was paired with. |

### 5.2 Establishing a session

All of this rides inside ordinary messages under the long-lived secret. There is no separate handshake message.

Sending (`Identity::seal` with `introduce = false`):

1. If a session with the peer exists and is past `SESSION_LIFETIME`, it is removed.
2. If a session exists with `announce == false`, the message goes under the session (section 5.3).
3. If a session exists with `announce == true` (we made it from their key but they have not shown they have ours), the message goes under the long-lived secret and carries `_e` = our short-lived public key of that session and `_p` = their short-lived key.
4. If no session exists, the message goes under the long-lived secret and carries `_e` = an offered key. The offer for a peer is reused for `OFFER_LIFETIME` so that a retry carries the same key.

With `introduce = true` (first contact with a stranger) no `_e` is added and no session is used.

Receiving (`start_session(peer, theirs, paired, pair)`), called from `open` when `_e` is present and the sender is known:

1. `theirs` must be a valid P-256 point.
2. If a live session with this peer was already made from `theirs`, keep it. Set `announce = (paired != our key of that session)`.
3. Otherwise pick our short-lived key: the offered one if it is still within `OFFER_LIFETIME` and either no `_p` was given or `_p` equals it; else a new one.
4. Compute:
   ```
   context     = "anchor-watch session {idA} {idB}"   (IDs sorted)
   short       = SHA-256( ECDH_raw(our short-lived, their short-lived) || context )
   session_key = SHA-256( "anchor-watch session key" || pair_key || short )
   sid         = base64( SHA-256( min(e1,e2) || max(e1,e2) )[0..16] )
   ```
   where `e1`, `e2` are the two short-lived public keys compared as bytes. Both sides get the same `sid` whoever offered first.
5. Store the `Session` with `send = 0`, `announce = (paired != ours)`.

A typical start: A sends message 1 (long-lived, `_e` = A's offer). B opens it, makes the session, and marks it `announce`. B's next message to A (usually the sealed answer) goes long-lived with `_e` = B's key and `_p` = A's key. A opens it, makes the same session with `announce = false`. A's next message goes under the session. When B opens a session message, B sets `announce = false` too.

`Identity::has_session(peer)` is true only for a session with `announce == false` and time left. The page shows this as the `session` flag of a person.

Lost and doubled messages, and both sides offering at once, all end in one session. The tests `sessions_start_from_the_first_exchange_and_refuse_replays` and `sessions_survive_lost_and_doubled_messages` cover those paths.

### 5.3 Messages under a session

Sealing:

- Counter `n` = `session.send`, then incremented.
- Nonce (`session_nonce(from, to, n)`): byte 0 is `1` if `from > to` as strings, else `0`; bytes 1 to 3 are zero; bytes 4 to 11 are `n` as a big-endian `u64`. The direction byte keeps the two directions from ever sharing a nonce under the one key.
- Associated data: `"{from}>{to}:{sid}"`.
- Envelope: `sid` set, `keys` absent.

Opening (`open_in_session`):

1. The session with `from` must exist, have the same `sid`, and be younger than `SESSION_ACCEPTED_FOR`. Otherwise the error starts with `"unknown session"` (`Identity::is_unknown_session`).
2. The first 4 nonce bytes must match the expected direction, else "a session message with the wrong direction".
3. Decrypt with the session key and the associated data above.
4. Clock rule as for long-lived messages (`CLOCK_WINDOW`).
5. Replay rule (`Session::take(n)`): a sliding window. `recv_high` is the highest number taken and `recv_seen` is a 64-bit map of which of the 64 numbers at and below it were taken. A number above `recv_high` is accepted and shifts the window. A number 64 or more below is refused. A number inside the window is refused if its bit is set.
6. `announce` is cleared: the peer clearly has the session.

`_e` and `_p` are not processed in session messages.

### 5.4 Lifetime and loss

- Sessions live in memory only. A restart loses all of them. The peer's next session message is then refused with `"unknown session"`, the peer calls `forget_session(peer, Some(sid))` and sends again under the long-lived secret, which starts a new session. `forget_session` with a `sid` leaves a newer session alone.
- After `SESSION_LIFETIME` the sender drops the session on its next `seal` and offers a new key. The receiver keeps accepting the old one until `SESSION_ACCEPTED_FOR`.
- What is not forward secret: the first message of each session. In the app that is usually the `hi`, which carries the node token, the signed address record and relay credentials. First-contact messages (`friend`, `join` with `introduce`) are also under the long-lived secret.

## 6. Peer message types for these features

All are JSON payloads inside an `Envelope`, sent to `POST /v1/peer` (or over the UDP signaling path, or through a forwarding friend; transport chapter). Field `t` is the type. Types owned by other chapters (`msg`, `history`, `blob` for chat files, `presence`, `rtc`, `where`, `punch`, `relay-punch`, `fwd`, `fwd-in`, `relay`, `relay-creds`, `got`, `no-path`, `plugin-offer`, `plugin-piece`) are not detailed here.

| `t` | Sent by | Fields | Answer | Who may send |
| --- | --- | --- | --- | --- |
| `hi` | `hi_payload` | `card`, `nodeToken`, `presence`, `groups` (map of group ID to `Group::version()` for groups shared with the reader), `record`, `got`, `relay` | The reader's own `hi` payload, plus `queued` | Trusted only |
| `friend` | `redeem`, `ask_friend` | `name`, `reach`, optional `token` | `{t:"friend-ok", name, reach}` or `{t:"pending"}` | Anyone (first contact) |
| `friend-ok` | `accept_friend` | `name`, `reach` | `{}` | Anyone, but refused unless we asked them or they are a friend |
| `unfriend` | `remove_friend`, `block` | none | `{}` | Trusted only |
| `join` | `redeem` | `token`, `name`, `reach` | `{group, key, card, nodeToken}` | Anyone (first contact) |
| `group` | `sync_group`, `share_group`, `ask_about_groups`, `leave_group`, `kick_from_group`, `on_join` | `group`: a `GroupCopy` | `{group: GroupCopy}`, `{gone: Event}` or `{}` | Trusted, or allowed by `may_ask_about_group` |
| `group-key` | `send_group_key` | `group` (ID), `key` (base64, 32 bytes) | `{}` | Trusted only |
| `group-key?` | `fetch_group_key` | `group` (ID) | `{key}` or error "no key for you here" | Trusted only |
| `blob` (pictures) | `fetch_picture` | `hash`, `offset`, `len`, no `room` | `{size, data}` | Trusted only |

Timeouts: `CALL_TIMEOUT` is 3 seconds for `request` and for each way tried in `redeem`. `hello_at` and `ask_about_groups` use 2.5 seconds.

## 7. Friends (`SocialData`, `Social`)

### 7.1 Data

`Friend { id, keys, name, nickname, reach, record, added_ms, safety }`. `name` is what they call themselves; `nickname` is local only (`set_nickname`, cleaned with `clean_name`, and "Unnamed" is treated as no nickname).

`Request { id, keys, name, reach, at_ms, outgoing }`. `outgoing` true means we asked and wait for them.

`SocialData::blocked` is a set of IDs.

`clean_name` trims, collapses whitespace, removes control and invisible characters (direction marks, zero-width characters, soft hyphen, byte order mark; see `is_invisible`), cuts to `MAX_NAME` (40) characters, and returns "Unnamed" for an empty result.

Predicates used throughout:

- `trusted(id, me)`: not blocked, and a friend or a live member of a group we are a live member of.
- `tied_to(me, id)`: the same without the blocked check. Used to decide whether the DHT key must be rotated.
- `keys_of(id)`: friend, then any group member entry (including members who left), then `Left::unheard`, then a request.
- `contacts(me)`: friends, live members of our groups, and people we sent a request to, minus blocked.

### 7.2 Becoming friends: `befriend`

`Social::befriend(data, peer, keys, name, reach)` removes any request, inserts or replaces the `Friend` (keeping an existing nickname and record), computes the safety words, sets `added_ms`, and calls `remember_reach`.

### 7.3 Handling `friend` (`on_friend`)

The request is accepted at once when any of these holds:

- it carries a `token` and `redeem_invite(token, false, peer)` succeeds (a usable friend invite of ours),
- we have an outgoing request to that person,
- they are already a friend.

Then `befriend` runs and the answer is `friend-ok` with our name and reach.

Otherwise:

- If we share no group with the sender: error "That invite has expired. Ask for a new one." A stranger cannot leave a pending request.
- Else `add_request` stores an incoming request. It refuses when `MAX_REQUESTS` (50) incoming requests already wait ("Too many people are waiting to be accepted. Try again later."). The answer is `{t:"pending"}`.

### 7.4 Handling `friend-ok` (`on_friend_ok`)

Accepted only if we have an outgoing request to the sender or they are already a friend. Otherwise "we did not ask to be friends". Then `befriend`.

### 7.5 User actions

| Action | Function | What happens |
| --- | --- | --- |
| Ask a group member | `ask_friend` | Stores an outgoing `Request`, sends `friend` without a token. If the answer is `friend-ok`, befriends at once. |
| Accept | `accept_friend` | Befriends locally first, then on a thread sends `friend-ok`. If the linked send fails, each way from the request's reach is tried with `introduce = true`. |
| Decline | `decline_friend` | Removes the request. Nothing is sent. |
| Remove | `remove_friend` | Sends `unfriend` (result ignored), drops their waiting messages, removes friend and request, rotates the DHT key unless they still share a group with us, and calls `unlink_strangers`. |
| Block | `block` | Sends `unfriend`, drops waiting messages, always rotates the DHT key, removes friend and request, adds to `blocked`, `node.forget`. |
| Unblock | `unblock` | Removes from `blocked`. Does not restore the friendship. |

Receiving `unfriend` removes the friend and any request, rotates the DHT key if the sender is no longer tied to us, and unlinks them.

Blocking does not change any group. A blocked person who shares a group with us stays a member in the log. Their sealed messages to us are refused at the top of `handle`, and `trusted` and `contacts` leave them out.

`unlink_strangers(ids)` calls `node.forget(id)` for each ID that is no longer in `contacts`: the node token they held stops working and anything they were watching ends.

## 8. Invites: links and friend codes

### 8.1 The invite record

`Invite { token, group, created_ms, uses, max_uses, redeemed_by, code }` lives in `SocialData::invites`.

- `token`: 32 hex digits (16 random bytes).
- `group`: `None` for a friend invite, the group ID for a group invite.
- `max_uses`: 0 means unlimited while it lasts.
- `code`: set for an invite given out as a friend code.

| Kind | Made by | Lifetime | Uses |
| --- | --- | --- | --- |
| Link | `new_invite` | `INVITE_DAYS` = 7 days | Unlimited |
| Friend code | `new_code_invite` | `friendcode::CODE_HOURS` = 24 hours | 1, for friend and group invites alike |

`expired()`: `now - created_ms > lifetime_ms()`. `usable()`: not expired and not used up. `invite(token)` finds a usable invite. `redeem_invite(token, group, by)` also requires the kind to match (`group.is_some() == group`), increments `uses`, and appends `by` to `redeemed_by` (at most 1,024 entries, no duplicates). `revoke_invite` removes it at once. `prune_invites` drops expired invites; it runs when `social.bin` is loaded and whenever a new invite is made.

`new_invite_limited(group, max_uses)` exists for a link with a use limit. In the app it is only reached through `new_invite` (0) and `new_code_invite` (1).

### 8.2 Invite links

`InviteLink { id, keys, name, reach, token, group, expires_ms }`:

- `group` here is the group's name (for display), not its ID. The joiner learns the ID from the answer.
- `expires_ms` is set only for the copy behind a friend code.

Format (`InviteLink::encode`): `anchorwatch://invite/` (`LINK_PREFIX`) followed by the JSON in base64 with `+` replaced by `-`, `/` by `_`, and padding removed.

`decode` trims, strips the prefix if present, reverses the alphabet change, parses the JSON, checks `keys.belong_to(id)` ("That invite is damaged." otherwise) and sanitizes `reach`. Text that is not base64 or not the JSON gives "That is not an Anchor Watch invite."

The link is not signed and not encrypted. It carries only public information plus the token. Whoever has the link can use it until it expires or is revoked. A link does not expire by itself on the redeemer's side; the inviter decides when the token arrives.

`Social::invite_link(group)` makes the invite, saves, and returns the encoded link with our current name and reach.

### 8.3 Friend codes (`friendcode.rs`)

A friend code is 12 characters from Crockford's base 32 alphabet `0123456789ABCDEFGHJKMNPQRSTVWXYZ` (no I, L, O, U). It carries nothing but itself: both sides derive the same secrets from it.

| Constant | Value |
| --- | --- |
| `CODE_LEN` | 12 characters |
| `GROUP` | 4 (shown as `K7Q4-MZ2P-8XAB`) |
| `CODE_HOURS` | 24.0 |
| `ROUNDS` | 300,000 |
| `SALT` | `"anchor-watch friend code v1"` |
| `DASHES` | hyphen, U+2010 to U+2015, U+2212 |

- `new_code()`: 8 random bytes as a big-endian `u64`; 12 times, take the low 5 bits as a character and shift right by 5. That uses 60 random bits.
- `normalize(text)`: drop whitespace and any of `DASHES`, upper-case, read `O` as `0` and `I` or `L` as `1`. Returns `None` unless exactly 12 alphabet characters remain. `Social::redeem` uses this to tell a code from a link.
- `display(code)`: groups of 4 joined with `-`.
- `derive(code)`:
  ```
  root = PBKDF2-HMAC-SHA256(password = code, salt = SALT, rounds = 300000)   (32 bytes)
  seed = SHA-256("anchor-watch friend code seed" || root)
  key  = SHA-256("anchor-watch friend code key"  || root)
  ```
  `seed` makes an ed25519 key pair (through `aw_dht::DiscoveryKey::from_seed`) under which the invite is published. `key` encrypts the invite. Changing `ROUNDS` or `SALT` makes old and new builds unable to read each other's codes.

### 8.4 Publishing a code (`Social::invite_code`, `dht.rs`)

1. The DHT client must be running, else an error tells the user to wait or use a link.
2. `new_code_invite(group)` makes the invite and it is saved.
3. `seq` = current Unix time in seconds.
4. `friendcode::derive(code)`, then `publish_code_invite`:
   - Build an `InviteLink` with our name, reach, the token, the group's name, and `expires_ms = created_ms + lifetime_ms()`.
   - `to_bytes_within(dht::CODE_INVITE_MAX)`: plain JSON bytes. If too long, the reach is cut down: relays first, then addresses from the back of whichever of `addresses` and `media` is longer (one of each is kept), then the rendezvous. `None` if it still does not fit ("the invite is too long for the DHT").
   - `DhtClient::publish_code(keys, Some(bytes), seq)`: the value is `nonce(12 random bytes) || AES-256-GCM(key = code key, associated data = the ed25519 public key, plaintext = bytes)`. It is stored as a mutable DHT item under the ed25519 key with salt `CODE_SALT` (`"anchor-watch invite"`).
5. On success the token is recorded in `Social::codes` as a `LiveCode` and the command returns `{code (displayed form), token, expiresMs}`. On failure the invite is revoked and an error is returned: a code nobody can look up is no code.

Sizes: `aw_dht::MAX_VALUE` is 996 bytes. `SEAL_OVERHEAD` is 28 (nonce 12 plus tag 16). `CODE_INVITE_MAX` is 968.

### 8.5 Keeping codes alive and retiring them (`refresh_codes`)

Runs from the housekeeping loop every `TICK_EVERY` (3 seconds), does real work only when something is due, and uses one worker thread at a time (`codes_busy`).

- **Republish**: a live code's invite is published again every `CODE_REPUBLISH_EVERY` (`aw_dht::REPUBLISH_EVERY`, 3,600 seconds), or `CODE_RETRY_AFTER` (60 seconds) after a failed try. A code from a previous run (not in `codes`) is picked up once it is older than 30 seconds.
- **Tamper check**: before republishing, `lookup_code` reads what is behind the code. If it does not decode to an invite with our ID and this token, someone who had the code overwrote it. The invite is revoked, a marker is queued, and the user gets a toast ("One of your friend codes was changed by someone who had it, so it was taken back...").
- **Sequence numbers**: each publish uses `max(now in seconds, last + 1, found on the DHT + 1)`.
- **Markers**: when a code stops being usable (used, revoked, expired during this run) a `GoneCode` is queued. A marker is the single byte `"-"` (`CODE_GONE`) published with a higher sequence number. It is retried every `CODE_RETRY_AFTER`, up to 10 tries. Codes used up while the app was closed (in `invites`, not usable, not yet expired) get a marker once per run. An invite that has already expired and been pruned gets no marker; its DHT item simply stops being refreshed.

### 8.6 Redeeming (`Social::redeem`)

1. If `friendcode::normalize(text)` gives a code, `link_behind(code)`:
   - requires the DHT client,
   - derives the keys (slow on purpose),
   - looks up to 3 times, 1 second apart,
   - a value that opens is parsed with `InviteLink::from_bytes` and refused if `expires_ms` is past ("That code has run out..."),
   - a value that does not open means the marker ("That code was already used, or was taken back..."),
   - nothing found: "Nothing was found behind that code...".
   Otherwise the text is decoded as a link.
2. Our own invite is refused ("That is your own invite.").
3. Payload: `{t: "join" if link.group is set else "friend", token, name, reach}`.
4. Each way from `ways_to(link.id, link.reach)` is tried with `request_at(..., introduce = true, CALL_TIMEOUT)`. An error that does not contain "could not reach the host" means they answered and said no; it is reported at once.
5. Friend invite:
   - answer `friend-ok`: `befriend`, then a `hi` over the same way so that both sides are linked. Result "You and X are friends now."
   - answer `pending`: an outgoing `Request` is stored. Result "That invite has expired, so X was asked instead...". This happens only when the token was not usable but we share a group with them.
   - anything else: "X gave an unexpected answer."
6. Group invite: the answer must hold `group` (a `GroupCopy`). The inviter's `card` and `nodeToken` link their node. `merge_group` takes the copy in; if we are not a member afterwards the result is "X sent a group that could not be taken in." The `key` from the answer goes through `take_group_key`. Then a `hi`. Result "You joined NAME."

### 8.7 Handling `join` (`on_join`)

1. `invite(token)` must be usable and be a group invite, else "That invite has expired. Ask for a new one."
2. The group must still be here ("That group no longer exists.") and we must still be a member ("The person who made that invite is no longer in the group.").
3. `was_kicked(peer)` refuses: "You were removed from this group. A member has to add you back." Someone who left by themselves is not refused here.
4. `group.add_member(...)` signs an `Add` event. If it does not count and the peer is not already a member: "That group is full."
5. Only now is the invite's use counted (`redeem_invite(token, true, peer)`).
6. The new copy is broadcast to online members, and the answer carries the copy, the current key (if held), our node card and a node token for the joiner.

### 8.8 Page side

- `FriendCode.svelte`: a button that calls `invite_code`, shows the code with a Copy button, and a note about one use and one day.
- `InviteDialog.svelte` (group): `FriendCode` for the group, "Copy an invite link instead" (`invite_link`), `InviteList` for that group, and a list of friends not yet in the group with an Add button (`add_to_group`).
- `InviteList.svelte`: calls `invites`, shows kind, time left, uses and a Revoke button (`revoke_invite`). `codeLive === false` adds "(not on the network right now)". The whole list (Settings) reloads every 5 seconds. `INVITE_DAYS = 7` in `social.ts` is only a fallback when `expiresMs` is missing.
- `AddGroup.svelte`: make a group (`create_group`) or join with a code or link (`redeem_invite`). Name inputs have `maxlength="40"`.

`Social::invites()` returns only usable invites, each with `token`, `group`, `groupName`, `createdMs`, `expiresMs`, `code` (displayed form), `codeLive`, `uses`, `maxUses`, `redeemedBy`.

## 9. Groups (`group.rs`)

### 9.1 Model

A group is a set of signed `Event`s. Nothing else about it is authoritative. `Group::resolve` replays the log and produces:

- `name`, `icon`,
- `members`: everyone who is or was in, with `left` saying which,
- `channels`: including deleted ones (`deleted` flag),
- `key`: the fingerprint of the current group key,
- `rekey_due`: someone left and no key has been named since,
- `history`: the events in replay order with `applied` true or false.

The replay is a pure function of the set of events. Two copies with the same events agree, whatever order the events arrived in.

There are no roles. Any member may add, remove, rename, add or delete channels, and set the picture.

### 9.2 Events

`Event { parents, at, by, action, sig }`:

- `parents`: IDs of the latest events the author had seen, sorted, no duplicates, at most `MAX_PARENTS` (16). Empty only for `Create`.
- `at`: the author's clock, milliseconds since 1970.
- `by`: the author's ID.
- `sig`: base64 ECDSA signature.

What is signed (`signed_bytes`): the JSON of `{v, parents, at, by, action}` in that field order, where `v` is `DOMAIN` = `"anchor-watch group event 1"`. The domain string keeps a signature made for anything else from being an event signature.

The **event ID** is the lowercase hex SHA-256 of those same bytes (64 characters). The **group ID** is the first 16 characters of the `Create` event's ID. Nobody can make a different history for the same group ID without finding a hash collision on that prefix.

`Action` is serialized with the tag field `do` in camelCase:

| `do` | Fields | Effect when it counts |
| --- | --- | --- |
| `create` | `name`, `keys`, `member`, `nonce`, `key` | Sets the group name, the first member (the author, with `keys` and the name `member`), and the first key fingerprint. `nonce` is a random 16-hex ID so two groups made alike differ. |
| `add` | `id`, `keys`, `name` | Adds a member or brings back one who left or was removed. |
| `remove` | `id`, `key` | `id` other than the author: a removal, and `key` (a fingerprint) becomes current. `id` equal to the author: leaving; `key` is ignored and `rekey_due` is set. |
| `rekey` | `key` | Names a new key. Counts only while `rekey_due`. |
| `rename` | `name` | New group name. |
| `setIcon` | `icon` | `Icon::Gradient { from, to }` (two `#rrggbb` colors), `Icon::Picture { hash }` (64 hex), or null. |
| `addChannel` | `id`, `name`, `kind` | New channel (`text` or `voice`). `position` is the count of channel entries at that point. |
| `renameChannel` | `id`, `name` | Renames a channel that is not deleted. |
| `deleteChannel` | `id` | Marks a channel deleted. |

`Event::well_formed` is a shape check only: `by` is a node ID; `sig` is at most 128 characters; at most `MAX_PARENTS` parents, each a 64-hex hash, strictly increasing; parents are empty exactly when the action is `create`; names are non-empty and at most `4 * MAX_NAME` (160) bytes; key texts at most 128 characters each; IDs are node IDs; fingerprints are 64-hex hashes; `Icon::ok`.

`Event::signed_by(keys)`: `keys.belong_to(by)` and the signature verifies.

### 9.3 Authoring an event (`Group::author`)

1. Refuse if the log already holds `MAX_EVENTS` (4,096) or the signer is not a live member.
2. Heads: events that no other event names as a parent. Sort newest first by `at`, keep at most `MAX_PARENTS`.
3. `at = max(now, 1 + the largest at among the chosen parents)`. An event is always later than what it names, whatever this PC's clock says.
4. Sign, append, replay.
5. If the new event did not count in the replay, remove it and replay again. The function returns whether it counted.

Public changes built on this: `rename`, `set_icon` (refused if the icon is unchanged or malformed), `add_channel` (returns the new channel ID), `rename_channel`, `delete_channel`, `add_member`, `leave`, `kick`, `rekey_if_due`.

`Group::new(name, me, member)` signs `Create`, takes the group ID from it, stores the first `GroupKey`, and then adds two channels both named "General": one text, one voice. A new group therefore starts with 3 events.

### 9.4 Merging (`Group::merge`)

`merge(other: &GroupCopy)` takes in events this copy lacks. `GroupCopy { id, events, seen }` is what members exchange. It never holds keys.

1. The IDs must match.
2. Build the map of known keys: every `Create` and `Add` in our log whose keys `belong_to` the ID it names.
3. Candidates: events of the other copy that are `well_formed`, have `at <= now + MAX_AHEAD_MS` (10 minutes), and are not already here.
4. Loop until a round takes nothing. An event is taken when:
   - the log is below `MAX_EVENTS`,
   - it has parents (a second parentless event is never taken),
   - every parent is already here and has `at` strictly less than the event's `at`,
   - the author's keys are known from the log and `signed_by` holds.
   When an `Add` is taken, the keys it introduces become known for later events.
5. If anything was taken, replay.
6. For each entry of `seen` whose member exists here: `take_reach` (newer `reach_ms` wins; a time more than `REACH_AHEAD_MS`, 24 hours, in the future is ignored) and `take_record` (a signed `AddressRecord` with a higher `seq` that verifies against the member's keys).

Returns whether anything changed. Who sent the copy does not matter to this function: every event proves itself. The app adds its own sender checks (section 9.6).

Events stamped too far ahead, or whose parents never arrive, are simply not taken. They are not stored for later; the sender's next copy offers them again.

`Group::from_copy(copy)` builds a group from a copy: it needs a well-formed, self-signed `Create` whose ID starts with `copy.id`; then it merges the rest. This is also how a stored group is loaded (`TryFrom<Stored>`); a stored log without its beginning fails with "a group whose log cannot be read".

`Group::version()` is a 16-hex fingerprint: the first 8 bytes of SHA-256 over the JSON of (sorted event IDs, list of `(member id, reach_ms as u64, record seq or 0)`). Equal versions mean nothing to exchange. Addresses themselves are left out, but when they were last seen is in, so a member's new address still spreads.

### 9.5 The replay (`resolve`, `graph`, `pass`, `apply`)

**Order.** `graph()` builds:

- `before`: for each event, a bit set of every event it comes after (its ancestors), filled in topological order.
- `rank`: each member's standing. Events are first sorted topologically with ties broken by `at`, then by event ID. A member's rank is the position of the event that first brought them in. An `Add` gives a rank only if its author had been brought in by an event that is an ancestor of the `Add`. So nobody can give themselves, or anyone else, a longer standing than the adder has.
- `order`: the final replay order. Topological; where there is a choice, the event whose author has the smaller rank (longer standing) first, then the earlier `at`, then the smaller event ID.

**Passes.** `resolve` runs `pass` up to `MAX_PASSES` (5) times. Each pass takes the set of removals that counted in the previous pass and treats what they cut off as void. It stops when the set of counted removals no longer changes. The first pass starts with an empty set. A tangle that does not settle in 5 passes stops there, with the same result on every copy.

**Rules in `apply`**, in order:

1. `Create` counts only if it is the group's own first event, nothing is seated yet, and its keys belong to the author.
2. Any other event counts only if its author is a live member at that point of the replay.
3. Removal wins. For each counted removal R from the previous pass that is concurrent with this event E (neither is an ancestor of the other):
   - If R removes E's author:
     - E is not a `remove`: E is void.
     - E is a `remove`: E is void if R is the author's own leaving, or if R's author has a longer standing than E's author. This is the one exception to "removal wins": of two members taking each other out at once, the longer-standing one stays.
   - If E is an `add` of the person R removes: E is void. Someone removed is brought back only by an `add` that has seen the removal.
4. Then the action's own conditions:
   - `add`: keys must belong to the ID, the person must not already be live, live members must be below `MAX_MEMBERS` (200), and a new entry needs total entries below `MAX_MEMBER_ENTRIES` (800).
   - `remove`: the target must be live. A removal by someone else with a `key` makes that key current and clears `rekey_due`. Leaving (or a removal with no key) sets `rekey_due`.
   - `rekey`: only while `rekey_due`.
   - `rename`: the cleaned name must not be empty.
   - `setIcon`: always.
   - `addChannel`: the ID must be new, live channels below `MAX_CHANNELS` (50), entries below `MAX_CHANNEL_ENTRIES` (200).
   - `renameChannel`, `deleteChannel`: the channel must exist and not be deleted.

Events that do not count stay in the log with `applied = false`. They still use up log space.

**What the log does not decide.** After a replay, each member's display `name`, `reach`, `reach_ms` and `record` are carried over from what this copy knew before. The log's name for a member is used only the first time. Names follow `remember_name` (from node cards), addresses follow `remember_reach` and signed records.

**Member fields from the replay**: `left`, `by` (who added or removed them, or themselves if they left) and `at`. `was_kicked(id)` is `left && by != id`. `removal_of(id)` is the last counted `remove` of someone who is out. `seniority(id)` is the position in `history` of the event that brought them in.

### 9.6 Exchange between members (`apps/desktop/src-tauri/src/social.rs`)

**When copies are compared.** Every `hi` carries `groups`: for each group shared with the reader, its `version()`. On both ends (`on_hi` and `hello_at`), `sync_differing` then:

- for each shared group whose version differs, waits 300 ms on a thread and calls `sync_group`: send `{t:"group", group: our copy}`, merge the reply (`take_group_reply`),
- for each shared group whose version matches but whose key is missing, calls `fetch_group_key_soon`.

Every local change (`edit_group`, `on_join`, `kick_from_group`, a rekey) also calls `share_group`, which sends the copy to every live member who is online. These sends are not queued for members who are away; they catch up at their next `hi`.

**App-level checks on an incoming copy (`merge_group`).**

- A group we hold: the sender must be a live member in our own log, or the copy is ignored. This keeps someone who was taken out from filling the log.
- A group we do not hold: `Group::from_copy` must succeed, and both we and the sender must be live members in it. If we have a `Left` record for that group, the copy must contain the event that took us out (`has_event`); a copy without it is just an old one. If it has it, we were added again and the `Left` record is dropped.
- If the merge takes us out of a group we were in, `forget_group` runs, and a toast "You were removed from NAME." is shown if another member did it.
- New live members that we had not met get one reconnect try (`Try::Asked`).
- Afterwards `tend_group_key` and `want_group_icons` run.

**Answering a `group` message (`on_group`).** After merging:

| Our state | Answer |
| --- | --- |
| We hold the group and the sender is a live member | `{group: our full copy}` |
| We hold the group and the sender is out | `{group: copy_until(their removal)}`: the removal event and its ancestors only, with an empty `seen` |
| We do not hold it but have a `Left` record | `{gone: the event that took us out}`; `unheard` is cleared and saved |
| Otherwise | `{}` |

**Non-contacts asking about a group (`may_ask_about_group`).** A `group` message from someone who is not trusted is still handled when it names a group in which we are a member and they were removed, or a group in our `left` map whose `unheard` list names them. This is how someone removed while away learns it.

**The catch-up path for a removed member.** Their `hi` to a member is refused with `NOT_A_CONTACT`. `hello_at` sees that text and calls `ask_about_groups`: for each group they believe they share with that member, send the copy over the same way with a 2.5 second timeout. The member answers with `copy_until(removal)`. Merging it removes them from their own view, and `forget_group` deletes the group locally.

**The catch-up path after leaving with nobody online.** `leave_group` signs the leave, sends the copy to every online member, and waits for the answers. If none was told, `Left::unheard` keeps every remaining member's ID and keys. Those keys let their next message be opened (`keys_of`), and `may_ask_about_group` lets their `group` message through. The answer is `{gone: event}`; they merge that single event into their copy. Once one member has it, the others get it from them.

### 9.7 User actions on groups

| Action | Function | Notes |
| --- | --- | --- |
| Create | `create_group` | `Group::new`, appended to `group_order`. |
| Rename, add, rename or delete a channel | `edit_group` with `GroupEdit` | Each is one event. If the change does not count, nothing is saved or sent. |
| Add a friend | `add_to_group` | Only friends can be added. Signs `add`, shares the copy, and sends the key to that friend only (if online). |
| Leave | `leave_group` | See below. |
| Remove a member | `kick_from_group` | See below. |
| Set the picture | `set_group_icon` | Section 11. |
| Reorder the rail | `set_group_order` | Local only (`SocialData::group_order`). |
| View the log | `group_log` | Section 9.9. |

**Leaving (`leave_group`).**

1. `Group::leave` signs `remove { id: me, key: None }`.
2. The copy is sent to every live member who is online, in parallel, and the calls are awaited. This must happen before the group is forgotten, because forgetting drops the link to its members.
3. A `Left { event, unheard }` record is stored. `unheard` is filled only if nobody was told.
4. `forget_group`.

**Removing (`kick_from_group`).**

1. Waiting chat messages for that member in the group's rooms are dropped.
2. `Group::kick` makes a new `GroupKey`, signs `remove { id, key: Some(fingerprint) }`, and keeps the key if the event counted. Removing oneself this way is refused.
3. The DHT key is rotated unless the member is still tied to us.
4. If the member is online they are sent `copy_until(removal)` first, so the group leaves their PC.
5. Scopes are updated, the copy is shared, the new key is sent to everyone still in, and the member is unlinked if they are no longer a contact.

**Forgetting a group (`forget_group`).** Drops waiting messages for its rooms, removes the group's chats, removes it from `groups` and `group_order`, stores a `Left` record if we are out and none exists yet, rotates the DHT key if any of its members is no longer tied to us, unlinks strangers, and leaves the voice channel if it was one of the group's.

### 9.8 Group keys

`GroupKey { id, key }`: `key` is base64 of 32 random bytes; `id` is the hex SHA-256 of those bytes (the fingerprint the log names).

- `Group::key_id()`: the fingerprint the log says is current.
- `Group::key()`: the current key if held here.
- `Group::missing_key()`: the fingerprint if the current key is not held.
- `Group::take_key(base64)`: accepts a key only if it is 32 bytes, its fingerprint equals the current one, and the key is not held yet. A key that no signed event named is refused.
- `keep_key`: at most `MAX_KEYS` (4) are kept, newest last. After a replay, once the current key is held, all others are dropped.

Who names a new key:

- A removal: the remover, in the same event.
- A leave: the leaver names none. `tend_group_key` runs after every merge: if `rekey_due` and no longer-standing member (by `seniority`) is online, this node calls `rekey_if_due`, shares the copy and sends the key. Two members who both think it falls to them both sign a `rekey`; only the first in replay order counts, because the second finds `rekey_due` already cleared.

How keys travel:

- `send_group_key(gid, only)`: `{t:"group-key", group, key}` to each live member online (or to one). Never queued for someone away, because queued messages are written to disk.
- `fetch_group_key(peer, gid)`: `{t:"group-key?", group}`. `on_group_key_wanted` answers only if both we and the asker are live members and we hold the key.
- `take_group_key(peer, gid, key)`: the sender must be a live member, then `Group::take_key`.
- A joiner gets the key in the `join` answer.

**Current use.** The key is created, rotated, handed on and stored. Nothing in the code encrypts or authenticates anything with it: `GroupKey::bytes()` has no caller outside `group.rs`. Group chat messages travel as pairwise sealed messages. Membership is enforced by the log and by `trusted`, not by the key.

### 9.9 The log view (`group_log`, `GroupLog.svelte`)

`group_log(gid)` returns:

- `entries`: one per event in replay order, each `{id (first 16 hex of the event ID), at, kind, text, counted}`. `kind` is one of `create`, `add`, `leave`, `remove`, `key`, `rename` (also used for picture changes), `channel`. `text` is an English sentence built in Rust, using "You" for ourselves, a friend's nickname where there is one, and following channel names so a deletion can say which channel went.
- `key`: the first 12 hex digits of the current key's fingerprint.
- `keyHeld`: whether the key itself is here.
- `members`: the number of live members.

`GroupLog.svelte` shows the entries newest first, strikes through entries with `counted == false` and tags them "did not count", and shows the key fingerprint behind a `Secret` box with a note when the key has not been received.

`GroupOptions.svelte` is the group's window: picture, name (click to rename, `maxlength="40"`), Invite people, Add a text channel (named "Chat"), Add a voice channel (named "Voice"), View log, Leave group (two clicks; leaves the group's voice channel first).

### 9.10 Limits

| Constant | Value | Where |
| --- | --- | --- |
| `MAX_EVENTS` | 4,096 events per log | `group.rs`. Past it nothing more can be changed. There is no way to shorten a log. |
| `MAX_PARENTS` | 16 | `group.rs` |
| `MAX_AHEAD_MS` | 600,000 ms | `group.rs`. An event further ahead of this clock is not taken yet. |
| `MAX_KEYS` | 4 | `group.rs` |
| `MAX_PASSES` | 5 | `group.rs` |
| `DOMAIN` | `"anchor-watch group event 1"` | `group.rs` |
| `MAX_NAME` | 40 characters | `social.rs` (crate) |
| `MAX_CHANNELS` | 50 live channels | `social.rs` (crate) |
| `MAX_CHANNEL_ENTRIES` | 200 (4 x 50), deleted ones included | `social.rs` (crate) |
| `MAX_MEMBERS` | 200 live members | `social.rs` (crate) |
| `MAX_MEMBER_ENTRIES` | 800 (4 x 200), former members included | `social.rs` (crate) |
| `MAX_REQUESTS` | 50 incoming friend requests | `social.rs` (crate) |
| `INVITE_DAYS` | 7.0 | `social.rs` (crate) |
| `REACH_AHEAD_MS` | 86,400,000 ms | `social.rs` (crate) |
| `MAX_ADDRESSES`, `MAX_RECORD_MEDIA`, `MAX_RELAYS`, `MAX_RENDEZVOUS` | 8, 4, 8, 256 | `social.rs` (crate). Reach sanitizing; details in the reachability chapter. |

## 10. Data files

All are in the profile folder (section 12).

| File | Format | Protection | Written by |
| --- | --- | --- | --- |
| `identity.bin` | JSON `Saved` | DPAPI | `Identity::load_or_create`, once |
| `social.bin` | JSON of `SocialData` without `groups` and `left` | DPAPI | `SocialData::save` |
| `groups.bin` | JSON `GroupStore { groups, left }` | DPAPI | `SocialData::save` |
| `outbox.bin` | JSON map of peer ID to queued `msg` payloads | DPAPI | `Outbox::save` (chat chapter) |
| `profile\<hash>.webp`, `header\<hash>.webp` | Our own picture and header | None | `set_picture` |
| `avatars\`, `headers\` | Contacts' pictures by hash | None | `fetch_picture` |
| `group-icons\<hash>.webp` | Group pictures, ours and others' | None | `set_group_icon`, `fetch_picture` |

### 10.1 `social.bin`

Fields (camelCase): `friends`, `requests`, `blocked`, `invites`, `groupOrder`, `myRecord`, `myDhtKey`. `myRecord` is this node's latest signed `AddressRecord` so its `seq` keeps counting up across restarts. `myDhtKey` is the base64 key the node's DHT record is encrypted with; it is rotated when someone is blocked, unfriended or leaves our circle (`rotate_dht_key`). Both belong to the reachability chapter.

The JSON is passed through `crypto::protect` (DPAPI, current user) before it is written, as the groups are. It contains public keys, names, addresses, invite tokens, friend codes that are still live, and `myDhtKey`.

### 10.2 `groups.bin`

One DPAPI blob holding every group's `Stored` form (`id`, `events`, `seen`, `keys`) and the `left` map. `Left { event, unheard }` is all that is kept of a group we left or were removed from. Because DPAPI authenticates the blob, a single changed byte makes it fail to open. Each event is signed besides.

On load, each group goes through `Group::from_copy`, so every stored event is checked again (shape, signature, parents) and the state is rebuilt by replay.

### 10.3 Saving

`SocialData::save(path)` seals the data, writes `social.tmp` and renames it over `social.bin`, then clones the groups, seals them, writes `groups.tmp` and renames it over `groups.bin`. Both files are rewritten in full on every change. The two renames are not one atomic step.

`Social::save` logs a failure ("social: could not save: ...") and carries on.

### 10.4 Loading and damage (`SocialData::load_checked`)

| Situation | Result (`Loaded`) | What the user sees |
| --- | --- | --- |
| No `social.bin` | `Fresh` (groups are still read if `groups.bin` exists) | Nothing |
| `social.bin` cannot be read (locked, no permission) | `Damaged { kept }`; a copy is tried to `social.bin.broken` (or `social.bin.broken-<ms>` if taken) | A notice. If no copy could be made it warns that the next save will overwrite the file. |
| `social.bin` cannot be opened by DPAPI or does not parse | `Damaged`; the file is renamed (or copied) to the `.broken` name | A notice with the path |
| `groups.bin` cannot be opened or parsed | `GroupsDamaged`; the file is renamed to `groups.bin.broken-<ms>` | A notice: groups start empty, friends are untouched, a member can add you back |
| All fine | `Ok` | Nothing |

In every damaged case the affected data starts empty. The notice is held in `Social::notice` and emitted as a `toast` event the first time the page calls `social_state`.

## 11. Pictures (`pictures.rs`)

Three kinds, all WebP files named `<sha256 hex>.webp`:

| `Picture` | Own folder | Contacts' folder | `max_side` | `max_bytes` |
| --- | --- | --- | --- | --- |
| `Avatar` | `profile` | `avatars` | 256 px | 512 KB |
| `Header` | `header` | `headers` | 1028 px | 2 MB |
| `Group` | `group-icons` | `group-icons` | 64 px | 64 KB |

`Picture::check(bytes)` refuses a file over `max_bytes`, a file that is not WebP, and one whose header claims a width or height over `max_side`. `webp_size` reads only the header and handles the three WebP forms: `VP8 ` (lossy, checks the start code `9d 01 2a`, 14-bit sizes), `VP8L` (lossless, signature `0x2f`, 14-bit sizes minus one), `VP8X` (extended, 24-bit sizes minus one). The file is never decoded in Rust. The check exists because the web view will decode a contact's file, and a small file claiming a huge picture must be refused first.

The page does the scaling and encoding (`lib/picture.ts`, `toWebp`). `dropped_picture` returns the bytes of a file dropped on the window for the page to process: only a path the user really dropped (`dropped::chosen`), only the extensions png, jpg, jpeg, webp, gif, bmp, avif, and at most `MAX_DROPPED` (32 MB).

**Own picture and header.** `set_picture(kind, webp)` checks and writes the new file first, then deletes every other file in the kind's own folder, then sets `Presence.avatar` or `Presence.header` to the hash (or `None`). Presence carries the hash to contacts. At start, `own_picture` reads the hash back from the file name in the folder.

**Contacts' pictures.** `take_presence` keeps only values that are 64-hex hashes. For each hash not on disk, not in `bad_pictures`, and not already being fetched, a thread runs `fetch_picture(peer, kind, hash)`:

1. Repeated `blob` requests with `hash`, `offset`, `len = chat::PIECE` and no `room`.
2. The first reply's `size` must be over 0 and at most `kind.max_bytes()`.
3. Pieces are appended until `size` is reached. An empty or overlong piece is an error.
4. The SHA-256 of the whole must equal the hash, and `kind.check` must pass.
5. The file is written to the contacts' folder.

A picture that is too big, has the wrong hash, or fails the check is added to `bad_pictures` and not asked for again this run. One that merely could not be fetched is tried again on the peer's next presence.

Serving: `blob_for` gives a picture file (found by hash in any of the picture folders) to any trusted contact without a room and without the download rate limit. The answer is the same whether a file is absent or not theirs.

**Group pictures.** `set_group_icon(gid, icon)`:

- `GroupIcon::Gradient { from, to }` becomes `Icon::Gradient` (validated by `Icon::ok` as two `#rrggbb` strings).
- `GroupIcon::Picture { base64 }` is decoded, checked as `Picture::Group`, written to `group-icons`, and becomes `Icon::Picture { hash }`.
- `None` clears it.

Then `edit_group` signs a `setIcon` event. Other members learn the hash from the log. `want_group_icons(peer)` runs after a merge with a peer and when their presence arrives: for each group that peer is in whose picture is not here, it fetches by hash from that peer, exactly like a contact's picture. `group_icon(gid)` returns the bytes if present. `social_state` reports `{kind:"picture", hash, here}` so the page can fall back until the file arrives. Old group picture files are not deleted when the picture changes.

`GroupIconWindow.svelte` offers 8 preset color pairs and a drop or choose box for a picture (cut square, at most 64 x 64, WebP). It has no control to clear the picture; `set_group_icon` with `null` is reachable from the command but not from this window.

## 12. The profile folder and single instance

`profile_dir(app)` decides where `identity.bin`, `social.bin`, `groups.bin`, `outbox.bin`, the picture folders and saved chats live:

1. In a debug build only, the environment variable `AW_DATA_DIR` overrides everything (`dev_var` returns `None` in release builds).
2. Otherwise the base is `%APPDATA%\Anchor Watch` (`folders::data`).
3. The process claims the named mutex `Local\AnchorWatch-profile-0`. If it gets it, the base folder is the profile, and a thread starts waiting on the event `Local\AnchorWatch-come-forward` to show the main window when asked.
4. If the mutex is taken and debug mode is off: error "Anchor Watch is already open."
5. With debug mode on, `profile-1` to `profile-7` are tried in turn and the profile folder is `profiles\<n>` under the base. Such a copy has its own `identity.bin` and is another person to everyone else. More than 8 copies: "too many copies of Anchor Watch are open".

`second_copy_refused()` runs first thing in `main`. Without debug mode and without `AW_DATA_DIR`, if profile 0 is held it sets the come-forward event (after `AllowSetForegroundWindow`) and waits up to `CLOSING_WAIT` (3 seconds) for the other copy to go away, since an app that restarts itself overlaps briefly. If the mutex is still held, this copy exits.

`copies_open()` counts held profile mutexes 0 to 7.

The mutexes are in the `Local\` namespace, so they are per Windows session.

## 13. `secrets.rs`

A small wrapper over Windows Credential Manager generic credentials: `read(target)`, `write(target, value)`, `delete(target)`. `MOST` is 2,560 bytes, Windows' limit per entry; `write` refuses longer values. Credentials are written with `CRED_PERSIST_LOCAL_MACHINE` and user name "Anchor Watch".

It is not used for identity or group keys. Those use DPAPI files as described above. Its callers are `llm.rs` (API keys) and `services.rs` (stream service sign-ins), which belong to other chapters.

## 14. Tauri commands and events

Commands (all in `apps/desktop/src-tauri/src/social.rs`, wrapped in `lib/social.ts`):

| Command | Arguments | Returns | Notes |
| --- | --- | --- | --- |
| `social_state` | none | Snapshot: `me`, `groups`, `friends`, `dms`, `requests`, `blocked` | Also emits a pending notice as `toast`. |
| `invite_link` | `group?` | Link text | |
| `invite_code` | `group?` | `{code, token, expiresMs}` | Runs on a blocking thread; takes seconds. |
| `redeem_invite` | `link` (a code or a link) | A sentence for the user | Blocking. |
| `invites` | none | List of usable invites | |
| `revoke_invite` | `token` | `bool` | |
| `ask_friend`, `accept_friend`, `decline_friend`, `remove_friend` | `id` | | |
| `block_person`, `unblock_person` | `id` | | |
| `set_nickname` | `id`, `nickname?` | | |
| `create_group` | `name` | Group ID | |
| `edit_group` | `group`, `edit` (`rename`, `addChannel`, `renameChannel`, `deleteChannel`) | | |
| `add_to_group` | `group`, `friend` | | |
| `leave_group`, `kick_from_group` | `group`, (`member`) | | Blocking. |
| `group_log` | `group` | Section 9.9 | |
| `set_group_order` | `order` | | |
| `set_group_icon`, `group_icon` | `group`, `icon?` | WebP bytes for `group_icon` | |
| `avatar`, `header` | `id` | WebP bytes | |
| `set_avatar`, `set_header` | `base64?` | | |
| `dropped_picture` | `path` | File bytes | In `pictures.rs`. |

Events to the page: `social` (something changed; the page calls `social_state` again) and `toast` (a sentence to show).

`Social::changed()` also calls `update_scopes()`, which tells the node who may see what: for each group, the set of live members; for each friend, the direct room with that friend only. Group membership therefore directly controls channel visibility at the node (node chapter).

## 15. Error handling summary

- Library functions return `anyhow::Result` with sentences meant for the user where the user will see them (invite and friend flows) and terse texts elsewhere.
- `handle` turns any handler error into a `BadRequest` refusal with the error text. Authentication failures are `WrongCode`.
- Several decisions depend on matching error text: `"unknown session"` (`UNKNOWN_SESSION`, defined in `identity.rs` and imported by the app's `social.rs`), the `TOO_OLD` sentence, `NOT_A_CONTACT` (matched with `contains` in `hello_at`), and `"could not reach the host"` in `redeem`.
- Mutexes are locked with `.lock().unwrap()` throughout. A panic while one is held poisons it for the rest of the run.
- Saving failures are logged, not shown.
- Malformed input from peers (events, copies, records, links, reach) is dropped item by item rather than failing the whole message.

## 16. What the tests cover

`crates/aw-social/src/crypto.rs`:

- `pbkdf2_matches_the_standard`: the usual "password"/"salt" vectors at 1, 2 and 4096 rounds.
- `sha256_matches_the_standard`, `a_hash_made_in_parts_is_the_hash_of_the_whole`.
- `signatures_verify_only_for_their_message_and_key`, including a restored key.
- `both_sides_agree_on_the_same_secret`: symmetry, different peer, different context, an invalid point.
- `sealed_data_opens_only_unchanged_and_with_the_key`: wrong associated data, flipped byte, wrong key, empty input.
- `protected_data_reads_back` (DPAPI round trip).

`identity.rs`:

- `ids_come_from_the_keys`, `keys_survive_a_restart` (the key file).
- `sealed_messages_open_once_for_their_reader`: unknown sender, replay, replay with a re-spelled nonce, wrong reader, changed `from`, introduction, forged introduction keys.
- `sessions_start_from_the_first_exchange_and_refuse_replays`: the full handshake, replay, out-of-order within the window, tampering, a lost session and recovery, `forget_session` by name, both sides offering at once, no session for a stranger.
- `sessions_survive_lost_and_doubled_messages`.
- `both_sides_see_the_same_safety_words`.

`friendcode.rs`: code shape and `normalize` on many spellings and non-codes; `derive` gives the same secrets on both sides and different ones for a different code.

`social.rs` (crate): address spreading and signed records (reachability chapter), `reach_keeps_only_real_addresses_and_not_too_many`, `code_invites_work_once_and_for_a_day`, `an_invite_is_cut_down_to_what_the_dht_takes`, `invites_count_their_uses_and_can_be_taken_back`, `only_so_many_people_can_be_waiting_to_be_accepted`, `groups_are_kept_sealed_beside_the_friends_file`, `a_damaged_file_is_moved_aside_not_thrown_away`, `an_unreadable_file_is_not_said_to_have_been_copied`, `invite_links_round_trip_and_reject_wrong_keys`, `names_are_cleaned`.

`group/tests.rs`:

- A new group has one text channel, one voice channel and a key; its ID is the start of the create event's ID.
- Copies agree whatever order events arrive in, including two concurrent renames.
- Someone removed is out everywhere, cannot sign their way back, and an event signed by the wrong key is refused.
- What a removed member signed without seeing the removal is void, including a backdated add and rename, whoever did the removing.
- Two members removing each other: the longer-standing one stays and their key is the one that counts.
- Nobody gives themselves a longer standing.
- Leaving is final until a member adds them back; what the leaver signed beside the leave is void.
- An add that did not see the removal does not bring the person back.
- Every removal names a new key that the removed member never gets; after a leave a staying member names one, once; the leaver cannot.
- Events are checked one by one: changed after signing, unknown author, stamped before a parent or far ahead, missing parent, unsorted parents, overlong name, a second beginning.
- A group is rebuilt from a copy and from its stored form; a copy never holds a key; a stored log without a beginning is refused.
- `copy_until` shows a removed member nothing after their removal.
- Where a member was seen spreads beside the log; forged records are dropped.
- A group's picture travels through the log; bad colors and hashes are refused; one costs a few hundred bytes of log.

`fuzz_tests.rs` (crate, fixed-seed xorshift generator): changed address records never verify; `Reach::sanitized` never panics and is stable; random and mutated group copies merge without panics and cannot forge membership or sign us out; changed envelopes never open; changed chat messages never verify; invite links never panic and round trip.

`apps/desktop/src-tauri/src/dht.rs`: `an_invite_behind_a_code_opens_only_with_that_code` (also checks the longest invite fits exactly), and `a_friend_code_is_found_on_the_real_dht`, which is `#[ignore]` because it needs the internet.

`pictures.rs`: sizes read from each WebP form; non-WebP and truncated input; limits per kind.

`secrets.rs`: one write, overwrite, over-limit and delete round trip against the real Credential Manager.

`apps/desktop/src-tauri/src/social.rs`: for this chapter only `a_profile_is_claimed_by_one_copy_only`. The app-level flows (`on_friend`, `on_friend_ok`, `on_join`, `redeem`, `merge_group`, `on_group`, `leave_group`, `kick_from_group`, `tend_group_key`, `refresh_codes`, `fetch_picture`, `want_group_icons`) have no unit tests in this file. Their rules are tested only at the library level.

## 17. Known limits of the current code

These are facts about the code as it stands, useful when working on it.

- The group key is distributed but encrypts nothing (section 9.8).
- A group has no shared "now". A member who was away and someone removed meanwhile still treat each other as members until one of them meets a member who knows.
- A member only accepts a group copy from someone its own log already shows as a member. A newly added member and a member who has not yet heard of the addition cannot sync with each other directly; the second must first hear of it from a member it already knows.
- Any member can fill the log to `MAX_EVENTS`, after which nothing can change. Events that did not count also take space.
- The replay memory for long-lived messages and all sessions are in RAM. After a restart, a long-lived message captured within the last `CLOCK_WINDOW` would open again.
- The safety words carry 36 bits.
- `social.bin`, `groups.bin` and `outbox.bin` are sealed with DPAPI, so they open only for the same Windows account on the same PC. In a profile folder copied elsewhere, friends and groups start empty and `social.bin` and `groups.bin` are moved aside as damaged (section 10.4).
- `on_join` refuses someone who was removed, but not someone who left by themselves, as long as the invite is still usable.
- The page has no control to clear a group's picture.
- The crate builds only on Windows: its crypto is CNG and DPAPI, and `lib.rs` declares every module without a platform gate.
