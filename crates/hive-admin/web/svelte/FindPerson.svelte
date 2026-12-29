<script lang="ts">
  // What plugins keep about someone.
  import { untrack } from 'svelte'
  import type { Person } from '../core'

  const { person, busy }: { person: Person | null; busy: boolean } = $props()
  const start = untrack(() => person?.email ?? '')
</script>

<p>See, download or erase what plugins keep about someone. Your own lists are not part of this.</p>
<form method="post" data-do="find" class="tools"><div class="search">
  <input type="email" name="email" value={start} aria-label="Email address" placeholder="Email address" required>
  <button disabled={busy}>Find</button>
</div></form>
{#if person}
  {#if person.failed.length}<p class="problem" role="alert">No answer from: {person.failed.join(', ')}. There can be more than is shown here.</p>{/if}
  {#each person.found as one}
    <div class="card">
      <h2>{one.plugin}: {one.what}</h2>
      <dl class="facts">{#each one.lines as [name, value]}<dt>{name}</dt><dd>{value}</dd>{/each}</dl>
    </div>
  {:else}
    <p class="empty">Nothing found. Asked: {person.asked.join(', ')}.</p>
  {/each}
  {#if person.export_url}
    <form method="post" data-do="erase" class="card">
      <input type="hidden" name="email" value={person.email}>
      <label class="check"><input type="checkbox" required> Erase all of this. It can't be undone.</label>
      <div class="actions"><button class="danger" disabled={busy}>Erase</button> <a class="button" href={person.export_url} download="person.json">Download</a></div>
    </form>
  {/if}
{/if}
