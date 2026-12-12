// What the main window shows, shared by its parts: the social snapshot, which group and
// channel are open, the voice channel joined, and the popups.
import { sendMessage, setPresence, socialState, type GroupView, type Person, type SocialState } from './social';
import { voice } from './rtc';
import { shares } from './plugin-share.svelte';
import { sharedSources, stopSharing } from './share';
import { player, playIntro } from './sounds';
import { soundIntro } from './soundIntro.svelte';
import type { SourceRef } from './studio';
import { studio } from './studioState.svelte';

/** Said when the voice chat is muted while the Studio streams with its microphone not linked to that mute. */
const STILL_HEARD = 'Voice chat muted, Your studio stream audience can still hear you!';

export type Popup =
  | null
  | { kind: 'profile' }
  | { kind: 'settings'; tab?: string }
  | { kind: 'soundboard' }
  | { kind: 'groupOptions' }
  | { kind: 'groupIcon'; group: string }
  | { kind: 'groupLog'; group: string }
  | { kind: 'tunnel' }
  | { kind: 'addGroup' }
  | { kind: 'invite'; group: string | null }
  /** A person's card by itself; `group` when it was opened from one (it can kick from it). */
  | { kind: 'member'; id: string; group: string | null; top: number }
  | { kind: 'clips'; group: string | null }
  /** Clipping what the Studio records. */
  | { kind: 'studioClip' };

class AppState {
  social = $state<SocialState | null>(null);
  /** The open group, or null for the chats list (direct messages). */
  group = $state<string | null>(null);
  /** The open room: a text channel's or a chat's (`<group>/<channel>` or `dm/...`), or a voice channel. */
  room = $state<string | null>(null);
  /** Showing the chats list in the channel panel instead of a group's channels. */
  chats = $state(false);
  popup = $state<Popup>(null);
  /** A clip picked in the clip browser to share in the chat that is open: the composer there takes it. */
  clipToShare = $state<{ id: number; name: string } | null>(null);
  /** The friend whose card is open next to the profile menu. */
  card = $state<string | null>(null);
  speaking = $state<string[]>([]);
  /** Who in the voice channel shares an app's audio, and whether it sounds now. */
  music = $state<Record<string, boolean>>({});
  /** The app whose audio this PC shares in the voice channel (its exe), or null. */
  sharedAudio = $state<string | null>(null);
  /** Which running copy of it (its process), when one was chosen. */
  sharedAudioPid = $state<number | null>(null);
  /** The plugin share part that goes with it (`voice.shared-audio`), if it was shared through one. */
  sharedPlugin = $state<string | null>(null);
  /** What this PC shares in the call now, each on its own channel. */
  sharing = $state<SourceRef[]>([]);
  /** Counts calls left: the voice stage stops what it watches when this moves. */
  callsEnded = $state(0);
  /**
   * The Studio is open: its preview and panels in place of the chat, the live chat in
   * place of the members, and the groups put away (the channel panel takes their room).
   */
  studio = $state(false);
  /** The Studio's microphone is muted with the voice chat's (Settings, Studio, Audio). */
  linkMute = $state(voice.studioLinked);
  /**
   * The friends whose call is settled: answered (we were in it with them) or ignored.
   * Until they leave it, it does not ring and is not offered again; we can still join it
   * from the chats list. So someone staying in a call we left is not calling us.
   */
  settledCalls = $state<string[]>([]);
  /** The app's own notices, shown along the bottom (`Notices.svelte`), the newest last. */
  notices = $state<{ id: number; text: string; failure: boolean; key?: string }[]>([]);
  private noticeTimers = new Map<number, ReturnType<typeof setTimeout>>();
  private lastNotice = 0;

  get me() {
    return this.social?.me ?? null;
  }

  /** The friends calling us: in the call of our chat with them, we are not, and it is not settled. */
  get calling(): Person[] {
    const mine = this.me?.voice;
    return (this.social?.friends ?? []).filter((f) => f.room && f.voice === f.room && f.state !== 'offline' && mine !== f.room && !this.settledCalls.includes(f.id));
  }

