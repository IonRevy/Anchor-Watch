// The order of this user's sound buttons, as arranged in Settings; the sound board shows
// them in it too. Kept on this PC. Buttons not arranged yet (new ones) come last, in the
// order they have by themselves.

const KEY = 'aw.soundOrder';

function read(): string[] {
  try {
    const ids = JSON.parse(localStorage.getItem(KEY) ?? '[]');
    return Array.isArray(ids) ? ids.filter((id) => typeof id === 'string') : [];
  } catch {
    return [];
  }
}

class SoundOrder {
  ids = $state<string[]>(read());

  /** `bites` in the arranged order. */
  sort<T extends { id: string }>(bites: T[]): T[] {
    const place = new Map(this.ids.map((id, i) => [id, i]));
    return bites
      .map((bite, i) => ({ bite, at: place.get(bite.id) ?? this.ids.length + i }))
      .sort((a, b) => a.at - b.at)
      .map((x) => x.bite);
  }

  set(ids: string[]) {
    this.ids = ids;
    try {
      localStorage.setItem(KEY, JSON.stringify(ids));
    } catch {
      // Not kept: it holds until the app closes.
    }
  }
}

export const soundOrder = new SoundOrder();
