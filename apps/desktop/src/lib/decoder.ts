// Decodes the H.264 stream from Rust with WebCodecs and draws it on a canvas.
//
// Message layout (little-endian), mirrored in src-tauri/src/pipeline/frame.rs:
//   0..4   sequence number (u32), counted per stream
//   4      flags: 1 = keyframe, 2 = repeat of an unchanged screen, 4 = preroll (decode
//          only, do not show), 8 = jump (playback starts afresh here)
//   5      stream: 0 = video, 1.. = audio track (1 = the first track), 255 = a batch:
//          many messages, each after its length (u32); see unbatch()
//   8..16  capture time, ms since the Unix epoch (f64; NaN if unknown)
//   16..24 send time, same clock (f64)
//   24..   H.264 Annex B, or one Opus packet
// This path measured about 10 ms from capture to drawn at 1440p60.

export const HEADER_LEN = 24;
const FLAG_KEYFRAME = 1;
const FLAG_REPEAT = 2;
const FLAG_PREROLL = 4;
const FLAG_JUMP = 8;
const WINDOW = 120; // frames kept for the rolling latency figure

export interface Message {
  seq: number;
  keyframe: boolean;
  repeat: boolean;
  /** Decode only: a picture on the way to a seek's target. */
  preroll: boolean;
  /** Playback starts afresh here (a seek, or back to live). */
  jump: boolean;
  /** 0 = video, 1.. = audio track + 1. */
  stream: number;
  /** ms since the Unix epoch on this machine's clock, or NaN. */
  captured: number;
  data: Uint8Array;
}

export interface DecoderStats {
  /** Frames drawn in the last second. */
  fps: number;
  /** Median ms from capture to drawn over the last couple of seconds, or null. */
  latencyMs: number | null;
  decoded: number;
  /** Pictures decoded without being shown, to reach a seek's target. */
  prerolled: number;
  /** Video messages received from Rust, and how many were keyframes. */
  received: number;
  keyframes: number;
  /**
   * How frames arrive. "binary" is Tauri's fast path; "array" means its slow fallback
   * (usually a content security policy blocking the IPC protocol) and should be fixed.
   */
  transport: 'binary' | 'array' | null;
  codec: string | null;
  error: string | null;
  /** The video's bitrate over the last second, as it arrives (kbit/s). */
  kbps: number;
}

export const now = () => performance.timeOrigin + performance.now();

const STREAM_BATCH = 255;

/** The messages in a batch (Watch sends preroll pictures that way), or the message itself. */
export function unbatch(message: ArrayBuffer | number[]): (ArrayBuffer | number[])[] {
  const buffer = message instanceof ArrayBuffer ? message : new Uint8Array(message).buffer;
  if (buffer.byteLength < HEADER_LEN || new DataView(buffer).getUint8(5) !== STREAM_BATCH) return [message];
  const view = new DataView(buffer);
  const messages: ArrayBuffer[] = [];
  let at = HEADER_LEN;
  while (at + 4 <= buffer.byteLength) {
    const len = view.getUint32(at, true);
    at += 4;
    messages.push(buffer.slice(at, at + len));
    at += len;
  }
  return messages;
}

/** Unpacks one message from Rust. Number arrays come from Tauri's slow fallback path. */
export function parseMessage(message: ArrayBuffer | number[]): Message {
  const buffer = message instanceof ArrayBuffer ? message : new Uint8Array(message).buffer;
  const view = new DataView(buffer);
  const flags = view.getUint8(4);
  return {
    seq: view.getUint32(0, true),
    keyframe: (flags & FLAG_KEYFRAME) !== 0,
    repeat: (flags & FLAG_REPEAT) !== 0,
    preroll: (flags & FLAG_PREROLL) !== 0,
    jump: (flags & FLAG_JUMP) !== 0,
    stream: view.getUint8(5),
    captured: view.getFloat64(8, true),
    data: new Uint8Array(buffer, HEADER_LEN),
  };
}

/** "avc1.PPCCLL" from the SPS in a keyframe, so the decoder matches the encoder. */
export function codecFromSps(data: Uint8Array): string | null {
  for (let i = 0; i + 6 < data.length; i++) {
    if (data[i] === 0 && data[i + 1] === 0 && data[i + 2] === 1 && (data[i + 3] & 0x1f) === 7) {
      const hex = (b: number) => b.toString(16).padStart(2, '0');
      return `avc1.${hex(data[i + 4])}${hex(data[i + 5])}${hex(data[i + 6])}`;
    }
  }
  return null;
}

/** Whether a keyframe starts with HEVC's video parameter set (NAL type 32). */
export function isHevcKeyframe(data: Uint8Array): boolean {
  for (let i = 0; i + 4 < data.length && i < 64; i++) {
    if (data[i] === 0 && data[i + 1] === 0 && data[i + 2] === 1) return ((data[i + 3] >> 1) & 0x3f) === 32;
  }
  return false;
}

export class StreamDecoder {
  #canvas: HTMLCanvasElement;
  #ctx: CanvasRenderingContext2D;
  #decoder: VideoDecoder | null = null;
  #pending = new Map<number, number>();
  #preroll = new Set<number>();
  #prerolled = 0;
  #latencies: number[] = [];
  #drawnAt: number[] = [];
  /** When each picture's bytes arrived, and how many. */
  #arrived: [number, number][] = [];
  #decoded = 0;
  #received = 0;
  #keyframes = 0;
  #transport: DecoderStats['transport'] = null;
  #codec: string | null = null;
  #error: string | null = null;

  /** Draw each picture no larger than the canvas is shown, and not at all while it is not shown. */
  #fit: boolean;

