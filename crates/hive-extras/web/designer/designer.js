// The page where people design a form. The form on it is drawn by the same code as on the site.
import { LOOKS, applyCss, applyStyle, drawDesign, standard } from './form.js'

const $ = (id) => document.getElementById(id)

function el(name, set = {}, ...inside) {
  const made = document.createElement(name)
  for (const [key, value] of Object.entries(set)) {
    if (key.startsWith('on')) made.addEventListener(key.slice(2), value)
    else if (value !== undefined && value !== false) made.setAttribute(key, value === true ? '' : value)
  }
  made.append(...inside)
  return made
}

/** What can be set of each part. The server knows the same list (`design.rs`). */
const COLOR = (label) => ({ label, color: true })
const SIZE = (label, min, max, now) => ({ label, min, max, now })
const ONE = (label, choices) => ({ label, choices })
const WEIGHT = ONE('Letters', { 400: 'Normal', 600: 'Half bold', 700: 'Bold' })
const ALIGN = ONE('Side', { center: 'Middle', end: 'Right' })
const SHADOW = ONE('Shadow', { '0 1px 3px #0003': 'Small', '0 8px 24px #0002': 'Soft' })
const PARTS = {
  button: ['Button', {
    fill: COLOR('Colour'), color: COLOR('Text'), round: SIZE('Corners', 0, 40, 6), pad: SIZE('Space', 0, 40, 11),
    size: SIZE('Text size', 10, 32, 16), weight: WEIGHT, border: SIZE('Line', 0, 8, 0), line: COLOR('Line colour'),
    width: ONE('Width', { '100%': 'As wide as the form' }), shadow: SHADOW,
  }],
  input: ['Input', {
    fill: COLOR('Colour'), color: COLOR('Text'), line: COLOR('Line colour'), border: SIZE('Line', 0, 8, 1),
    sides: ONE('Line around', { '0 0 2px': 'Only below' }), round: SIZE('Corners', 0, 40, 6), pad: SIZE('Space', 0, 32, 10),
    size: SIZE('Text size', 10, 32, 16),
  }],
  label: ['Label', { color: COLOR('Text'), size: SIZE('Text size', 10, 32, 16), weight: WEIGHT }],
  title: ['Title', { color: COLOR('Text'), size: SIZE('Text size', 10, 60, 26), weight: WEIGHT, align: ALIGN }],
  text: ['Text', { color: COLOR('Text'), size: SIZE('Text size', 10, 40, 16), weight: WEIGHT, align: ALIGN }],
  problem: ['Mistake', { color: COLOR('Text') }],
  box: ['Whole form', {
    fill: COLOR('Colour'), color: COLOR('Text'), pad: SIZE('Edge', 0, 60, 0), gap: SIZE('Space between', 0, 60, 20),
    width: SIZE('Widest', 200, 1200, 560), round: SIZE('Corners', 0, 60, 0), border: SIZE('Line', 0, 8, 0),
    line: COLOR('Line colour'), size: SIZE('Text size', 10, 32, 16), shadow: SHADOW,
  }],
}
const PRESETS = {
  Standard: {},
  Round: { button: { round: 40, pad: 12 }, input: { round: 20, pad: 12 } },
  Lines: { button: { round: 0 }, input: { round: 0, sides: '0 0 2px', pad: 8 } },
  Card: { box: { fill: '#ffffff', pad: 28, round: 16, border: 1, shadow: '0 8px 24px #0002' }, input: { fill: '#f3f6f4', round: 10 }, button: { round: 10, width: '100%' } },
}
const LOOK_NAMES = {
  box: 'Box to type in', counter: 'Less and more', slider: 'Slider', stars: 'Stars', list: 'List', buttons: 'Buttons',
  cards: 'Cards', dots: 'Rounds', ticks: 'Ticks', tick: 'Tick', switch: 'Switch',
}
const KIND_NAMES = { title: 'Title', text: 'Text', line: 'Line', button: 'Button' }

let forms = []
let form
let design
let chosen = -1
let part = 'button'
let past = []
let saved = ''
let typing = ''

const question = (block) => form.questions.find((q) => q.name === block.name)
const nameOf = (block) => block.kind === 'field' ? question(block)?.label : block.text ? `${KIND_NAMES[block.kind]}: ${block.text}` : KIND_NAMES[block.kind]