  /** Ignores a friend's call: no ringing and no offer until they call again. */
  ignoreCall(id: string) {
    if (!this.settledCalls.includes(id)) this.settledCalls = [...this.settledCalls, id];
  }

  /** Brings the settled calls in line: one we are in with them is answered, one they left is over. */
  private settleCalls() {
    const s = this.social;
    if (!s) return;
    const on = s.friends.filter((f) => f.room && f.voice === f.room);
    const now = on.filter((f) => s.me.voice === f.room || this.settledCalls.includes(f.id)).map((f) => f.id);
    if (now.length !== this.settledCalls.length || now.some((id) => !this.settledCalls.includes(id))) this.settledCalls = now;
  }

  get currentGroup(): GroupView | null {
    return this.social?.groups.find((g) => g.id === this.group) ?? null;
  }

  /** Someone by ID, from wherever they are known. */
  person(id: string): Person | null {
    const s = this.social;
    if (!s) return null;
    if (id === s.me.id) return { id, name: s.me.name, state: s.me.status, avatar: s.me.avatar, header: s.me.header, me: true };
    for (const g of s.groups) {
      const m = g.members.find((x) => x.id === id);
      if (m) return m;
    }
    return s.friends.find((f) => f.id === id) ?? null;
  }

  async refresh() {
    this.social = await socialState();
    const s = this.social;
    if (this.group && !s.groups.some((g) => g.id === this.group)) {
      this.group = null;
      this.room = null;
    }
    if (!this.group && !this.chats && s.groups.length) this.openGroup(s.groups[0].id);
    this.settleCalls();
    this.syncVoice();
  }

  openGroup(id: string) {
    this.chats = false;
    this.group = id;
    const g = this.social?.groups.find((x) => x.id === id);
    const keep = g?.channels.find((c) => c.room === this.room);
    if (!keep) this.room = g?.channels.find((c) => c.kind === 'text')?.room ?? null;
  }

  openChats() {
    this.chats = true;
    this.group = null;
    this.room = this.social?.dms[0]?.room ?? null;
  }

  /** Leaves the chats list for the first group (or nothing, with no groups), so the view does not jump later. */
  closeChats() {
    if (!this.chats) return;
    const first = this.social?.groups[0];
    if (first) this.openGroup(first.id);
    else {
      this.chats = false;
      this.room = null;
    }
  }

  openDm(room: string) {
    this.chats = true;
    this.group = null;
    this.room = room;
  }

  /** Joins a voice channel (leaving any other). */
  async joinVoice(room: string) {
    try {
      // From another channel: what was shared and watched there ends with that call.
      if (this.me?.voice && this.me.voice !== room) await this.endCall();
      // A chat between two people, and the other is not in its call: this starts one.
      const friend = room.startsWith('dm/') ? this.social?.friends.find((f) => f.room === room) : null;
      const starts = !!friend && friend.voice !== room;
      // The microphone starts, and is not waited for: opening it takes Windows (and the
      // noise suppressor) a second or more, and the others should see and hear the join
      // now. The call is this room from here on, so their connections are taken.
      const joining = voice.join(room);
      // What the others are shown is what is so: as the call's mute and deafen are, not
      // as they were shown before (the page may have started again since, with the
      // microphone live). With whether an intro will play: those in the channel wait
      // for it, or play the join sound at once.
      await setPresence({ voice: room, muted: voice.isMuted, deafened: voice.isDeafened, intro: !!soundIntro.id });
      this.room = room;
      // Their call is answered. Ours is said in the chat, which is made by that if it
      // was not there: the other finds the call there, with Join and Ignore.
      if (friend) this.ignoreCall(friend.id);
      if (starts) void sendMessage(room, { type: 'call' }).catch((e) => console.warn('call: could not say it in the chat', e));
      // The intro: the button chosen in Settings, for everyone as any button is.
      void playIntro();
      // Without a microphone: in the channel muted, shown so and told so.
      const warning = await joining;
      if (warning && voice.room === room) {
        await setPresence({ muted: voice.isMuted });
        this.fail(warning);
      }
    } catch (e) {
      // Not in the channel as far as anyone can see: then not with the microphone
      // open either (there would be no call panel to leave with).
      voice.leave();
      this.fail(e instanceof Error ? e.message : String(e));
    }
    await this.refresh();
  }

