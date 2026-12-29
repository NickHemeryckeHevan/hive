<script lang="ts">
  // Another editor for one field: buttons instead of a list to choose from.
  import type { Input } from 'hive-admin/core'

  let { field, value = $bindable() }: { field: Input; value: string } = $props()
</script>

<div class="actions" role="group" aria-label={field.label}>
  {#each field.choices as choice (choice)}
    <button type="button" class={{ main: choice === value }} aria-pressed={choice === value} onclick={() => { value = choice }}>{choice}</button>
  {/each}
</div>
