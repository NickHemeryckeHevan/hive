import assert from 'node:assert/strict'
import { afterEach, beforeEach, test } from 'node:test'
import { Refused, Shop } from './hexashop.ts'
import type { Catalog, CheckoutForm, Options, Product } from './hexashop.ts'

const FERN: Product = {
  id: 1, name: 'Fern', group: 'Indoor', about: '', image: '', price: 1000, left: null,
  options: [
    { name: 'Size', pick: 'one', choices: [{ name: 'Small', more: 100 }, { name: 'Large', more: 500 }] },
    { name: 'Pot', pick: 'maybe', choices: [{ name: 'Clay', more: 300 }, { name: 'Zinc', more: 400 }] },
    { name: 'Extra', pick: 'many', choices: [{ name: 'Soil', more: 50 }, { name: 'Food', more: 70 }] },
  ],
}
const CACTUS: Product = { ...FERN, id: 2, name: 'Cactus', price: 400, options: [] }
const CATALOG: Catalog = {
  currency: 'EUR', paused: null, minimum: 0, delivery: { price: 500, free_from: null },
  methods: [{ key: 'pickup', label: 'Pay when you get it' }], products: [FERN, CACTUS],
}
const FORM: CheckoutForm = { name: 'Ada', email: 'ada@example.com', method: 'pickup' }

interface Asked { path: string; body: any; answer: (data: unknown, status?: number) => void; fail: () => void }

class FakeStorage {
  items = new Map<string, string>()
  getItem(key: string) { return this.items.get(key) ?? null }
  setItem(key: string, value: string) { this.items.set(key, value) }
  removeItem(key: string) { this.items.delete(key) }
}

const world = globalThis as any
let asked: Asked[] = []
/** What the server answers by itself; undefined leaves the question open for the test. */
let server: (path: string, body: any) => unknown
let storage: FakeStorage
let stops: (() => void)[] = []

const quoteOf = (body: any) => ({
  lines: [], sum: 0, discount: 0, delivery: 0, vat: [], code_problem: null,
  total: body.lines.reduce((sum: number, l: any) => sum + l.count * 100, 0),
})

function define(name: string, value: unknown) {
  Object.defineProperty(globalThis, name, { value, configurable: true, writable: true })
}

beforeEach(() => {
  asked = []
  stops = []
  storage = new FakeStorage()
  define('localStorage', storage)
  define('sessionStorage', new FakeStorage())
  define('window', new EventTarget())
  server = (path, body) => (path === 'catalog' ? CATALOG : path === 'quote' ? quoteOf(body) : undefined)
  define('fetch', (url: string, init: RequestInit) => new Promise((resolve, reject) => {
    const path = url.replace('/_p/shop/', '')
    const body = init.body ? JSON.parse(String(init.body)) : undefined
    const answer = (data: unknown, status = 200) => resolve(new Response(JSON.stringify(data), { status }))
    const fail = () => reject(new TypeError('network'))
    asked.push({ path, body, answer, fail })
    const data = server(path, body)
    if (data !== undefined) answer(data)
  }))
})

afterEach(() => {
  for (const stop of stops) stop()
  for (const name of ['localStorage', 'sessionStorage', 'window', 'document']) delete world[name]
})

const sleep = (ms: number) => new Promise((go) => setTimeout(go, ms))
const all = (path: string) => asked.filter((a) => a.path === path)

async function until(right: () => boolean) {
  for (let i = 0; i < 200; i++) {
    if (right()) return
    await sleep(5)
  }
  assert.fail(`waited too long for ${right}`)
}

/** A shop with a cactus in the cart, and counted. */
async function filled(): Promise<Shop> {
  const shop = new Shop()
  await shop.load()
  shop.add(CACTUS)
  await until(() => !shop.state.busy)
  return shop
}

/** Try to order; gives the question to the server and what comes of it. */
async function trying(shop: Shop, form = FORM) {
  const before = all('checkout').length
  const result = shop.checkout(form).catch((e: Refused) => e)
  await until(() => all('checkout').length > before)
  return { ask: all('checkout').at(-1)!, result }
}

