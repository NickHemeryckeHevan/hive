// The board of the staging plugin: the tickets, one ticket, who works on what since when, and who may comment.
const view = document.getElementById('view')
const said = document.getElementById('said')
const PRIORITY = { high: 'High', normal: 'Normal', low: 'Low' }
const DAY = 86400
let all = null
let dragged = null

function make(name, about = {}, ...inside) {
  const { label, ...rest } = about
  const element = Object.assign(document.createElement(name), rest)
  if (label) element.setAttribute('aria-label', label)
  element.append(...inside.filter((part) => part != null && part !== false))
  return element
}

async function ask(path, body) {
  const answer = await fetch(path, body
    ? { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) }
    : { cache: 'no-store' })
  const data = await answer.json().catch(() => ({}))
  if (!answer.ok) throw new Error(data.error ?? `That didn’t work (${answer.status}).`)
  return data
}

/** Do it, and say what went wrong. */
async function tried(work) {
  said.textContent = ''
  try { return await work() } catch (error) { said.textContent = error.message }
}

const stateName = (key) => all.states.find((state) => state.key === key)?.name ?? key
const when = (at) => new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' }).format(at * 1000)
const today = () => { const now = new Date(); return `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, '0')}-${String(now.getDate()).padStart(2, '0')}` }

/** `3 hours`: how long, in the largest unit that fits. */
function long(seconds) {
  const [size, unit] = [[DAY, 'day'], [3600, 'hour'], [60, 'minute']].find(([size]) => seconds >= size) ?? [60, 'minute']
  const many = Math.max(1, Math.floor(seconds / size))
  return `${many} ${unit}${many === 1 ? '' : 's'}`
}
const since = (at) => long(Date.now() / 1000 - at)

async function change(id, what) {
  const ticket = await ask('change', { id, ...what })
  all.tickets = all.tickets.map((other) => (other.id === id ? ticket : other))
  return ticket
}

// --- the board ---

function card(ticket) {
  const late = ticket.due && ticket.due < today() && !['done', 'no'].includes(ticket.state)
  const link = make('a', { href: `#ticket-${ticket.id}`, className: 'text', textContent: ticket.text })
  const item = make('li', { className: `ticket is-${ticket.priority}`, draggable: true },
    make('p', { className: 'small' }, make('b', { textContent: `#${ticket.id}` }), ` ${ticket.page || 'No page'}`,
      ticket.picture ? make('span', { className: 'tag', textContent: 'picture' }) : null,
      ticket.priority !== 'normal' ? make('span', { className: `tag is-${ticket.priority}`, textContent: PRIORITY[ticket.priority] }) : null),
    link,
    make('p', { className: 'small' }, ticket.who ? make('b', { textContent: ticket.who }) : 'Nobody yet',
      ticket.state === 'doing' ? `, for ${since(ticket.since)}` : `, ${since(ticket.since)} here`),
    ticket.due ? make('p', { className: late ? 'small late' : 'small', textContent: `${late ? 'Late: ' : 'By '}${ticket.due}` }) : null,
    next(ticket))
  item.ondragstart = (event) => { dragged = ticket.id; event.dataTransfer.effectAllowed = 'move'; event.dataTransfer.setData('text/plain', `#${ticket.id}`) }
  item.ondragend = () => { dragged = null }
  return item
}

/** The step that mostly comes next. All others are on the ticket itself. */
function next(ticket) {
  const step = { new: ['doing', ticket.who && ticket.who !== all.me ? 'Take over' : 'Start'], doing: ['check', 'Ready to check'] }[ticket.state]
  if (!step) return null
  return make('button', { type: 'button', textContent: step[1], onclick: () => tried(async () => {
    await change(ticket.id, step[0] === 'doing' ? { state: 'doing', who: all.me } : { state: step[0] })
    board()
  }) })
}

const RANK = { high: 0, normal: 1, low: 2 }

function board() {
  const columns = all.states.filter((state) => state.key !== 'no').map((state) => {
    const here = all.tickets.filter((ticket) => ticket.state === state.key)
    here.sort((a, b) => (state.key === 'done' ? b.since - a.since : RANK[a.priority] - RANK[b.priority] || a.id - b.id))
    const shown = state.key === 'done' ? here.slice(0, 20) : here
    const column = make('section', { className: 'column' }, make('h2', {}, state.name, ' ', make('span', { textContent: here.length })),
      make('ul', {}, ...shown.map(card)),
      here.length > shown.length ? make('p', { className: 'small', textContent: `And ${here.length - shown.length} older ones.` }) : null)
    column.ondragover = (event) => { if (dragged) { event.preventDefault(); column.classList.add('over') } }
    column.ondragleave = (event) => { if (!column.contains(event.relatedTarget)) column.classList.remove('over') }
    column.ondrop = (event) => {
      event.preventDefault()
      column.classList.remove('over')
      const id = dragged
      dragged = null
      if (id && all.tickets.find((ticket) => ticket.id === id)?.state !== state.key) tried(async () => { await change(id, { state: state.key }); board() })
    }
    return column
  })
  const no = all.tickets.filter((ticket) => ticket.state === 'no')
  view.replaceChildren(make('div', { className: 'board' }, ...columns),
    no.length ? make('details', {}, make('summary', { textContent: `Won’t do (${no.length})` }), make('ul', {}, ...no.map(card))) : '')
}

