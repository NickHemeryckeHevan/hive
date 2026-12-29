import { NgComponentOutlet } from '@angular/common'
import { Component, computed, inject, input, linkedSignal, untracked } from '@angular/core'
import { editorKeys, fieldLook } from '../core'
import type { Input } from '../core'
import { FIELD_EDITORS } from './own'

/** One field of a form. It keeps no value itself: the form is read when someone saves it, and a
 *  binding only writes to the page when it changes. */
@Component({
  selector: 'div[hiveField]',
  imports: [NgComponentOutlet],
  host: { class: 'field', '[class.wrong]': '!!field().error' },
  template: `
    @let f = field();
    @let l = look();
    @let invalid = f.error ? 'true' : null;
    @let note = l.describedBy ?? null;
    @if (editor(); as own) {
      <span class="label">{{ f.label }}</span>
      <ng-container *ngComponentOutlet="own; inputs: { field: f, value: chosen(), change: change }" />
      <input type="hidden" [name]="f.name" [value]="chosen()">
    } @else if (l.tag === 'fixed') {
      <span class="label">{{ f.label }}</span>
      <div class="fixed">{{ l.fixed }}</div>
    } @else if (l.tag === 'check') {
      <label class="check"><input type="checkbox" value="true" [id]="l.id" [name]="f.name" [checked]="f.value === 'true'" [attr.aria-invalid]="invalid" [attr.aria-describedby]="note"> {{ f.label }}</label>
    } @else {
      <label [attr.for]="l.id">{{ f.label }}@if (f.optional) {<small>optional</small>}</label>
      @if (l.tag === 'textarea') {
        <textarea [id]="l.id" [name]="f.name" [rows]="f.kind === 'long' ? 8 : 5" [class.code]="f.kind === 'json'" [spellcheck]="f.kind !== 'json'" [value]="f.value" [attr.aria-invalid]="invalid" [attr.aria-describedby]="note"></textarea>
      } @else if (l.tag === 'select') {
        <select [id]="l.id" [name]="f.name" [attr.aria-invalid]="invalid" [attr.aria-describedby]="note">
          @for (o of l.options; track o.value) { <option [value]="o.value" [selected]="o.value === f.value">{{ o.label }}</option> }
        </select>
      } @else {
        <input [type]="l.type" [id]="l.id" [name]="f.name" [value]="f.value" [class.short]="f.kind === 'number'"
          [attr.inputmode]="f.kind === 'number' ? 'decimal' : null" [attr.step]="f.kind === 'datetime' ? 1 : null"
          [attr.autocomplete]="f.kind === 'secret' ? 'new-password' : null" [attr.placeholder]="l.placeholder ?? null"
          [attr.aria-invalid]="invalid" [attr.aria-describedby]="note">
      }
    }
    @if (f.is_set && f.optional) {
      <label class="check"><input type="checkbox" value="true" [name]="'_clear:' + f.name"> Remove the saved one</label>
    }
    @if (l.describedBy) { <p class="note" [class.bad]="f.error" [id]="l.describedBy">{{ f.error || f.help }}</p> }
  `,
})
export class Field {
  readonly owner = input.required<string>()
  readonly field = input.required<Input>()
  private readonly editors = inject(FIELD_EDITORS)
  readonly look = computed(() => fieldLook(this.field()))
  readonly editor = computed(() => {
    const editors = this.editors()
    const own = editorKeys(this.owner(), this.field()).find((key) => key in editors)
    return own && this.field().editable ? editors[own] : undefined
  })
  /** What your own editor chose; it goes with the form in a hidden field. */
  readonly chosen = linkedSignal<string, string>({
    source: computed(() => this.field().name),
    computation: () => untracked(() => this.field().value),
  })
  readonly change = (value: string) => { this.chosen.set(value) }
}
