import { createApp } from 'vue'
import { HiveAdmin } from './hive-admin/vue'

// Your own screens by key of their cell, and your own editors by field ('orders.status').
createApp(HiveAdmin, { url: '%url%', screens: {}, fields: {} }).mount('#admin')
