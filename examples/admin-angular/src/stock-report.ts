// A screen of the project itself, for the cell `report`. It reads from the same API as the panel.
import { Component, input, signal } from '@angular/core'
import type { OnInit } from '@angular/core'
import type { Admin, Cell, List } from './hive-admin/core'

@Component({
  selector: 'app-stock-report',
  template: `
    @if (list(); as l) {
      <div class="card">
        <p>What runs out first:</p>
        <ol>@for (row of l.rows; track row.id) { <li><a [href]="row.url">{{ row.title }}</a> ({{ row.cells[3]?.text }} left)</li> }</ol>
      </div>
    } @else { <p role="status">Loading…</p> }
  `,
})
export class StockReport implements OnInit {
  readonly admin = input.required<Admin>()
  readonly cell = input.required<Cell>()
  readonly list = signal<List | null>(null)

  async ngOnInit() {
    this.list.set(await this.admin().api.get<List>('models/products/items?sort=stock'))
  }
}
