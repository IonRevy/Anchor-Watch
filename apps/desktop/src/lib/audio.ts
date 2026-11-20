// Plays the host's Opus tracks: WebCodecs AudioDecoder per track, each decoded packet
// scheduled as a short AudioBuffer a few ms ahead, through one GainNode per track.
//
// Volume and mute are a monitor mix only: they change what this viewer hears, never the
// stream or (later) the rewind cache and clips.

import { parseMessage, type Message } from './decoder';

// A small adaptive jitter buffer. Packets are scheduled `target` seconds ahead of the
// audio clock: 20 ms to start, which covers a wired LAN. A dropout raises the target by
// 10 ms (up to 80 ms, for Wi-Fi); ten quiet seconds lower it by 5 ms. When the schedule
// stays ahead of the target for a second (a burst arrived at once), one packet is
// skipped to pull the delay back down.
const START_LEAD_S = 0.02;
const MIN_TARGET_S = 0.02;
const MAX_TARGET_S = 0.08;
/** Below this the next packet would play late: start again at the target. */
const MIN_LEAD_S = 0.003;
/** Above this something went badly wrong (a long stall): drop the backlog at once. */
const MAX_LEAD_S = 0.25;
/** How far over the target the schedule may sit for a second before a packet is skipped. */
const EXCESS_S = 0.012;

class Track {
  ctx: AudioContext;
  decoder: AudioDecoder | null = null;
  gain: GainNode;
  nextTime = 0;
  target = START_LEAD_S;
  lastUnderrun = 0;
  windowStart = 0;
  windowMinLead = Infinity;
  volume = 1;
  muted = false;

  constructor(ctx: AudioContext, destination: AudioNode) {
    this.ctx = ctx;
    this.gain = ctx.createGain();
    this.gain.connect(destination);
    try {
      this.decoder = new AudioDecoder({
        output: (data) => this.play(data),
        error: (e) => console.warn('audio track:', e.message),
      });
      this.decoder.configure({ codec: 'opus', sampleRate: 48000, numberOfChannels: 2 });
    } catch (e) {
      console.warn('audio track:', e);
      this.decoder = null;
    }
  }

  push(m: Message): void {
    // Playback jumped (a seek, or back to live): the silence before this packet was not
    // a dropout, so timing starts afresh.
    if (m.jump) this.nextTime = 0;
    if (!this.decoder || this.decoder.state !== 'configured') return;
    // 20 ms per packet.
    this.decoder.decode(new EncodedAudioChunk({ type: 'key', timestamp: m.seq * 20_000, data: m.data }));
  }

  applyGain(): void {
    // Squared so the slider feels even across its range. A short ramp avoids clicks.
    const target = this.muted ? 0 : this.volume * this.volume;
    this.gain.gain.setTargetAtTime(target, this.ctx.currentTime, 0.015);
  }

  private play(data: AudioData): void {
    const frames = data.numberOfFrames;
    const channels = data.numberOfChannels;
    const buffer = this.ctx.createBuffer(channels, frames, data.sampleRate);
    for (let ch = 0; ch < channels; ch++) {
      const plane = new Float32Array(frames);
      data.copyTo(plane, { planeIndex: ch, format: 'f32-planar' });
      buffer.copyToChannel(plane, ch);
    }
    data.close();

    const clock = this.ctx.currentTime;
    if (this.nextTime < clock + MIN_LEAD_S) {
      if (this.nextTime > 0) {
        this.target = Math.min(MAX_TARGET_S, this.target + 0.01);
        this.lastUnderrun = clock;
      }
      this.nextTime = clock + this.target;
    } else if (this.nextTime > clock + MAX_LEAD_S) {
      this.nextTime = clock + this.target;
    } else if (clock - this.lastUnderrun > 10 && this.target > MIN_TARGET_S) {
      this.target = Math.max(MIN_TARGET_S, this.target - 0.005);
      this.lastUnderrun = clock;
    }

    // Ahead of the target for a whole second: skip this packet. The next one takes its
    // slot, so the delay drops by one packet.
    const lead = this.nextTime - clock;
    this.windowMinLead = Math.min(this.windowMinLead, lead);
    if (clock - this.windowStart >= 1) {
      const tooFarAhead = this.windowMinLead > this.target + EXCESS_S;
      this.windowStart = clock;
      this.windowMinLead = Infinity;
      if (tooFarAhead && this.ctx.state === 'running') return;
    }

    const source = this.ctx.createBufferSource();
    source.buffer = buffer;
    source.connect(this.gain);
    source.start(this.nextTime);
    this.nextTime += buffer.duration;
  }

  close(): void {
    if (this.decoder && this.decoder.state !== 'closed') this.decoder.close();
    this.gain.disconnect();
  }
}

export class StreamAudio {
  #ctx: AudioContext;
  #master: GainNode;
  #tracks: Track[];
  #playing = true;

  /** Create it from a click or key press, so the browser lets it play. */
  constructor(trackCount: number) {
    this.#ctx = new AudioContext({ latencyHint: 'interactive', sampleRate: 48000 });
    this.#master = this.#ctx.createGain();
    this.#master.connect(this.#ctx.destination);
    this.#tracks = Array.from({ length: trackCount }, () => new Track(this.#ctx, this.#master));
    void this.#ctx.resume().catch(() => {});
  }

  /**
   * Fades out when the rewind cache is paused and back in when it plays. Playback timing
   * starts afresh then, so the gap is not counted as a dropout.
   */
  setPlaying(playing: boolean): void {
    if (playing === this.#playing) return;
    this.#playing = playing;
    const now = this.#ctx.currentTime;
    this.#master.gain.cancelScheduledValues(now);
    this.#master.gain.setTargetAtTime(playing ? 1 : 0, now, playing ? 0.05 : 0.02);
    if (playing) for (const t of this.#tracks) t.nextTime = 0;
  }

  /** 'running' once sound can play; 'suspended' until the page is allowed to play it. */
  get state(): AudioContextState {
    return this.#ctx.state;
  }

  async resume(): Promise<void> {
    await this.#ctx.resume();
  }

  /** Takes a raw message from Rust; video is ignored. */
  push(message: ArrayBuffer | number[]): void {
    const m = parseMessage(message);
    if (m.stream === 0) return;
    this.#tracks[m.stream - 1]?.push(m);
  }

  setVolume(track: number, volume: number): void {
    const t = this.#tracks[track];
    if (!t) return;
    t.volume = Math.min(1, Math.max(0, volume));
    t.applyGain();
  }

  setMuted(track: number, muted: boolean): void {
    const t = this.#tracks[track];
    if (!t) return;
    t.muted = muted;
    t.applyGain();
  }

  close(): void {
    for (const t of this.#tracks) t.close();
    void this.#ctx.close().catch(() => {});
  }
}
