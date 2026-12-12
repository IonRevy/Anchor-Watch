// Friends, groups, chat and presence (src-tauri/src/social.rs). In a plain browser
// (`npm run dev`) every call answers with sample data, so the layout can be worked on.
import { Channel, invoke, isTauri } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';

export type PersonState = 'online' | 'away' | 'offline';

export interface Person {
  id: string;
  name: string;
  nickname?: string | null;
  state: PersonState;
  /** Who reaches whom: both ways, only ours (they do not reach us), only theirs (we
   *  cannot reach them: our messages wait and go with the answer to their next
   *  hello), or neither. */
  reach?: 'both' | 'ours' | 'theirs' | 'none';
  /** Messages of ours waiting for them. */
  waiting?: number;
  /** How they are reached right now: on our network, straight to their address on the
   *  internet, over the media port through both routers, through the rendezvous
   *  server, or through a friend you both have (whose relay carries it). */
  path?: 'lan' | 'direct' | 'udp' | 'rendezvous' | 'via' | null;
  /** The name of the friend the connection goes through, when `path` is 'via'. */
  via?: string | null;
  /** Whether messages with them go under a session key right now (forward secrecy:
   *  a key agreed for this session alone and forgotten with it). */
  session?: boolean;
  voice?: string | null;
  muted?: boolean;
  deafened?: boolean;
  live?: boolean;
  /** They have an intro chosen: it plays when they join a voice channel, in place of the join sound. */
  intro?: boolean;
  avatar?: string | null;
  /** The hash of their header: the picture behind their card. */
  header?: string | null;
  me?: boolean;
  friend?: boolean;
  safety?: string;
  room?: string;
  tunnel?: TunnelOffer | null;
}

export interface TunnelOffer {
  group: string;
  port: number;
  proto: 'tcp' | 'udp' | 'both';
  name: string;
}

export interface ChannelView {
  id: string;
  name: string;
  kind: 'text' | 'voice';
  room: string;
  unread: number;
  size: number;
  saved: { untilMs: number | null } | null;
}

/** A group's icon: two colors, or a picture (named by its hash; `here` once it has arrived). */
export type GroupIconView = { kind: 'gradient'; from: string; to: string } | { kind: 'picture'; hash: string; here: boolean };

export interface GroupView {
  id: string;
  name: string;
  /** null, or left out: none was given, and the group shows its initials. */
  icon?: GroupIconView | null;
  unread: number;
  channels: ChannelView[];
  members: Person[];
}

export interface DmView {
  room: string;
  peer: string;
  name: string;
  unread: number;
  size: number;
  saved: { untilMs: number | null } | null;
  lastMs: number;
}

export interface Me {
  id: string;
  name: string;
  status: 'online' | 'away';
  voice: string | null;
  muted: boolean;
  deafened: boolean;
  live: boolean;
  avatar: string | null;
  header: string | null;
  tunnel: TunnelOffer | null;
}

export interface SocialState {
  me: Me;
  groups: GroupView[];
  friends: Person[];
  dms: DmView[];
  requests: { id: string; name: string; outgoing: boolean }[];
  blocked: { id: string }[];
}

/** A small picture of a video a message carries, made by its sender's app: a JPEG file of its own. */
export interface Thumb {
  hash: string;
  size: number;
  /** The video's own picture size. */
  width: number;
  height: number;
  durationMs: number;
}

/** One file a message carries. */
export interface Attached {
  name: string;
  size: number;
  mime: string;
  hash: string;
  /** For a video: its thumbnail, when its sender's app could make one. */
  thumb?: Thumb | null;
}

export const isVideo = (f: { mime: string }) => f.mime.startsWith('video/');

/**
 * Where the page's player reads a video a message carries, a part at a time: each part
 * comes from the file if it is here, or is fetched from a member who has it, so the video
 * plays as it comes (the back end's `clip_response`).
 */
export function clipStreamUrl(room: string, hash: string, size: number): string {
  const hex = Array.from(new TextEncoder().encode(room), (b) => b.toString(16).padStart(2, '0')).join('');
  return `http://clip.localhost/${hex}/${hash}/${size}`;
}

/** An HEVC clip being converted as it is watched: where the player reads it, and how the two are kept together. */
export interface ClipStream {
  /** What the player's `src` is. */
  url: string;
  /** The player that shows it: the converter is told where it is and where it jumps. */
  attach(video: HTMLVideoElement): void;
  detach(): void;
  close(): void;
}

/** How much of what was watched is kept in the player behind where it is (s), and how often that is seen to (ms). */
const CLIP_KEPT_S = 20;
const CLIP_TIDY_MS = 5000;

/**
 * Starts converting an HEVC clip of a message for the page to play as it comes (the back
 * end's `clip_stream_open`): its pieces arrive over a channel and are handed to the
 * player as they do, so it starts with the first one. Rejects, in words, when no plugin
 * that decodes HEVC is on. `onfail` is told if the conversion stops along the way.
 */
