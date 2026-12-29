import { InjectionToken } from '@angular/core'
import type { Signal, Type } from '@angular/core'

/** Screens of your own by key of the cell. They get the inputs `admin` and `cell`. */
export type OwnScreens = Record<string, Type<unknown>>

/** Your own editor for a field: `{ 'orders.status': StatusEditor }`. It gets the inputs `field`,
 *  `value`, and `change`: a function to call with the new text. */
export type FieldEditors = Record<string, Type<unknown>>

export const FIELD_EDITORS = new InjectionToken<Signal<FieldEditors>>('hive-admin fields')
