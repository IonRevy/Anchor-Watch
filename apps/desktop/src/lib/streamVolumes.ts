// How loud each person's streams are here: one volume for a streamer, whichever of their
// channels is watched, kept on this PC and taken up again the next time one is tuned in.

const KEY = 'aw.streamVolumes';

export interface StreamVolume {
  /** 0 to 1. */
  volume: number;
  muted: boolean;
}

function all(): Record<string, StreamVolume> {
  try {
    const kept = JSON.parse(localStorage.getItem(KEY) ?? '{}');
    return kept && typeof kept === 'object' ? kept : {};
  } catch {
    return {};
  }
}

/** The volume kept for `streamer`'s streams: full, with sound, when none is. */
export function streamVolume(streamer: string): StreamVolume {
  const v = all()[streamer];
  if (!v || typeof v.volume !== 'number' || !(v.volume >= 0 && v.volume <= 1)) return { volume: 1, muted: false };
  return { volume: v.volume, muted: !!v.muted };
}

/** Keeps the volume `streamer`'s streams were set to. */
export function keepStreamVolume(streamer: string, volume: number, muted: boolean) {
  const kept = all();
  kept[streamer] = { volume, muted };
  try {
    localStorage.setItem(KEY, JSON.stringify(kept));
  } catch {
    /* kept for this run only */
  }
}
