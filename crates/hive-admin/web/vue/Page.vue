<script setup lang="ts">
// Everything beside the menu. `state.view.kind` says what.
import { computed } from 'vue'
import type { Component } from 'vue'
import { jobLine, titleOf } from '../core'
import type { Admin, State } from '../core'
import DataTable from './DataTable.vue'
import Field from './Field.vue'
import FindPerson from './FindPerson.vue'
import Items from './Items.vue'
import Messages from './Messages.vue'
import PluginHead from './PluginHead.vue'
import UploadPart from './UploadPart.vue'

const props = defineProps<{ admin: Admin; state: State; screens: Record<string, Component> }>()
const view = computed(() => props.state.view)
const title = computed(() => titleOf(props.state))
</script>

<template>
  <template v-if="view.kind === 'list'">
    <Messages :state="state" />
    <Items :list="view.list" />
  </template>

  <template v-else-if="view.kind === 'form'">
    <p class="crumb"><a :href="view.form.list_url">{{ view.form.model.plural }}</a></p>
    <div class="head"><h1>{{ title }}</h1></div>
    <Messages :state="state" />
    <form method="post" data-do="save" class="card" novalidate>
      <Field v-for="input in view.form.inputs" :key="input.name" :owner="view.form.model.slug" :input="input" />
      <div v-if="!view.form.model.readonly" class="actions">
        <button class="main" :disabled="state.busy">Save</button>
        <button v-if="view.form.new" name="_another" value="1" :disabled="state.busy">Save and add another</button>
        <a v-if="view.form.delete_url" class="danger" :href="view.form.delete_url">Delete</a>
      </div>
    </form>
  </template>

  <template v-else-if="view.kind === 'delete'">
    <p class="crumb"><a :href="view.doomed.list_url">{{ view.doomed.model.plural }}</a></p>
    <div class="head"><h1>{{ title }}</h1></div>
    <Messages :state="state" />
    <form method="post" data-do="delete" class="card">
      <ul><li v-for="item in view.doomed.items" :key="item.id">{{ item.title }}</li></ul>
      <p>{{ view.doomed.warning }}</p>
      <div class="actions"><button class="danger" :disabled="state.busy">Delete</button> <a :href="view.doomed.list_url">Keep</a></div>
    </form>
  </template>

  <template v-else-if="view.kind === 'plugins'">
    <Messages :state="state" />
    <div class="head"><h1>{{ title }}</h1><a v-if="view.store.person_url" class="button" :href="view.store.person_url">Find a person</a></div>
    <UploadPart v-if="view.store.uploads" :uploads="view.store.uploads" :busy="state.busy" />
    <p v-else-if="!view.store.groups.length" class="empty">There are no plugins in this app yet. Add one in the code: <code>Admin::new().plugin(Redirects::new())</code></p>
    <section v-for="group in view.store.groups" :key="group.name">
      <h2 class="group">{{ group.name }}</h2>
      <ul class="plugins">
        <li v-for="plugin in group.plugins" :key="plugin.key" class="card plugin" :class="{ 'is-on': plugin.on }">
          <PluginHead :plugin="plugin" :busy="state.busy" heading="h2" />
          <div class="links">
            <a :href="plugin.url">{{ plugin.inputs.length ? 'Settings' : 'More' }}</a>
            <a v-if="plugin.screen_url" :href="plugin.screen_url">Open</a>
          </div>
        </li>
      </ul>
    </section>
    <template v-if="view.store.log.length">
      <h2 class="group">Last changes</h2>
      <DataTable :columns="['When', 'Who', 'What']" :rows="view.store.log.map((line) => [line.when, line.who, line.what])" />
    </template>
  </template>

  <template v-else-if="view.kind === 'plugin'">
    <p class="crumb"><a :href="`${admin.url}/_plugins/`">Plugins</a></p>
    <Messages :state="state" />
    <div class="card plugin" :class="{ 'is-on': view.plugin.on }">
      <PluginHead :plugin="view.plugin" :busy="state.busy" heading="h1" />
      <div v-if="view.plugin.screen_url || view.plugin.can_try" class="links">
        <a v-if="view.plugin.screen_url" :href="view.plugin.screen_url">Open</a>
        <form v-if="view.plugin.can_try" method="post" data-do="try" :data-key="view.plugin.key"><button :disabled="state.busy">Try it</button></form>
      </div>
    </div>
    <form v-if="view.plugin.inputs.length" method="post" data-do="settings" :data-key="view.plugin.key" class="card" novalidate>
      <Field v-for="input in view.plugin.inputs" :key="input.name" :owner="view.plugin.key" :input="input" />
      <div class="actions"><button class="main" :disabled="state.busy">Save</button></div>
    </form>
    <h2 v-if="view.plugin.jobs.length" class="group">Work in the background</h2>
    <div v-for="job in view.plugin.jobs" :key="job.key" class="card row">
      <div><b>{{ job.label }}</b>, {{ job.every }}<p class="note" :class="{ bad: !job.ok }">{{ jobLine(job) }}</p></div>
      <form method="post" data-do="run" :data-key="view.plugin.key"><button name="job" :value="job.key" :disabled="state.busy">Run now</button></form>
    </div>
    <h2 v-if="view.plugin.versions.length" class="group">Earlier settings</h2>
    <div v-for="version in view.plugin.versions" :key="version.id" class="card row">
      <div>Until {{ version.when }}, changed by {{ version.who }}<p class="note">Differs in: {{ version.changes }}</p></div>
      <form method="post" data-do="put-back" :data-key="view.plugin.key"><button name="version" :value="version.id" :disabled="state.busy">Put back</button></form>
    </div>
    <template v-if="view.plugin.uploaded">
      <h2 class="group">Uploaded</h2>
      <div class="card">
        <p>Version {{ view.plugin.uploaded.version }}, {{ view.plugin.uploaded.size }}. {{ view.plugin.uploaded.who }} said yes to it, {{ view.plugin.uploaded.when }}.</p>
        <p class="warn">Hive doesn't check plugins from others for security holes.</p>
        <details><summary>Remove this plugin</summary>
          <p>Its settings and everything it keeps are deleted too. This can't be undone.</p>
          <form method="post" data-do="remove" :data-key="view.plugin.key"><button class="danger" :disabled="state.busy">Remove</button></form>
        </details>
      </div>
    </template>
  </template>

  <template v-else-if="view.kind === 'person'">
    <p class="crumb"><a :href="`${admin.url}/_plugins/`">Plugins</a></p>
    <div class="head"><h1>{{ title }}</h1></div>
    <Messages :state="state" />
    <FindPerson :person="view.person" :busy="state.busy" />
  </template>

  <template v-else>
    <div class="head"><h1>{{ title }}</h1></div>
    <component :is="screens[view.cell.key]" v-if="view.kind === 'own'" :admin="admin" :cell="view.cell" />

    <!-- Texts and tables that a plugin made on the server. -->
    <template v-for="(block, i) in view.screen.blocks" v-else-if="view.kind === 'screen'" :key="i">
      <p v-if="block.kind === 'text'">{{ block.text }}</p>
      <iframe v-else-if="block.kind === 'page'" class="tool" :src="block.url" :title="block.label" />
      <p v-else-if="!block.rows.length" class="empty">{{ block.empty }}</p>
      <DataTable v-else :columns="block.columns" :rows="block.rows" />
    </template>

    <div v-else-if="view.kind === 'account'" class="card">
      <p>You are logged in as <b>{{ state.me?.user?.name }}</b>.</p>
      <p v-for="line in state.me?.about" :key="line">{{ line }}</p>
      <form v-if="state.me?.can_log_out" method="post" data-do="logout"><button>Log out</button></form>
    </div>
    <p v-else><a :href="`${admin.url}/`">Back to {{ state.me?.title }}</a></p>
  </template>
</template>