test('the same choice becomes one line, whatever the order', () => {
  const shop = new Shop()
  assert.equal(shop.add(FERN, { Size: ['Small'], Extra: ['Soil', 'Food'] }), true)
  shop.add(FERN, { Extra: ['Food', 'Soil'], Pot: [], Size: ['Small'] }, 2)
  shop.add(FERN, { Size: ['Large'] })
  assert.deepEqual(shop.state.lines.map((l) => l.count), [3, 1])
  assert.deepEqual(shop.state.lines[0]!.options, { Size: ['Small'], Extra: ['Soil', 'Food'] })
  assert.equal(shop.count, 4)
  shop.clear()
})

test('counts stay between 1 and 99, and 0 takes a line out', () => {
  const shop = new Shop()
  shop.add(CACTUS, {}, 98)
  shop.add(CACTUS, {}, 5)
  assert.equal(shop.count, 99)
  shop.change(0, 1000)
  assert.equal(shop.count, 99)
  shop.change(0, NaN)
  assert.equal(shop.count, 1)
  shop.change(0, 0)
  assert.deepEqual(shop.state.lines, [])
})

test('a choice fits by the rules of pick', () => {
  const shop = new Shop()
  assert.equal(shop.fits(CACTUS), true)
  assert.equal(shop.fits(FERN, { Size: ['Small'] }), true)
  assert.equal(shop.fits(FERN, { Size: ['Small'], Pot: ['Clay'], Extra: ['Soil', 'Food'], Colour: [] }), true)
  const incomplete: Options[] = [
    {}, { Size: [] }, { Size: ['Small', 'Large'] }, { Size: ['Huge'] }, { Size: ['Small'], Pot: ['Clay', 'Zinc'] },
    { Size: ['Small'], Extra: ['Soil', 'Soil'] }, { Size: ['Small'], Colour: ['Red'] },
  ]
  for (const wrong of incomplete) {
    assert.equal(shop.fits(FERN, wrong), false, JSON.stringify(wrong))
    assert.equal(shop.add(FERN, wrong), false)
  }
  assert.equal(shop.count, 0)
})

test('prices and money', () => {
  const shop = new Shop()
  assert.equal(shop.price(FERN), 1100, 'from: with the cheapest size')
  assert.equal(shop.price(FERN, { Size: ['Large'], Extra: ['Soil', 'Food'] }), 1620)
  assert.equal(shop.money(1250, 'en-IE'), '€12.50')
  assert.equal(shop.money(1250, 'en-US', 'USD'), '$12.50')
})

test('the state is replaced on every change, until unsubscribed', () => {
  const shop = new Shop()
  const seen = new Set([shop.getState()])
  const stop = shop.subscribe(() => seen.add(shop.state))
  shop.add(CACTUS)
  shop.remove(0)
  assert.equal(seen.size, 3)
  stop()
  shop.deliver(true)
  assert.equal(seen.size, 3)
})

test('quick changes give one quote, and an empty cart none', async () => {
  const shop = await filled()
  assert.equal(all('quote').length, 1)
  shop.change(0, 2)
  shop.change(0, 3)
  shop.useCode(' SPRING ')
  shop.deliver(true)
  assert.equal(shop.state.busy, true)
  await until(() => !shop.state.busy)
  assert.equal(all('quote').length, 2)
  assert.deepEqual(asked.at(-1)!.body, { lines: [{ product: 2, options: {}, count: 3 }], code: 'SPRING', delivery: true })
  assert.equal(shop.state.quote!.total, 300)

  shop.change(0, 4)
  shop.clear()
  assert.equal(shop.state.quote, null)
  assert.equal(shop.state.busy, false)
  await sleep(200)
  assert.equal(all('quote').length, 2)
})

test('an older quote never replaces a newer one', async () => {
  const shop = await filled()
  server = () => undefined
  shop.change(0, 2)
  await until(() => all('quote').length === 2)
  shop.change(0, 3)
  await until(() => all('quote').length === 3)
  const [, older, newer] = all('quote')
  newer!.answer(quoteOf(newer!.body))
  await until(() => !shop.state.busy)
  older!.answer(quoteOf(older!.body))
  await sleep(10)
  assert.equal(shop.state.quote!.total, 300)
})

