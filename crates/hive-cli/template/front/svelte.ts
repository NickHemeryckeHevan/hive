import { mount } from 'svelte'
import { HiveAdmin } from './hive-admin/svelte'

// Your own screens by key of their cell, and your own editors by field ('orders.status').
mount(HiveAdmin, {
  target: document.getElementById('admin')!,
  props: { url: '%url%', screens: {}, fields: {} },
})
