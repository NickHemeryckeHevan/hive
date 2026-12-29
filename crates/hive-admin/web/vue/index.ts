// The Hive admin panel in Vue. All behaviour is in ../core; these files only draw it.
import type { Component } from 'vue'
import '../core/admin.css'
import '../core/cells.css'

export { default as HiveAdmin } from './HiveAdmin.vue'

export interface HiveAdminProps {
  /** Where the panel lives, the same as `Admin::at` on the server. */
  url?: string
  /** Screens of your own by key of the cell; they get the props `admin` and `cell`. */
  screens?: Record<string, Component>
  /** Your own editor for a field: `{ 'orders.status': StatusEditor }`. It gets the prop `field`, and
   *  `modelValue` as with `v-model`. */
  fields?: Record<string, Component>
}
