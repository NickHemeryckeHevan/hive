<script lang="ts">
  import type { State } from '../core'

  const { now }: { now: State } = $props()
</script>

{#if now.notice}
  <div class="notice" role="status">
    <span>{now.notice}</span>
    {#if now.undo}<form method="post" data-do="undo" data-key={now.undo}><button>Undo</button></form>{/if}
  </div>
{/if}
{#if now.problem}<p class="problem" role="alert">{now.problem}</p>{/if}