export async function openClipStream(room: string, hash: string, size: number, onfail: (why: string) => void): Promise<ClipStream> {
  const source = new MediaSource();
  const url = URL.createObjectURL(source);
  const opened = new Promise<void>((resolve) => source.addEventListener('sourceopen', () => resolve(), { once: true }));
  let buffer: SourceBuffer | null = null;
  const queue: ArrayBuffer[] = [];
  let ended = false;
  let closed = false;
  let seconds = 0;
  let player: HTMLVideoElement | null = null;
  let timers: ReturnType<typeof setInterval>[] = [];
  let session: number | null = null;
  let begun = false;

  /**
   * Starts the player with its first piece. Left to itself it waits until it holds what
   * it reckons is enough to play through, which for pieces that come as they are made
   * was eight seconds of them (measured: five seconds of waiting with video in hand).
   */
  const begin = () => {
    if (begun || !player || !buffer || !buffer.buffered.length) return;
    begun = true;
    void player.play().catch(() => {});
  };
  /** Hands the player the next piece, when it is ready for one. */
  const pump = () => {
    if (closed || !buffer || buffer.updating) return;
    begin();
    const next = queue.shift();
    if (next) {
      try {
        buffer.appendBuffer(next);
      } catch {
        // The player is full: what was watched is let go, and the piece is tried again.
        queue.unshift(next);
        tidy(true);
      }
    } else if (ended && source.readyState === 'open') {
      try {
        source.endOfStream();
      } catch {
        // Not now: it is said again with the next piece.
      }
    }
  };
  /** Lets go of what lies well behind where the player is. */
  const tidy = (must = false) => {
    if (!buffer || buffer.updating || !player) return;
    const until = player.currentTime - (must ? 2 : CLIP_KEPT_S);
    if (until > 0 && buffer.buffered.length && buffer.buffered.start(0) < until) buffer.remove(0, until);
  };

  const text = (bytes: Uint8Array) => new TextDecoder().decode(bytes);
  const out = new Channel<ArrayBuffer | number[]>();
  out.onmessage = (message) => {
    if (closed) return;
    const bytes = message instanceof ArrayBuffer ? new Uint8Array(message) : new Uint8Array(message);
    const body = bytes.subarray(1);
    switch (bytes[0]) {
      // The kind of video, which the player is opened for.
      case 2:
        void opened.then(() => {
          if (closed || buffer) return;
          if (seconds > 0) source.duration = seconds;
          buffer = source.addSourceBuffer(text(body));
          buffer.addEventListener('updateend', pump);
          pump();
        });
        break;
      case 0:
      case 1:
        queue.push(body.slice().buffer);
        ended = false;
        pump();
        break;
      case 3:
        ended = true;
        pump();
        break;
      case 4:
        onfail(text(body));
        break;
    }
  };
  let info: { session: number; durationMs: number };
  try {
    info = await invoke<{ session: number; durationMs: number }>('clip_stream_open', { room, hash, size, out });
  } catch (e) {
    URL.revokeObjectURL(url);
    throw e;
  }
  session = info.session;
  seconds = info.durationMs / 1000;

  const buffered = (video: HTMLVideoElement) => {
    for (let i = 0; i < video.buffered.length; i++) if (video.currentTime >= video.buffered.start(i) - 0.1 && video.currentTime < video.buffered.end(i)) return true;
    return false;
  };
  const seeking = () => {
    if (!player || session === null || buffered(player)) return;
    // Pieces for where it was are of no use where it is now.
    queue.length = 0;
    void invoke('clip_stream_seek', { session, ms: Math.max(0, Math.floor(player.currentTime * 1000)) }).catch(() => {});
  };
  const detach = () => {
    player?.removeEventListener('seeking', seeking);
    player = null;
    timers.forEach(clearInterval);
    timers = [];
  };
  return {
    url,
    attach(video) {
      player = video;
      video.addEventListener('seeking', seeking);
      begin();
      timers = [
        setInterval(() => session !== null && void invoke('clip_stream_at', { session, ms: Math.floor(video.currentTime * 1000) }).catch(() => {}), 1000),
        setInterval(() => tidy(), CLIP_TIDY_MS),
      ];
    },
    detach,
    close() {
      closed = true;
      detach();
      if (session !== null) void invoke('clip_stream_close', { session }).catch(() => {});
      URL.revokeObjectURL(url);
    },
  };
}

/** A thumbnail's longer side, at most, and how long making one may take. */
const THUMB_SIDE = 480;
const THUMB_WAIT_MS = 8000;

/**
 * Makes the thumbnail of a video taken in for a message: a picture from half a second
 * in, taken in as a file of its own. Null when the page cannot show the video (a kind it
 * does not decode), in which case the message goes without one.
 */
export async function makeVideoThumb(room: string, file: Attached): Promise<Thumb | null> {
  if (!isTauri()) return null;
  // A video the page cannot show (HEVC) gets its thumbnail from the back end, which
  // decodes its first picture with a plugin, if one that can is on.
  return (await drawVideoThumb(room, file)) ?? (await invoke<Thumb | null>('clip_thumbnail', { hash: file.hash }).catch(() => null));
}

/** The thumbnail as the page itself draws it; null for a video it does not decode. */
async function drawVideoThumb(room: string, file: Attached): Promise<Thumb | null> {
  const video = document.createElement('video');
  // The picture is drawn onto a canvas and read back, which the back end allows for.
  video.crossOrigin = 'anonymous';
  video.muted = true;
  video.preload = 'auto';
  const once = (name: string) => new Promise<void>((resolve, reject) => {
    video.addEventListener(name, () => resolve(), { once: true });
    video.addEventListener('error', () => reject(new Error('not shown')), { once: true });
  });
  try {
    return await Promise.race([
      (async () => {
        const loaded = once('loadeddata');
        video.src = clipStreamUrl(room, file.hash, file.size);
        await loaded;
        if (!video.videoWidth || !video.videoHeight) return null;
        const seeked = once('seeked');
        video.currentTime = Math.min(0.5, (video.duration || 1) / 2);
        await seeked;
        const scale = Math.min(1, THUMB_SIDE / Math.max(video.videoWidth, video.videoHeight));
        const canvas = document.createElement('canvas');
        canvas.width = Math.max(1, Math.round(video.videoWidth * scale));
        canvas.height = Math.max(1, Math.round(video.videoHeight * scale));
        canvas.getContext('2d')?.drawImage(video, 0, 0, canvas.width, canvas.height);
        const blob = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, 'image/jpeg', 0.8));
        if (!blob) return null;
        const staged = await stageChatFile('thumbnail.jpg', 'image/jpeg', await blob.arrayBuffer());
        return { hash: staged.hash, size: staged.size, width: video.videoWidth, height: video.videoHeight, durationMs: Number.isFinite(video.duration) ? Math.round(video.duration * 1000) : 0 };
      })(),
      new Promise<null>((resolve) => setTimeout(() => resolve(null), THUMB_WAIT_MS)),
    ]);
  } catch {
    return null;
  } finally {
    video.removeAttribute('src');
    video.load();
  }
}
/** One message carries at most this many files. */
export const MAX_FILES = 10;
/** Pictures in quick succession: one person sends a room at most this many within `PICTURE_BURST_MS`
 *  (the back end refuses more, and a reader's app holds back the pictures of a message past it). */
export const PICTURE_BURST = 10;
export const PICTURE_BURST_MS = 30_000;
/** A picture smaller than this shows in the chat by itself. */
export const SHOWN_PICTURE_MAX = 8 << 20;
export const isPicture = (f: { mime: string }) => f.mime.startsWith('image/');

export type Body =
  | { type: 'text'; text: string }
  | { type: 'poll'; title: string; options: string[] }
  | { type: 'vote'; poll: string; choice: number | null }
  /** Files (1 to `MAX_FILES`), with a note that may be missing. */
  | { type: 'files'; text?: string; files: Attached[] }
  | { type: 'memo'; size: number; hash: string; durationMs: number; peaks: number[] }
  | { type: 'llm'; provider: string; text: string }
  | { type: 'delete'; target: string }
  /** Its author started a call in a chat between two people. */
  | { type: 'call' };

export interface Message {
  id: string;
  room: string;
  author: string;
  ts: number;
  body: Body;
  replyTo?: string;
}

export type Outgoing =
  | { type: 'text'; text: string }
  | { type: 'poll'; title: string; options: string[] }
  | { type: 'vote'; poll: string; choice: number | null }
  /** Files taken in before (`stageChatFile`, `stageChatPath`), with a note that may be empty. */
  | { type: 'files'; text: string; files: { name: string; mime: string; hash: string; thumb?: { hash: string; width: number; height: number; durationMs: number } }[] }
  /** One of this PC's stickers, by name: it goes as its picture file. */
  | { type: 'sticker'; name: string }
  | { type: 'memo'; base64: string; durationMs: number; peaks: number[] }
  | { type: 'delete'; target: string }
  /** This user started a call in a chat between two people. */
  | { type: 'call' };