  /**
   * `fit`: for a canvas whose size on the page is set by its styles and that only shows
   * the picture (nothing reads its size or its pixels): the picture is drawn at the size
   * it is shown at.
   */
  constructor(canvas: HTMLCanvasElement, fit = false) {
    this.#canvas = canvas;
    this.#fit = fit;
    // A desynchronized canvas skips the compositor's extra frame of buffering.
    const ctx = canvas.getContext('2d', { alpha: false, desynchronized: true });
    if (!ctx) throw new Error('canvas 2D is not available');
    this.#ctx = ctx;
  }

  /** Takes a raw message from Rust; anything but video is ignored. */
  push(message: ArrayBuffer | number[]): void {
    this.#transport = message instanceof ArrayBuffer ? 'binary' : 'array';
    try {
      this.pushMessage(parseMessage(message));
    } catch (e) {
      this.#error = e instanceof Error ? e.message : String(e);
    }
  }

  pushMessage(m: Message): void {
    if (m.stream !== 0) return;
    this.#received++;
    this.#arrived.push([now(), m.data.length]);
    if (this.#arrived.length > 600) this.#arrived.shift();
    if (m.keyframe) {
      this.#keyframes++;
      // A new SPS (the host changed quality or screen) may need a new configuration.
      const codec = codecFromSps(m.data);
      // HEVC (a Studio recording's) is not something this player decodes.
      if (!codec && isHevcKeyframe(m.data)) this.#error = 'These pictures are HEVC (H.265), which the app cannot show. The recording itself is not affected.';
      // A decoder that met an error is closed for good: the next keyframe gets a new one,
      // so the picture comes back by itself and does not stay on its last frame.
      if (this.#decoder?.state === 'closed') {
        this.#decoder = null;
        this.#pending.clear();
        this.#preroll.clear();
        if (codec ?? this.#codec) {
          this.#error = null;
          this.#configure((codec ?? this.#codec)!);
        }
      } else if (codec && codec !== this.#codec) {
        this.#configure(codec);
      } else if (m.jump && this.#decoder && this.#codec) {
        // Playback jumped: pictures from before it that are still decoding can go.
        this.#decoder.reset();
        this.#pending.clear();
        this.#preroll.clear();
        this.#configure(this.#codec);
      }
    }
    if (!this.#decoder || this.#decoder.state === 'closed') return; // decoding can only start on a keyframe
    const timestamp = m.seq * 1000;
    if (m.preroll) this.#preroll.add(timestamp);
    // Repeats of an unchanged screen carry an old capture time; leave them out.
    if (!m.repeat && Number.isFinite(m.captured)) this.#pending.set(timestamp, m.captured);
    if (this.#pending.size > 240) this.#pending.clear();
    this.#decoder.decode(new EncodedVideoChunk({ type: m.keyframe ? 'key' : 'delta', timestamp, data: m.data }));
  }

  stats(): DecoderStats {
    const cutoff = now() - 1000;
    while (this.#drawnAt.length && this.#drawnAt[0] < cutoff) this.#drawnAt.shift();
    while (this.#arrived.length && this.#arrived[0][0] < cutoff) this.#arrived.shift();
    const kbps = Math.round((this.#arrived.reduce((sum, [, n]) => sum + n, 0) * 8) / 1000);
    const sorted = [...this.#latencies].sort((a, b) => a - b);
    return {
      fps: this.#drawnAt.length,
      latencyMs: sorted.length ? sorted[Math.floor(sorted.length / 2)] : null,
      decoded: this.#decoded,
      prerolled: this.#prerolled,
      received: this.#received,
      keyframes: this.#keyframes,
      transport: this.#transport,
      codec: this.#codec,
      error: this.#error,
      kbps,
    };
  }

  close(): void {
    if (this.#decoder && this.#decoder.state !== 'closed') this.#decoder.close();
    this.#decoder = null;
    this.#pending.clear();
    this.#preroll.clear();
  }

  #configure(codec: string): void {
    this.#codec = codec;
    if (!this.#decoder) {
      this.#decoder = new VideoDecoder({
        output: (frame) => this.#draw(frame),
        error: (e) => {
          this.#error = e.message;
        },
      });
    }
    // No `description`: the stream is Annex B, which WebCodecs takes as-is for H.264.
    this.#decoder.configure({ codec, hardwareAcceleration: 'prefer-hardware', optimizeForLatency: true });
  }

  #draw(frame: VideoFrame): void {
    if (this.#preroll.delete(frame.timestamp)) {
      frame.close();
      this.#prerolled++;
      return;
    }
    const captured = this.#pending.get(frame.timestamp);
    this.#pending.delete(frame.timestamp);
    // Drawn no larger than it is shown: a 1080p picture in a preview a quarter that size
    // is a quarter of the work for the web view, 60 times a second. Not shown at all (the
    // window is minimized, the view is hidden): not drawn.
    const shown = this.#fit ? this.#canvas.clientWidth * devicePixelRatio : frame.displayWidth;
    const scale = Math.min(1, shown / frame.displayWidth);
    const width = Math.max(1, Math.round(frame.displayWidth * scale));
    const height = Math.max(1, Math.round(frame.displayHeight * scale));
    if (shown > 0) {
      if (this.#canvas.width !== width || this.#canvas.height !== height) {
        this.#canvas.width = width;
        this.#canvas.height = height;
      }
      // Draw at once instead of waiting for the next animation frame.
      this.#ctx.drawImage(frame, 0, 0, width, height);
    }
    frame.close();
    const drawn = now();
    this.#decoded++;
    this.#drawnAt.push(drawn);
    if (captured !== undefined) {
      this.#latencies.push(drawn - captured);
      if (this.#latencies.length > WINDOW) this.#latencies.shift();
    }
  }
}