  /** Shares one app's audio with the voice channel (in place of any other app's). With
   *  `plugin`, a share part (`voice.shared-audio`) whose details and controls go with it. */
  async shareAudio(exe: string, pid: number | null = null, plugin: string | null = null) {
    const before = voice.sharedPlugin;
    await voice.shareAudio(exe, pid, plugin);
    if (before && before !== plugin) shares.release(before, 'call');
    if (plugin) shares.use(plugin, 'call');
    this.sharedAudio = voice.sharedApp;
    this.sharedAudioPid = voice.sharedPid;
    this.sharedPlugin = voice.sharedPlugin;
  }

  async stopAudio() {
    const plugin = voice.sharedPlugin;
    await voice.stopAudio();
    if (plugin) shares.release(plugin, 'call');
    this.sharedAudio = null;
    this.sharedAudioPid = null;
    this.sharedPlugin = null;
  }

  /** Reads what is shared again (after the share picker or the camera button). */
  async updateSharing() {
    this.sharing = await sharedSources().catch(() => []);
  }

  async leaveVoice() {
    await this.endCall();
    await setPresence({ voice: null, live: false });
    await this.refresh();
  }

  /** What ends with a call: our shares, the streams watched, the voices and the shared audio. */
  private async endCall() {
    // Always, not only when the page thinks something is shared: a capture started
    // elsewhere (or one the page lost track of) must not go on after the call.
    await stopSharing().catch(() => {});
    this.sharing = [];
    // The voice stage stops watching, which also closes pop-out players.
    this.callsEnded += 1;
    const plugin = voice.sharedPlugin;
    voice.leave();
    if (plugin) shares.release(plugin, 'call');
    // Sound buttons belong to the call: none plays on after it.
    player.stopAll();
    this.sharedAudio = null;
    this.sharedAudioPid = null;
    this.sharedPlugin = null;
  }

  /** Whether the Studio's microphone follows the voice chat's mute; remembered. */
  setLinkMute(on: boolean) {
    this.linkMute = on;
    voice.setStudioLinked(on);
  }

  /**
   * Mutes or unmutes our microphone, in a call or out of one (the Studio's microphone
   * with it, while the two are linked). Deafened is muted: the mute cannot be taken off
   * until the deafen is.
   */
  async toggleMute() {
    const me = this.me;
    // What the microphone is, not what presence last said: where the two differ (two
    // presses before the first was read back), a press still does what it shows.
    if (!me || voice.isDeafened) return;
    const muted = voice.isMuted;
    const kept = voice.setMuted(!muted);
    if (kept) {
      // No microphone: the mute stays, and the reason is said again.
      this.say(kept);
      if (!me.muted) await setPresence({ muted: true });
    } else {
      await setPresence({ muted: !muted });
      if (!muted) this.stillHeard();
    }
    await this.refresh();
  }

  /** Deafens or undeafens, in a call or out of one. Deafened, the microphone is muted too. */
  async toggleDeafen() {
    const me = this.me;
    if (!me) return;
    const deafened = voice.isDeafened;
    voice.setDeafened(!deafened);
    await setPresence({ deafened: !deafened });
    if (!deafened && !voice.isMuted) this.stillHeard();
    await this.refresh();
  }

  /** Muted for the call only, while the Studio streams: its audience still hears us, and we are told so. */
  private stillHeard() {
    if (!this.linkMute && this.me?.voice && studio.streaming) this.say(STILL_HEARD);
  }