export interface Tally {
  counts: number[];
  voters: string[][];
  mine: number | null;
}

// ---------------------------------------------------------------------------------

export async function socialState(): Promise<SocialState> {
  if (!isTauri()) return mock.state();
  return invoke<SocialState>('social_state');
}

export async function onSocial(handler: () => void): Promise<UnlistenFn> {
  if (!isTauri()) return () => {};
  return listen('social', () => handler());
}

/** `old`: the message came with a room's history, not as it was written. */
export async function onChat(handler: (room: string, message: Message, old: boolean) => void): Promise<UnlistenFn> {
  if (!isTauri()) {
    mock.chatHandlers.push(handler);
    return () => {};
  }
  return listen<{ room: string; message: Message; old?: boolean }>('chat', (e) => handler(e.payload.room, e.payload.message, !!e.payload.old));
}

export async function onChatHistory(handler: (room: string) => void): Promise<UnlistenFn> {
  if (!isTauri()) return () => {};
  return listen<{ room: string }>('chat-history', (e) => handler(e.payload.room));
}

/** The messages of a room that wait to be sent: no one has them yet, because no one in
 *  the room can be reached. `who` is the friend a chat with one person waits for. */
export interface Waiting {
  ids: string[];
  who: string | null;
}
export const waitingMessages = (room: string) => call<Waiting>('waiting_messages', { room }, () => mock.waiting(room));
/** Runs `handler` whenever what waits to be sent changed (a message went, or waits now). */
export async function onChatWaiting(handler: () => void): Promise<UnlistenFn> {
  if (!isTauri()) {
    mock.waitingHandlers.push(handler);
    return () => {};
  }
  return listen('chat-waiting', () => handler());
}

export async function onLlm(handler: (e: { room: string; message: string; thinking?: string; done?: boolean; error?: string }) => void): Promise<UnlistenFn> {
  if (!isTauri()) return () => {};
  return listen<{ room: string; message: string; thinking?: string; done?: boolean; error?: string }>('llm', (e) => handler(e.payload));
}

export async function onRtc(handler: (from: string, data: unknown) => void): Promise<UnlistenFn> {
  if (!isTauri()) return () => {};
  return listen<{ from: string; data: unknown }>('rtc', (e) => handler(e.payload.from, e.payload.data));
}

const call = <T>(cmd: string, args?: Record<string, unknown>, fallback?: () => T | Promise<T>): Promise<T> =>
  isTauri() ? invoke<T>(cmd, args) : Promise.resolve(fallback ? fallback() : (undefined as T));

export const inviteLink = (group: string | null) => call<string>('invite_link', { group }, () => 'anchorwatch://invite/eyJzYW1wbGUiOnRydWV9');
/** A friend code as the back end gives it: the code as shown (`K7Q4-MZ2P-8XAB`), its
 *  invite's token and when it stops working. */
export interface InviteCode {
  code: string;
  token: string;
  expiresMs: number;
}
/** A new friend code, for a friend (null) or into a group. It takes a few seconds: the
 *  invite behind it goes on the BitTorrent network first. */
export const inviteCode = (group: string | null) =>
  call<InviteCode>('invite_code', { group }, () => ({ code: 'K7Q4-MZ2P-8XAB', token: 'sample', expiresMs: Date.now() + 86_400_000 }));
/** Uses an invite: a friend code as typed, or a link. */
export const redeemInvite = (link: string) => call<string>('redeem_invite', { link }, () => 'You and Kit are friends now.');
/** How many days an invite link works for (aw-social's INVITE_DAYS). */
export const INVITE_DAYS = 7;
/** One of this profile's invite links that still works. */
export interface InviteView {
  token: string;
  /** The group it lets people into; null for a friend invite. */
  group: string | null;
  groupName: string | null;
  createdMs: number;
  /** When it stops working. */
  expiresMs?: number;
  /** The friend code it was given out as, when it was (else it is a link). */
  code?: string | null;
  /** For a code: whether its invite is on the network right now, so the code can be
   *  looked up. */
  codeLive?: boolean;
  /** How often it has been used, and how often it may be (0: as often as wanted). */
  uses: number;
  maxUses: number;
  redeemedBy: string[];
}
export const listInvites = () => call<InviteView[]>('invites', undefined, () => mock.invites());
/** Takes an invite link back: it stops working at once. Whether there was one. */
export const revokeInvite = (token: string) => call<boolean>('revoke_invite', { token }, () => true);
export const askFriend = (id: string) => call<string>('ask_friend', { id }, () => 'Asked them.');
export const acceptFriend = (id: string) => call<void>('accept_friend', { id });
export const declineFriend = (id: string) => call<void>('decline_friend', { id });
export const removeFriend = (id: string) => call<void>('remove_friend', { id });
export const blockPerson = (id: string) => call<void>('block_person', { id });
export const unblockPerson = (id: string) => call<void>('unblock_person', { id });
export const setNickname = (id: string, nickname: string | null) => call<void>('set_nickname', { id, nickname });
export const createGroup = (name: string) => call<string>('create_group', { name }, () => mock.createGroup(name));
export type GroupEdit =
  | { kind: 'rename'; name: string }
  | { kind: 'addChannel'; name: string; voice: boolean }
  | { kind: 'renameChannel'; channel: string; name: string }
  | { kind: 'deleteChannel'; channel: string };
export const editGroup = (group: string, edit: GroupEdit) => call<void>('edit_group', { group, edit }, () => mock.editGroup(group, edit));
/** Gives a group its icon (two colors, or a WebP of at most 64 by 64 as base64), or with null takes it away. Every member sees it. */
export const setGroupIcon = (group: string, icon: { kind: 'gradient'; from: string; to: string } | { kind: 'picture'; base64: string } | null) =>
  call<void>('set_group_icon', { group, icon }, () => mock.groupIcon(group, icon));
/** A picture file the user dropped on the window, by its path. */
export const droppedPicture = (path: string) => invoke<ArrayBuffer>('dropped_picture', { path });
export const addToGroup = (group: string, friend: string) => call<void>('add_to_group', { group, friend });
export const leaveGroup = (group: string) => call<void>('leave_group', { group });

/** One line of a group's log: a change, signed by the member who made it. */
export interface GroupLogEntry {
  id: string;
  /** When, by the clock of the member who signed it (ms since the epoch). */
  at: number;
  kind: 'create' | 'add' | 'leave' | 'remove' | 'key' | 'rename' | 'channel';
  text: string;
  /** False for a change that is in the log but did not count: it lost to a removal,
   *  or the member who signed it was no longer in the group. */
  counted: boolean;
}
export interface GroupLogView {
  /** Oldest first, in the order the group replays them. */
  entries: GroupLogEntry[];
  /** The start of the current group key's fingerprint, and whether this PC holds the key. */
  key: string | null;
  keyHeld: boolean;
  members: number;
}
export const groupLog = (group: string) => call<GroupLogView>('group_log', { group }, () => mock.groupLog(group));
/** Takes a member out of a group (any member may). */
export const kickFromGroup = (group: string, member: string) => call<void>('kick_from_group', { group, member });

