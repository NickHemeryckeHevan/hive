<script setup lang="ts">
// One field of a form. It keeps no value itself: the form is read when someone saves it.
import { computed, inject, ref } from 'vue'
import type { Component } from 'vue'
import { editorKeys, fieldLook } from '../core'
import type { Input } from '../core'
import { vStart } from './start'

const props = defineProps<{ owner: string; input: Input }>()
const look = computed(() => fieldLook(props.input))
const editors = inject<() => Record<string, Component>>('hive-admin-fields', () => ({}))()
const own = editorKeys(props.owner, props.input).find((key) => key in editors)
const editor = own && props.input.editable ? editors[own] : null
/** What it starts with. Later changes are made by whoever types. */
const start = props.input.value
/** What your own editor chose; it goes with the form in a hidden field. */
const chosen = ref(start)
const about = computed(() => ({
  'aria-invalid': props.input.error ? true : undefined,
  'aria-describedby': look.value.describedBy,
}))
</script>

<template>
  <div class="field" :class="{ wrong: input.error }">
    <template v-if="editor">
      <span class="label">{{ input.label }}</span>
      <component :is="editor" v-model="chosen" :field="input" />
      <input type="hidden" :name="input.name" :value="chosen">
    </template>
    <template v-else-if="look.tag === 'fixed'">
      <span class="label">{{ input.label }}</span>
      <div class="fixed">{{ look.fixed }}</div>
    </template>
    <label v-else-if="look.tag === 'check'" class="check">
      <input :id="look.id" type="checkbox" :name="input.name" value="true" :checked="start === 'true'" v-bind="about"> {{ input.label }}
    </label>
    <template v-else>
      <label :for="look.id">{{ input.label }}<small v-if="input.optional">optional</small></label>
      <textarea v-if="look.tag === 'textarea'" :id="look.id" :name="input.name" :rows="input.kind === 'long' ? 8 : 5" :class="{ code: input.kind === 'json' }" :spellcheck="input.kind !== 'json'" v-start="start" v-bind="about" />
      <select v-else-if="look.tag === 'select'" v-start="start" :id="look.id" :name="input.name" v-bind="about">
        <option v-for="o in look.options" :key="o.value" :value="o.value">{{ o.label }}</option>
      </select>
      <input
        v-else :id="look.id" v-start="start" :type="look.type" :name="input.name" v-bind="about"
        :class="{ short: input.kind === 'number' }" :inputmode="input.kind === 'number' ? 'decimal' : undefined"
        :step="input.kind === 'datetime' ? 1 : undefined" :placeholder="look.placeholder"
        :autocomplete="input.kind === 'secret' ? 'new-password' : undefined">
    </template>
    <label v-if="input.is_set && input.optional" class="check"><input type="checkbox" :name="`_clear:${input.name}`" value="true"> Remove the saved one</label>
    <p v-if="look.describedBy" :id="look.describedBy" class="note" :class="{ bad: input.error }">{{ input.error || input.help }}</p>
  </div>
</template>
