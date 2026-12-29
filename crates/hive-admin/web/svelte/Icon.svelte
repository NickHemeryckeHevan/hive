<script lang="ts">
  import { iconPath } from '../core'

  const { name }: { name: string } = $props()
</script>

<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><path d={iconPath(name)} /></svg>