/**
 * A tab in the clip browser. `key`: a group's ID, '' for the folder of calls with
 * friends, 'studio' for clips cut in the Studio, 'recordings' for its recordings.
 */
export interface ClipFolder {
  key: string;
  name: string;
  folder: string;
}
export const clipFolders = () =>
  call<ClipFolder[]>('clip_folders', undefined, () => [
    { key: 'g1', name: 'Harbor Crew', folder: 'C:/Users/Sam/Videos/Anchor Clips/Harbor Crew' },
    { key: 'g2', name: 'Weekend', folder: 'C:/Users/Sam/Videos/Anchor Clips/Weekend' },
    { key: '', name: 'Direct messages', folder: 'C:/Users/Sam/Videos/Anchor Clips' },
    { key: 'studio', name: 'Studio', folder: 'C:/Users/Sam/Videos/Anchor Clips/Studio' },
    { key: 'recordings', name: 'Recordings', folder: 'C:/Users/Sam/Videos/Anchor Clips/Recordings' },
  ]);
export const setGroupOrder = (order: string[]) => call<void>('set_group_order', { order });
export interface PresenceChange {
  status?: 'online' | 'away';
  voice?: string | null;
  muted?: boolean;
  deafened?: boolean;
  live?: boolean;
  /** Whether an intro is chosen (said on joining a voice channel). */
  intro?: boolean;
}
export const setPresence = (change: PresenceChange) => call<void>('set_presence', { change }, () => mock.presence(change));
export const openRoom = (room: string) => call<Message[]>('open_room', { room }, () => mock.messages(room));
export const readRoom = (room: string) => call<void>('read_room', { room });
export const olderMessages = (room: string, before: string) => call<{ messages: Message[]; complete: boolean }>('older_messages', { room, before }, () => ({ messages: [], complete: true }));
export const sendMessage = (room: string, message: Outgoing, replyTo: string | null = null) =>
  call<Message>('send_message', { room, message, replyTo }, () => mock.send(room, message, replyTo));
/** Takes a file the page holds (picked, or pasted from the clipboard) in for the message being written. */
export const stageChatFile = (name: string, mime: string, bytes: ArrayBuffer) =>
  call<Attached>('stage_chat_file', { name, mime, base64: toBase64(bytes) }, () => ({ name, mime: mime || 'application/octet-stream', size: bytes.byteLength, hash: Array.from(crypto.getRandomValues(new Uint8Array(32)), (b) => b.toString(16).padStart(2, '0')).join('') }));
/** The same for a clip in the clip library, by its id. */
export const stageClip = (id: number) => call<Attached>('stage_clip', { id }, () => ({ name: 'Photo finish.mp4', mime: 'video/mp4', size: 24_000_000, hash: 'c'.repeat(64) }));
/** The same for a file dropped on the window, by its path. */
export const stageChatPath = (path: string) => call<Attached>('stage_chat_path', { path });
/** A file taken in for a message is not sent after all. */
export const unstageChatFile = (hash: string) => call<void>('unstage_chat_file', { hash });
export const pollTally = (room: string, poll: string) => call<Tally | null>('poll_tally', { room, poll }, () => mock.tally(poll));
export const fetchFile = (room: string, hash: string, size: number) => call<string>('fetch_file', { room, hash, size }, () => 'C:\\sample.png');
export const setSaved = (room: string, keep: boolean, days: number | null) => call<void>('set_saved', { room, keep, days });
/** Sets the profile picture: a WebP of at most 256 x 256 (see `lib/picture.ts`), or null to take it away. */
export const setAvatar = (base64: string | null) => call<void>('set_avatar', { base64 });
/** Sets the header: a WebP of at most 1028 x 1028, or null to take it away. */
export const setHeader = (base64: string | null) => call<void>('set_header', { base64 });
export const rtcSend = (to: string, data: unknown) => call<void>('rtc_send', { to, data });
/** Tells the one sharing that their stream could not be connected to from here. */
export const streamNoPath = (to: string) => call<void>('stream_no_path', { to });

export async function fileBytes(hash: string): Promise<ArrayBuffer> {
  if (!isTauri()) return mock.bytes(hash);
  return invoke<ArrayBuffer>('file_bytes', { hash });
}

const pictureCache = new Map<string, Promise<string | null>>();
/** Someone's profile picture or header as an object URL, by its hash (cached). */
function pictureUrl(kind: 'avatar' | 'header' | 'group_icon', id: string, hash: string | null | undefined): Promise<string | null> {
  if (!hash || !isTauri()) return Promise.resolve(null);
  const key = `${kind}/${id}/${hash}`;
  let p = pictureCache.get(key);
  if (!p) {
    p = invoke<ArrayBuffer>(kind, kind === 'group_icon' ? { group: id } : { id })
      .then((b) => URL.createObjectURL(new Blob([b], { type: 'image/webp' })))
      .catch(() => {
        pictureCache.delete(key);
        return null;
      });
    pictureCache.set(key, p);
  }
  return p;
}
export const avatarUrl = (id: string, hash: string | null | undefined) => pictureUrl('avatar', id, hash);
export const headerUrl = (id: string, hash: string | null | undefined) => pictureUrl('header', id, hash);
/** A group's picture as an object URL, by its hash (cached). */
export const groupIconUrl = (group: string, hash: string) => pictureUrl('group_icon', group, hash);

export interface LlmSettings {
  claude: boolean;
  gpt: boolean;
  claudeModel: string;
  gptModel: string;
}
export const llmSettings = () => call<LlmSettings>('llm_settings', undefined, () => ({ claude: false, gpt: false, claudeModel: 'claude-opus-5-5', gptModel: 'gpt-5' }));
export const setLlmKey = (provider: 'claude' | 'gpt', key: string | null) => call<void>('set_llm_key', { provider, key });
export const setLlmModel = (provider: 'claude' | 'gpt', model: string) => call<void>('set_llm_model', { provider, model });

/**
 * Saves a copy of a message's file where the user says: Windows' Save dialog asks, then
 * the file is fetched if it is not here yet (`onFileProgress` says how far) and copied
 * there by the back end. Where it went, or null if the user cancelled.
 */
export const saveFileAs = (room: string, file: Attached) =>
  call<string | null>('save_file_as', { room, hash: file.hash, size: file.size, name: file.name }, () => mock.save(file));

