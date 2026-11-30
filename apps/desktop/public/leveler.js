// Evens out one person's voice in a call, on the listener's PC: an automatic gain, 0 to
// 500%, that brings their speech to one loudness and then stays where it is. Written for
// Anchor Watch; it uses no one else's code.
//
// It works on the voice as it arrives and knows nothing of what comes after it (the
// listener's own volume for that person, then a limiter), so turning that volume up or
// down never changes what this settles on.
//
// Every 10 ms of sound is one frame:
// - Its loudness is the mean of its samples squared, in dB below full scale.
// - The noise floor follows the quietest frames: it starts at the first frame heard, drops
//   at once to a quieter frame and creeps up 2 dB a second otherwise, so a room that gets
//   noisier is learned within seconds and the gap between two words brings it back down.
// - A frame is sound when it is well above that floor (12 dB) and not faint (-50 dB).
//   Sound is not yet speech. A hum or a fan that comes and goes (their noise removal
//   lets it through now and then) is sound too, and counted as speech it would pass for
//   a very quiet voice and bring the gain up. Two things tell it apart:
//   - It is steady. The sound of the last second (at least 0.2 s of it, none older than
//     three seconds) that stays within 6 dB of itself is a hum; a voice swings further
//     than that from one syllable to the next.
//   - It is far under their voice. Once their speech loudness is known, sound more than
//     18 dB below it is not their speech. Should they truly have become that much
//     quieter (another microphone, a kept gain that no longer fits), three seconds of
//     such sound that is not steady makes the leveler learn them anew.
// - The person's speech loudness is the mean power of their speech frames: a plain mean
//   over the first three seconds heard, then one that forgets with a three second memory.
// - The gain wanted is what brings that loudness to the target (-23 dB), kept inside
//   5% to 500% and never so high that their background noise comes out above -50 dB.
// - The gain only moves while they are speaking (after 120 ms of it without a break, and
//   once 0.4 s of their speech has been heard), and only when it is more than 1.5 dB from
//   where it should be; it then goes on until it is within a quarter of a dB and stops. It
//   moves 6 dB for each second of speech, and 20 while it is more than 6 dB off, so a new
//   voice is in place within a few seconds. Silence, breaths and noise move nothing.
//
// The page is told the gain four times a second (to show it, and to keep it for the next
// call with this person); `{ on }` switches the evening out off (gain 1) and on, and
// `{ reset }` makes it forget what it learned (the setting was switched off).

const TARGET_DB = -23;
const MOST_DB = 20 * Math.log10(5);
const LEAST_DB = 20 * Math.log10(0.05);
const NOISE_OUT_DB = -50;
const SPEECH_ABOVE_FLOOR_DB = 12;
const FAINT_DB = -50;
const FLOOR_RISE_DB = 0.02;
const SPEECH_FRAMES_FIRST = 12;
const HEARD_FIRST_S = 0.4;
const MEMORY_S = 3;
const STEP_DB = 0.06;
const FAR_DB = 6;
const FAR_STEP_DB = 0.2;
const START_DB = 1.5;
const STOP_DB = 0.25;
const STEADY_FRAMES = 100;
const STEADY_FRAMES_FIRST = 20;
const STEADY_OLDEST = 300;
const STEADY_DB = 6;
const UNDER_VOICE_DB = 18;
const RELEARN_S = 3;

const toDb = (power) => 10 * Math.log10(power + 1e-12);

class Leveler extends AudioWorkletProcessor {
  constructor(options) {
    super();
    const given = (options && options.processorOptions) || {};
    this.frame = Math.round(sampleRate / 100);
    this.on = given.on !== false;
    this.sum = 0;
    this.count = 0;
    this.floorDb = null;
    this.run = 0;
    this.moving = false;
    this.sinceTold = 0;
    this.spoke = false;
    // The loudness of the last frames that were sound, and when each was (in frames).
    this.recent = [];
    this.at = 0;
    this.under = 0;
    // A gain kept from the last call with this person: taken up where it was, as if the
    // speech that led to it had just been heard.
    const kept = typeof given.gain === 'number' && given.gain > 0 ? 20 * Math.log10(given.gain) : null;
    this.gainDb = kept === null ? 0 : Math.min(MOST_DB, Math.max(LEAST_DB, kept));
    this.heard = kept === null ? 0 : MEMORY_S;
    this.power = kept === null ? 0 : Math.pow(10, (TARGET_DB - this.gainDb) / 10);
    this.applied = this.on ? Math.pow(10, this.gainDb / 20) : 1;
    this.port.onmessage = (e) => {
      if (e.data && typeof e.data.on === 'boolean') this.on = e.data.on;
      // Switched off for good (the setting): back to the voice as it comes, with nothing learned.
      if (e.data && e.data.reset) {
        this.gainDb = 0;
        this.heard = 0;
        this.power = 0;
        this.moving = false;
        this.under = 0;
      }
    };
  }

