// The panel without a framework: where you are, what is shown, and what a click or a form does.
// A front only draws `state`. It uses plain links and forms; this file catches them.
import { Api, Refused } from './api'
import type { Cell, Doomed, Form, Home, Input, Job, List, Me, Person, Plugin, Screen, Store, Way } from './types'

/** What stands on the screen. `id` changes with every new one, so a front can start a form afresh. */
export type View = { id: number } & (
  | { kind: 'loading' }
  | { kind: 'login' }
  | { kind: 'home' }
  | { kind: 'list'; list: List }
  | { kind: 'form'; form: Form }
  | { kind: 'delete'; doomed: Doomed }
  | { kind: 'plugins'; store: Store }
  | { kind: 'plugin'; plugin: Plugin }
  | { kind: 'screen'; screen: Screen }
  | { kind: 'person'; person: Person | null }
  | { kind: 'account' }
  /** A screen of the project itself, registered under `cell.key`. */
  | { kind: 'own'; cell: Cell }
  | { kind: 'problem'; message: string }
)

export interface State {
  me: Me | null
  home: Home | null
  /** Path of the page, to mark the menu item. */
  path: string
  view: View
  /** What went well. */
  notice: string | null
  /** The id of the change that the notice is about, if it can be undone. */
  undo: string | null
  /** What went wrong with the last form or switch. */
  problem: string | null
  busy: boolean
}

/** What a form does is in its `data-do`; `data-key` names the plugin or the upload. */
export type Action =
  'login' | 'logout' | 'save' | 'delete' | 'switch' | 'settings' | 'run' | 'try' | 'put-back' | 'find' | 'erase'
  | 'upload' | 'answer' | 'remove' | 'undo'

// What is left of View after taking away its id, for each kind apart.
type Screens = View extends infer V ? (V extends { id: number } ? Omit<V, 'id'> : never) : never

/** What went well: in words, or with the id to undo it. */
type Said = string | { notice: string; undo?: string } | null
const said = (what: Said) =>
  typeof what === 'string' || !what ? { notice: what, undo: null } : { notice: what.notice, undo: what.undo ?? null }

export class Admin {
  readonly url: string
  readonly api: Api
  /** Replaced, never changed, so a front can compare it. */
  state: State
  private readonly own: (key: string) => boolean
  private readonly listeners = new Set<() => void>()
  private asked = 0
  private loading: AbortController | null = null

  /** `own` tells which cells have a screen in the project. */
  constructor(options: { url?: string; own?: (key: string) => boolean } = {}) {
    this.url = `/${(options.url ?? '/admin').replace(/^\/+|\/+$/g, '')}`
    this.api = new Api(this.url)
    this.own = options.own ?? (() => false)
    this.state = {
      me: null, home: null, path: '', view: { id: 0, kind: 'loading' }, notice: null, undo: null, problem: null, busy: false,
    }
  }

