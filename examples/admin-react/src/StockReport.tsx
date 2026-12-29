// A screen of the project itself, for the cell `report`. It reads from the same API as the panel.
import { useEffect, useState } from 'react'
import type { OwnScreen } from 'hive-admin/react'
import type { List } from 'hive-admin/core'

export const StockReport: OwnScreen = ({ admin }) => {
  const [list, setList] = useState<List | null>(null)
  useEffect(() => { void admin.api.get<List>('models/products/items?sort=stock').then(setList) }, [admin])
  if (!list) return <p role="status">Loading…</p>
  return (
    <div className="card">
      <p>What runs out first:</p>
      <ol>{list.rows.map((row) => <li key={row.id}><a href={row.url}>{row.title}</a> ({row.cells[3]?.text} left)</li>)}</ol>
    </div>
  )
}