/** Pauses a download under way: what was asked for still comes, no more is asked for. */
export const pauseFile = (hash: string) => call<void>('pause_file', { hash }, () => undefined);
/** Gives a download under way up: what came of the file is thrown away. Its fetch ends with `CANCELED`. */
export const cancelFile = (hash: string) => call<void>('cancel_file', { hash }, () => undefined);
/** What a download the user gave up fails with: nothing to tell them. */
export const CANCELED = 'Download canceled.';
/** Stops someone's download of a file from this PC. */
export const stopSending = (peer: string, hash: string) => call<void>('stop_sending', { peer, hash }, () => undefined);
/** Takes a paused download up again. */
export const resumeFile = (hash: string) => call<void>('resume_file', { hash }, () => undefined);

/** How far someone's download of a file from this PC is, as their app says with each piece it asks for. */
export interface Sending {
  hash: string;
  peer: string;
  have: number;
  size: number;
  state: 'going' | 'paused' | 'done' | 'stopped';
}
export function onFileSending(handler: (s: Sending) => void): Promise<() => void> {
  if (!isTauri()) return Promise.resolve(mock.sending(handler));
  return listen<Sending>('file-sending', (e) => handler(e.payload));
}

/** How far a file being fetched is: `received` of `size` bytes. Both 0: it failed, or was given up. */
export function onFileProgress(handler: (hash: string, received: number, size: number, paused: boolean) => void): Promise<() => void> {
  if (!isTauri()) {
    mock.progressHandlers.push(handler);
    return Promise.resolve(() => void mock.progressHandlers.splice(mock.progressHandlers.indexOf(handler), 1));
  }
  return listen<{ hash: string; received: number; size: number; paused: boolean }>('file-progress', (e) => handler(e.payload.hash, e.payload.received, e.payload.size, e.payload.paused));
}

/** The biggest file this user sends in a chat, in bytes; what others send is not limited by it. */
export const fileLimit = () => call<number>('file_limit', undefined, () => 100 * 1024 * 1024);
export const setFileLimit = (bytes: number) => call<number>('set_file_limit', { bytes }, () => bytes);

