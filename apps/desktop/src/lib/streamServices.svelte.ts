// The streaming services the user signs in to (services.rs): who is signed in where,
// signing in and out, the chat and events the back end reads, sending chat, and emote
// pictures. The page itself never talks to a service: it has no leave to reach the
// internet at all. In a plain browser (`npm run dev`) there are sample accounts and
// made-up chat, so the layout can be checked.
import { invoke, isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

export type ServiceId = 'twitch' | 'youtube' | 'kick';
export const SERVICES: ServiceId[] = ['twitch', 'youtube', 'kick'];
export const SERVICE_NAME: Record<ServiceId, string> = { twitch: 'Twitch', youtube: 'YouTube', kick: 'Kick' };

export interface Who {
  id: string;
  name: string;
  /** The channel's name in addresses, where the service has one. */
  handle: string;
}

export interface ServiceStatus {
  service: ServiceId;
  /** Whether this build can sign in to the service at all. */
  registered: boolean;
  who: Who | null;
  /** `waiting`: signed in and fine, with nothing to read yet (YouTube with no broadcast on). */
  state: 'off' | 'connecting' | 'connected' | 'waiting' | 'failed';
  /** Why it failed, or what it is waiting for. */
  note: string;
  /** Chat messages the app may still send today, where the service has a daily limit. */
  sendsLeft: number | null;
}

/** A picture on a service's own picture server; `streamImage` fetches it. */
export interface Image {
  url: string;
  animated: boolean;
}

export interface Roles {
  broadcaster: boolean;
  moderator: boolean;
  vip: boolean;
  subscriber: boolean;
}

export interface Author {
  id: string;
  name: string;
  /** `#rrggbb`, when the person chose a color. */
  color: string | null;
  roles: Roles;
  badges: Image[];
}

export type Fragment = { kind: 'text'; text: string } | { kind: 'emote'; name: string; image: Image };

export type StreamEventBody =
  | { kind: 'chat'; id: string; author: Author; fragments: Fragment[]; text: string }
  | { kind: 'sub'; author: Author; tier: string; months: number; gifted_by: string | null; text: string }
  | { kind: 'gift-subs'; author: Author; count: number; tier: string }
  /** `micros`: millionths of `unit` (`BITS`, `KICKS`, or a currency). Units are never added together. */
  | { kind: 'money'; author: Author; unit: string; micros: number; text: string }
  | { kind: 'follow'; author: Author }
  | { kind: 'raid'; from: string; viewers: number };

export interface StreamEvent {
  service: ServiceId;
  /** The app sent this itself. */
  own: boolean;
  /** Milliseconds since 1970. */
  time: number;
  event: StreamEventBody;
}

/** The stream's running totals, for goals. Money is kept by its unit and never added across units. */
export interface Totals {
  /** Subscribers (members) each service's channel has now, by service. */
  subscribers: Record<string, number>;
  /** Since the last reset. */
  new_subscribers: number;
  follows: number;
  /** Millionths, by unit (`BITS`, `KICKS`, a currency). */
  money: Record<string, number>;
}

/** A sign-in under way: the code to type on the service's page (Twitch), and the page. */
export interface SignIn {
  code: string | null;
  page: string;
}

/** An amount of money as people write it: `250 bits`, `5.00 EUR`. */
export function amount(unit: string, micros: number): string {
  const n = micros / 1e6;
  if (unit === 'BITS') return `${Math.round(n).toLocaleString()} ${Math.round(n) === 1 ? 'bit' : 'bits'}`;
  if (unit === 'KICKS') return `${Math.round(n).toLocaleString()} Kicks`;
  return `${n.toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 })} ${unit}`;
}

type Listener = (e: StreamEvent) => void;

class Services {
  statuses = $state<ServiceStatus[]>([]);
  /** The sign-ins under way. */
  signing = $state<Partial<Record<ServiceId, SignIn>>>({});
  totals = $state<Totals>({ subscribers: {}, new_subscribers: 0, follows: 0, money: {} });
  /** Why each service's last sign-in did not work. */
  problems = $state<Partial<Record<ServiceId, string>>>({});
  #listeners = new Set<Listener>();
  #wired = false;
  #pictures = new Map<string, Promise<string>>();
  #sample: ReturnType<typeof setTimeout> | undefined;

  of(service: ServiceId): ServiceStatus | undefined {
    return this.statuses.find((s) => s.service === service);
  }

  /** The services someone is signed in to, in display order. */
  get signedIn(): ServiceId[] {
    return SERVICES.filter((s) => this.of(s)?.who);
  }

  /** Reads who is signed in where, and starts listening for changes (once). */
  async load(): Promise<void> {
    if (!isTauri()) {
      if (!this.statuses.length) {
        this.statuses = structuredClone(SAMPLE_STATUS);
        this.totals = { subscribers: { twitch: 34 }, new_subscribers: 6, follows: 12, money: { BITS: 2750e6, EUR: 12.5e6 } };
      }
      return;
    }
    if (!this.#wired) {
      this.#wired = true;
      void listen<ServiceStatus>('stream-status', (e) => this.#status(e.payload));
      void listen<StreamEvent>('stream-event', (e) => this.#emit(e.payload));
      void listen<Totals>('stream-totals', (e) => (this.totals = e.payload));
      void listen<{ service: ServiceId; error: string | null }>('service-signin', (e) => {
        const { service, error } = e.payload;
        delete this.signing[service];
        if (error) this.problems[service] = error;
        else delete this.problems[service];
        void this.refresh();
      });
    }
    await this.refresh();
  }

  async refresh(): Promise<void> {
    if (!isTauri()) return;
    [this.statuses, this.totals] = await Promise.all([invoke<ServiceStatus[]>('services_status'), invoke<Totals>('stream_totals')]);
  }

  /** Starts the counts since the last reset over: new subscribers, follows and money. */
  async resetTotals(): Promise<void> {
    if (isTauri()) this.totals = await invoke<Totals>('reset_stream_totals');
    else this.totals = { ...this.totals, new_subscribers: 0, follows: 0, money: {} };
  }

  #status(status: ServiceStatus) {
    const at = this.statuses.findIndex((s) => s.service === status.service);
    if (at < 0) this.statuses = [...this.statuses, status];
    else this.statuses[at] = status;
  }

  #emit(event: StreamEvent) {
    for (const fn of this.#listeners) fn(event);
  }

  /** Calls `fn` with every chat message and event from now on. Returns how to stop. */
  onEvent(fn: Listener): () => void {
    this.#listeners.add(fn);
    return () => this.#listeners.delete(fn);
  }

  /** Opens the service's sign-in page in the browser; `signing` holds the code to show meanwhile. */
  async signIn(service: ServiceId): Promise<void> {
    delete this.problems[service];
    if (!isTauri()) {
      this.signing[service] = { code: service === 'twitch' ? 'ABCD-EFGH' : null, page: 'https://example.com' };
      return;
    }
    try {
      this.signing[service] = await invoke<SignIn>('service_sign_in', { service });
    } catch (e) {
      delete this.signing[service];
      this.problems[service] = e instanceof Error ? e.message : String(e);
    }
  }

  /** Opens the sign-in page again. */
  async openPage(service: ServiceId): Promise<void> {
    const page = this.signing[service]?.page;
    if (page && isTauri()) await invoke('service_open_page', { service, page });
  }

  async cancel(service: ServiceId): Promise<void> {
    delete this.signing[service];
    if (isTauri()) await invoke('service_cancel_sign_in', { service });
  }

  async signOut(service: ServiceId): Promise<void> {
    if (!isTauri()) {
      const s = this.of(service);
      if (s) Object.assign(s, { who: null, state: 'off', note: '' });
      return;
    }
    await invoke('service_sign_out', { service });
    await this.refresh();
  }

  /**
   * How many are watching the stream on `service` now; null while not signed in, not live
   * there, or not told. The back end asks the service itself only every so often.
   */
  async viewers(service: ServiceId): Promise<number | null> {
    if (!isTauri()) return Math.round(SAMPLE_VIEWERS[service] * (0.9 + Math.random() * 0.2));
    return invoke<number | null>('stream_viewers', { service });
  }

  /** Starts reading chat and events (the Studio opened). */
  async start(): Promise<void> {
    await this.load();
    if (isTauri()) return invoke('services_start');
    if (!this.#sample) this.#sampleNext(500);
  }

  /** Stops reading (the Studio closed); the back end keeps on while a stream is sent. */
  async stop(): Promise<void> {
    if (isTauri()) return invoke('services_stop');
    clearTimeout(this.#sample);
    this.#sample = undefined;
  }

  /** Sends a chat message as the signed-in account. It comes back as an event marked `own`. */
  async send(service: ServiceId, text: string): Promise<void> {
    if (isTauri()) return invoke('send_stream_chat', { service, text });
    const who = this.of(service)?.who;
    this.#emit({ service, own: true, time: Date.now(), event: { kind: 'chat', id: crypto.randomUUID(), author: person(who?.name ?? 'You', null, { broadcaster: true }), fragments: [{ kind: 'text', text }], text } });
  }

  /** An emote or badge picture as a `data:` address. Each is fetched once. */
  image(url: string): Promise<string> {
    let got = this.#pictures.get(url);
    if (!got) {
      got = isTauri() ? invoke<string>('stream_image', { url }) : Promise.resolve(SAMPLE_PICTURE);
      // One that failed may work later (the network came back): it is not kept.
      got.catch(() => this.#pictures.delete(url));
      this.#pictures.set(url, got);
    }
    return got;
  }

  /** Kick's chat room number, typed in when Kick will not give it; null to look it up again. */
  async setKickRoom(room: number | null): Promise<void> {
    if (isTauri()) await invoke('set_kick_room', { room });
  }

  async kickRoom(): Promise<number | null> {
    return isTauri() ? invoke<number | null>('kick_room') : null;
  }

  #sampleNext(after: number) {
    this.#sample = setTimeout(() => {
      this.#emit(sampleEvent());
      this.#sampleNext(1000 + Math.random() * 2000);
    }, after);
  }
}

export const services = new Services();

// ---- the plain browser's sample data ----------------------------------------------------

const SAMPLE_VIEWERS: Record<ServiceId, number> = { twitch: 240, youtube: 30, kick: 12 };

const SAMPLE_STATUS: ServiceStatus[] = [
  { service: 'twitch', registered: true, who: { id: '1', name: 'SampleStreamer', handle: 'samplestreamer' }, state: 'connected', note: '', sendsLeft: null },
  { service: 'youtube', registered: true, who: { id: '2', name: 'Sample Channel', handle: '@sample' }, state: 'waiting', note: 'Chat starts when your broadcast does.', sendsLeft: 30 },
  { service: 'kick', registered: true, who: null, state: 'off', note: '', sendsLeft: null },
];

/** A small gray square, standing in for every emote. */
const SAMPLE_PICTURE =
  'data:image/svg+xml;base64,' + btoa('<svg xmlns="http://www.w3.org/2000/svg" width="28" height="28"><rect width="28" height="28" rx="6" fill="#908caa"/></svg>');

const SAMPLE_PEOPLE: { name: string; color: string | null }[] = [
  { name: 'pixelpirate', color: '#ff7f50' },
  { name: 'NightOwl_42', color: '#1e90ff' },
  { name: 'cozy_gamer', color: null },
  { name: 'Marisol', color: '#9acd32' },
  { name: 'tinkerbot', color: '#daa520' },
  { name: 'LongNameForTestingTheWrapping_xx', color: '#ff69b4' },
];
const SAMPLE_TEXT = [
  'hi!',
  'GG that was clean',
  'what settings are you running?',
  '!hype',
  'first time catching the stream live, love it',
  'can you do the thing from yesterday again?',
  'this is a much longer message so the layout can be checked when a line has to wrap onto two or three lines in the panel',
  'o7',
  'how long have you been streaming today?',
];

function person(name: string, color: string | null, roles: Partial<Roles> = {}): Author {
  return { id: name, name, color, roles: { broadcaster: false, moderator: false, vip: false, subscriber: false, ...roles }, badges: [] };
}

function sampleEvent(): StreamEvent {
  const pick = <T>(list: T[]) => list[Math.floor(Math.random() * list.length)];
  const service = pick(SERVICES);
  const who = pick(SAMPLE_PEOPLE);
  // YouTube has no name colors.
  const author = person(who.name, service === 'youtube' ? null : who.color, { subscriber: Math.random() < 0.3 });
  const roll = Math.random();
  let event: StreamEventBody;
  if (roll < 0.06) event = { kind: 'sub', author, tier: '1000', months: 1 + Math.floor(Math.random() * 20), gifted_by: null, text: '' };
  else if (roll < 0.1) event = { kind: 'money', author, unit: service === 'twitch' ? 'BITS' : service === 'kick' ? 'KICKS' : 'USD', micros: (service === 'youtube' ? 5 : 100) * 1e6, text: 'great stream' };
  else if (roll < 0.13) event = { kind: 'follow', author };
  else if (roll < 0.3) event = { kind: 'chat', id: crypto.randomUUID(), author, fragments: [{ kind: 'text', text: 'nice ' }, { kind: 'emote', name: 'KEKW', image: { url: 'https://files.kick.com/emotes/37226/fullsize', animated: false } }], text: 'nice KEKW' };
  else {
    const text = pick(SAMPLE_TEXT);
    event = { kind: 'chat', id: crypto.randomUUID(), author, fragments: [{ kind: 'text', text }], text };
  }
  return { service, own: false, time: Date.now(), event };
}
