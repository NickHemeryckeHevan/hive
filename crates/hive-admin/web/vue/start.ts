import type { Directive } from 'vue'

/** The value a field starts with. `:value` would put it back at every redraw, over what someone typed. */
export const vStart: Directive<HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement, string> = {
  beforeMount: (field, { value }) => { field.value = value },
}