  /** Whether the sound heard lately is a steady one (a hum), with this frame of it added. */
  steady(level) {
    const recent = this.recent;
    recent.push(this.at, level);
    while (recent.length > 2 * STEADY_FRAMES || this.at - recent[0] > STEADY_OLDEST) recent.splice(0, 2);
    let least = Infinity;
    let most = -Infinity;
    for (let i = 1; i < recent.length; i += 2) {
      if (recent[i] < least) least = recent[i];
      if (recent[i] > most) most = recent[i];
    }
    // Too little of it to tell yet: not taken for speech either.
    return recent.length < 2 * STEADY_FRAMES_FIRST || most - least < STEADY_DB;
  }

  /** One frame's worth has been measured: `power` is its mean square. */
  measured(power) {
    const level = toDb(power);
    if (this.floorDb === null || level < this.floorDb) this.floorDb = Math.max(-90, level);
    else this.floorDb = Math.min(-30, this.floorDb + FLOOR_RISE_DB);
    this.at += 1;
    let speech = level > this.floorDb + SPEECH_ABOVE_FLOOR_DB && level > FAINT_DB;
    if (speech) {
      const hum = this.steady(level);
      const known = this.heard >= HEARD_FIRST_S;
      if (known && level < toDb(this.power) - UNDER_VOICE_DB) {
        speech = false;
        // Far under their voice and yet not a hum: after a while of it, they are learned anew.
        if (!hum) this.under += 0.01;
        if (this.under >= RELEARN_S) {
          this.under = 0;
          this.heard = 0;
          this.power = 0;
        }
      } else if (hum) speech = false;
      else this.under = 0;
    }
    this.run = speech ? this.run + 1 : 0;
    if (speech) this.spoke = true;
    // The first frame of a burst is often a click or a breath: speech counts from the second.
    if (this.run >= 2) {
      this.heard += 0.01;
      const share = Math.max(1 - Math.exp(-0.01 / MEMORY_S), 0.01 / Math.min(this.heard, MEMORY_S));
      this.power += share * (power - this.power);
    }
    if (this.run >= SPEECH_FRAMES_FIRST && this.heard >= HEARD_FIRST_S) {
      let want = TARGET_DB - toDb(this.power);
      want = Math.min(want, Math.max(0, NOISE_OUT_DB - this.floorDb));
      want = Math.min(MOST_DB, Math.max(LEAST_DB, want));
      const off = want - this.gainDb;
      if (Math.abs(off) > START_DB) this.moving = true;
      else if (Math.abs(off) < STOP_DB) this.moving = false;
      const step = Math.abs(off) > FAR_DB ? FAR_STEP_DB : STEP_DB;
      if (this.moving) this.gainDb += Math.min(step, Math.max(-step, off));
    }
    this.sinceTold += 1;
    if (this.sinceTold >= 25) {
      this.sinceTold = 0;
      this.port.postMessage({ gain: Math.pow(10, this.gainDb / 20), speaking: this.spoke, settled: !this.moving && this.heard >= HEARD_FIRST_S });
      this.spoke = false;
    }
  }

  process(inputs, outputs) {
    const input = inputs[0];
    const output = outputs[0];
    if (!input || !input.length) return true;
    const length = input[0].length;
    const channels = input.length;
    for (let i = 0; i < length; i++) {
      let s = 0;
      for (let c = 0; c < channels; c++) s += input[c][i];
      s /= channels;
      this.sum += s * s;
      this.count += 1;
      if (this.count >= this.frame) {
        const power = this.sum / this.count;
        this.sum = 0;
        this.count = 0;
        this.measured(power);
      }
    }
    // The gain goes from where it was to where it is over the block: no steps to hear.
    const to = this.on ? Math.pow(10, this.gainDb / 20) : 1;
    const step = (to - this.applied) / length;
    for (let c = 0; c < output.length; c++) {
      const from = input[Math.min(c, channels - 1)];
      const out = output[c];
      let g = this.applied;
      for (let i = 0; i < length; i++) {
        g += step;
        out[i] = from[i] * g;
      }
    }
    this.applied = to;
    return true;
  }
}

registerProcessor('aw-leveler', Leveler);
