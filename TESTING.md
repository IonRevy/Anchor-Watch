# Testing Anchor Watch between two PCs

How to try the connectivity work of `DECENTRALIZED.md` (Steps 1 to 5) with two real
PCs on two real networks, what to look at, and what to write down. Steps 1 and 2 have
linked two PCs over the internet (2026-11-09); the punch, IPv6, the DHT and the relay
(scenarios 4 to 8) have not run between real routers yet.

## What you need

- Two Windows 10/11 PCs. Call them **A** (this one) and **B**.
- Two networks: your home router, and something else such as a phone's hotspot
  (which is usually behind the provider's shared address, the hardest case) or a
  friend's house.
- Optional, for the punch (scenario 4): a third PC, or a friend running the app on
  a third network, that both A and B are in a group with.
- The build below. It needs the WebView2 runtime, which Windows 10 and 11 have.

## The build to use

A **console build**: a window and a console beside it, where the app prints how it
reaches friends. The release build prints nothing.

```bash
npm --prefix apps/desktop run build
```

```bash
cargo build -p anchor-watch --features custom-protocol
```

That gives `target\debug\anchor-watch.exe` (about 44 MB, nothing else to copy). Put a
copy on B. Run it on each PC from a PowerShell window so the console stays visible,
with its output also saved to a file:

```powershell
.\anchor-watch.exe 2>&1 | Tee-Object -FilePath "$env:USERPROFILE\Desktop\anchor-A.log"
```

Windows Defender Firewall asks the first time whether the app may use networks: allow
it on **private and public** networks, or nothing from the other PC gets in.

A second copy on the same PC acts as another person (`profiles\<n>` under
`%APPDATA%\Anchor Watch`) and is useful for a quick look, but it shares the
PC's router, so it says nothing about reaching through two routers.

## What the console says

Within a few seconds of starting:

```
node: reachable at tcp 192.168.1.20:47800 / media 192.168.1.20:47800, 203.0.113.7:47800 (code K7Q4MZ)
```

`tcp` is the signaling port (LAN, and the forwarded address when Settings → System → Network's
switch is on; the page says whether UPnP, PCP or NAT-PMP did it). `media` is the UDP socket: the LAN address, then the address the
internet sees for it (from the STUN server), then the forwarded one, then an IPv6 one
when the PC has an IPv6 address on the internet. The line prints again whenever that
list changes.

When a friend is reached:

```
social: linked Ana (fedcba9876543210) by 203.0.113.9:47800 (udp)
social: Ana (fedcba9876543210) said hello from 203.0.113.9
```

`by 192.168.1.30:47800` is TCP on the LAN, `by 203.0.113.9:47800` TCP over the
internet (their router forwards), `(udp)` the media socket, which is the way through
two routers that forward nothing. The friend's card in the app says the same in words
("On your network", "Straight to their address on the internet", "Over the media
port, through both routers"), and says when only one side reaches the other.

When a punch happens (scenario 4):

```
social: asking mutual contacts for a punch toward fedcba9876543210
social: passing a punch from 0123456789abcdef on to fedcba9876543210      (on the mutual contact)
social: punching toward 0123456789abcdef on 1111222233334444's word: 6 knocks
```

## Scenarios

Do them in order; each builds on the last. Note the time each link took (from the
moment both apps were running, or from the moment one changed networks, to the
`social: linked` line) and which way it used.

### 1. Same network (the baseline)

Both PCs on the home router. On A, click your picture, the friends button, **Get a
friend code**; after a few seconds twelve characters appear. Type them on B in the same
place, under Add a friend (B says "Looking the code up…" for a few seconds). The code
travels over the DHT, so both consoles must have said `dht: joined the Mainline DHT`
first; **Copy an invite link instead** is the way without it (get the link to B any
way: email, a USB stick, and paste it in the same box). Expect: friends at once, `linked ... by 192.168.1.x:47800` on both
consoles, the cards say "On your network".

Then make a group on A, add B, type a message each way, join the voice channel on
both. This checks everything else before the networks change.

### 2. Two networks, nobody forwarding (Steps 1 and 2)

Move B to the other network (the hotspot). Leave both apps running. B notices it
moved and tries everyone once; A tries B when you open B's chat on A or write to B.
Do one of those on A within a few seconds of B joining the new network (the two
routers open only while both sides are sending). Expect, within about half a minute:

- Both consoles: `node: reachable at ... media ..., <public address>:47800` with a
  public address from the STUN server (203.0.113.x in the examples; yours will be
  your real public addresses).
- One or both consoles: `linked ... by <public address>:47800 (udp)`. Each side tries
  once when it starts or moves, and again when its user opens the other's chat or
  writes to them (`social: reconnecting to N contacts, once`); whichever try lands
  first links them, and the other side learns of it from the hello. Nothing is tried
  in between: a friend who did not answer is left alone.
- The cards say "Over the media port, through both routers".
- Messages go both ways. If only one side can reach the other, that side's card says
  "They reach you, but you cannot reach them yet", messages typed on the unreachable
  side stay in the chat with a note under them ("... is offline right now. This
  message will send once they are reachable again."), and the next hello carries them
  over; check that the note goes away and nothing is lost. Close and reopen the app
  with a message waiting: it is still waiting, and still goes.

If it never links: both routers hand every connection a new port (the hotspot
provider's shared address does that sometimes), which Step 3's punch (scenario 4) or
Step 5's relay are for. Write down what the `media` line shows on each side, and
whether the `said hello from` address on A matches the public address B printed for
itself (if not, B's router gives different ports to different destinations).

### 3. One side lets friends in (the switch)

Still on two networks. On A, Settings → System → Network, turn **Let friends reach me from
other networks** on. The page says what came of it (reachable, shared address, not
forwarded, no internet) and the console's `tcp` list gains the forwarded address.
Expect B to link A over TCP at that address (`by <A's public address>:47800`, no
"(udp)") the next time it tries, even if scenario 2 never linked. Turn it off again;
the UDP way should take over within a minute, as in scenario 2.

### 4. The punch (Step 3), needs a third party

A third PC, or a friend on a third network, in a group with both A and B and reached
by both (scenario 2 or 3 with each). Now put B behind the hardest router you have
(the hotspot) and restart B's app so its tries start fresh. Expect on A, after the
second failed round (about 10 to 20 s): `asking mutual contacts for a punch`; on the
third party: `passing a punch from A on to B`; on B: `punching toward A on <third>'s
word: N knocks`, then `linked A ... (udp)` on one or both sides. Note how long it took
from `asking` to `linked`.

### 5. IPv6 (if your provider gives it)

If a console's `media` line ends with an address like `[2a02:...]:47800`, that PC has
IPv6 on the internet. Two such PCs should link `by [2a02:...]:47800` (TCP, no
"(udp)") or over the media socket at that address, and the card says "Straight to
their address on the internet". If only one has it, nothing changes.

### 6. The DHT (Step 4)

With both PCs friends and both apps running, the consoles say `dht: joined the
Mainline DHT` within about ten seconds of starting. Now make B unreachable in a way
nobody can relay around: close the app on A, put B on another network (its addresses
change), start B, wait a minute (B publishes its new record), then start A. A tries
B's old addresses, asks nobody (no mutual contact), and should print `dht: found a
newer record of <B>` followed by `linked B ... (udp)` within a minute or two. With the
switch in Settings → System → Network off on A, it should not.

### 7. Moving and sleeping

With a link up over UDP, put B to sleep for a minute and wake it, then switch B to
another Wi-Fi. Expect the `node: reachable` line to print again with the new address
on B, and A to re-link within a minute (the signed record B's hello carries names the
new place). Then watch a stream from A on B through all this.

### 8. A friend's relay (Step 5), needs a third PC

A third PC, **C**, on a router that forwards (scenario 3 worked there), in a group
with both A and B. On C, Settings → System → Network: turn **Let friends reach me from other
networks** on, then **Help friends connect**. Expect on C: `relay: helping friends
connect at <C's public address>:47800 (8 at once)` and the page saying "Relaying at
… for up to 8 friends"; on A and B, within a minute (the next hello, or C's `relay`
message at once if they are already linked): `social: <C> relays for us at …` and
`social: using <C>'s relay for media`.

Then make A and B unable to reach each other: both on networks where scenario 2
never linked (two phone hotspots are the surest), or, on one PC, run the console
build with `AW_FORCE_RELAY=1` set (a debug build honours it), which makes that PC
offer nothing but a relayed address. Expect: A and B still link (`linked ... by via
<C>` when no address of theirs answers, and the card says "Through C"; they go back
to a direct way within a minute of one appearing), watching a stream between them
works, and C's page lists the watcher under "Help friends connect" with its Mbit/s.
Joining the voice channel between A and B should work too (the page's calls take C's
relay as a TURN server). Lower C's cap to 1 Mbit/s while B watches A: the picture
should degrade, not stop. Turn the switch off on C: A and B print `social: <C> no
longer relays for us`, and a watched stream between them drops unless a direct way
exists.

## What to write down

For each scenario: the two `node: reachable` lines, the `linked ... by` lines with
the time they came, what the cards said, and anything that failed with the console
text around it. `anchor-A.log` and `anchor-B.log` from the `Tee-Object` lines have
all of it. Put the results in `DECENTRALIZED.md` under the step they belong to (Step
3 for the punch and IPv6, 4 for the DHT, 5 for the relay) so the plan records which
router pairs connect.

## Things that are expected and not bugs

- Every node asks a public STUN server (Cloudflare, Google) where the internet sees
  its media socket, at start and every 20 s. Without internet the `media` line has
  the LAN address only.
- Over UDP both sides must have sent toward each other within about half a minute.
  A try is made when the app starts, when the PC changes networks, and when you open
  someone's chat or write to them; with a friend you both reach online, that friend
  passes the word and the other side sends at once. With no such friend, the word
  waits in a DHT mailbox the other side looks at every two minutes, so open the chat
  on both PCs at about the same time when testing that case.
- A friend made over the invite link while the PCs were already on different
  networks will not link until one of scenario 2's conditions holds; make the
  friendship on one network first (scenario 1), or with the switch on.