  // Bound, as React wants.
  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener)
    return () => { this.listeners.delete(listener) }
  }

  getState = (): State => this.state

  private set(change: Partial<State>) {
    this.state = { ...this.state, ...change }
    for (const listener of this.listeners) listener()
  }

  private show(view: Screens, more: Partial<State> = {}) {
    this.set({ ...more, view: { ...view, id: this.state.view.id + 1 } as View })
    const { me } = this.state
    if (me) document.title = [titleOf(this.state), me.title].filter(Boolean).join(' · ')
  }

  /** Listen to clicks and forms inside `root`, and show the page of the current address. */
  attach(root: HTMLElement): () => void {
    const onClick = (e: MouseEvent) => this.clicked(e)
    const onSubmit = (e: SubmitEvent) => this.submitted(e)
    const onBack = () => void this.load()
    root.addEventListener('click', onClick)
    root.addEventListener('submit', onSubmit)
    addEventListener('popstate', onBack)
    document.documentElement.dataset['js'] = ''
    if (remembered(() => localStorage.getItem(SMALL)) === '1') document.documentElement.dataset['small'] = ''
    if (remembered(() => sessionStorage.getItem(SETTLED))) document.documentElement.dataset['settled'] = ''
    void this.load()
    return () => {
      this.loading?.abort()
      root.removeEventListener('click', onClick)
      root.removeEventListener('submit', onSubmit)
      removeEventListener('popstate', onBack)
    }
  }

  /** Go to an address of the panel. */
  go(href: string, notice: Said = null) {
    const to = new URL(href, location.href)
    if (to.href !== location.href) history.pushState(null, '', to)
    void this.load(notice).then(() => {
      scrollTo(0, 0)
      // A screen reader goes on from the new heading; a page load would do that by itself.
      setTimeout(() => {
        const heading = document.querySelector<HTMLElement>('.hive-admin h1')
        if (!heading) return
        heading.tabIndex = -1
        heading.focus({ preventScroll: true })
      })
    })
  }

  /** Read again what this address shows. */
  async load(notice: Said = null): Promise<void> {
    const mine = ++this.asked
    this.loading?.abort()
    const stop = this.loading = new AbortController()
    this.set({ busy: true, problem: null })
    try {
      const me = this.state.me?.user ? this.state.me : await this.api.get<Me>('me', stop.signal)
      if (!me.user) {
        if (me.login_url) return this.toOwnLogin(me.login_url)
        if (mine === this.asked) this.show({ kind: 'login' }, { me, home: null, ...said(notice), problem: me.problem, busy: false })
        return
      }
      // The numbers in the menu can be different after every change.
      const home = await this.api.get<Home>('cells', stop.signal)
      const view = await this.read(home, stop.signal)
      if (mine !== this.asked) return
      this.show(view, { me, home, path: location.pathname, ...said(notice), busy: false })
      if (view.kind === 'home') remembered(() => sessionStorage.setItem(SETTLED, '1'))
    } catch (e) {
      if (mine !== this.asked) return
      if (this.isLoggedOut(e)) return this.load('You were away for a while. Log in again.')
      this.show({ kind: 'problem', message: messageOf(e) }, { path: location.pathname, ...said(null), busy: false })
    }
  }

  private toOwnLogin(login: string) {
    const next = new URLSearchParams({ next: location.pathname + location.search })
    location.assign(`${login}${login.includes('?') ? '&' : '?'}${next}`)
  }

  /** The session ended: forget who was here, so the login shows. */
  private isLoggedOut(e: unknown): boolean {
    if (!(e instanceof Refused) || e.status !== 401 || !this.state.me?.user) return false
    this.state = { ...this.state, me: null }
    return true
  }

  /** The addresses are the same as those of the static panel. */
  private async read(home: Home, signal: AbortSignal): Promise<Screens> {
    const get = <T>(path: string) => this.api.get<T>(path, signal)
    const [first = '', second = ''] = this.parts()
    const { search } = location
    if (!first || first === 'login') return { kind: 'home' }
    if (first === '_account') return { kind: 'account' }
    if (first === '_person') {
      // Only people with full rights: the store has the same rule.
      await get('plugins')
      return { kind: 'person', person: null }
    }
    if (first === '_plugins') {
      if (!second) return { kind: 'plugins', store: await get<Store>('plugins') }
      return { kind: 'plugin', plugin: await get<Plugin>(`plugins/${encodeURIComponent(second)}`) }
    }
    const key = decodeURIComponent(first === '_screen' ? second : first)
    const cell = home.cells.find((c) => c.key === key)
    // Also instead of a list of the panel itself, but not of its forms.
    if (cell && this.own(key) && (first === '_screen' || !second)) return { kind: 'own', cell }
    if (first === '_screen') {
      if (cell?.kind === 'own') throw new Refused(`There is no screen for “${cell.label}” yet.`, 404)
      return { kind: 'screen', screen: await get<Screen>(`screens/${second}`) }
    }
    const model = `models/${first}`
    if (!second) return { kind: 'list', list: await get<List>(`${model}/items${search}`) }
    if (second === 'add') return { kind: 'form', form: await get<Form>(`${model}/new`) }
    if (second === 'edit') return { kind: 'form', form: await get<Form>(`${model}/item${search}`) }
    if (second === 'delete') {
      const doomed = await get<Doomed>(`${model}/delete${search}`)
      if (!doomed.items.length) throw new Refused('Tick the items to delete first.', 404)
      return { kind: 'delete', doomed }
    }
    throw new Refused('Not Found', 404)
  }

  private parts(): string[] {
    return location.pathname.slice(this.url.length).split('/').filter(Boolean)
  }

  // --- links and forms ---

  private clicked(e: MouseEvent) {
    const link = (e.target as Element).closest?.('a')
    if (!link || e.defaultPrevented || e.button || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return
    // `data-leave`: to another site, by way of the server.
    if (link.target || 'leave' in link.dataset || link.hasAttribute('download') || link.origin !== location.origin) return
    if (link.pathname !== this.url && !link.pathname.startsWith(`${this.url}/`)) return
    e.preventDefault()
    closeMenu()
    this.go(link.href)
  }

  private submitted(e: SubmitEvent) {
    const form = e.target as HTMLFormElement
    if (e.defaultPrevented) return
    const action = form.dataset['do'] as Action | undefined
    const filled = new FormData(form, e.submitter)
    if (action) {
      e.preventDefault()
      void this.act(action, filled, form.dataset['key'] ?? '')
    } else if (form.method === 'get') {
      // Searching, and choosing what to delete.
      e.preventDefault()
      const query = new URLSearchParams()
      for (const [name, value] of filled) if (typeof value === 'string' && value) query.append(name, value)
      this.go(`${form.getAttribute('action') ?? location.pathname}?${query}`)
    }
  }

  /** Do what a form asks. A form that is refused stays as it is, with what is wrong beside it. */
  async act(action: Action, filled: FormData, key = ''): Promise<void> {
    if (this.state.busy) return
    this.set({ busy: true, problem: null, ...said(null) })
    const text = (name: string) => String(filled.get(name) ?? '')
    const plugin = `plugins/${encodeURIComponent(key)}`
    const send = (method: string, path: string, body?: unknown) =>
      this.api.send<{ notice: string; undo?: string }>(method, path, body)
    try {
      const { view } = this.state
      if (action === 'login') {
        const me = await this.api.send<Me>('POST', 'login', { name: text('name'), password: text('password') })
        this.set({ me })
        await this.load()
      } else if (action === 'logout') {
        const { notice } = await send('POST', 'logout')
        this.state = { ...this.state, me: null }
        history.pushState(null, '', `${this.url}/`)
        await this.load(notice)
      } else if (action === 'undo') {
        await this.load(await send('POST', `undo/${encodeURIComponent(key)}`))
      } else if (action === 'switch') {
        const { notice } = await send('PUT', plugin, { on: text('on') === 'true' })
        await this.load(notice)
      } else if (action === 'run' || action === 'try' || action === 'put-back') {
        const { notice } = action === 'put-back'
          ? await send('PUT', plugin, { put_back: text('version') })
          : await send('POST', `${plugin}/${action}`, action === 'run' ? { job: text('job') } : {})
        await this.load(notice)
      } else if (action === 'upload') {
        const file = filled.get('file')
        if (!(file instanceof File) || !file.size) throw new Refused('Choose a file first.', 422)
        const { notice } = await send('POST', 'uploads', file)
        await this.load(notice)
      } else if (action === 'answer') {
        const path = `uploads/${encodeURIComponent(key)}`
        const { notice, url } = await this.api.send<{ notice: string; url?: string }>('POST', path, { yes: text('yes') === 'true' })
        if (url) this.go(url, notice)
        else await this.load(notice)
      } else if (action === 'remove') {
        const { notice } = await send('DELETE', plugin)
        this.go(`${this.url}/_plugins/`, notice)
      } else if (action === 'find') {
        const person = await this.api.send<Person>('POST', 'person', { email: text('email') })
        this.show({ kind: 'person', person }, { busy: false })
      } else if (action === 'erase') {
        const { notice } = await send('POST', 'person/erase', { email: text('email') })
        await this.load(notice)
      } else if (action === 'settings' && view.kind === 'plugin') {
        const clear = view.plugin.inputs.map((i) => i.name).filter((name) => filled.has(`_clear:${name}`))
        const settings = valuesOf(view.plugin.inputs, filled)
        const { notice } = await send('PUT', plugin, { settings, clear })
        await this.load(notice)
      } else if (action === 'save' && view.kind === 'form') {
        const { form } = view
        const path = `models/${form.model.slug}/${form.new ? 'items' : `item${location.search}`}`
        const values = valuesOf(form.inputs, filled)
        const notice = await send(form.new ? 'POST' : 'PUT', path, { values })
        this.go(filled.has('_another') ? `${form.list_url}add` : form.list_url, notice)
      } else if (action === 'delete' && view.kind === 'delete') {
        const { model, items, list_url } = view.doomed
        const notice = await send('POST', `models/${model.slug}/delete`, { ids: items.map((i) => i.id) })
        this.go(list_url, notice)
      } else {
        this.set({ busy: false })
      }
    } catch (e) {
      if (action !== 'login' && this.isLoggedOut(e)) return this.load('You were away for a while. Log in again.')
      this.set({ busy: false, problem: messageOf(e), view: withErrors(this.state.view, e) })
      if (e instanceof Refused && Object.keys(e.fields).length) {
        // After the front has drawn it.
        setTimeout(() => document.querySelector<HTMLElement>('.hive-admin [aria-invalid=true]')?.focus())
      }
    }
  }

  /** Make the menu narrow or wide, and remember it. */
  fold = () => {
    const small = document.documentElement.toggleAttribute('data-small')
    remembered(() => localStorage.setItem(SMALL, small ? '1' : '0'))
  }
}

