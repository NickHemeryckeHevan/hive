// Another editor for one field: buttons instead of a list to choose from.
import { Component, input } from '@angular/core'
import type { Input } from './hive-admin/core'

@Component({
  selector: 'app-status-editor',
  template: `
    <div class="actions" role="group" [attr.aria-label]="field().label">
      @for (choice of field().choices; track choice) {
        <button type="button" [class.main]="choice === value()" [attr.aria-pressed]="choice === value()" (click)="change()(choice)">{{ choice }}</button>
      }
    </div>
  `,
})
export class StatusEditor {
  readonly field = input.required<Input>()
  readonly value = input.required<string>()
  readonly change = input.required<(value: string) => void>()
}
