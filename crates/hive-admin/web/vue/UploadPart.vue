<script setup lang="ts">
// Adding a plugin of your own. It does nothing until someone read what it asks for and said yes.
import type { Uploads } from '../core'
import Icon from './Icon.vue'

defineProps<{ uploads: Uploads; busy: boolean }>()
</script>

<template>
  <details class="card">
    <summary>Upload a plugin</summary>
    <p>A <code>.wasm</code> file of at most {{ uploads.most }}. First you see what it asks for; it does nothing until you say yes.</p>
    <p class="warn">Hive doesn't check plugins from others for security holes. Installing one is at your own risk.</p>
    <form method="post" data-do="upload">
      <div class="field"><label for="file">File</label><input id="file" type="file" name="file" accept=".wasm" required></div>
      <button class="main" :disabled="busy">Upload</button>
    </form>
  </details>
  <section v-for="one in uploads.waiting" :key="one.id" class="card plugin" :aria-labelledby="`u-${one.id}`">
    <div class="plugin-head"><span class="chip"><Icon :name="one.icon" /></span><h2 :id="`u-${one.id}`">{{ one.name }} <small>{{ one.version }}</small></h2></div>
    <p class="note">Uploaded by {{ one.who }}, {{ one.when }}, {{ one.size }}.<template v-if="one.replaces"> In place of version {{ one.replaces }}.</template></p>
    <p>{{ one.about }}</p>
    <h3>What it asks for</h3>
    <ul class="asks">
      <li v-for="ask in one.asks" :key="ask.text"><template v-if="ask.new"><b class="badge">New</b>{{ ' ' }}</template>{{ ask.text }}</li>
      <li v-if="!one.asks.length">Nothing special.</li>
    </ul>
    <p class="warn"><b>Not checked by Hive.</b> Nobody looked at this plugin for security holes. A mistake in it, or a bad intention, can leak what it sees or harm your site and your visitors. Only say yes if you know and trust its maker.</p>
    <form method="post" data-do="answer" :data-key="one.id" class="actions"><button class="main" name="yes" value="true" :disabled="busy">Yes, install it</button> <button name="yes" value="false" :disabled="busy">No, throw it away</button></form>
  </section>
  <div v-for="one in uploads.broken" :key="one.key" class="card row">
    <div><b>{{ one.name }}</b> does not work.<p class="note bad">{{ one.why }}</p></div>
    <form method="post" data-do="remove" :data-key="one.key"><button class="danger" :disabled="busy">Remove</button></form>
  </div>
</template>
