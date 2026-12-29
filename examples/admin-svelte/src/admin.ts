import { mount } from 'svelte'
import { HiveAdmin } from 'hive-admin/svelte'
import StatusEditor from './StatusEditor.svelte'
import StockReport from './StockReport.svelte'

mount(HiveAdmin, {
  target: document.getElementById('admin')!,
  props: { screens: { report: StockReport }, fields: { 'orders.status': StatusEditor } },
})