export function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(n < 10240 ? 1 : 0)} KB`;
  if (n < 1024 ** 3) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  return `${(n / 1024 ** 3).toFixed(2)} GB`;
}

/** The size of people's pictures in the chat, and in the member list beside it. */
export const CHAT_AVATAR = 38;

export function displayName(p: { name: string; nickname?: string | null }): string {
  return p.nickname || p.name;
}

/** `/claude` or `/gpt` at the start of a message. */
export function llmPrefix(text: string): { prefix: string; rest: string } | null {
  const m = /^\s*(\/(?:claude|gpt))(\s[\s\S]*)?$/.exec(text);
  return m ? { prefix: m[1], rest: m[2] ?? '' } : null;
}

/** Puts a picture the page shows on the clipboard, as a picture (of a moving picture, what
 *  it shows first). The back end does it (`clipboard.rs`), given the pixels and a PNG.
 *  `img` is the picture as it is shown: it is drawn from there, not loaded again. */
export async function copyPicture(img: HTMLImageElement): Promise<void> {
  if (!img.complete || !img.naturalWidth) throw new Error('That picture has not loaded yet.');
  const canvas = document.createElement('canvas');
  canvas.width = img.naturalWidth;
  canvas.height = img.naturalHeight;
  const g = canvas.getContext('2d')!;
  g.drawImage(img, 0, 0);
  const blob = await new Promise<Blob | null>((ok) => canvas.toBlob(ok, 'image/png'));
  if (!blob) throw new Error('That picture could not be copied.');
  if (!isTauri()) return navigator.clipboard.write([new ClipboardItem({ 'image/png': blob })]);
  const png = new Uint8Array(await blob.arrayBuffer());
  const pixels = g.getImageData(0, 0, canvas.width, canvas.height).data;
  const body = new Uint8Array(12 + png.length + pixels.length);
  const head = new DataView(body.buffer);
  head.setUint32(0, canvas.width, true);
  head.setUint32(4, canvas.height, true);
  head.setUint32(8, png.length, true);
  body.set(png, 12);
  body.set(pixels, 12 + png.length);
  await invoke('copy_picture', body);
}

export function toBase64(bytes: ArrayBuffer | Uint8Array): string {
  const u8 = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  let s = '';
  for (let i = 0; i < u8.length; i += 0x8000) s += String.fromCharCode(...u8.subarray(i, i + 0x8000));
  return btoa(s);
}

// ---------------------------------------------------------------------------------
// Sample data for the browser preview

const mock = (() => {
  const me = 'aaaaaaaaaaaaaaaa';
  const people: Person[] = [
    { id: me, name: 'Sam', state: 'online', me: true },
    { id: 'eeeeeeeeeeeeeeee', name: 'Ana', state: 'online', friend: true, voice: 'g1/v1' },
    { id: 'rrrrrrrrrrrrrrrr', name: 'Ben', state: 'online', friend: true, voice: 'g1/v1' },
    { id: 'tttttttttttttttt', name: 'Leo', state: 'offline', friend: true },
    { id: 'nnnnnnnnnnnnnnnn', name: 'Mira', state: 'online', friend: true, voice: 'g1/v1', muted: true },
    { id: 'zzzzzzzzzzzzzzzz', name: 'Nia', state: 'away' },
    { id: 'jjjjjjjjjjjjjjjj', name: 'Jo', state: 'online', friend: true },
  ];
  const groups: GroupView[] = [
    {
      id: 'g1',
      name: 'Harbor Crew',
     
      unread: 0,
      channels: [
        { id: 't1', name: 'General', kind: 'text', room: 'g1/t1', unread: 0, size: 5320, saved: null },
        { id: 't2', name: 'Plans', kind: 'text', room: 'g1/t2', unread: 2, size: 1200, saved: { untilMs: null } },
        { id: 't3', name: 'Polls', kind: 'text', room: 'g1/t3', unread: 0, size: 800, saved: null },
        { id: 'v1', name: 'General', kind: 'voice', room: 'g1/v1', unread: 0, size: 0, saved: null },
        { id: 'v2', name: 'Spoilers', kind: 'voice', room: 'g1/v2', unread: 0, size: 0, saved: null },
      ],
      members: people.filter((p) => p.name !== 'Jo'),
    },
    { id: 'g2', name: 'Weekend', unread: 3, channels: [{ id: 't1', name: 'General', kind: 'text', room: 'g2/t1', unread: 3, size: 0, saved: null }, { id: 'v1', name: 'General', kind: 'voice', room: 'g2/v1', unread: 0, size: 0, saved: null }], members: people.slice(0, 3) },
    { id: 'g3', name: 'Book Club', unread: 0, channels: [{ id: 't1', name: 'General', kind: 'text', room: 'g3/t1', unread: 0, size: 0, saved: null }, { id: 'v1', name: 'General', kind: 'voice', room: 'g3/v1', unread: 0, size: 0, saved: null }], members: people.slice(0, 2) },
  ];
  const state: SocialState = {
    me: { id: me, name: 'Sam', status: 'online', voice: null, muted: false, deafened: false, live: false, avatar: null, header: null, tunnel: null },
    groups,
    friends: people.filter((p) => !p.me && p.friend).map((p) => ({ ...p, safety: 'anchor harbor lantern otter maple comet', room: `dm/${me}-${p.id}` })),
    dms: [
      { room: `dm/${me}-eeeeeeeeeeeeeeee`, peer: 'eeeeeeeeeeeeeeee', name: 'Ana', unread: 1, size: 2048, saved: null, lastMs: Date.now() - 60000 },
      { room: `dm/${me}-rrrrrrrrrrrrrrrr`, peer: 'rrrrrrrrrrrrrrrr', name: 'Ben', unread: 0, size: 96_000, saved: { untilMs: Date.now() + 30 * 86_400_000 }, lastMs: Date.now() - 5_400_000 },
      { room: `dm/${me}-tttttttttttttttt`, peer: 'tttttttttttttttt', name: 'Leo', unread: 0, size: 512, saved: null, lastMs: Date.now() - 86_400_000 },
    ],
    requests: [{ id: 'zzzzzzzzzzzzzzzz', name: 'Nia', outgoing: false }],
    blocked: [],
  };
  const now = Date.now();
  const rooms = new Map<string, Message[]>([
    [
      'g1/t1',
      [
        { id: 'm1', room: 'g1/t1', author: 'eeeeeeeeeeeeeeee', ts: now - 3600_000, body: { type: 'text', text: 'Anyone up for a game tonight?' } },
        { id: 'm2', room: 'g1/t1', author: 'rrrrrrrrrrrrrrrr', ts: now - 3500_000, body: { type: 'poll', title: 'What time?', options: ['8 pm', '9 pm', '10 pm'] } },
        { id: 'm3', room: 'g1/t1', author: me, ts: now - 3400_000, body: { type: 'text', text: '/claude what should we pack for a day hike?' } },
        { id: 'm4', room: 'g1/t1', author: me, ts: now - 3390_000, replyTo: 'm3', body: { type: 'llm', provider: 'Claude', text: 'Water, a snack, a rain jacket, sunscreen and a paper map as a backup.' } },
        { id: 'm5', room: 'g1/t1', author: 'eeeeeeeeeeeeeeee', ts: now - 3000_000, body: { type: 'files', text: 'The trail map, and the notes that go with it.', files: [{ name: 'trail-map.png', size: 482113, mime: 'image/png', hash: 'f'.repeat(64) }, { name: 'notes.txt', size: 2048, mime: 'text/plain', hash: 'd'.repeat(64) }] } },
        { id: 'm6', room: 'g1/t1', author: 'nnnnnnnnnnnnnnnn', ts: now - 2000_000, body: { type: 'memo', size: 40000, hash: 'e'.repeat(64), durationMs: 7400, peaks: Array.from({ length: 48 }, (_, i) => 40 + Math.round(120 * Math.abs(Math.sin(i / 3)))) } },
        { id: 'm7', room: 'g1/t1', author: 'rrrrrrrrrrrrrrrr', ts: now - 1500_000, body: { type: 'files', text: 'From last night.', files: [{ name: 'Photo finish.mp4', size: 24_300_000, mime: 'video/mp4', hash: 'c'.repeat(64), thumb: { hash: 'b'.repeat(64), size: 30_000, width: 1920, height: 1080, durationMs: 30_000 } }] } },
        { id: 'm8', room: 'g1/t1', author: 'eeeeeeeeeeeeeeee', ts: now - 900_000, body: { type: 'text', text: '@Sam can you bring the camping stove on Saturday?' } },
        { id: 'm9', room: 'g1/t1', author: me, ts: now - 840_000, replyTo: 'm8', body: { type: 'text', text: 'Already packed.' } },
        { id: 'm10', room: 'g1/t1', author: 'rrrrrrrrrrrrrrrr', ts: now - 300_000, body: { type: 'files', text: 'Every photo from the last trip.', files: [{ name: 'trip-photos.zip', size: 118_000_000, mime: 'application/zip', hash: '9'.repeat(64) }] } },
        { id: 'm11', room: 'g1/t1', author: me, ts: now - 120_000, body: { type: 'files', text: 'The cabin walkthrough, full quality.', files: [{ name: 'cabin-walkthrough.zip', size: 96_000_000, mime: 'application/zip', hash: '8'.repeat(64) }] } },
      ],
    ],
    [
      'g1/t2',
      [
        { id: 'p1', room: 'g1/t2', author: 'rrrrrrrrrrrrrrrr', ts: now - 86_400_000, body: { type: 'text', text: 'Saturday: meet at the trailhead at 9.' } },
        { id: 'p2', room: 'g1/t2', author: 'nnnnnnnnnnnnnnnn', ts: now - 80_000_000, body: { type: 'text', text: 'I can drive two people.' } },
      ],
    ],
    [
      `dm/${me}-eeeeeeeeeeeeeeee`,
      [
        { id: 'd1', room: `dm/${me}-eeeeeeeeeeeeeeee`, author: me, ts: now - 7200_000, body: { type: 'text', text: 'Did the pictures come through?' } },
        { id: 'd2', room: `dm/${me}-eeeeeeeeeeeeeeee`, author: 'eeeeeeeeeeeeeeee', ts: now - 7100_000, body: { type: 'files', text: 'All of them. This one is my favorite.', files: [{ name: 'lake.png', size: 913_000, mime: 'image/png', hash: 'a'.repeat(64) }] } },
        { id: 'd3', room: `dm/${me}-eeeeeeeeeeeeeeee`, author: me, ts: now - 7000_000, body: { type: 'text', text: 'That one goes on the wall.' } },
        { id: 'd4', room: `dm/${me}-eeeeeeeeeeeeeeee`, author: 'eeeeeeeeeeeeeeee', ts: now - 60_000, body: { type: 'call' } },
      ],
    ],
    [
      `dm/${me}-tttttttttttttttt`,
      [
        { id: 'l1', room: `dm/${me}-tttttttttttttttt`, author: 'tttttttttttttttt', ts: now - 90_000_000, body: { type: 'text', text: 'Back on Monday. Leave me a note if anything changes.' } },
        { id: 'l2', room: `dm/${me}-tttttttttttttttt`, author: me, ts: now - 86_400_000, body: { type: 'text', text: 'We moved the hike to Saturday at 9.' } },
      ],
    ],
  ]);
  /** A painted stand-in for a picture a sample message carries, by the file's hash. */
  async function paint(hash: string): Promise<ArrayBuffer> {
    const kind = hash[0];
    const [w, h] = kind === 'f' ? [960, 640] : [1280, 720];
    const canvas = document.createElement('canvas');
    canvas.width = w;
    canvas.height = h;
    const g = canvas.getContext('2d')!;
    const sky = g.createLinearGradient(0, 0, 0, h);
    const hills = (colors: string[], tops: number[]) =>
      colors.forEach((c, i) => {
        g.fillStyle = c;
        g.beginPath();
        g.moveTo(0, h);
        for (let x = 0; x <= w; x += 8) g.lineTo(x, h * tops[i] + Math.sin(x / (90 + i * 60) + i * 2) * h * 0.06 + Math.sin(x / (37 + i * 11)) * h * 0.015);
        g.lineTo(w, h);
        g.fill();
      });
    if (kind === 'f') {
      // A trail map: paper, contour lines, a lake, a dashed trail and its marks.
      g.fillStyle = '#efe6cf';
      g.fillRect(0, 0, w, h);
      g.strokeStyle = '#c9b88f';
      g.lineWidth = 1.5;
      for (let r = 40; r < 420; r += 34) {
        g.beginPath();
        g.ellipse(620, 250, r * 1.3, r * 0.8, 0.4, 0, Math.PI * 2);
        g.stroke();
      }
      g.fillStyle = '#9cc7d8';
      g.beginPath();
      g.ellipse(250, 420, 150, 80, -0.3, 0, Math.PI * 2);
      g.fill();
      g.strokeStyle = '#b5523b';
      g.lineWidth = 5;
      g.setLineDash([16, 10]);
      g.beginPath();
      g.moveTo(90, 580);
      g.bezierCurveTo(260, 560, 380, 300, 520, 330);
      g.bezierCurveTo(660, 360, 640, 200, 800, 130);
      g.stroke();
      g.setLineDash([]);
      g.fillStyle = '#b5523b';
      for (const [x, y] of [[90, 580], [520, 330], [800, 130]]) {
        g.beginPath();
        g.arc(x, y, 11, 0, Math.PI * 2);
        g.fill();
      }
      g.fillStyle = '#5b4a36';
      g.font = '600 26px Segoe UI, sans-serif';
      g.fillText('Trailhead', 112, 596);
      g.fillText('Lookout', 822, 138);
      g.fillText('Mirror Lake', 180, 428);
    } else if (kind === 'a') {
      // A lake at dusk.
      sky.addColorStop(0, '#2b2a55');
      sky.addColorStop(0.55, '#d9778a');
      sky.addColorStop(1, '#f4c58c');
      g.fillStyle = sky;
      g.fillRect(0, 0, w, h);
      g.fillStyle = '#ffe9c2';
      g.beginPath();
      g.arc(w * 0.62, h * 0.5, 54, 0, Math.PI * 2);
      g.fill();
      hills(['#6b4a78', '#46335c', '#2a2140'], [0.5, 0.56, 0.62]);
      const water = g.createLinearGradient(0, h * 0.66, 0, h);
      water.addColorStop(0, '#c98a8f');
      water.addColorStop(1, '#2c2548');
      g.fillStyle = water;
      g.fillRect(0, h * 0.68, w, h);
      g.fillStyle = 'rgba(255, 233, 194, 0.5)';
      for (let i = 0; i < 9; i++) g.fillRect(w * 0.62 - 60 + i * 5, h * 0.7 + i * 22, 120 - i * 10, 5);
    } else {
      // A racing game's finish: road, hills, two cars.
      sky.addColorStop(0, '#1f3b73');
      sky.addColorStop(1, '#8fd0e8');
      g.fillStyle = sky;
      g.fillRect(0, 0, w, h);
      hills(['#3f7f5a', '#2f6247'], [0.48, 0.56]);
      g.fillStyle = '#34363f';
      g.beginPath();
      g.moveTo(w * 0.44, h * 0.58);
      g.lineTo(w * 0.56, h * 0.58);
      g.lineTo(w * 1.05, h);
      g.lineTo(-w * 0.05, h);
      g.fill();
      g.fillStyle = '#f2f2f2';
      for (let i = 0; i < 6; i++) g.fillRect(w * 0.5 - 4 - i * 2, h * (0.6 + i * i * 0.011), 8 + i * 4, 10 + i * 9);
      const car = (x: number, y: number, s: number, c: string) => {
        g.fillStyle = c;
        g.beginPath();
        g.roundRect(x, y, 180 * s, 60 * s, 16 * s);
        g.fill();
        g.beginPath();
        g.roundRect(x + 36 * s, y - 34 * s, 100 * s, 44 * s, 14 * s);
        g.fill();
        g.fillStyle = '#15161a';
        g.beginPath();
        g.arc(x + 40 * s, y + 62 * s, 20 * s, 0, Math.PI * 2);
        g.arc(x + 140 * s, y + 62 * s, 20 * s, 0, Math.PI * 2);
        g.fill();
      };
      car(w * 0.24, h * 0.72, 1.3, '#e0566f');
      car(w * 0.6, h * 0.66, 1, '#f0c24b');
    }
    const blob = await new Promise<Blob | null>((ok) => canvas.toBlob(ok, 'image/png'));
    return blob!.arrayBuffer();
  }
  /** A few seconds of a quiet tone, as a WAV file: what a sample voice memo plays. */
  function tone(seconds: number): ArrayBuffer {
    const rate = 8000;
    const n = Math.round(seconds * rate);
    const out = new DataView(new ArrayBuffer(44 + n));
    const text = (at: number, t: string) => [...t].forEach((c, i) => out.setUint8(at + i, c.charCodeAt(0)));
    text(0, 'RIFF');
    out.setUint32(4, 36 + n, true);
    text(8, 'WAVEfmt ');
    out.setUint32(16, 16, true);
    out.setUint16(20, 1, true);
    out.setUint16(22, 1, true);
    out.setUint32(24, rate, true);
    out.setUint32(28, rate, true);
    out.setUint16(32, 1, true);
    out.setUint16(34, 8, true);
    text(36, 'data');
    out.setUint32(40, n, true);
    for (let i = 0; i < n; i++) out.setUint8(44 + i, 128 + Math.round(6 * Math.sin(i / 6)));
    return out.buffer;
  }
  const progressHandlers: ((hash: string, received: number, size: number, paused: boolean) => void)[] = [];
  const chatHandlers: ((room: string, m: Message, old: boolean) => void)[] = [];
  const waitingHandlers: (() => void)[] = [];
  return {
    chatHandlers,
    waitingHandlers,
    progressHandlers,
    /** Two members download the sample file this user sent, once, at a few megabytes a second. */
    sending(handler: (s: Sending) => void): () => void {
      const hash = '8'.repeat(64);
      const size = 96_000_000;
      const rows = [
        { peer: 'eeeeeeeeeeeeeeee', have: 0.31 * size, rate: 2_300_000 },
        { peer: 'rrrrrrrrrrrrrrrr', have: 0.12 * size, rate: 1_400_000 },
      ];
      const timer = setInterval(() => {
        for (const r of rows) {
          if (r.have >= size) continue;
          r.have = Math.min(size, r.have + r.rate / 4);
          handler({ hash, peer: r.peer, have: Math.round(r.have), size, state: r.have >= size ? 'done' : 'going' });
        }
        if (rows.every((r) => r.have >= size)) clearInterval(timer);
      }, 250);
      return () => clearInterval(timer);
    },
    /** A sample file's bytes: pictures are painted, a memo is a tone; other files are not there. */
    bytes(hash: string): Promise<ArrayBuffer> {
      if ('fab'.includes(hash[0])) return paint(hash);
      if (hash[0] === 'e') return Promise.resolve(tone(7.4));
      return Promise.reject(new Error('No files in the preview.'));
    },
    /** Saving a sample file: it comes at a few megabytes a second, as a real one is shown to. */
    async save(file: Attached): Promise<string> {
      const rate = 3_400_000;
      for (let got = 0; got < file.size; got += rate / 4) {
        progressHandlers.forEach((h) => h(file.hash, got, file.size, false));
        await new Promise((r) => setTimeout(r, 250));
      }
      return `C:\\Users\\you\\Downloads\\${file.name}`;
    },
    /** The invites that still work: a friend code, a friend link and a link into a group. */
    invites(): InviteView[] {
      const t = Date.now();
      return [
        { token: 'sample-code', group: null, groupName: null, createdMs: t - 3_600_000, expiresMs: t + 82_800_000, code: 'K7Q4-MZ2P-8XAB', codeLive: true, uses: 0, maxUses: 1, redeemedBy: [] },
        { token: 'sample-link', group: null, groupName: null, createdMs: t - 2 * 86_400_000, expiresMs: t + 5 * 86_400_000, code: null, uses: 2, maxUses: 0, redeemedBy: ['Ana', 'Ben'] },
        { token: 'sample-group', group: 'g1', groupName: groups[0].name, createdMs: t - 86_400_000, expiresMs: t + 6 * 86_400_000, code: null, uses: 1, maxUses: 0, redeemedBy: ['Mira'] },
      ];
    },
    /** In the preview, what is written to a friend who is offline waits. */
    waiting(room: string): Waiting {
      const friend = state.friends.find((f) => f.room === room);
      if (!friend || friend.state !== 'offline') return { ids: [], who: null };
      return { ids: (rooms.get(room) ?? []).filter((m) => m.author === me).map((m) => m.id), who: friend.name };
    },
    state: () => structuredClone(state),
    messages: (room: string) => structuredClone(rooms.get(room) ?? []),
    send(room: string, m: Outgoing, replyTo: string | null): Message {
      const body: Body = m.type === 'text' ? { type: 'text', text: m.text } : m.type === 'poll' ? { type: 'poll', title: m.title, options: m.options } : m.type === 'vote' ? { type: 'vote', poll: m.poll, choice: m.choice } : m.type === 'files' ? { type: 'files', text: m.text, files: m.files.map((f) => ({ ...f, size: 0, thumb: f.thumb ? { ...f.thumb, size: 0 } : null })) } : { type: 'text', text: '(a file)' };
      const msg: Message = { id: Math.random().toString(16).slice(2, 18), room, author: me, ts: Date.now(), body, replyTo: replyTo ?? undefined };
      rooms.set(room, [...(rooms.get(room) ?? []), msg]);
      setTimeout(() => (chatHandlers.forEach((h) => h(room, msg, false)), waitingHandlers.forEach((h) => h())), 0);
      return msg;
    },
    tally: (poll: string): Tally => (poll === 'm2' ? { counts: [1, 2, 0], voters: [[me], ['eeeeeeeeeeeeeeee', 'rrrrrrrrrrrrrrrr'], []], mine: 0 } : { counts: [], voters: [], mine: null }),
    createGroup(name: string) {
      const id = `g${groups.length + 1}`;
      groups.push({ id, name, unread: 0, channels: [{ id: 't1', name: 'General', kind: 'text', room: `${id}/t1`, unread: 0, size: 0, saved: null }, { id: 'v1', name: 'General', kind: 'voice', room: `${id}/v1`, unread: 0, size: 0, saved: null }], members: [people[0]] });
      return id;
    },
    groupLog(group: string): GroupLogView {
      const g = groups.find((x) => x.id === group);
      const day = 86_400_000;
      const now = Date.now();
      const line = (id: string, ago: number, kind: GroupLogEntry['kind'], text: string, counted = true): GroupLogEntry => ({ id, at: now - ago, kind, text, counted });
      return {
        entries: [
          line('e1', 30 * day, 'create', `You made the group \u201c${g?.name ?? 'Group'}\u201d.`),
          line('e2', 30 * day - 1000, 'channel', 'You added the text channel \u201cGeneral\u201d.'),
          line('e3', 30 * day - 2000, 'channel', 'You added the voice channel \u201cGeneral\u201d.'),
          line('e4', 29 * day, 'add', 'You added Ben.'),
          line('e5', 21 * day, 'add', 'Ben added Zoe.'),
          line('e6', 9 * day, 'add', 'Zoe added Kit.'),
          line('e7', 3 * day, 'remove', 'Ben removed Kit. A new group key was set.'),
          line('e8', 3 * day - 60_000, 'rename', 'Kit renamed the group to \u201cKit was here\u201d.', false),
          line('e9', 2 * 3_600_000, 'leave', 'Zoe left.'),
          line('e10', 2 * 3_600_000 - 5000, 'key', 'You set a new group key.'),
        ],
        key: '4f9a02c7d1e8',
        keyHeld: true,
        members: g?.members.length ?? 2,
      };
    },
    groupIcon(group: string, icon: { kind: 'gradient'; from: string; to: string } | { kind: 'picture'; base64: string } | null) {
      const g = groups.find((x) => x.id === group);
      // No pictures in the preview: one chosen there shows as none.
      if (g) g.icon = icon?.kind === 'gradient' ? icon : null;
    },
    editGroup(group: string, edit: GroupEdit) {
      const g = groups.find((x) => x.id === group);
      if (!g) return;
      if (edit.kind === 'rename') g.name = edit.name;
      if (edit.kind === 'addChannel') {
        const id = Math.random().toString(16).slice(2, 8);
        g.channels.push({ id, name: edit.name, kind: edit.voice ? 'voice' : 'text', room: `${group}/${id}`, unread: 0, size: 0, saved: null });
      }
      if (edit.kind === 'deleteChannel') g.channels = g.channels.filter((c) => c.id !== edit.channel);
      if (edit.kind === 'renameChannel') {
        const c = g.channels.find((x) => x.id === edit.channel);
        if (c) c.name = edit.name;
      }
    },
    presence(change: PresenceChange) {
      if (change.voice !== undefined) state.me.voice = change.voice;
      if (change.muted !== undefined) state.me.muted = change.muted;
      if (change.deafened !== undefined) state.me.deafened = change.deafened;
      if (change.status) state.me.status = change.status;
      if (change.live !== undefined) state.me.live = change.live;
      const p = people[0];
      p.voice = state.me.voice;
      p.muted = state.me.muted;
      p.deafened = state.me.deafened;
    },
  };
})();
