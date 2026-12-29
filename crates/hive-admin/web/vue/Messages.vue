<script setup lang="ts">
import type { State } from '../core'

defineProps<{ state: State }>()
</script>

<template>
  <p v-if="state.notice" class="notice" role="status">{{ state.notice }}</p>
  <p v-if="state.problem" class="problem" role="alert">{{ state.problem }}</p>
</template>
