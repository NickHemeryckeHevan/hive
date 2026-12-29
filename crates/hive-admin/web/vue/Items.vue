<script setup lang="ts">
import { countOf, tickAll } from '../core'
import type { List } from '../core'
import { vStart } from './start'

defineProps<{ list: List }>()
</script>

<template>
  <div class="head">
    <h1>{{ list.model.plural }}</h1>
    <a v-if="!list.model.readonly" class="button main" :href="`${list.list_url}add`">Add {{ list.model.name.toLowerCase() }}</a>
  </div>
  <div class="tools">
    <form class="search" role="search" :action="list.list_url">
      <input v-for="[name, value] in list.hidden" :key="name" type="hidden" :name="name" :value="value">
      <input type="search" v-start="list.search ?? ''" name="q" aria-label="Search" placeholder="Search">
      <button>Search</button>
    </form>
    <div v-for="filter in list.filters" :key="filter.label" class="filter"><span>{{ filter.label }}</span>
      <a v-for="link in filter.links" :key="link.label" :href="link.url" :aria-current="link.active || undefined">{{ link.label }}</a>
    </div>
  </div>
  <form v-if="list.rows.length" :action="`${list.list_url}delete`">
    <div class="table"><table>
      <thead><tr>
        <th v-if="!list.model.readonly" class="tick"><input type="checkbox" aria-label="Select all" @change="tickAll"></th>
        <th v-for="c in list.columns" :key="c.url" :class="{ number: c.number }" :aria-sort="c.sorted ?? undefined">
          <a :href="c.url">{{ c.label }}{{ c.sorted ? (c.sorted === 'ascending' ? ' ↑' : ' ↓') : '' }}</a>
        </th>
      </tr></thead>
      <tbody>
        <tr v-for="row in list.rows" :key="row.id">
          <td v-if="!list.model.readonly" class="tick"><input type="checkbox" name="id" :value="row.id" :aria-label="`Select ${row.title}`"></td>
          <td v-for="(cell, i) in row.cells" :key="i" :class="{ number: cell.number }">
            <a v-if="cell.link" class="strong" :href="row.url">{{ cell.text || '(empty)' }}</a>
            <span v-else-if="cell.bool" :class="cell.yes ? 'yes' : 'no'">{{ cell.text }}</span>
            <template v-else>{{ cell.text }}</template>
          </td>
        </tr>
      </tbody>
    </table></div>
    <div class="foot">
      <button v-if="!list.model.readonly">Delete selected</button>
      <span class="count">{{ countOf(list) }}</span>
      <span v-if="list.pages > 1" class="pages">
        <a v-if="list.previous" :href="list.previous">Previous</a>
        Page {{ list.page }} of {{ list.pages }}
        <a v-if="list.next" :href="list.next">Next</a>
      </span>
    </div>
  </form>
  <p v-else-if="list.total" class="empty">This page is empty. <a :href="list.list_url">Back to the first page</a></p>
  <p v-else-if="list.narrowed" class="empty">Nothing found. <a :href="list.list_url">Show all {{ list.model.plural.toLowerCase() }}</a></p>
  <p v-else class="empty">No {{ list.model.plural.toLowerCase() }} yet.</p>
</template>
