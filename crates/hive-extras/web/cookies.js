// Asks visitors which cookies they want, and only then loads what needs a yes.
// It comes from the plugin Cookies. Your own code can look at `window.hiveConsent`, and listen to
// `hive:consent` on the document; its `detail` is { statistics: true, marketing: false }.
const NAME = 'hive_consent'
const KINDS = ['statistics', 'marketing']
const loaded = new Set()
let box = null

/** What this visitor chose earlier. A kind that was never asked is not in it. */
function read() {
  const line = document.cookie.split('; ').find((part) => part.startsWith(`${NAME}=`))
  const pairs = (line ?? '').slice(NAME.length + 1).split('_').map((pair) => pair.split('.'))
  return Object.fromEntries(pairs.filter(([kind]) => KINDS.includes(kind)).map(([kind, yes]) => [kind, yes === '1']))
}

function keep(choice, days) {
  const value = Object.entries(choice).map(([kind, yes]) => `${kind}.${yes ? 1 : 0}`).join('_')
  const safe = location.protocol === 'https:' ? '; secure' : ''
  document.cookie = `${NAME}=${value}; path=/; max-age=${days * 86400}; samesite=lax${safe}`
}

/** Load what is allowed now, once. */
function load(tags, choice) {
  window.hiveConsent = choice
  for (const [at, tag] of tags.entries()) {
    if (!choice[tag.consent] || loaded.has(at)) continue
    loaded.add(at)
    const element = document.createElement(tag.name)
    for (const [name, value] of Object.entries(tag.attributes)) element.setAttribute(name, value)
    document.head.append(element)
  }
  // <iframe data-consent="marketing" data-src="…">
  for (const element of document.querySelectorAll('[data-consent][data-src]')) {
    if (choice[element.dataset.consent] && !element.hasAttribute('src')) element.setAttribute('src', element.dataset.src)
  }
  document.dispatchEvent(new CustomEvent('hive:consent', { detail: choice }))
}

function make(name, about = {}, ...inside) {
  const element = Object.assign(document.createElement(name), about)
  element.append(...inside)
  return element
}

/** Show the question. `choose` opens the switches at once. */
function ask(texts, asks, before, done, choose = false) {
  box?.remove()
  const title = make('h2', { textContent: texts.title, id: 'hive-cookies-title', tabIndex: -1 })
  const about = make('p', { textContent: texts.text })
  if (texts.page) about.append(' ', make('a', { href: texts.page, textContent: texts.page_label }))
  const names = { statistics: texts.statistics, marketing: texts.marketing }
  const switches = asks.map((kind) => make('input', { type: 'checkbox', name: kind, checked: before[kind] === true }))
  const list = make('div', { className: 'hive-cookies-list', hidden: !choose },
    ...switches.map((input) => make('label', {}, input, make('span', { textContent: names[input.name] }))))
  const answer = (value) => done(Object.fromEntries(switches.map((input) => [input.name, value(input)])))
  const button = (textContent, onclick) => make('button', { type: 'button', textContent, onclick })
  const save = button(texts.save, () => answer((input) => input.checked))
  const more = button(texts.choose, () => {
    list.hidden = save.hidden = false
    more.hidden = true
    switches[0].focus()
  })
  save.hidden = !choose
  more.hidden = choose
  more.className = save.className = 'hive-cookies-quiet'
  // No and yes look the same: one that is harder to find is no free choice.
  const buttons = make('div', { className: 'hive-cookies-buttons' },
    button(texts.refuse, () => answer(() => false)), button(texts.accept, () => answer(() => true)), more, save)
  box = make('section', { className: `hive-cookies hive-cookies-${texts.place}` }, title, about, list, buttons)
  box.setAttribute('role', 'dialog')
  box.setAttribute('aria-labelledby', title.id)
  document.body.prepend(box)
  if (choose) title.focus()
}

async function start() {
  const answer = await fetch('/_p/browser.json')
  if (!answer.ok) return
  const { tags, widgets } = await answer.json()
  const texts = widgets.find((widget) => widget.plugin === 'cookie')?.data
  if (!texts) return
  const asks = KINDS.filter((kind) => [...tags, ...widgets].some((part) => part.consent === kind) || texts.also.includes(kind))
  const before = read()
  const done = (choice) => {
    keep(choice, texts.days)
    box?.remove()
    // What runs already can't be stopped, except by starting again without it.
    if (asks.some((kind) => window.hiveConsent?.[kind] && !choice[kind])) return location.reload()
    load(tags, choice)
  }
  load(tags, before)
  if (asks.some((kind) => !(kind in before))) ask(texts, asks, before, done)
  document.addEventListener('click', (event) => {
    if (!event.target.closest?.('[data-cookies]') || !asks.length) return
    event.preventDefault()
    ask(texts, asks, read(), done, true)
  })
}

start()