/** Change the design. Many small steps of the same thing, such as a slider, are undone at once. */
function change(what, act) {
  if (what !== typing) past.push(JSON.stringify({ design, chosen }))
  typing = what
  act()
  draw(what)
}

function draw(what = '') {
  const place = $('form')
  place.dataset.hive = form.key
  applyStyle(place, design)
  applyCss(form.key, design.css)
  const drawn = drawDesign(place, { ...form, design })
  drawn.forEach((block, i) => {
    block.dataset.at = i
    block.classList.toggle('chosen', i === chosen)
  })
  for (const input of place.querySelectorAll('input, select, textarea, button')) input.tabIndex = -1
  if (part === 'problem') {
    const problem = place.querySelector('[data-problem]')
    if (problem) Object.assign(problem, { hidden: false, textContent: 'is required' })
  }
  const now = JSON.stringify(design)
  $('undo').disabled = !past.length
  $('save').disabled = now === saved
  $('said').textContent = now === saved ? '' : 'Not saved yet'
  drawParts()
  // What someone is typing in stays as it is.
  if (!what.startsWith('one:')) drawOne()
  if (!what.startsWith('style:')) drawStyle()
  if (what !== 'css') $('css').value = design.css
}

function choose(at, which) {
  chosen = at
  const kind = design.blocks[at]?.kind
  part = which ?? (kind === 'field' || kind === 'line' || !kind ? part : kind)
  typing = ''
  draw()
}

function move(from, to) {
  if (to < 0 || to >= design.blocks.length || from === to) return
  change(`move:${from}:${to}:${Date.now()}`, () => {
    design.blocks.splice(to, 0, ...design.blocks.splice(from, 1))
    chosen = to
  })
}

let dragged = -1
function drawParts() {
  const focus = document.activeElement?.closest('#parts') && document.activeElement.dataset.what
  $('parts').replaceChildren(...design.blocks.map((block, i) => {
    const name = nameOf(block)
    const row = el('li', { class: i === chosen ? 'chosen' : undefined, draggable: 'true',
      ondragstart: () => { dragged = i }, ondragend: () => { dragged = -1 },
      ondragover: (e) => { if (dragged >= 0) { e.preventDefault(); row.classList.add('over') } },
      ondragleave: () => row.classList.remove('over'),
      ondrop: (e) => { e.preventDefault(); move(dragged, i) } },
      el('button', { type: 'button', class: 'name', 'aria-pressed': String(i === chosen), 'data-what': 'name', onclick: () => choose(i) }, el('span', {}, name)),
      el('button', { type: 'button', 'aria-label': `${name}: up`, disabled: i === 0, 'data-what': 'up', onclick: () => move(i, i - 1) }, '↑'),
      el('button', { type: 'button', 'aria-label': `${name}: down`, disabled: i === design.blocks.length - 1, 'data-what': 'down', onclick: () => move(i, i + 1) }, '↓'),
      el('button', { type: 'button', 'aria-label': `${name}: take out`, disabled: block.kind === 'button', onclick: () => change(`out:${Date.now()}`, () => { design.blocks.splice(i, 1); chosen = -1 }) }, '×'))
    return row
  }))
  if (focus) {
    const row = $('parts').children[chosen]
    const same = row?.querySelector(`[data-what="${focus}"]`)
    ;(same?.disabled ? row.querySelector('.name') : same)?.focus()
  }
  const left = form.questions.filter((q) => !design.blocks.some((b) => b.name === q.name))
  $('left').replaceChildren(...left.length ? [
    el('p', { class: 'note' }, 'Not in it yet. What must be filled in is added above the button by itself:'),
    el('div', { class: 'add' }, ...left.map((q) => el('button', { type: 'button', onclick: () => add({ kind: 'field', name: q.name }) }, `+ ${q.label}`))),
  ] : [])
}

function add(block) {
  change(`add:${Date.now()}`, () => {
    const button = design.blocks.findIndex((b) => b.kind === 'button')
    const at = block.kind === 'title' ? 0 : chosen >= 0 && design.blocks[chosen].kind !== 'button' ? chosen + 1 : button
    design.blocks.splice(at, 0, block)
    chosen = at
    if (block.kind in PARTS) part = block.kind
  })
}

const field = (label, input) => el('div', { class: 'field close' }, el('label', { for: input.id }, label), input)

