<script setup lang="ts">
// A screen of the project itself, for the cell `report`. It reads from the same API as the panel.
import { onMounted, shallowRef } from 'vue'
import type { Admin, List } from 'hive-admin/core'

const props = defineProps<{ admin: Admin }>()
const list = shallowRef<List | null>(null)
onMounted(async () => { list.value = await props.admin.api.get<List>('models/products/items?sort=stock') })
</script>

<template>
  <div v-if="list" class="card">
    <p>What runs out first:</p>
    <ol><li v-for="row in list.rows" :key="row.id"><a :href="row.url">{{ row.title }}</a> ({{ row.cells[3]?.text }} left)</li></ol>
  </div>
  <p v-else role="status">Loading…</p>
</template>