test('an older answer or failure does not end the counting', async () => {
  const shop = await filled()
  server = () => undefined
  shop.change(0, 2)
  await until(() => all('quote').length === 2)
  shop.change(0, 3)
  all('quote')[1]!.fail()
  await sleep(10)
  assert.equal(shop.state.busy, true)
  assert.equal(shop.state.problem, null)
  shop.clear()
})

test('a refused quote is a problem, until the next one', async () => {
  const shop = await filled()
  server = () => undefined
  shop.change(0, 9)
  await until(() => all('quote').length === 2)
  asked.at(-1)!.answer({ error: 'Not enough left.', status: 422, fields: { 'stock:2': 'Only 3 left.' } }, 422)
  await until(() => !shop.state.busy)
  assert.equal(shop.state.quote, null)
  assert.equal(shop.state.problem!.status, 422)
  assert.deepEqual(shop.state.problem!.fields, { 'stock:2': 'Only 3 left.' })
  server = (_, body) => quoteOf(body)
  shop.change(0, 3)
  await until(() => !shop.state.busy)
  assert.equal(shop.state.problem, null)
})

test('the cart is kept, and what is gone is dropped by name', async () => {
  const first = new Shop()
  first.add(CACTUS, {}, 2)
  first.add(FERN, { Size: ['Small'] })
  first.add(FERN, { Size: ['Large'] })
  first.useCode('SPRING')
  first.deliver(true)

  const small = { ...FERN, name: 'Tree fern', options: [{ ...FERN.options[0]!, choices: [{ name: 'Large', more: 0 }] }] }
  server = (path, body) => (path === 'catalog' ? { ...CATALOG, delivery: null, products: [small] } : quoteOf(body))
  const shop = new Shop()
  assert.equal(shop.count, 4)
  assert.equal(shop.state.code, 'SPRING')
  assert.deepEqual(await shop.load(), ['Cactus', 'Fern'])
  assert.deepEqual(shop.state.lines, [{ product: 1, name: 'Tree fern', options: { Size: ['Large'] }, count: 1 }])
  assert.equal(shop.state.delivery, false)
  await until(() => shop.state.quote !== null)
  assert.equal(new Shop().count, 1)
  first.clear()
})

test('without a catalog there is a problem, and the cart stays', async () => {
  const first = new Shop()
  first.add(CACTUS)
  server = () => undefined
  const shop = new Shop()
  const loading = shop.load()
  asked.at(-1)!.fail()
  assert.deepEqual(await loading, [])
  assert.equal(shop.state.problem!.status, 0)
  assert.equal(shop.state.busy, false)
  assert.equal(shop.count, 1)
  first.clear()
})

test('storage that holds nonsense', () => {
  for (const text of ['', '{', 'null', '7', '{"lines":7}', '{"lines":[null,7,{"product":"x"},{"product":1,"name":"a","count":1,"options":{"b":7}}]}']) {
    storage.setItem('hexashop', text)
    assert.deepEqual(new Shop().state.lines, [], text)
  }
  storage.setItem('hexashop', '{"lines":[{"product":2,"name":"Cactus","options":{},"count":1e9}],"code":7,"delivery":"x"}')
  const { state } = new Shop()
  assert.deepEqual([state.lines[0]!.count, state.code, state.delivery], [99, '', false])
})

test('storage that refuses, and no window', async () => {
  const refuses = { configurable: true, get() { throw new Error('denied') } }
  Object.defineProperty(globalThis, 'localStorage', refuses)
  Object.defineProperty(globalThis, 'sessionStorage', refuses)
  delete world.window
  const shop = await filled()
  const { ask, result } = await trying(shop)
  ask.answer({ token: 't', number: 1, go: null })
  assert.deepEqual(await result, { token: 't', number: 1, go: null })
  assert.equal(shop.count, 0)
})

