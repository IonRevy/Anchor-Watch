<script lang="ts">
  /**
   * A group's icon: the picture it was given, or its two colors with its initials over
   * them, or (given neither) its initials alone. It fills whatever holds it.
   */
  import { groupIconUrl, type GroupIconView } from '../lib/social';

  let { group }: { group: { id: string; name: string; icon?: GroupIconView | null } } = $props();

  const icon = $derived(group.icon ?? null);
  let url = $state<string | null>(null);
  $effect(() => {
    let alive = true;
    // A picture not here yet (it is on its way from another member) shows as initials.
    const hash = icon?.kind === 'picture' && icon.here ? icon.hash : null;
    url = null;
    if (hash) void groupIconUrl(group.id, hash).then((u) => alive && (url = u));
    return () => {
      alive = false;
    };
  });

  const initials = $derived.by(() => {
    const words = group.name.trim().split(/\s+/).filter(Boolean);
    return (words.length > 1 ? words[0][0] + words[1][0] : group.name.slice(0, 2)).toUpperCase();
  });
</script>

{#if url}
  <img class="icon" src={url} alt="" draggable="false" />
{:else if icon?.kind === 'gradient'}
  <span class="icon colors" style:background="linear-gradient(135deg, {icon.from}, {icon.to})">{initials}</span>
{:else}
  <span class="icon">{initials}</span>
{/if}

<style>
  .icon {
    display: flex;
    align-items: center;
    justify-content: center;
    width: 100%;
    height: 100%;
    border-radius: inherit;
    object-fit: cover;
  }
  /* Over two colors the initials are always light, with a little shade to stand out. */
  .colors {
    color: var(--on-picture);
    text-shadow: 0 1px 3px var(--scrim);
  }
</style>
