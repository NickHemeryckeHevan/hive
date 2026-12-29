<script lang="ts">
  // A screen of the project itself, for the cell `report`. It reads from the same API as the panel.
  import type { Admin, Cell, List } from 'hive-admin/core'

  const { admin }: { admin: Admin; cell: Cell } = $props()
</script>

{#await admin.api.get<List>('models/products/items?sort=stock')}
  <p role="status">Loading…</p>
{:then list}
  <div class="card">
    <p>What runs out first:</p>
    <ol>{#each list.rows as row (row.id)}<li><a href={row.url}>{row.title}</a> ({row.cells[3]?.text} left)</li>{/each}</ol>
  </div>
{/await}
