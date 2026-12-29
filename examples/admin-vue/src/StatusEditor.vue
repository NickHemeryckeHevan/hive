<script setup lang="ts">
// Another editor for one field: buttons instead of a list to choose from.
import type { Input } from 'hive-admin/core'

defineProps<{ field: Input }>()
const value = defineModel<string>({ required: true })
</script>

<template>
  <div class="actions" role="group" :aria-label="field.label">
    <button v-for="choice in field.choices" :key="choice" type="button" :class="{ main: choice === value }" :aria-pressed="choice === value" @click="value = choice">{{ choice }}</button>
  </div>
</template>
