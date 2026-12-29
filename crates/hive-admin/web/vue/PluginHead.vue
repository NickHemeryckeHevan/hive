<script setup lang="ts">
import type { Plugin } from '../core'
import Icon from './Icon.vue'

defineProps<{ plugin: Plugin; busy: boolean; heading: 'h1' | 'h2' }>()
</script>

<template>
  <div class="plugin-head">
    <span class="chip"><Icon :name="plugin.icon" /></span>
    <component :is="heading" :id="`p-${plugin.key}`">{{ plugin.name }}</component>
    <form method="post" data-do="switch" :data-key="plugin.key">
      <button class="switch" role="switch" name="on" :value="String(!plugin.on)" :aria-checked="plugin.on" :aria-labelledby="`p-${plugin.key}`" :disabled="busy" />
    </form>
  </div>
  <p>{{ plugin.about }}</p>
  <ul v-if="plugin.needs.length" class="needs"><li v-for="need in plugin.needs" :key="need">{{ need }}</li></ul>
  <p v-if="plugin.missing" class="note" :class="{ bad: plugin.on }">{{ plugin.missing }}</p>
  <p v-if="plugin.warning" class="note bad">{{ plugin.warning }}</p>
</template>
