import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { HiveAdmin } from 'hive-admin/react'
import { StatusEditor } from './StatusEditor'
import { StockReport } from './StockReport'

createRoot(document.getElementById('admin')!).render(
  <StrictMode>
    <HiveAdmin screens={{ report: StockReport }} fields={{ 'orders.status': StatusEditor }} />
  </StrictMode>,
)
