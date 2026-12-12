<script lang="ts">
  /** A person's picture (or a colored figure of their own) with the bubble that shows their state. */
  import { avatarUrl, type Person } from '../lib/social';

  /** `silenced`: muted for this user only. Its outline is there all the time, in place of the one that follows their voice. */
  let { person, size = 44, bubble = true, speaking = false, silenced = false }: { person: Pick<Person, 'id' | 'name' | 'state' | 'avatar' | 'voice' | 'live'>; size?: number; bubble?: boolean; speaking?: boolean; silenced?: boolean } = $props();

  let url = $state<string | null>(null);
  $effect(() => {
    let alive = true;
    void avatarUrl(person.id, person.avatar).then((u) => alive && (url = u));
    return () => {
      alive = false;
    };
  });

  const kind = $derived(person.live ? 'live' : person.voice && person.state !== 'offline' ? 'voice' : person.state);
  /**
   * With no picture of their own: a figure on a two-color slope, the colors chosen by
   * the person's ID, so everyone has their own and it is the same on every PC.
   */
  const fallback = $derived.by(() => {
    const hue = ([...person.id].reduce((n, c) => (n * 31 + c.charCodeAt(0)) >>> 0, 7) >>> 0) % 360;
    const light = `hsl(${hue} 40% 92% / 0.9)`;
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
      <defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="hsl(${hue} 55% 62%)"/><stop offset="1" stop-color="hsl(${(hue + 50) % 360} 50% 34%)"/></linearGradient></defs>
      <rect width="100" height="100" fill="url(#g)"/>
      <circle cx="50" cy="40" r="17" fill="${light}"/>
      <path d="M16 100 C 18 70 36 62 50 62 C 64 62 82 70 84 100 Z" fill="${light}"/>
    </svg>`;
    return `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
  });
</script>

<span class="avatar" class:speaking={speaking && !silenced} class:silenced style:--size="{size}px">
  <img src={url ?? fallback} alt="" draggable="false" />
  {#if bubble}
    <span class="bubble {kind}"></span>
  {/if}
</span>

<style>
  .avatar {
    position: relative;
    display: inline-flex;
    flex: none;
    width: var(--size);
    height: var(--size);
    border-radius: 50%;
    border: var(--border-w) solid var(--c-hl-high);
    background: var(--c-overlay);
    align-items: center;
    justify-content: center;
  }
  .avatar.speaking {
    box-shadow: 0 0 0 var(--border-w-2) var(--c-foam);
  }
  .avatar.silenced {
    box-shadow: 0 0 0 var(--border-w-2) var(--c-love);
  }
  img {
    width: 100%;
    height: 100%;
    border-radius: 50%;
    object-fit: cover;
  }
  .bubble {
    position: absolute;
    right: -2px;
    bottom: -2px;
    width: calc(var(--size) * 0.34);
    height: calc(var(--size) * 0.34);
    min-width: 10px;
    min-height: 10px;
    border-radius: 50%;
    border: var(--border-w-2) solid var(--c-base);
    background: var(--st-offline);
  }
  .bubble.online {
    background: var(--st-online);
  }
  .bubble.away {
    background: var(--st-away);
  }
  .bubble.voice {
    background: var(--st-voice);
  }
  .bubble.live {
    background: var(--st-live);
  }
</style>
