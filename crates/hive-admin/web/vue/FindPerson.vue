<script setup lang="ts">
// What plugins keep about someone.
import type { Person } from '../core'
import { vStart } from './start'

defineProps<{ person: Person | null; busy: boolean }>()
</script>

<template>
  <p>See, download or erase what plugins keep about someone. Your own lists are not part of this.</p>
  <form method="post" data-do="find" class="tools"><div class="search">
    <input v-start="person?.email ?? ''" type="email" name="email" aria-label="Email address" placeholder="Email address" required>
    <button :disabled="busy">Find</button>
  </div></form>
  <template v-if="person">
    <p v-if="person.failed.length" class="problem" role="alert">No answer from: {{ person.failed.join(', ') }}. There can be more than is shown here.</p>
    <div v-for="(one, i) in person.found" :key="i" class="card">
      <h2>{{ one.plugin }}: {{ one.what }}</h2>
      <dl class="facts"><template v-for="[name, value] in one.lines" :key="name"><dt>{{ name }}</dt><dd>{{ value }}</dd></template></dl>
    </div>
    <p v-if="!person.found.length" class="empty">Nothing found. Asked: {{ person.asked.join(', ') }}.</p>
    <form v-if="person.export_url" method="post" data-do="erase" class="card">
      <input type="hidden" name="email" :value="person.email">
      <label class="check"><input type="checkbox" required> Erase all of this. It can't be undone.</label>
      <div class="actions"><button class="danger" :disabled="busy">Erase</button> <a class="button" :href="person.export_url" download="person.json">Download</a></div>
    </form>
  </template>
</template>