const SMALL = 'hive-admin-small'
const SETTLED = 'hive-admin-settled'

/** Some browsers refuse storage; then it is only for now. */
function remembered<T>(use: () => T): T | null {
  try { return use() } catch { return null }
}

function closeMenu() {
  const menu = document.getElementById('hive-admin-menu')
  if (menu?.matches(':popover-open')) menu.hidePopover()
}

const messageOf = (e: unknown) => (e instanceof Refused ? e.message : 'Something went wrong. Try again.')

/** What a form holds for these fields. A box is true or false; the server reads the rest as text. */
function valuesOf(inputs: Input[], filled: FormData): Record<string, string | boolean> {
  const editable = inputs.filter((i) => i.editable)
  return Object.fromEntries(editable.map((i) =>
    [i.name, i.kind === 'bool' ? filled.has(i.name) : String(filled.get(i.name) ?? '')]))
}

/** The same view (and so the same fields, as someone filled them in) with what is wrong with each. */
function withErrors(view: View, e: unknown): View {
  if (!(e instanceof Refused)) return view
  const mark = (inputs: Input[]) => inputs.map((i) => ({ ...i, error: e.fields[i.name] ?? null }))
  if (view.kind === 'form') return { ...view, form: { ...view.form, inputs: mark(view.form.inputs) } }
  if (view.kind === 'plugin') return { ...view, plugin: { ...view.plugin, inputs: mark(view.plugin.inputs) } }
  return view
}

