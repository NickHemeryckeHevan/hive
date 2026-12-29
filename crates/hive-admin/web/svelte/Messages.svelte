<script lang="ts">
  import type { State } from '../core'

  const { now }: { now: State } = $props()
</script>

{#if now.notice}<p class="notice" role="status">{now.notice}</p>{/if}
{#if now.problem}<p class="problem" role="alert">{now.problem}</p>{/if}
