/**
 * Whether the sound board (the one opened in a call) shows its buttons' names under
 * their pictures; set in Settings › Sound Board, which itself always shows them. Kept on
 * this PC. Without names a button's picture fills it, and it still says its name when
 * the pointer rests on it.
 */
const KEY = 'aw.sounds.names';

function load(): boolean {
  try {
    return localStorage.getItem(KEY) !== '0';
  } catch {
    return true;
  }
}

class SoundNames {
  shown = $state(load());

  set(shown: boolean) {
    this.shown = shown;
    try {
      localStorage.setItem(KEY, shown ? '1' : '0');
    } catch {
      // Not remembered; it still applies now.
    }
  }
}

export const soundNames = new SoundNames();