// --- one ticket ---

function picture(data, area) {
  const image = make('img', { src: data, alt: 'What the page looked like' })
  if (!area) return make('div', { className: 'picture' }, image)
  const mark = make('div', { className: 'pointed' })
  for (const [side, part] of [['left', area.x], ['top', area.y], ['width', area.w], ['height', area.h]]) mark.style[side] = `${part * 100}%`
  return make('div', { className: 'picture' }, image, mark)
}

function line(entry) {
  const what = {
    made: 'made this ticket', state: `moved it to ${entry.text}`, who: entry.text ? `gave it to ${entry.text}` : 'took everybody off it',
    priority: `set the priority to ${PRIORITY[entry.text] ?? entry.text}`, due: entry.text ? `wants it by ${entry.text}` : 'took the day away',
    text: 'changed the text. It was:', note: entry.shown ? 'answered, and the client sees it' : 'wrote a note',
  }[entry.what]
  return make('li', {}, make('p', { className: 'small' }, make('b', { textContent: entry.who }), ` ${what} `, make('time', { textContent: when(entry.at) })),
    ['note', 'text'].includes(entry.what) ? make('p', { className: 'words', textContent: entry.text }) : null)
}

async function ticket(id) {
  const { ticket: one, log, picture: data } = await ask(`ticket?id=${id}`)
  const { place } = one
  const save = (what) => tried(async () => { await change(id, what); await ticket(id) })
  const pick = (name, values, value, key) => {
    const select = make('select', { onchange: () => save({ [key]: select.value }) },
      ...values.map(([key, text]) => make('option', { value: key, textContent: text })))
    select.value = value
    return make('label', {}, name, select)
  }
  const who = make('input', { value: one.who, placeholder: 'Nobody yet', maxLength: 80, onchange: () => save({ who: who.value }) })
  who.setAttribute('list', 'people')
  const due = make('input', { type: 'date', value: one.due, onchange: () => save({ due: due.value }) })
  const note = make('textarea', { rows: 3, required: true, maxLength: 5000 })
  const shown = make('input', { type: 'checkbox' })
  const work = all.work.filter((work) => work.ticket === id)
  const address = one.page + (place.query ? `?${place.query}` : '')
  view.replaceChildren(
    make('p', {}, make('a', { href: '#board', textContent: '← Board' })),
    make('div', { className: 'one' },
      make('article', { className: 'card' }, make('h2', { textContent: `#${one.id}` }), make('p', { className: 'words', textContent: one.text }),
        data ? picture(data, place.area) : null,
        make('dl', {}, ...[['From', `${one.sender}, ${when(one.made)}`],
          ['Page', one.page ? make('a', { href: address, target: '_blank', textContent: address }) : null],
          ['Element', place.element ? make('code', { textContent: place.element }) : null],
          ['Window', place.width ? `${place.width} × ${place.height}` : null], ['Browser', place.browser || null]]
          .filter(([, value]) => value).flatMap(([name, value]) => [make('dt', { textContent: name }), make('dd', {}, value)]))),
      make('aside', { className: 'card' },
        pick('Column', all.states.map((state) => [state.key, state.name]), one.state, 'state'),
        make('label', {}, 'Who works on it', who), make('datalist', { id: 'people' }, ...all.people.map((name) => make('option', { value: name }))),
        one.who === all.me ? null : make('button', { type: 'button', textContent: 'Give it to me', onclick: () => save({ who: all.me }) }),
        pick('Priority', Object.entries(PRIORITY), one.priority, 'priority'), make('label', {}, 'Ready by', due),
        make('button', { type: 'button', className: 'danger', textContent: 'Delete', onclick: () => {
          if (confirm(`Delete ticket #${id}, with its picture and everything that was said?`)) tried(async () => { await ask('delete', { id }); location.hash = '#board' })
        } })),
      make('section', { className: 'card' }, make('h3', { textContent: 'What happened' }), make('ul', { className: 'log' }, ...log.map(line)),
        work.length ? make('p', { className: 'small', textContent: `Worked on: ${work.map((part) => `${part.who} ${part.ended ? long(part.ended - part.began) : `for ${since(part.began)} now`}`).join(', ')}` }) : null,
        make('form', { onsubmit: (event) => {
          event.preventDefault()
          tried(async () => { await ask('note', { id, text: note.value, shown: shown.checked }); await ticket(id) })
        } }, make('label', {}, 'Say something', note), make('label', { className: 'check' }, shown, 'The client sees this'),
          make('button', { className: 'main', textContent: 'Save' })))))
}

// --- who works on what, and when ---

