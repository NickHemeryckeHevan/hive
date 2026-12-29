// The Hive admin panel in Svelte 5. All behaviour is in ../core; these files only draw it.
import type { Component } from 'svelte'
import type { Admin, Cell, Input } from '../core'
import '../core/admin.css'
import '../core/cells.css'

export { default as HiveAdmin } from './HiveAdmin.svelte'

/** A screen of your own, shown for the cell it is registered under. */
export type OwnScreen = Component<{ admin: Admin; cell: Cell }>
/** Your own editor for a field; `value` is `$bindable`. */
export type FieldEditor = Component<{ field: Input; value: string }, {}, 'value'>

export interface HiveAdminProps {
  /** Where the panel lives, the same as `Admin::at` on the server. */
  url?: string
  /** By key of the cell: `{ report: StockReport }`. */
  screens?: Record<string, OwnScreen>
  /** By field, or by model and field: `{ 'orders.status': StatusEditor }`. */
  fields?: Record<string, FieldEditor>
}