  /**
   * Shows the others the mute and deafen that are so. The page may have started again
   * since they were set, with the microphone live.
   */
  async syncMute() {
    const me = this.me;
    if (!me || (me.muted === voice.isMuted && me.deafened === voice.isDeafened)) return;
    await setPresence({ muted: voice.isMuted, deafened: voice.isDeafened });
    await this.refresh();
  }

  /** Counts the call's connections coming and going: who is in a call is read again with each. */
  private links = $state(0);

  /** Who is in a voice room now: members whose presence says so and who are online, or,
   *  in our own call, whom the call is still connected to. Being online is asked every two
   *  seconds over the internet and misses answers on a busy line (a stream going out);
   *  someone we still hear has not left. */
  inVoice(room: string): Person[] {
    void this.links;
    const there = (p: Person) => p.voice === room && (p.state !== 'offline' || (voice.room === room && voice.linked(p.id)));
    if (room.startsWith('dm/') && this.social) {
      const me = this.person(this.social.me.id)!;
      const here = this.social.me.voice === room ? [{ ...me, voice: room, muted: this.social.me.muted, deafened: this.social.me.deafened }] : [];
      return [...here, ...this.social.friends.filter(there)];
    }
    const g = this.social?.groups.find((x) => room.startsWith(`${x.id}/`));
    if (!g) return [];
    return g.members.filter((m) => (m.me ? m.voice === room : there(m)));
  }

  /** A connection of the call came or went: the list is read again, and the connections brought in line with it. */
  linksChanged() {
    this.links += 1;
    this.syncVoice();
  }

  /**
   * Whether `peer` belongs in `room`, for voice and tunnel connections: a member of the
   * room's group, the friend of a two-person call, or (for our own tunnel) a member of
   * the group it was offered to.
   */
  mayConnect(peer: string, room: string): boolean {
    const s = this.social;
    if (!s || peer === s.me.id) return false;
    const inGroup = (group: string) => !!s.groups.find((g) => g.id === group)?.members.some((m) => m.id === peer);
    if (room === `tunnel:${s.me.id}`) return !!s.me.tunnel && inGroup(s.me.tunnel.group);
    if (room.startsWith('dm/')) return s.friends.some((f) => f.id === peer && f.room === room);
    return inGroup(room.split('/')[0]);
  }

  /** Keeps the WebRTC mesh in step with who is in our voice room. */
  syncVoice() {
    const room = this.me?.voice;
    if (!room || voice.room !== room) return;
    voice.reconcile(this.inVoice(room).map((p) => p.id));
  }

  /** Tells the user something that is not a failure: it goes by itself. */
  say(text: string) {
    this.notice(text, false);
  }

  /**
   * Tells the user that something went wrong, in one line. `stay` keeps it until it is
   * closed (something that stopped while the user may be looking elsewhere); `key` names
   * what it is about, so `clear` can take it back when that is well again.
   */
  fail(text: string, { stay = false, key }: { stay?: boolean; key?: string } = {}) {
    this.notice(text, true, stay, key);
  }

  dismiss(id: number) {
    clearTimeout(this.noticeTimers.get(id));
    this.noticeTimers.delete(id);
    this.notices = this.notices.filter((n) => n.id !== id);
  }

  /** What `key` was about is well again: its notice goes. */
  clear(key: string) {
    for (const n of this.notices.filter((n) => n.key === key)) this.dismiss(n.id);
  }

  private notice(text: string, failure: boolean, stay = false, key?: string) {
    if (!text) return;
    // Said again, or about the same thing: the one notice, at the end. Three at most.
    for (const n of this.notices.filter((n) => n.text === text || (key && n.key === key))) this.dismiss(n.id);
    for (const n of this.notices.slice(0, Math.max(0, this.notices.length - 2))) this.dismiss(n.id);
    const id = ++this.lastNotice;
    this.notices = [...this.notices, { id, text, failure, key }];
    // Long enough to read: a long notice stays longer.
    if (!stay) this.noticeTimers.set(id, setTimeout(() => this.dismiss(id), Math.max(5000, text.length * 75)));
  }
}

export const app = new AppState();
