// Small pieces. They sit on plain elements, so the page is the same as in the other fronts.
import { Component, computed, input } from '@angular/core'
import { iconPath } from '../core'
import type { State } from '../core'

@Component({
  selector: 'svg[hiveIcon]',
  template: '<svg:path [attr.d]="path()" />',
  host: { class: 'icon', viewBox: '0 0 24 24', 'aria-hidden': 'true' },
})
export class Icon {
  readonly hiveIcon = input.required<string>()
  readonly path = computed(() => iconPath(this.hiveIcon()))
}

@Component({
  selector: 'hive-messages',
  template: `
    @if (now().notice; as notice) {
      <div class="notice" role="status">
        <span>{{ notice }}</span>
        @if (now().undo; as undo) { <form method="post" data-do="undo" [attr.data-key]="undo"><button>Undo</button></form> }
      </div>
    }
    @if (now().problem; as problem) { <p class="problem" role="alert">{{ problem }}</p> }
  `,
})
export class Messages {
  readonly now = input.required<State>()
}

@Component({
  selector: 'div[hiveTable]',
  template: `<table>
    <thead><tr>@for (c of columns(); track $index) { <th>{{ c }}</th> }</tr></thead>
    <tbody>@for (row of rows(); track $index) {
      <tr>@for (text of row; track $index) { <td>{{ text }}</td> }</tr>
    }</tbody>
  </table>`,
  host: { class: 'table' },
})
export class DataTable {
  readonly columns = input.required<string[]>()
  readonly rows = input.required<string[][]>()
}
