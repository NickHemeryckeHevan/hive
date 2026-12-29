// A form that was made in the admin panel, on any page and in any frontend:
//
//   <script type="module" src="/_p/form/form.js"></script>
//   <form data-hive="contact"></form>
//
// Left empty, it shows the form as it was designed in the panel. With something in it, it is a
// container for whatever you put there: your own elements, components and classes. Then
//
//   <div data-field="email"></div>       becomes a whole field: label, input and problem;
//   <input name="email" class="…">       is that field drawn by yourself;
//   <p data-problem="email"></p>         gets what is wrong with it;
//   <div data-rest></div>                gets the questions that have no place yet, or with
//                                        data-rest="required" only what must be filled in;
//   <p data-said></p>                    says how the sending goes.
//
// A <div data-field> also takes data-look, data-hint, and classes of your own for its parts:
// data-label-class, data-input-class and data-problem-class. What has a class of your own gets
// none of ours.

export type Kind =
  | 'text' | 'long' | 'email' | 'phone' | 'number' | 'date' | 'choice' | 'several' | 'yes'

export interface Question {
  name: string
  label: string
  kind: Kind
  optional: boolean
  choices?: string[]
}

/** One thing in a form that was designed in the panel. */
export interface Block {
  kind: 'field' | 'title' | 'text' | 'line' | 'button'
  /** Of the question, for a field. */
  name?: string
  /** Of a title, a text or a button. */
  text?: string
  look?: string
  hint?: string
  width?: 'full' | 'half' | 'third'
  min?: number
  max?: number
  step?: number
}

/** What each part looks like: `{ button: { fill: '#1f6b5c', round: 20 } }`. */
export type Style = Partial<Record<string, Record<string, string | number>>>

export interface Design { blocks: Block[]; style: Style; css: string }

export interface FormInfo {
  key: string
  name: string
  questions: Question[]
  /** An empty field with this name goes in the form, where people don't see it. */
  trap: string
  design?: Design
}

export type Answers = Record<string, string | string[] | boolean>

/** The texts that are not in the panel, for a site in another language. */
export interface Words {
  send: string
  sending: string
  optional: string
  choose: string
  wrong: string
  offline: string
  less: string
  more: string
}

const WORDS: Words = {
  send: 'Send',
  sending: 'Sending…',
  optional: 'optional',
  choose: 'Choose…',
  wrong: 'Look at the marked questions.',
  offline: 'That did not work. Try again in a moment.',
  less: 'Less',
  more: 'More',
}

/** Why it was not sent, with a problem for each question by its name. */
export class FormProblem extends Error {
  fields: Record<string, string>
  constructor(message: string, fields: Record<string, string> = {}) {
    super(message)
    this.fields = fields
  }
}

async function ask(path: string, key: string, body?: Answers): Promise<any> {
  let answer: Response
  try {
    answer = await fetch(`/_p/form/${path}?key=${encodeURIComponent(key)}`, body && {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(body),
    })
  } catch {
    throw new FormProblem('')
  }
  const said = await answer.json().catch(() => ({}))
  if (!answer.ok) throw new FormProblem(said.error ?? '', said.fields)
  return said
}

export const getForm = (key: string): Promise<FormInfo> => ask('form', key)

/** Gives the text to thank with. */
export const sendForm = async (key: string, answers: Answers): Promise<string> =>
  (await ask('send', key, answers)).thanks

/** `form.name` is the field that is called `name`, if there is one. This is always the real one. */
const plain = (form: HTMLFormElement): HTMLFormElement => new Proxy(form, {
  get(_, key) {
    const value = Reflect.get(HTMLFormElement.prototype, key, form)
    return typeof value === 'function' ? value.bind(form) : value
  },
})

type Set = Record<string, string | number | boolean | undefined>

function el(name: string, set: Set = {}, ...inside: (Node | string)[]): HTMLElement {
  const made = document.createElement(name)
  for (const [key, value] of Object.entries(set)) {
    if (value !== undefined && value !== false) made.setAttribute(key, value === true ? '' : String(value))
  }
  made.append(...inside)
  return made
}

const TYPES: Partial<Record<Kind, string>> = { email: 'email', phone: 'tel', date: 'date' }
const FILL: Partial<Record<Kind, string>> = { email: 'email', phone: 'tel' }

/** How a question can look; the first is what it is without a choice. */
export const LOOKS: Record<Kind, string[]> = {
  text: ['box'], long: ['box'], email: ['box'], phone: ['box'], date: ['box'],
  number: ['box', 'counter', 'slider', 'stars'],
  choice: ['list', 'buttons', 'cards', 'dots'],
  several: ['ticks', 'buttons', 'cards'],
  yes: ['tick', 'switch'],
}