/** The heading of a page, also for the tab of the browser. */
export function titleOf({ view }: Pick<State, 'view'>): string {
  switch (view.kind) {
    case 'login': return 'Log in'
    case 'list': return view.list.model.plural
    case 'form': return view.form.heading
    case 'delete': {
      const { items, model } = view.doomed
      return items.length === 1
        ? `Delete this ${model.name.toLowerCase()}?`
        : `Delete these ${items.length} ${model.plural.toLowerCase()}?`
    }
    case 'plugins': return 'Plugins'
    case 'plugin': return view.plugin.name
    case 'screen': return view.screen.label
    case 'person': return 'Find a person'
    case 'account': return 'Your account'
    case 'own': return view.cell.label
    case 'problem': return view.message
    default: return ''
  }
}

// --- small things that every front needs to draw ---

export interface MenuItem { cell: Cell; icon: string; active: boolean; first: boolean }

/** The menu: the cells again, with a line between groups. */
export function menuOf({ home, path }: State): MenuItem[] {
  const cells = home?.cells ?? []
  return cells.map((cell, i) => {
    const before = cells[i - 1]
    return {
      cell,
      icon: cell.kind === 'store' ? 'plug' : cell.icon,
      active: path.startsWith(cell.url),
      first: !!before && (before.group !== cell.group || before.tone !== cell.tone),
    }
  })
}