test('a change in another tab is taken over', async () => {
  const shop = await filled()
  const other = new Shop()
  other.change(0, 5)
  const tell = (key: string | null) => world.window.dispatchEvent(Object.assign(new Event('storage'), { key }))
  tell('something-else')
  assert.equal(shop.count, 1)
  tell('hexashop')
  assert.equal(shop.count, 5)
  await until(() => shop.state.quote?.total === 500)
  storage.items.clear()
  tell(null)
  assert.equal(shop.count, 0)
})

test('a page the browser kept takes over the cart when it comes back', async () => {
  const shop = await filled()
  storage.setItem('hexashop', '{"lines":[]}')
  world.window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true }))
  assert.equal(shop.count, 0)
})

test('an order without a payment empties the cart', async () => {
  const shop = await filled()
  const { ask, result } = await trying(shop, { ...FORM, note: 'Ring twice' })
  const { once, ...rest } = ask.body
  assert.match(once, /^[0-9a-f]{32}$/)
  assert.deepEqual(rest, {
    ...FORM, phone: '', address: '', wanted: '', note: 'Ring twice', total: 100,
    lines: [{ product: 2, options: {}, count: 1 }], code: '', delivery: false,
  })
  assert.equal(shop.state.busy, true)
  ask.answer({ token: 't', number: 12, go: null })
  assert.deepEqual(await result, { token: 't', number: 12, go: null })
  assert.equal(shop.count, 0)
  assert.equal(shop.state.busy, false)

  shop.add(CACTUS)
  const next = await trying(shop)
  assert.notEqual(next.ask.body.once, once, 'a new order')
  next.ask.answer({ token: 'u', number: 13, go: null })
  await next.result
})

test('a second click is the same order', async () => {
  const shop = await filled()
  const first = shop.checkout(FORM)
  assert.equal(shop.checkout(FORM), first)
  await until(() => all('checkout').length > 0)
  asked.at(-1)!.answer({ token: 't', number: 12, go: null })
  await first
  assert.equal(all('checkout').length, 1)
})

test('without an answer the order keeps its name, also when it changes or the page is loaded again', async () => {
  const shop = await filled()
  const lost = await trying(shop)
  lost.ask.fail()
  assert.equal(((await lost.result) as Refused).status, 0)
  assert.equal(shop.count, 1)

  const again = await trying(shop, { ...FORM, note: 'Hello' })
  assert.equal(again.ask.body.once, lost.ask.body.once)
  again.ask.answer({ error: 'Oops', status: 500 }, 500)
  await again.result

  const reloaded = new Shop()
  const third = await trying(reloaded)
  assert.equal(third.ask.body.once, lost.ask.body.once)
  third.ask.answer({ error: 'Slow down', status: 429 }, 429)
  await third.result

  const fourth = await trying(reloaded, { ...FORM, name: 'Bo' })
  assert.equal(fourth.ask.body.once, lost.ask.body.once)
  fourth.ask.answer({ token: 't', number: 1, go: null })
  await fourth.result
})

test('after a refusal another order gets another name, the same order does not', async () => {
  const shop = await filled()
  const refuse = async (form: CheckoutForm) => {
    const { ask, result } = await trying(shop, form)
    ask.answer({ error: 'Look again.', status: 422, fields: { email: 'This is no address.' } }, 422)
    const refused = await result as Refused
    assert.ok(refused instanceof Refused)
    assert.equal(refused.fields['email'], 'This is no address.')
    return ask.body.once
  }
  const first = await refuse(FORM)
  assert.equal(await refuse(FORM), first)
  const second = await refuse({ ...FORM, email: 'ada@example.org' })
  assert.notEqual(second, first)
  shop.change(0, 2)
  assert.notEqual(await refuse({ ...FORM, email: 'ada@example.org' }), second)

  // Refused, sent again as it was, and no answer: this one can have arrived.
  const lost = await trying(shop, { ...FORM, email: 'ada@example.org' })
  lost.ask.fail()
  await lost.result
  assert.equal(await refuse(FORM), lost.ask.body.once)
})

test('an order waits for the quote of the cart as it is', async () => {
  const shop = await filled()
  shop.change(0, 4)
  const { ask, result } = await trying(shop)
  assert.equal(ask.body.total, 400)
  assert.equal(ask.body.lines[0].count, 4)
  assert.equal(all('quote').length, 2)
  ask.answer({ token: 't', number: 1, go: null })
  await result
})