/** The settings of the chosen thing. */
function drawOne() {
  const block = design.blocks[chosen]
  $('one').hidden = !block
  if (!block) return
  $('one-title').textContent = block.kind === 'field' ? question(block).label : KIND_NAMES[block.kind]
  const set = (key, value) => change(`one:${chosen}:${key}`, () => {
    if (value === '' || value === undefined || Number.isNaN(value)) delete block[key]
    else block[key] = value
  })
  const text = (key, label, tag = 'input') => {
    const input = el(tag, { id: `one-${key}`, rows: tag === 'textarea' ? 3 : undefined, maxlength: 2000, oninput: () => set(key, input.value) })
    input.value = block[key] ?? ''
    return field(label, input)
  }
  const number = (key, label) => {
    const input = el('input', { id: `one-${key}`, type: 'number', step: 'any', class: 'short', oninput: () => set(key, input.valueAsNumber) })
    input.value = block[key] ?? ''
    return field(label, input)
  }
  const select = (key, label, choices, first) => {
    const input = el('select', { id: `one-${key}`, onchange: () => { set(key, input.value === first ? '' : input.value); if (key === 'look') drawOne() } },
      ...Object.entries(choices).map(([value, name]) => el('option', { value }, name)))
    input.value = block[key] ?? first
    return field(label, input)
  }
  const all = []
  if (block.kind === 'title' || block.kind === 'button') all.push(text('text', 'Text'))
  if (block.kind === 'text') all.push(text('text', 'Text', 'textarea'))
  if (block.kind === 'field') {
    const { kind } = question(block)
    const looks = LOOKS[kind]
    const look = block.look ?? looks[0]
    if (looks.length > 1) all.push(select('look', 'Looks like', Object.fromEntries(looks.map((l) => [l, LOOK_NAMES[l]])), looks[0]))
    if ((look === 'box' && kind !== 'date') || look === 'list') all.push(text('hint', 'Example in the empty field'))
    if (look === 'stars') all.push(number('max', 'How many stars, at most 10'))
    if (look === 'slider' || look === 'counter') all.push(number('min', 'Lowest'), number('max', 'Highest'), number('step', 'Step'))
  }
  all.push(select('width', 'Width', { full: 'Whole row', half: 'Half', third: 'One third' }, 'full'))
  $('one-set').replaceChildren(...all)
}

