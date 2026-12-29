// The shop in a browser, without a framework: the catalog, the cart, and an order.
// A front draws `state` and calls the methods. Every amount is in whole cents.

export interface Catalog {
  currency: string
  /** Why the shop takes no orders now. */
  paused: string | null
  /** Least amount for an order; 0 is none. */
  minimum: number
  /** Null when orders can only be picked up. */
  delivery: Delivery | null
  methods: Method[]
  products: Product[]
}

export interface Delivery {
  price: number
  free_from: number | null
}

/** One of these, or one that the shop added itself. */
export type MethodKey = 'mollie' | 'stripe' | 'bank' | 'pickup' | (string & {})

export interface Method {
  key: MethodKey
  label: string
}

export interface Product {
  id: number
  name: string
  group: string
  about: string
  /** An address, or empty. */
  image: string
  price: number
  /** Null is unlimited, 0 is sold out. */
  left: number | null
  options: OptionGroup[]
}

export interface OptionGroup {
  name: string
  /** `one` is required, `maybe` is one or none, `many` is any number, each once. */
  pick: 'one' | 'maybe' | 'many'
  choices: Choice[]
}

export interface Choice {
  name: string
  /** On top of the price of the product. */
  more: number
}

/** What someone chose: `{ Size: ['Large'] }`. */
export type Options = Record<string, string[]>

export interface CartLine {
  /** The id of the product. */
  product: number
  /** Also here, to tell what is gone when the shop stops selling it. */
  name: string
  options: Options
  count: number
}

export interface QuoteLine {
  product: number
  name: string
  options: string[]
  count: number
  each: number
  total: number
}

export interface Vat {
  rate: number
  amount: number
}

export interface Quote {
  lines: QuoteLine[]
  sum: number
  discount: number
  delivery: number
  total: number
  vat: Vat[]
  code_problem: string | null
}

export type Status = 'unpaid' | 'new' | 'busy' | 'ready' | 'done' | 'cancelled'

export interface Order {
  number: number
  status: Status
  paid: boolean
  /** Milliseconds since 1970. */
  created: number
  currency: string
  name: string
  wanted: string
  method: MethodKey
  transfer: Transfer | null
  lines: QuoteLine[]
  sum: number
  discount: number
  delivery: number
  total: number
  vat: Vat[]
}

/** Where to send the money, for `bank`. */
export interface Transfer {
  account: string
  name: string
  message: string
}

export interface CheckoutForm {
  name: string
  email: string
  method: MethodKey
  phone?: string
  address?: string
  note?: string
  wanted?: string
}

export interface Placed {
  token: string
  number: number
  /** The page to pay on. */
  go: string | null
}

export interface State {
  catalog: Catalog | null
  lines: CartLine[]
  code: string
  delivery: boolean
  /** Null while the cart is empty. While `busy` it can still be the one from before the last change. */
  quote: Quote | null
  /** Why there is no catalog or no quote. What is wrong with an order is thrown by `checkout`. */
  problem: Refused | null
  /** Loading, counting or ordering. */
  busy: boolean
}

/** The server said no. `fields` says what is wrong with what. Status 0: no connection. */
export class Refused extends Error {
  readonly status: number
  readonly fields: Record<string, string>
  constructor(message: string, status: number, fields: Record<string, string> = {}) {
    super(message)
    this.name = 'Refused'
    this.status = status
    this.fields = fields
  }
}

type Cart = Pick<State, 'lines' | 'code' | 'delivery'>

const MOST = 99
const PAUSE = 150
const TIMEOUT = 30_000

export class Shop {
  /** Replaced, never changed, so a front can compare it. */
  state: State
  private readonly url: string
  private readonly storage: string
  private readonly listeners = new Set<() => void>()
  private readonly work = new Set<'load' | 'quote' | 'order'>()
  private asked = 0
  private timer: ReturnType<typeof setTimeout> | undefined
  private ordering: Promise<Placed> | null = null
  /** The name of the order that is being placed, so the server knows a second try. */
  private once: string | null
  /** What the server refused last. */
  private refused: string | null = null
  /** The order that waits for a payment; the cart is kept until then. */
  private token: string | null