test('without a quote or a cart there is no order', async () => {
  const shop = await filled()
  server = () => undefined
  shop.change(0, 2)
  const result = shop.checkout(FORM).catch((e: Refused) => e)
  await until(() => all('quote').length === 2)
  asked.at(-1)!.fail()
  assert.equal(((await result) as Refused).status, 0)
  shop.clear()
  await assert.rejects(shop.checkout(FORM), (e: Refused) => 'lines' in e.fields)
  assert.equal(all('checkout').length, 0)
  assert.equal(shop.state.busy, false)
})

test('when the price changed there is a new quote', async () => {
  const shop = await filled()
  const { ask, result } = await trying(shop)
  server = (_, body) => ({ ...quoteOf(body), total: 150 })
  ask.answer({ error: 'The price changed.', status: 422, fields: { total: 'The price changed.' } }, 422)
  await result
  await until(() => shop.state.quote?.total === 150)
})

test('with a payment the cart stays until it is paid', async () => {
  const shop = await filled()
  const { ask, result } = await trying(shop)
  ask.answer({ token: 't/1', number: 12, go: 'https://pay.example/1' })
  await result
  assert.equal(shop.count, 1)

  // Back from the payment page.
  const back = new Shop()
  let status = 'unpaid'
  server = (path, body) => (path.startsWith('order') ? { status } : quoteOf(body))
  await back.order('t/1')
  assert.equal(asked.at(-1)!.path, 'order?token=t%2F1')
  assert.equal(back.count, 1)
  status = 'cancelled'
  await back.order('t/1')
  assert.equal(back.count, 1)
  status = 'new'
  await back.order('another')
  assert.equal(back.count, 1)
  await back.order('t/1')
  assert.equal(back.count, 0)
  assert.equal(new Shop().count, 0)

  back.add(CACTUS)
  await back.order('t/1')
  assert.equal(back.count, 1, 'a new cart is left alone')
  back.clear()
})

test('following an order until it is done', async () => {
  const shop = new Shop()
  const answers: unknown[] = [{ status: 'new' }, null, { status: 'ready' }, { status: 'done' }]
  server = () => answers.shift()
  define('fetch', ((real) => (url: string, init: RequestInit) => (
    answers[0] === null ? (answers.shift(), Promise.reject(new TypeError('network'))) : real(url, init)
  ))(world.fetch))
  const seen: string[] = []
  stops.push(shop.follow('t', (order) => seen.push(order.status), 5))
  await until(() => seen.includes('done'))
  const { length } = asked
  await sleep(30)
  assert.deepEqual(seen, ['new', 'ready', 'done'])
  assert.equal(asked.length, length)
})

test('following stops when asked, and when there is no such order', async () => {
  const shop = new Shop()
  server = () => ({ status: 'busy' })
  let seen = 0
  const stop = shop.follow('t', () => { if (++seen === 2) stop() }, 5)
  await sleep(50)
  assert.equal(seen, 2)

  server = () => undefined
  stops.push(shop.follow('t', () => seen++, 5))
  const { length } = asked
  asked.at(-1)!.answer({ error: 'Not Found', status: 404 }, 404)
  await sleep(30)
  assert.equal(asked.length, length)
  assert.equal(seen, 2)
})

test('following rests while the page is hidden', async () => {
  const page = Object.assign(new EventTarget(), { hidden: true })
  define('document', page)
  server = () => ({ status: 'busy' })
  const show = (hidden: boolean) => {
    page.hidden = hidden
    page.dispatchEvent(new Event('visibilitychange'))
  }
  stops.push(new Shop().follow('t', () => {}, 20))
  await sleep(50)
  assert.equal(asked.length, 0)
  show(false)
  assert.equal(asked.length, 1)
  await until(() => asked.length === 2)
  await sleep(5)
  show(true)
  const { length } = asked
  await sleep(60)
  assert.equal(asked.length, length)
  show(false)
  assert.equal(asked.length, length + 1)
})