export interface FieldOptions {
  look?: string
  hint?: string
  min?: number
  max?: number
  step?: number
  labelClass?: string
  inputClass?: string
  problemClass?: string
}

let count = 0

/** Everything of one question, to put in `place`. */
export function drawField(place: HTMLElement, q: Question, words: Words = WORDS, options: FieldOptions = {}): void {
  const id = `form-${++count}`
  const look = LOOKS[q.kind].includes(options.look ?? '') ? options.look! : LOOKS[q.kind][0]!
  const input = options.inputClass
  const same = { name: q.name, 'aria-describedby': `${id}-problem`, 'aria-required': q.optional ? undefined : 'true' }
  const name = [q.label, ...(q.optional ? [' ', el('small', { class: 'form-optional' }, `(${words.optional})`)] : [])]
  const problem = el('p', { class: options.problemClass || 'form-problem', id: `${id}-problem`, 'data-problem': q.name, hidden: true })
  const label = (tag: string, set: Set = {}) => el(tag, { class: options.labelClass || 'form-label', ...set }, ...name)
  const min = options.min ?? (look === 'stars' ? 1 : 0)
  const max = options.max ?? (look === 'stars' ? 5 : look === 'slider' ? 10 : undefined)
  const step = options.step ?? 1
  const hint = options.hint || undefined

  // Several inputs with one question above them.
  const group = (type: string, choices: string[], draw: (choice: string, one: HTMLElement) => HTMLElement) => {
    const all = choices.map((choice) => draw(choice, el('input', { type, value: choice, ...same })))
    const box = el('div', { class: input || `form-${look}` }, ...all)
    return [el('fieldset', { class: 'form-group' }, label('legend'), box, problem)]
  }
  const row = (choice: string, one: HTMLElement) => el('label', { class: 'form-option' }, one, el('span', {}, choice))

  let drawn: HTMLElement[]
  if (look === 'stars') {
    const stars = Array.from({ length: Math.max(1, Math.min(10, max!)) }, (_, i) => String(i + 1))
    drawn = group('radio', stars, (star, one) => {
      one.setAttribute('aria-label', `${star} / ${stars.length}`)
      return el('label', { class: 'form-star' }, one)
    })
  } else if (q.kind === 'several' || (q.kind === 'choice' && look !== 'list')) {
    drawn = group(q.kind === 'several' ? 'checkbox' : 'radio', q.choices ?? [], row)
  } else if (q.kind === 'yes') {
    const tick = el('input', { type: 'checkbox', id, role: look === 'switch' ? 'switch' : undefined, class: input || `form-${look}`, value: 'yes', ...same })
    drawn = [el('div', { class: 'form-yes' }, tick, label('label', { for: id })), problem]
  } else if (look === 'slider') {
    // It has no name, and so no answer, until someone moves it.
    const { name: _, ...rest } = same
    const slide = el('input', { type: 'range', id, class: input || 'form-range', min, max, step, 'data-question': q.name, ...rest }) as HTMLInputElement
    const shown = el('output', { class: 'form-value', for: id }, '–')
    slide.addEventListener('input', () => { slide.name = q.name; shown.textContent = slide.value })
    drawn = [label('label', { for: id }), el('div', { class: 'form-slider' }, slide, shown), problem]
  } else if (look === 'counter') {
    const number = el('input', { id, class: input || 'form-input', inputmode: 'decimal', autocomplete: 'off', ...same }) as HTMLInputElement
    const add = (by: number) => () => {
      const now = Number(number.value.replace(',', '.'))
      const next = number.value.trim() && Number.isFinite(now) ? now + by : by > 0 ? Math.max(min, step) : min
      number.value = String(Number(Math.min(max ?? Infinity, Math.max(min, next)).toFixed(6)))
      number.dispatchEvent(new Event('input', { bubbles: true }))
    }
    const button = (text: string, word: string, by: number) => {
      const made = el('button', { type: 'button', class: 'form-step', 'aria-label': `${word}: ${q.label}` }, text)
      made.addEventListener('click', add(by))
      return made
    }
    drawn = [label('label', { for: id }),
      el('div', { class: 'form-counter' }, button('−', words.less, -step), number, button('+', words.more, step)), problem]
  } else {
    const set = { id, class: input || 'form-input', ...same }
    const box = q.kind === 'long' ? el('textarea', { rows: 5, maxlength: 5000, placeholder: hint, ...set })
      : q.kind === 'choice' ? el('select', set, el('option', { value: '' }, hint ?? words.choose), ...(q.choices ?? []).map((c) => el('option', { value: c }, c)))
      : el('input', { type: TYPES[q.kind] ?? 'text', maxlength: 300, autocomplete: FILL[q.kind], placeholder: hint, inputmode: q.kind === 'number' ? 'decimal' : undefined, ...set })
    drawn = [label('label', { for: id }), box, problem]
  }
  if (!place.className) place.className = 'form-field'
  place.replaceChildren(...drawn)
}