  constructor({ url = '/_p/shop', storage = 'hexashop' }: { url?: string; storage?: string } = {}) {
    this.url = url.replace(/\/+$/, '')
    this.storage = storage
    this.state = {
      catalog: null, ...cartIn(kept(() => localStorage.getItem(storage))), quote: null, problem: null, busy: false,
    }
    // Of this tab only: next week's order must not be taken for a second try.
    const once = kept(() => sessionStorage.getItem(`${storage}:once`))
    this.once = once && /^\w{16,64}$/.test(once) ? once : null
    this.token = kept(() => localStorage.getItem(`${storage}:token`))
    if (typeof window === 'undefined') return
    window.addEventListener('storage', (e) => {
      if (e.key === storage || e.key === null) this.takeOver()
    })
    // Back from the payment page, the browser can show this page as it was.
    window.addEventListener('pageshow', (e) => {
      if (e.persisted) this.takeOver()
    })
  }

  // Bound, as React wants.
  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener)
    return () => { this.listeners.delete(listener) }
  }

  getState = (): State => this.state

  /** How many things are in the cart. */
  get count(): number {
    return this.state.lines.reduce((sum, line) => sum + line.count, 0)
  }

  /** Get the catalog. Gives the names of what was in the cart and can't be bought like that anymore. */
  async load(): Promise<string[]> {
    this.start('load')
    try {
      const catalog = await this.send<Catalog>('GET', 'catalog')
      const dropped: string[] = []
      const lines: CartLine[] = []
      for (const line of this.state.lines) {
        const product = catalog.products.find((p) => p.id === line.product)
        if (product && this.fits(product, line.options)) {
          lines.push({ ...line, name: product.name, options: tidy(product, line.options) })
        } else {
          dropped.push(line.name)
        }
      }
      // Shown together, so nobody sees a line without its product.
      this.work.delete('load')
      this.state = { ...this.state, catalog }
      this.put({ lines, delivery: this.state.delivery && catalog.delivery !== null }, 0)
      return dropped
    } catch (e) {
      this.end('load', { problem: refusal(e) })
      return []
    }
  }

  // --- the cart ---

  /** Put something in the cart. False, and nothing happens, when the choice is not complete. */
  add(product: Product, options: Options = {}, count = 1): boolean {
    if (!this.fits(product, options)) return false
    const line = { product: product.id, name: product.name, options: tidy(product, options), count: limit(count) }
    const { lines } = this.state
    const at = lines.findIndex((l) => l.product === line.product && same(l.options, line.options))
    if (at < 0) this.put({ lines: [...lines, line] })
    else this.change(at, lines[at]!.count + line.count)
    return true
  }

  /** Set how many of a line; 0 takes it out. */
  change(index: number, count: number) {
    if (count <= 0) return this.remove(index)
    this.put({ lines: this.state.lines.map((l, i) => (i === index ? { ...l, count: limit(count) } : l)) })
  }

  remove(index: number) {
    this.put({ lines: this.state.lines.filter((_, i) => i !== index) })
  }

  clear() {
    this.put({ lines: [], code: '' })
  }

  /** Use a discount code; an empty one takes it off. `quote.code_problem` tells when it isn't valid. */
  useCode(code: string) {
    this.put({ code: code.trim() })
  }

  /** Have it delivered, or not. */
  deliver(yes: boolean) {
    this.put({ delivery: yes })
  }

  // --- for showing a product ---

  /** An amount as people write it. Without a locale: that of the browser. */
  money(cents: number, locale?: string, currency = this.state.catalog?.currency ?? 'EUR'): string {
    return new Intl.NumberFormat(locale, { style: 'currency', currency }).format(cents / 100)
  }

  /** Is this a complete choice for this product? */
  fits(product: Product, options: Options = {}): boolean {
    const known = Object.keys(options).every((name) => !options[name]!.length || product.options.some((g) => g.name === name))
    return known && product.options.every((group) => {
      const picked = options[group.name] ?? []
      if (group.pick === 'one' && picked.length !== 1) return false
      if (group.pick === 'maybe' && picked.length > 1) return false
      return new Set(picked).size === picked.length && picked.every((name) => group.choices.some((c) => c.name === name))
    })
  }

  /** What one costs. A required choice that is still open counts as the cheapest: a price to show after “from”. */
  price(product: Product, options: Options = {}): number {
    let price = product.price
    for (const { name, pick, choices } of product.options) {
      const picked = choices.filter((c) => options[name]?.includes(c.name))
      if (picked.length) price += picked.reduce((sum, c) => sum + c.more, 0)
      else if (pick === 'one' && choices.length) price += Math.min(...choices.map((c) => c.more))
    }
    return price
  }

  // --- orders ---

  /** Order what is in the cart. Throws `Refused`. After a lost connection it is safe to try again. */
  checkout(form: CheckoutForm): Promise<Placed> {
    // A second click gets the answer of the first.
    this.ordering ??= this.place(form).finally(() => { this.ordering = null })
    return this.ordering
  }

  private async place(form: CheckoutForm): Promise<Placed> {
    this.start('order')
    try {
      const { total } = await this.freshQuote()
      const order = { phone: '', address: '', note: '', wanted: '', ...form, ...this.cart(), total }
      const placed = await this.submit(order)
      this.keepToken(placed.go === null ? null : placed.token)
      if (placed.go === null) this.clear()
      return placed
    } finally {
      this.end('order')
    }
  }

  /** The quote of the cart as it is now. */
  private async freshQuote(): Promise<Quote> {
    for (;;) {
      if (!this.state.lines.length) throw new Refused('The cart is empty.', 422, { lines: 'The cart is empty.' })
      if (this.state.quote && !this.work.has('quote')) return this.state.quote
      await this.recount(0)
      if (this.state.problem) throw this.state.problem
    }
  }

  private async submit(order: object): Promise<Placed> {
    const text = JSON.stringify(order)
    // The server made nothing of what it refused, so another order gets another name.
    // Without an answer we don't know that: the name stays.
    if (!this.once || (this.refused !== null && this.refused !== text)) this.keepOnce(newOnce())
    this.refused = null
    try {
      const placed = await this.send<Placed>('POST', 'checkout', { ...order, once: this.once })
      this.keepOnce(null)
      return placed
    } catch (e) {
      const { status, fields } = refusal(e)
      // Too slow or too often says nothing about the order itself.
      if (status >= 400 && status < 500 && status !== 408 && status !== 429) this.refused = text
      if (fields['total']) void this.recount(0)
      throw e
    }
  }

  /** How an order is doing. Empties the cart once it is paid. Throws `Refused`. */
  async order(token: string): Promise<Order> {
    const order = await this.send<Order>('GET', `order?${new URLSearchParams({ token })}`)
    if (token === this.token && order.status !== 'unpaid' && order.status !== 'cancelled') {
      this.keepToken(null)
      this.clear()
    }
    return order
  }

  /** Tell how an order is doing, now and every so often, until it is done or cancelled. Gives a function to stop. */
  follow(token: string, listener: (order: Order) => void, every = 5000): () => void {
    const page = typeof document === 'undefined' ? null : document
    let timer: ReturnType<typeof setTimeout> | undefined
    let stopped = false
    let asking = false
    const look = async () => {
      clearTimeout(timer)
      if (stopped || asking || page?.hidden) return
      asking = true
      const order = await this.order(token).catch(refusal)
      asking = false
      if (stopped) return
      const over = order instanceof Refused ? order.status === 404 : order.status === 'done' || order.status === 'cancelled'
      if (over) stop()
      else timer = setTimeout(look, every)
      if (!(order instanceof Refused)) listener(order)
    }
    const stop = () => {
      stopped = true
      clearTimeout(timer)
      page?.removeEventListener('visibilitychange', look)
    }
    page?.addEventListener('visibilitychange', look)
    void look()
    return stop
  }

  // --- inside ---

  private set(change: Partial<State>) {
    this.state = { ...this.state, ...change, busy: this.work.size > 0 }
    for (const listener of this.listeners) listener()
  }

  private start(work: 'load' | 'quote' | 'order') {
    this.work.add(work)
    this.set({})
  }

  private end(work: 'load' | 'quote' | 'order', change: Partial<State> = {}) {
    this.work.delete(work)
    this.set(change)
  }

  /** What the server wants to know of the cart. */
  private cart() {
    const { lines, code, delivery } = this.state
    return { lines: lines.map(({ product, options, count }) => ({ product, options, count })), code, delivery }
  }

  /** Change the cart: keep it, show it, count it. */
  private put(cart: Partial<Cart>, wait = PAUSE) {
    const { lines, code, delivery } = { ...this.state, ...cart }
    kept(() => localStorage.setItem(this.storage, JSON.stringify({ lines, code, delivery })))
    this.state = { ...this.state, ...cart }
    void this.recount(wait)
  }

  /** Another tab changed the cart. */
  private takeOver() {
    let text: string | null
    try {
      text = localStorage.getItem(this.storage)
    } catch {
      return
    }
    this.token = kept(() => localStorage.getItem(`${this.storage}:token`))
    this.state = { ...this.state, ...cartIn(text) }
    void this.recount()
  }

  /** Ask for a quote. Only the answer to the last question counts. */
  private async recount(wait = PAUSE): Promise<void> {
    const mine = ++this.asked
    clearTimeout(this.timer)
    if (!this.state.lines.length) return this.end('quote', { quote: null, problem: null })
    this.start('quote')
    if (wait) await new Promise<void>((go) => { this.timer = setTimeout(go, wait) })
    let result: Partial<State>
    try {
      result = { quote: await this.send<Quote>('POST', 'quote', this.cart()), problem: null }
    } catch (e) {
      result = { quote: null, problem: refusal(e) }
    }
    if (mine === this.asked) this.end('quote', result)
  }

  private keepOnce(once: string | null) {
    this.once = once
    keep(() => sessionStorage, `${this.storage}:once`, once)
  }

  private keepToken(token: string | null) {
    this.token = token
    keep(() => localStorage, `${this.storage}:token`, token)
  }

  private async send<T>(method: string, path: string, body?: unknown): Promise<T> {
    let answer: Response
    try {
      answer = await fetch(`${this.url}/${path}`, {
        method,
        headers: body === undefined ? {} : { 'content-type': 'application/json' },
        body: body === undefined ? undefined : JSON.stringify(body),
        // Older browsers don't have it, and wait longer.
        signal: AbortSignal.timeout?.(TIMEOUT),
      })
    } catch {
      throw new Refused('No connection. Try again.', 0)
    }
    const data = await answer.json().catch(() => null)
    if (!answer.ok || data === null) {
      throw new Refused(data?.error ?? `Something went wrong (${answer.status}).`, answer.status, data?.fields)
    }
    return data as T
  }
}

