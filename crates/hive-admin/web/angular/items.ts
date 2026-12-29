import { Component, computed, input } from '@angular/core'
import { countOf, tickAll } from '../core'
import type { List } from '../core'

@Component({
  selector: 'hive-items',
  template: `
    @let l = list();
    @let model = l.model;
    <div class="head">
      <h1>{{ model.plural }}</h1>
      @if (!model.readonly) { <a class="button main" [href]="l.list_url + 'add'">Add {{ model.name.toLowerCase() }}</a> }
    </div>
    <div class="tools">
      <form class="search" role="search" [action]="l.list_url">
        @for (pair of l.hidden; track pair[0]) { <input type="hidden" [name]="pair[0]" [value]="pair[1]"> }
        <input type="search" name="q" [value]="l.search ?? ''" aria-label="Search" placeholder="Search">
        <button>Search</button>
      </form>
      @for (filter of l.filters; track filter.label) {
        <div class="filter"><span>{{ filter.label }}</span>
          @for (link of filter.links; track link.label) { <a [href]="link.url" [attr.aria-current]="link.active || null">{{ link.label }}</a> }
        </div>
      }
    </div>
    @if (l.rows.length) {
      <form [action]="l.list_url + 'delete'">
        <div class="table"><table>
          <thead><tr>
            @if (!model.readonly) { <th class="tick"><input type="checkbox" aria-label="Select all" (change)="tickAll($event)"></th> }
            @for (c of l.columns; track c.url) {
              <th [class.number]="c.number" [attr.aria-sort]="c.sorted">
                <a [href]="c.url">{{ c.label }}{{ c.sorted ? (c.sorted === 'ascending' ? ' ↑' : ' ↓') : '' }}</a>
              </th>
            }
          </tr></thead>
          <tbody>
            @for (row of l.rows; track row.id) {
              <tr>
                @if (!model.readonly) { <td class="tick"><input type="checkbox" name="id" [value]="row.id" [attr.aria-label]="'Select ' + row.title"></td> }
                @for (cell of row.cells; track $index) {
                  <td [class.number]="cell.number">
                    @if (cell.link) { <a class="strong" [href]="row.url">{{ cell.text || '(empty)' }}</a> }
                    @else if (cell.bool) { <span [class]="cell.yes ? 'yes' : 'no'">{{ cell.text }}</span> }
                    @else { {{ cell.text }} }
                  </td>
                }
              </tr>
            }
          </tbody>
        </table></div>
        <div class="foot">
          @if (!model.readonly) { <button>Delete selected</button> }
          <span class="count">{{ count() }}</span>
          @if (l.pages > 1) {
            <span class="pages">
              @if (l.previous) { <a [href]="l.previous">Previous</a> }
              Page {{ l.page }} of {{ l.pages }}
              @if (l.next) { <a [href]="l.next">Next</a> }
            </span>
          }
        </div>
      </form>
    } @else if (l.total) {
      <p class="empty">This page is empty. <a [href]="l.list_url">Back to the first page</a></p>
    } @else if (l.narrowed) {
      <p class="empty">Nothing found. <a [href]="l.list_url">Show all {{ model.plural.toLowerCase() }}</a></p>
    } @else {
      <p class="empty">No {{ model.plural.toLowerCase() }} yet.</p>
    }
  `,
})
export class Items {
  readonly list = input.required<List>()
  readonly count = computed(() => countOf(this.list()))
  readonly tickAll = tickAll
}
