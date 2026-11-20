// The intro: one of this user's sound buttons, played by itself whenever they join a
// voice channel (chosen in Settings › Sound Board). Kept on this PC by the button's ID;
// none by default.

const KEY = 'aw.soundIntro';

function read(): string | null {
  try {
    return localStorage.getItem(KEY) || null;
  } catch {
    return null;
  }
}

class SoundIntro {
  id = $state<string | null>(read());

  set(id: string | null) {
    this.id = id;
    try {
      if (id) localStorage.setItem(KEY, id);
      else localStorage.removeItem(KEY);
    } catch {
      // Not kept: it holds until the app closes.
    }
  }
}

export const soundIntro = new SoundIntro();