/** Put the styling of the panel on a form, as variables that form.css reads. */
export function applyStyle(form: HTMLElement, design: Design): void {
  for (const name of Array.from(form.style)) if (name.startsWith('--form-')) form.style.removeProperty(name)
  for (const [part, set] of Object.entries(design.style)) {
    for (const [what, value] of Object.entries(set ?? {})) {
      form.style.setProperty(`--form-${part}-${what}`, typeof value === 'number' ? `${value}px` : value)
    }
  }
}

const sheets = new Map<string, CSSStyleSheet>()

/** CSS that someone wrote in the panel. It only works inside this form. */
export function applyCss(key: string, css: string): void {
  let sheet = sheets.get(key)
  if (!sheet) {
    if (!css) return
    sheets.set(key, sheet = new CSSStyleSheet())
    document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet]
  }
  sheet.replaceSync(css && `[data-hive="${key}"] { ${css} }`)
  // A bracket too many would let it out of the form.
  if (sheet.cssRules.length > 1) sheet.replaceSync('')
}

/** The form as it was designed in the panel. Gives the element of each block. */
export function drawDesign(form: HTMLElement, info: FormInfo, words: Words = WORDS): HTMLElement[] {
  const blocks = info.design?.blocks.length ? info.design.blocks : standard(info)
  const drawn = blocks.flatMap((block) => {
    const question = info.questions.find((q) => q.name === block.name)
    if (block.kind === 'field' && !question) return []
    const made = block.kind === 'line' ? el('hr', { class: 'form-line' })
      : block.kind === 'title' ? el('h2', { class: 'form-title' }, block.text ?? '')
      : block.kind === 'text' ? el('p', { class: 'form-text' }, block.text ?? '')
      : block.kind === 'button' ? el('button', { type: 'submit', class: 'form-button' }, block.text || words.send)
      : el('div', { 'data-field': block.name })
    if (block.kind === 'field') drawField(made, question!, words, block)
    return [el('div', { class: `form-block form-${block.width ?? 'full'}` }, made)]
  })
  form.replaceChildren(...drawn)
  return drawn
}

/** All questions and a button, for a form that nobody designed. */
export const standard = (info: FormInfo): Block[] =>
  [...info.questions.map((q): Block => ({ kind: 'field', name: q.name })), { kind: 'button' }]

const known = new WeakSet<HTMLFormElement>()
const named = (name: string) => `[name="${CSS.escape(name)}"]`

export interface ConnectOptions {
  words?: Partial<Words>
}

