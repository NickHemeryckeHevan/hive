<script lang="ts">
  import type { Plugin } from '../core'
  import Icon from './Icon.svelte'

  const { plugin, busy, heading }: { plugin: Plugin; busy: boolean; heading: 'h1' | 'h2' } = $props()
</script>

<div class="plugin-head">
  <span class="chip"><Icon name={plugin.icon} /></span>
  <svelte:element this={heading} id="p-{plugin.key}">{plugin.name}</svelte:element>
  <form method="post" data-do="switch" data-key={plugin.key}>
    <button class="switch" role="switch" name="on" value={String(!plugin.on)} aria-checked={plugin.on} aria-labelledby="p-{plugin.key}" disabled={busy}></button>
  </form>
</div>
<p>{plugin.about}</p>
{#if plugin.needs.length}<ul class="needs">{#each plugin.needs as need}<li>{need}</li>{/each}</ul>{/if}
{#if plugin.missing}<p class={['note', plugin.on && 'bad']}>{plugin.missing}</p>{/if}
{#if plugin.warning}<p class="note bad">{plugin.warning}</p>{/if}
