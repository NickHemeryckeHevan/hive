<script setup lang="ts">
defineProps<{ columns: string[]; rows: string[][] }>()
</script>

<template>
  <div class="table"><table>
    <thead><tr><th v-for="c in columns" :key="c">{{ c }}</th></tr></thead>
    <tbody><tr v-for="(row, r) in rows" :key="r"><td v-for="(text, c) in row" :key="c">{{ text }}</td></tr></tbody>
  </table></div>
</template>
