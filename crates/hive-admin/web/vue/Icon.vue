<script setup lang="ts">
import { iconPath } from '../core'

defineProps<{ name: string }>()
</script>

<template>
  <svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><path :d="iconPath(name)" /></svg>
</template>
