<script lang="ts">
  import { untrack } from 'svelte'
  import { countOf, tickAll } from '../core'
  import type { List } from '../core'

  const { list }: { list: List } = $props()
  const model = $derived(list.model)
  const search = untrack(() => list.search ?? '')
</script>

<div class="head">
  <h1>{model.plural}</h1>
  {#if !model.readonly}<a class="button main" href="{list.list_url}add">Add {model.name.toLowerCase()}</a>{/if}
</div>
<div class="tools">
  <form class="search" role="search" action={list.list_url}>
    {#each list.hidden as [name, value]}<input type="hidden" {name} {value}>{/each}
    <input type="search" name="q" value={search} aria-label="Search" placeholder="Search">
    <button>Search</button>
  </form>
  {#each list.filters as filter (filter.label)}
    <div class="filter"><span>{filter.label}</span>
      {#each filter.links as link (link.label)}<a href={link.url} aria-current={link.active || undefined}>{link.label}</a>{/each}
    </div>
  {/each}
</div>
{#if list.rows.length}
  <form action="{list.list_url}delete">
    <div class="table"><table>
      <thead><tr>
        {#if !model.readonly}<th class="tick"><input type="checkbox" aria-label="Select all" onchange={tickAll}></th>{/if}
        {#each list.columns as c (c.url)}
          <th class={{ number: c.number }} aria-sort={c.sorted ?? undefined}>
            <a href={c.url}>{c.label}{c.sorted ? (c.sorted === 'ascending' ? ' ↑' : ' ↓') : ''}</a>
          </th>
        {/each}
      </tr></thead>
      <tbody>
        {#each list.rows as row (row.id)}
          <tr>
            {#if !model.readonly}<td class="tick"><input type="checkbox" name="id" value={row.id} aria-label="Select {row.title}"></td>{/if}
            {#each row.cells as cell}
              <td class={{ number: cell.number }}>
                {#if cell.link}<a class="strong" href={row.url}>{cell.text || '(empty)'}</a>
                {:else if cell.bool}<span class={cell.yes ? 'yes' : 'no'}>{cell.text}</span>
                {:else}{cell.text}{/if}
              </td>
            {/each}
          </tr>
        {/each}
      </tbody>
    </table></div>
    <div class="foot">
      {#if !model.readonly}<button>Delete selected</button>{/if}
      <span class="count">{countOf(list)}</span>
      {#if list.pages > 1}
        <span class="pages">
          {#if list.previous}<a href={list.previous}>Previous</a>{/if}
          Page {list.page} of {list.pages}
          {#if list.next}<a href={list.next}>Next</a>{/if}
        </span>
      {/if}
    </div>
  </form>
{:else if list.total}
  <p class="empty">This page is empty. <a href={list.list_url}>Back to the first page</a></p>
{:else if list.narrowed}
  <p class="empty">Nothing found. <a href={list.list_url}>Show all {model.plural.toLowerCase()}</a></p>
{:else}
  <p class="empty">No {model.plural.toLowerCase()} yet.</p>
{/if}
