<script lang="ts">
  const { columns, rows }: { columns: string[]; rows: string[][] } = $props()
</script>

<div class="table"><table>
  <thead><tr>{#each columns as c}<th>{c}</th>{/each}</tr></thead>
  <tbody>{#each rows as row}<tr>{#each row as text}<td>{text}</td>{/each}</tr>{/each}</tbody>
</table></div>
