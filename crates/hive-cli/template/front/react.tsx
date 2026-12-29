import { createRoot } from 'react-dom/client'
import { HiveAdmin } from './hive-admin/react'

// Your own screens by key of their cell, and your own editors by field ('orders.status').
createRoot(document.getElementById('admin')!).render(<HiveAdmin url="%url%" screens={{}} fields={{}} />)
