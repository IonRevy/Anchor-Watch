<script lang="ts" module>
  /** Text cut into what is plain and what is a web address (`http://` or `https://`). A
   *  full stop, comma or bracket that ends the sentence around an address is not part of it. */
  export function linkParts(text: string): { text: string; link: boolean }[] {
    const out: { text: string; link: boolean }[] = [];
    let at = 0;
    for (const found of text.matchAll(/https?:\/\/[^\s<>"'`]+/gi)) {
      let url = found[0];
      // What a sentence puts after an address: its own marks, and a bracket that was opened before it (one more closing than opening).
      for (;;) {
        const last = url[url.length - 1];
        const closes = last === ')' && url.split(')').length > url.split('(').length;
        if (/[.,;:!?]/.test(last) || closes || last === ']' || last === '}') url = url.slice(0, -1);
        else break;
      }
      if (url.length <= 'https://'.length) continue;
      const start = found.index;
      if (start > at) out.push({ text: text.slice(at, start), link: false });
      out.push({ text: url, link: true });
      at = start + url.length;
    }
    if (at < text.length) out.push({ text: text.slice(at), link: false });
    return out;
  }
</script>

<script lang="ts">
  // A message's text, with the web addresses in it as links. A click opens the address in
  // the user's own browser (the back end does, and only an `http` or `https` address);
  // nothing is ever opened inside the app.
  import { invoke, isTauri } from '@tauri-apps/api/core';
  import { app } from '../../lib/app.svelte';

  let { text }: { text: string } = $props();
  const parts = $derived(linkParts(text));

  function open(e: MouseEvent, url: string) {
    e.preventDefault();
    if (!isTauri()) return void window.open(url, '_blank', 'noopener');
    invoke('open_chat_link', { url }).catch((err) => app.fail(String(err)));
  }
</script>

{#each parts as part, i (i)}{#if part.link}<a href={part.text} rel="noreferrer noopener" onclick={(e) => open(e, part.text)}>{part.text}</a>{:else}{part.text}{/if}{/each}

<style>
  a {
    color: var(--c-foam);
    text-decoration: underline;
    text-underline-offset: 2px;
    overflow-wrap: anywhere;
  }
  a:hover {
    color: var(--c-text);
  }
</style>