/** The looks of one part, such as every button. */
function drawStyle() {
  $('tabs').replaceChildren(...Object.entries(PARTS).map(([key, [name]]) =>
    el('button', { type: 'button', 'aria-pressed': String(key === part), onclick: () => { part = key; draw(); $('tabs').querySelector('[aria-pressed=true]').focus() } }, name)))
  const now = design.style[part] ?? {}
  const set = (key, value) => change(`style:${part}:${key}`, () => {
    const all = design.style[part] ??= {}
    if (value === '') delete all[key]
    else all[key] = value
    if (!Object.keys(all).length) delete design.style[part]
  })
  $('style').replaceChildren(...Object.entries(PARTS[part][1]).map(([key, what]) => {
    const id = `style-${key}`
    let input
    let off = () => {}
    if (what.color) {
      const text = el('input', { id, type: 'text', placeholder: 'Standard', spellcheck: 'false', autocomplete: 'off', oninput: () => {
        const value = text.value.trim()
        // Half a colour is not one yet.
        if (value && !/^(#([\da-f]{3}|[\da-f]{6}|[\da-f]{8})|var\(--[\w-]+\))$/i.test(value)) return
        if (/^#[\da-f]{6}$/i.test(value)) pick.value = value
        set(key, value)
      } })
      const pick = el('input', { type: 'color', 'aria-label': `${what.label}: pick`, oninput: () => { text.value = pick.value; set(key, pick.value) } })
      text.value = now[key] ?? ''
      pick.value = /^#[\da-f]{6}$/i.test(text.value) ? text.value : '#ffffff'
      off = () => { text.value = '' }
      input = el('div', { class: 'two' }, pick, text)
    } else if (what.choices) {
      input = el('select', { id, onchange: () => set(key, input.value) }, el('option', { value: '' }, 'Standard'),
        ...Object.entries(what.choices).map(([value, name]) => el('option', { value }, name)))
      input.value = now[key] ?? ''
      off = () => { input.value = '' }
    } else {
      const shown = el('output', { for: id }, String(now[key] ?? what.now))
      const slide = el('input', { id, type: 'range', min: what.min, max: what.max, oninput: () => { shown.textContent = slide.value; set(key, slide.valueAsNumber) } })
      slide.value = now[key] ?? what.now
      off = () => { slide.value = what.now; shown.textContent = what.now }
      input = el('div', { class: 'two' }, slide, shown)
    }
    return el('div', { class: 'set' }, el('label', { for: id }, what.label), input,
      el('button', { type: 'button', class: 'off', 'aria-label': `${what.label}: back to standard`, title: 'Back to standard', onclick: () => { off(); set(key, '') } }, '×'))
  }))
}

function open(key) {
  form = forms.find((f) => f.key === key)
  design = structuredClone(form.design)
  saved = JSON.stringify(design)
  if (!design.blocks.length) design.blocks = standard(form)
  // Questions that are no longer in the form.
  design.blocks = design.blocks.filter((b) => b.kind !== 'field' || question(b))
  saved = form.design.blocks.length ? saved : JSON.stringify(design)
  chosen = -1
  past = []
  typing = ''
  const script = '<script type="module" src="/_p/form/form.js"></' + 'script>'
  $('code-short').textContent = `${script}\n\n<form data-hive="${key}"></form>`
  $('code-long').textContent = `<form data-hive="${key}">\n${form.questions.map((q) => `  <div data-field="${q.name}"></div>`).join('\n')}\n  <button>Send</button>\n</form>`
  draw()
}

const isSaved = () => JSON.stringify(design) === saved

async function ask(path, body) {
  const answer = await fetch(path, body && { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) })
  const said = await answer.json().catch(() => ({}))
  if (!answer.ok) throw new Error(said.error ?? 'That did not work. Try again in a moment.')
  return said
}

function problem(text) {
  $('wrong').hidden = !text
  $('wrong').firstElementChild.textContent = text
}

$('which').addEventListener('change', () => {
  if (!isSaved() && !confirm('Leave this form without saving it?')) { $('which').value = form.key; return }
  open($('which').value)
})
$('undo').addEventListener('click', () => {
  ;({ design, chosen } = JSON.parse(past.pop()))
  typing = ''
  draw()
})
$('save').addEventListener('click', async () => {
  const sent = structuredClone(design)
  $('save').disabled = true
  try {
    await ask('save', { key: form.key, design: sent })
    form.design = sent
    saved = JSON.stringify(sent)
    typing = ''
    problem('')
    draw()
    if (isSaved()) $('said').textContent = 'Saved. It is on your site now.'
  } catch (e) {
    problem(e.message)
    $('save').disabled = false
  }
})
$('css').addEventListener('input', () => change('css', () => { design.css = $('css').value }))
for (const button of document.querySelectorAll('[data-add]')) {
  const kind = button.dataset.add
  button.addEventListener('click', () => add(kind === 'line' ? { kind } : { kind, text: kind === 'title' ? form.name : 'Some text' }))
}
$('presets').append(...Object.entries(PRESETS).map(([name, style]) =>
  el('button', { type: 'button', onclick: () => change(`preset:${name}`, () => { design.style = structuredClone(style) }) }, name)))

// A click in the form chooses what is there, and does nothing else.
$('form').addEventListener('mousedown', (e) => e.preventDefault())
$('form').addEventListener('submit', (e) => e.preventDefault())
$('form').addEventListener('click', (e) => {
  e.preventDefault()
  const block = e.target.closest('.form-block')
  const is = (selector) => e.target.closest(selector)
  const which = !block ? 'box' : is('.form-button') ? 'button' : is('.form-title') ? 'title' : is('.form-text') ? 'text'
    : is('.form-problem') ? 'problem' : is('.form-label') ? 'label' : 'input'
  choose(block ? Number(block.dataset.at) : -1, which)
}, true)

addEventListener('beforeunload', (e) => { if (form && !isSaved()) e.preventDefault() })

// The panel shows this page in a frame, as high as what is in it.
if (window.frameElement) {
  const fit = () => { window.frameElement.style.height = `${Math.max(400, document.body.offsetHeight + 12)}px` }
  new ResizeObserver(fit).observe(document.body)
}

try {
  forms = await ask('forms')
  if (!forms.length) problem('There is no form yet. Make one first, under Forms.')
  else {
    $('which').append(...forms.map((f) => el('option', { value: f.key }, f.name)))
    $('work').hidden = false
    open(forms[0].key)
  }
} catch (e) {
  problem(e.message)
}
