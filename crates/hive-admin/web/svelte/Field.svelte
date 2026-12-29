<script lang="ts">
  // One field of a form. It keeps no value itself: the form is read when someone saves it.
  import { getContext, untrack } from 'svelte'
  import { editorKeys, fieldLook } from '../core'
  import type { Input } from '../core'
  import type { FieldEditor } from './index'

  const { owner, input }: { owner: string; input: Input } = $props()
  const look = $derived(fieldLook(input))
  const editors = getContext<() => Record<string, FieldEditor>>('hive-admin-fields')()
  const Editor = untrack(() => {
    const own = editorKeys(owner, input).find((key) => key in editors)
    return own && input.editable ? editors[own] : undefined
  })
  // What it starts with. Later changes are made by whoever types.
  const start = untrack(() => input.value)
  // What your own editor chose; it goes with the form in a hidden field.
  let chosen = $state(start)
  const about = $derived({
    'aria-invalid': input.error ? true : undefined,
    'aria-describedby': look.describedBy,
  } as const)
</script>

<div class={['field', input.error && 'wrong']}>
  {#if Editor}
    <span class="label">{input.label}</span>
    <Editor field={input} bind:value={chosen} />
    <input type="hidden" name={input.name} value={chosen}>
  {:else if look.tag === 'fixed'}
    <span class="label">{input.label}</span>
    <div class="fixed">{look.fixed}</div>
  {:else if look.tag === 'check'}
    <label class="check"><input id={look.id} type="checkbox" name={input.name} value="true" checked={start === 'true'} {...about}> {input.label}</label>
  {:else}
    <label for={look.id}>{input.label}{#if input.optional}<small>optional</small>{/if}</label>
    {#if look.tag === 'textarea'}
      <textarea id={look.id} name={input.name} rows={input.kind === 'long' ? 8 : 5} class={{ code: input.kind === 'json' }} spellcheck={input.kind !== 'json'} value={start} {...about}></textarea>
    {:else if look.tag === 'select'}
      <select id={look.id} name={input.name} {...about}>
        {#each look.options as o (o.value)}<option value={o.value} selected={o.value === start}>{o.label}</option>{/each}
      </select>
    {:else}
      <input
        id={look.id} type={look.type} name={input.name} value={start} {...about}
        class={{ short: input.kind === 'number' }} inputmode={input.kind === 'number' ? 'decimal' : undefined}
        step={input.kind === 'datetime' ? 1 : undefined} placeholder={look.placeholder}
        autocomplete={input.kind === 'secret' ? 'new-password' : undefined}>
    {/if}
  {/if}
  {#if input.is_set && input.optional}
    <label class="check"><input type="checkbox" name="_clear:{input.name}" value="true"> Remove the saved one</label>
  {/if}
  {#if look.describedBy}<p id={look.describedBy} class={['note', input.error && 'bad']}>{input.error || input.help}</p>{/if}
</div>
