import { createApp } from 'vue'
import { HiveAdmin } from 'hive-admin/vue'
import StatusEditor from './StatusEditor.vue'
import StockReport from './StockReport.vue'

createApp(HiveAdmin, {
  screens: { report: StockReport },
  fields: { 'orders.status': StatusEditor },
}).mount('#admin')