/** Storage can be full, forbidden or missing. The shop works without it. */
function kept<T>(use: () => T): T | null {
  try {
    return use()
  } catch {
    return null
  }
}

function keep(storage: () => Storage, key: string, value: string | null) {
  kept(() => (value === null ? storage().removeItem(key) : storage().setItem(key, value)))
}

/** The cart in a stored text, without what makes no sense. */
function cartIn(text: string | null): Cart {
  const cart = kept(() => JSON.parse(text ?? 'null'))
  const lines: unknown[] = Array.isArray(cart?.lines) ? cart.lines : []
  return {
    lines: lines.filter(isLine).map((line) => ({ ...line, count: limit(line.count) })),
    code: typeof cart?.code === 'string' ? cart.code : '',
    delivery: cart?.delivery === true,
  }
}

function isLine(line: any): line is CartLine {
  return Number.isInteger(line?.product) && typeof line.name === 'string' && typeof line.count === 'number'
    && typeof line.options === 'object' && line.options !== null
    && Object.values(line.options).every((picked) => Array.isArray(picked) && picked.every((p) => typeof p === 'string'))
}

function limit(count: number): number {
  return Math.min(MOST, Math.max(1, Math.round(count) || 1))
}

/** A choice in the order of the product, without empty groups. */
function tidy(product: Product, options: Options): Options {
  const chosen: Options = {}
  for (const { name, choices } of product.options) {
    const picked = choices.map((c) => c.name).filter((choice) => options[name]?.includes(choice))
    if (picked.length) chosen[name] = picked
  }
  return chosen
}

/** The same choice, whatever the order. */
function same(a: Options, b: Options): boolean {
  const text = (options: Options) => JSON.stringify(Object.keys(options).sort().map((name) => [name, [...options[name]!].sort()]))
  return text(a) === text(b)
}

/** 32 characters by chance. `crypto.randomUUID` would do, but isn't there without https. */
function newOnce(): string {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) => byte.toString(16).padStart(2, '0')).join('')
}

function refusal(e: unknown): Refused {
  return e instanceof Refused ? e : new Refused(String(e), 0)
}
