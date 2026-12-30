// Puts the texts of the plugin Translations in your page:
//   <h1 data-text="home.title">Welcome</h1>, <input data-text-placeholder="search">
// and gives them to your own code: import { load } from '/_p/text/text.js'; const { t } = await load()
let loading = null

/** The texts in the language of this page: `<html lang>` if you have it, or what the visitor wants. */
export function load(language = document.documentElement.lang) {
  loading ??= fetch(`/_p/text/texts.json?language=${encodeURIComponent(language)}`)
    .then((answer) => (answer.ok ? answer.json() : { texts: {}, language, languages: [] }))
    .then((all) => ({ ...all, t: (key, values = {}) => fill(all.texts[key] ?? key, values) }))
  return loading
}

/** `Hello {name}` */
const fill = (text, values) => text.replace(/\{(\w+)\}/g, (all, name) => String(values[name] ?? all))

export async function translate(root = document) {
  const { texts } = await load()
  for (const element of root.querySelectorAll('[data-text]')) {
    if (element.dataset.text in texts) element.textContent = texts[element.dataset.text]
  }
  for (const name of ['placeholder', 'title', 'alt', 'aria-label']) {
    for (const element of root.querySelectorAll(`[data-text-${name}]`)) {
      const text = texts[element.getAttribute(`data-text-${name}`)]
      if (text) element.setAttribute(name, text)
    }
  }
}

if (document.querySelector('[data-text], [data-text-placeholder], [data-text-title], [data-text-alt], [data-text-aria-label]')) translate()
