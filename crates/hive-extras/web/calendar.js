// Shows what is planned: <div data-hive-calendar></div>, or data-hive-calendar="month" for a month.
// `data-most="5"` shows only the first five. Days and months are in the language of the page.
const HERE = new URL('.', import.meta.url)
const shown = new WeakSet()

const day = (text) => { const [y, m, d] = text.slice(0, 10).split('-').map(Number); return new Date(y, m - 1, d) }
const time = (text) => new Date(text) // without a zone it is a time on the clock, which is what we show
const iso = (date) => [date.getFullYear(), date.getMonth() + 1, date.getDate()].map((n) => String(n).padStart(2, '0')).join('-')

function make(name, about = {}, ...inside) {
  const element = Object.assign(document.createElement(name), about)
  element.append(...inside.filter((part) => part != null))
  return element
}

async function planned(from, to) {
  const query = new URLSearchParams(from ? { from, to } : {})
  const answer = await fetch(new URL(`events.json?${query}`, HERE))
  if (!answer.ok) throw new Error(`calendar: ${answer.status}`)
  return answer.json()
}

const language = (box) => box.closest('[lang]')?.lang || undefined

function one(event, words) {
  const { starts, ends } = event
  const hour = (text) => new Intl.DateTimeFormat(words, { timeStyle: 'short' }).format(time(text))
  const date = (text) => new Intl.DateTimeFormat(words, { weekday: 'long', day: 'numeric', month: 'long' }).format(day(text))
  const same = ends?.slice(0, 10) === starts.slice(0, 10)
  const until = ends ? ` – ${same ? '' : `${date(ends)} `}${hour(ends)}` : ''
  const title = event.link ? make('a', { href: event.link, textContent: event.title }) : event.title
  return make('li', { className: 'hive-event' },
    make('time', { dateTime: starts, textContent: `${date(starts)}, ${hour(starts)}${until}` }),
    make('h3', {}, title),
    event.place ? make('p', { className: 'hive-event-place', textContent: event.place }) : null,
    event.about ? make('p', { className: 'hive-event-about', textContent: event.about }) : null)
}

const list = (events, texts, words) => events.length
  ? make('ul', { className: 'hive-events' }, ...events.map((event) => one(event, words)))
  : make('p', { className: 'hive-events-empty', textContent: texts.empty })

const subscribe = (texts) => make('a', { className: 'hive-calendar-follow', href: new URL('calendar.ics', HERE).href, textContent: texts.subscribe })

async function month(box, first, words) {
  const last = new Date(first.getFullYear(), first.getMonth() + 1, 0)
  const { events, texts, today } = await planned(iso(first), iso(last))
  const name = make('h2', { textContent: new Intl.DateTimeFormat(words, { month: 'long', year: 'numeric' }).format(first) })
  name.setAttribute('aria-live', 'polite')
  const go = (by, label, sign) => {
    const button = make('button', { type: 'button', textContent: sign, onclick: async () => {
      await month(box, new Date(first.getFullYear(), first.getMonth() + by, 1), words)
      box.querySelectorAll('.hive-calendar-top button')[by < 0 ? 0 : 1].focus()
    } })
    button.setAttribute('aria-label', label)
    return button
  }
  const cells = [...Array(7).keys()].map((at) =>
    make('span', { className: 'hive-weekday', textContent: new Intl.DateTimeFormat(words, { weekday: 'short' }).format(new Date(2024, 0, 1 + at)) }))
  for (let at = 0; at < (first.getDay() + 6) % 7; at++) cells.push(make('span', { className: 'hive-day is-empty' }))
  for (let at = 1; at <= last.getDate(); at++) {
    const date = iso(new Date(first.getFullYear(), first.getMonth(), at))
    // The first day too, for what began earlier and goes on.
    const here = events.filter((event) => event.starts.slice(0, 10) <= date && (event.ends ?? event.starts).slice(0, 10) >= date)
    const about = here.map((event) => make('span', { textContent: event.title }))
    cells.push(make('span', { className: `hive-day${here.length ? ' has-events' : ''}${date === today ? ' is-today' : ''}` },
      make('b', { textContent: at }), ...about))
  }
  const grid = make('div', { className: 'hive-month' }, ...cells)
  grid.setAttribute('aria-hidden', 'true') // the list below says the same, in words
  box.replaceChildren(make('div', { className: 'hive-calendar-top' }, name, go(-1, texts.previous, '‹'), go(1, texts.next, '›')),
    grid, list(events, texts, words), subscribe(texts))
}

/** Show the calendar in this element. */
export async function show(box) {
  if (shown.has(box)) return
  shown.add(box)
  box.classList.add('hive-calendar')
  const words = language(box)
  if (box.dataset.hiveCalendar === 'month') {
    const now = new Date()
    return month(box, new Date(now.getFullYear(), now.getMonth(), 1), words)
  }
  const { events, texts } = await planned()
  box.replaceChildren(list(events.slice(0, Number(box.dataset.most) || 50), texts, words), subscribe(texts))
}

const showAll = () => document.querySelectorAll('[data-hive-calendar]').forEach((box) => show(box).catch(console.error))
document.head.append(make('link', { rel: 'stylesheet', href: new URL('calendar.css', HERE).href }))
showAll()
// Also what a frontend adds later.
new MutationObserver(showAll).observe(document.body, { childList: true, subtree: true })