function who() {
  const days = 14
  const start = new Date()
  start.setHours(0, 0, 0, 0)
  start.setDate(start.getDate() - days + 1)
  const from = start / 1000
  const until = from + days * DAY
  const name = (at) => new Intl.DateTimeFormat(undefined, { weekday: 'narrow', day: 'numeric' }).format((at + DAY / 2) * 1000)
  const people = all.people.map((person) => {
    const work = all.work.filter((part) => part.who === person && (part.ended || until) > from)
    const now = all.tickets.filter((one) => one.who === person && one.state === 'doing')
    const later = all.tickets.filter((one) => one.who === person && one.state === 'new')
    const bars = work.map((part) => {
      const [begin, end] = [Math.max(part.began, from), Math.min(part.ended || Date.now() / 1000, until)]
      const bar = make('a', { href: `#ticket-${part.ticket}`, className: part.ended ? 'work' : 'work is-busy', textContent: `#${part.ticket}`,
        title: `#${part.ticket}, ${when(part.began)}${part.ended ? ` until ${when(part.ended)}` : ', still busy'}` })
      // Wide enough to read its number, also at the end of today.
      const width = Math.max(6, ((end - begin) / (until - from)) * 100)
      bar.style.marginLeft = `${Math.min(100 - width, ((begin - from) / (until - from)) * 100)}%`
      bar.style.width = `${width}%`
      return bar
    })
    const list = (tickets, say) => tickets.map((one) => make('p', {}, make('a', { href: `#ticket-${one.id}`, textContent: `#${one.id} ${one.text.slice(0, 90)}` }), make('span', { className: 'small', textContent: say(one) })))
    return make('section', { className: 'card person' }, make('h2', { textContent: person }),
      ...(now.length ? list(now, (one) => ` for ${since(one.since)}`) : [make('p', { className: 'small', textContent: 'Not working on anything now.' })]),
      later.length ? make('details', {}, make('summary', { textContent: `Next (${later.length})` }), ...list(later, () => '')) : null,
      bars.length ? make('div', { className: 'days' }, make('div', { className: 'names' }, ...[...Array(days).keys()].map((day) => make('span', { textContent: name(from + day * DAY) }))), ...bars) : null)
  })
  const nobody = all.tickets.filter((one) => !one.who && one.state === 'new').length
  view.replaceChildren(nobody ? make('p', { textContent: `${nobody} ${nobody === 1 ? 'ticket has' : 'tickets have'} nobody yet.` }) : '', ...people)
}

// --- who may comment ---

async function links() {
  const { links: list, site } = await ask('links')
  const name = make('input', { required: true, maxLength: 80, placeholder: 'Anna, Example Ltd' })
  view.replaceChildren(make('div', { className: 'card' },
    make('p', { textContent: 'Give each person a link of their own. It opens the site, and shows the comment button. Whoever has the link can use it, so send it only to them.' }),
    make('form', { className: 'invite', onsubmit: (event) => { event.preventDefault(); tried(async () => { await ask('invite', { name: name.value }); await links() }) } },
      make('label', {}, 'Who is it for?', name), make('button', { className: 'main', textContent: 'Make a link' })),
    make('ul', { className: 'links' }, ...list.map((link) => {
      const address = make('input', { readOnly: true, value: `${site || location.origin}/?review=${link.token}`, label: `The link of ${link.name}`, onfocus: () => address.select() })
      const copy = make('button', { type: 'button', textContent: 'Copy', onclick: async () => {
        address.select()
        await navigator.clipboard?.writeText(address.value).then(() => { copy.textContent = 'Copied' }, () => {})
      } })
      return make('li', {}, make('b', { textContent: link.name }), address, copy,
        make('button', { type: 'button', className: 'danger', textContent: 'Stop', onclick: () => {
          if (confirm(`${link.name} can’t see the site or comment any more. Their comments stay.`)) tried(async () => { await ask('uninvite', { id: link.id }); await links() })
        } }))
    })), list.length ? null : make('p', { className: 'small', textContent: 'Nobody has a link yet.' })))
}

function add() {
  const text = make('textarea', { rows: 4, required: true, maxLength: 5000 })
  const page = make('input', { placeholder: '/contact', maxLength: 500 })
  view.replaceChildren(make('form', { className: 'card', onsubmit: (event) => {
    event.preventDefault()
    tried(async () => { const one = await ask('add', { text: text.value, page: page.value }); location.hash = `#ticket-${one.id}` })
  } }, make('label', {}, 'What should happen?', text), make('label', {}, 'On which page? (optional)', page), make('button', { className: 'main', textContent: 'Add' })))
  text.focus()
}

// --- which of them ---

async function show() {
  const [name, id] = location.hash.slice(1).split('-')
  const which = ['ticket', 'who', 'links', 'add'].includes(name) ? name : 'board'
  for (const button of document.querySelectorAll('[data-view]')) button.setAttribute('aria-current', button.dataset.view === which ? 'page' : 'false')
  await tried(async () => {
    all = await ask('all')
    await { board, who, links, add, ticket: () => ticket(Number(id)) }[which]()
  })
}

for (const button of document.querySelectorAll('[data-view]')) button.onclick = () => { const to = `#${button.dataset.view}`; location.hash === to ? show() : (location.hash = to) }
addEventListener('hashchange', show)
// What others did. Not while someone is busy here.
setInterval(() => { if (!document.hidden && !dragged && ['', '#board', '#who'].includes(location.hash)) show() }, 20000)
show()
