// Who plays a sound board button right now, and the pictures buttons carry.
//
// A button whose icon is a sticker carries that sticker's 64 px picture inside its sound
// file, as a song carries its cover, so friends get it with the sound. While a button
// plays, its icon stands in for its owner's profile picture in the voice channel's list.
import { invoke, isTauri } from '@tauri-apps/api/core';
import { SvelteMap } from 'svelte/reactivity';
import { iconSticker, stickers } from './stickers.svelte';

/** What stands in for a profile picture while a button plays: its picture, else its emoji. */
export interface Sounding {
  icon: string;
  url: string | null;
}

interface Playing {
  icon: string;
  /** Read where it is drawn: the picture may still be on its way. */
  picture: () => string | null;
  n: number;
}

class SoundingState {
  /** This user's node ID, for the buttons they play themselves. */
  me = '';
  /** By node ID: the button of theirs that plays now. */
  readonly now = new SvelteMap<string, Playing>();
  /** Pictures by key: an object URL, or null when the button has none. */
  readonly #pictures = new SvelteMap<string, string | null>();
  readonly #asked = new Set<string>();
  #count = 0;

  /** `who` started a button with this icon. Call what it returns when the sound ends. */
  started(who: string, icon: string, picture: () => string | null): () => void {
    if (!who) return () => {};
    const n = ++this.#count;
    this.now.set(who, { icon, picture, n });
    return () => {
      if (this.now.get(who)?.n === n) this.now.delete(who);
    };
  }

  /** What stands in for `who`'s profile picture now, or null while they play nothing. */
  face(who: string): Sounding | null {
    const playing = this.now.get(who);
    if (!playing) return null;
    const url = playing.picture();
    // A sticker icon whose picture has not come (yet): the speaker.
    return { icon: iconSticker(playing.icon) === null && playing.icon ? playing.icon : '🔊', url };
  }

  /** The picture one of this user's buttons carries; null for an emoji icon, or until it is read. */
  own(bite: { id: string; icon: string; version: number }): string | null {
    const sticker = iconSticker(bite.icon);
    if (sticker === null) return null;
    // The browser preview has no files: the sticker itself stands in.
    if (!isTauri()) return stickers.url(sticker, true) || null;
    return this.#picture(`own/${bite.id}/${bite.version}`, () => invoke('sound_bite_icon', { id: bite.id }));
  }

  /** The picture a friend's button carries (it comes with their sound file). */
  friend(node: string, card: { id: string; age: number; icon: string; durationMs: number; mark: number }): string | null {
    const sticker = iconSticker(card.icon);
    if (sticker === null) return null;
    if (!isTauri()) return stickers.url(sticker, true) || null;
    return this.#picture(`friend/${node}/${card.id}/${card.age}/${card.durationMs}/${card.icon}/${card.mark}`, () =>
      invoke('friend_bite_icon', { member: node, id: card.id, age: card.age, durationMs: card.durationMs, icon: card.icon, mark: card.mark }),
    );
  }

  #picture(key: string, read: () => Promise<ArrayBuffer | number[]>): string | null {
    const known = this.#pictures.get(key);
    if (known !== undefined) return known;
    if (!this.#asked.has(key)) {
      this.#asked.add(key);
      // Not while the page is being drawn: state may not change then.
      queueMicrotask(() => {
        read()
          .then((bytes) => {
            const blob = new Blob([bytes instanceof ArrayBuffer ? bytes : new Uint8Array(bytes)], { type: 'image/webp' });
            this.#pictures.set(key, URL.createObjectURL(blob));
          })
          .catch(() => {
            this.#pictures.set(key, null);
            // A friend who was away may be back later: asked again in a while.
            setTimeout(() => {
              this.#asked.delete(key);
              this.#pictures.delete(key);
            }, 60_000);
          });
      });
    }
    return null;
  }
}

export const sounding = new SoundingState();