/** Make a <form> work. Safe to call twice. */
export async function connect(raw: HTMLFormElement, key: string, options: ConnectOptions = {}): Promise<void> {
  if (known.has(raw)) return
  known.add(raw)
  const form = plain(raw)
  const words = { ...WORDS, ...options.words }
  form.setAttribute('data-hive', key)
  form.setAttribute('novalidate', '')
  const empty = !form.firstElementChild && !form.textContent?.trim()

  let info: FormInfo | null = null
  let busy = false
  const say = (text: string) => {
    let place = form.querySelector('[data-said]')
    if (!place && text) {
      place = el('p', { 'data-said': true, class: 'form-said' })
      const button = Array.from(form.children).filter((child) => child.matches('.form-block') && child.querySelector('[type=submit]')).at(-1)
      // Between the last question and the button, or at the end of what is not ours.
      if (button) button.before(place)
      else form.append(place)
    }
    if (!place) return
    place.setAttribute('role', 'status')
    if (place.textContent !== text) place.textContent = text
  }
  /** Say what is wrong with a question, or that nothing is. */
  const mark = (name: string, problem: string) => {
    for (const place of form.querySelectorAll<HTMLElement>(`[data-problem="${CSS.escape(name)}"]`)) {
      place.textContent = problem
      place.hidden = !problem
    }
    for (const input of form.querySelectorAll(`${named(name)}, [data-question="${CSS.escape(name)}"]`)) {
      if (problem) input.setAttribute('aria-invalid', 'true')
      else input.removeAttribute('aria-invalid')
    }
  }
  /** Fill in the elements that wait for something. Your frontend can add them at any time. */
  const fill = () => {
    if (!info) return
    const has = (q: Question) => form.querySelector(`${named(q.name)}, [data-field="${CSS.escape(q.name)}"]`)
    const missing = info.questions.filter((q) => !has(q))
    const rest = form.querySelector<HTMLElement>('[data-rest]')
    const placed = missing.filter((q) => !q.optional || rest?.dataset['rest'] !== 'required')
    if (rest && placed.length) {
      if (!rest.className) rest.className = 'form-rest'
      rest.append(...placed.map((q) => el('div', { 'data-field': q.name })))
    }
    for (const place of form.querySelectorAll<HTMLElement>('[data-field]:empty')) {
      const question = info.questions.find((q) => q.name === place.dataset['field'])
      if (!question) {
        console.warn(`The form “${key}” has no question “${place.dataset['field']}”. It has: ${info.questions.map((q) => q.name).join(', ')}`)
        place.append(' ')
        continue
      }
      // It has a place of its own now.
      if (rest && !rest.contains(place)) rest.querySelector(`[data-field="${CSS.escape(question.name)}"]`)?.remove()
      const { look, hint, min, max, step, labelClass, inputClass, problemClass } = place.dataset
      const number = (text?: string) => text === undefined ? undefined : Number(text)
      drawField(place, question, words, { look, hint, min: number(min), max: number(max), step: number(step), labelClass, inputClass, problemClass })
    }
  }

  form.addEventListener('input', (event) => {
    const input = event.target as HTMLInputElement
    const name = input.name || input.dataset['question']
    if (name) mark(name, '')
    if (!busy && !form.querySelector('[aria-invalid=true]')) say('')
  })
  form.addEventListener('submit', async (event) => {
    event.preventDefault()
    if (busy || !info) return
    const missing = info.questions.filter((q) => !q.optional && !form.querySelector(`${named(q.name)}, [data-problem="${CSS.escape(q.name)}"]`))
    if (missing.length) console.warn(`The form “${key}” has no place for: ${missing.map((q) => q.name).join(', ')}. Add <div data-rest></div>.`)
    busy = true
    form.setAttribute('aria-busy', 'true')
    say(words.sending)
    for (const q of info.questions) mark(q.name, '')
    const filled = new FormData(raw)
    const answers: Answers = { [info.trap]: String(filled.get(info.trap) ?? '') }
    for (const q of info.questions) {
      const all = filled.getAll(q.name).map(String)
      answers[q.name] = q.kind === 'several' ? all : q.kind === 'yes' ? all.some((a) => a && a !== 'false') : all[0] ?? ''
    }
    try {
      const thanks = el('p', { class: 'form-thanks', tabindex: -1 }, await sendForm(key, answers))
      // Your frontend may still hold what was here, so it stays and is only hidden.
      form.setAttribute('data-sent', '')
      form.append(thanks)
      thanks.focus()
      form.dispatchEvent(new CustomEvent('hive:sent', { bubbles: true, detail: { key } }))
    } catch (e) {
      const why = e instanceof FormProblem ? e : new FormProblem('')
      const wrong = info.questions.filter((q) => why.fields[q.name])
      for (const q of wrong) mark(q.name, why.fields[q.name]!)
      say(wrong.length ? words.wrong : why.message || words.offline)
      const first = form.querySelector<HTMLElement>('[aria-invalid=true]:not([type=hidden])')
      first?.focus()
    } finally {
      busy = false
      form.removeAttribute('aria-busy')
    }
  })

  try {
    ;[info] = await Promise.all([getForm(key), addCss()])
  } catch (e) {
    say((e as Error).message || words.offline)
    return
  }
  if (info.design) {
    applyStyle(form, info.design)
    applyCss(key, info.design.css)
  }
  if (empty) {
    drawDesign(form, info, words)
    // What must be answered can't be left out, or nobody could send it.
    const rest = el('div', { class: 'form-block form-full form-rest', 'data-rest': 'required' })
    const button = form.querySelector('.form-block:has(> .form-button)')
    if (button) button.before(rest)
    else form.append(rest)
  }
  fill()
  // Only programs fill this in.
  form.append(el('div', { hidden: true }, el('input', { type: 'text', name: info.trap, tabindex: -1, autocomplete: 'off' })))
  new MutationObserver(fill).observe(raw, { childList: true, subtree: true })
}

let css: Promise<void> | null = null

/** form.css, once. The form waits for it, so it never shows without its looks. */
function addCss(): Promise<void> {
  return css ??= new Promise((done) => {
    if (document.querySelector('link[href$="/_p/form/form.css"]')) return done()
    const link = el('link', { rel: 'stylesheet', href: '/_p/form/form.css' })
    link.addEventListener('load', () => done())
    link.addEventListener('error', () => done())
    // First, so the styles of the site itself win.
    document.head.prepend(link)
  })
}

/** Every <form data-hive="…"> of the page, also those that your frontend adds later. */
export function connectAll(): void {
  const look = () => {
    for (const form of document.querySelectorAll<HTMLFormElement>('form[data-hive]')) {
      void connect(form, form.getAttribute('data-hive')!)
    }
  }
  look()
  new MutationObserver(look).observe(document.documentElement, { childList: true, subtree: true })
}