export const cellClass = (cell: Cell): string => `cell ${cell.tone ? `tone-${cell.tone}` : cell.kind}`

export const shortCount = (n: number): string => (n < 100 ? String(n) : '99+')

/** "23 orders" */
export const countOf = ({ total, model }: List): string =>
  `${total} ${(total === 1 ? model.name : model.plural).toLowerCase()}`

/** How a job is doing, in a line. */
export const jobLine = (job: Job): string =>
  job.running ? 'Running now.' : job.last ? `${job.last}: ${job.said || 'done'}` : 'Not run yet since the server started.'

export interface FieldLook {
  id: string
  /** Which element: an input, or something else. */
  tag: 'fixed' | 'check' | 'textarea' | 'select' | 'input'
  type: string
  options: { value: string; label: string }[]
  describedBy: string | undefined
  placeholder: string | undefined
  /** What a field that can't be changed shows. */
  fixed: string
}

/** How to draw a field; the same rules as templates/fields.html. */
export function fieldLook(i: Input): FieldLook {
  const id = `f-${i.name}`
  const options = i.kind === 'maybe'
    ? [{ value: 'true', label: 'Yes' }, { value: 'false', label: 'No' }]
    : i.choices.map((c) => ({ value: c, label: c }))
  if (i.optional || (i.kind === 'choice' && !i.choices.includes(i.value))) options.unshift({ value: '', label: '–' })
  const types: Partial<Record<Input['kind'], string>> = { date: 'date', datetime: 'datetime-local', secret: 'password' }
  const tags: Partial<Record<Input['kind'], FieldLook['tag']>> =
    { bool: 'check', long: 'textarea', json: 'textarea', choice: 'select', maybe: 'select' }
  return {
    id,
    tag: i.editable ? tags[i.kind] ?? 'input' : 'fixed',
    type: types[i.kind] ?? 'text',
    options,
    describedBy: i.error || i.help ? `${id}-note` : undefined,
    placeholder: i.is_set ? 'Is set; leave empty to keep it' : undefined,
    fixed: i.kind === 'bool' ? (i.value === 'true' ? 'Yes' : 'No') : i.value || '–',
  }
}

/** Where a button to log in with another account goes; afterwards people are where they wanted to be. */
export const wayUrl = (way: Way): string =>
  `${way.url}?${new URLSearchParams({ next: location.pathname + location.search })}`

/** Keys of a field editor to look for, the most precise first: "orders.status", then "status". */
export function editorKeys(owner: string, input: Input): string[] {
  return [`${owner}.${input.name}`, input.name]
}

/** Tick or untick every row of the list around this box. */
export function tickAll(e: Event) {
  const box = e.target as HTMLInputElement
  box.closest('table')?.querySelectorAll<HTMLInputElement>('tbody .tick input')
    .forEach((one) => { one.checked = box.checked })
}
