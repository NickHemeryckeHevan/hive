<script setup lang="ts">
import type { State } from '../core'

defineProps<{ state: State }>()
</script>

<template>
  <div v-if="state.notice" class="notice" role="status">
    <span>{{ state.notice }}</span>
    <form v-if="state.undo" method="post" data-do="undo" :data-key="state.undo"><button>Undo</button></form>
  </div>
  <p v-if="state.problem" class="problem" role="alert">{{ state.problem }}</p>
</template>
