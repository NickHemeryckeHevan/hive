// Extras for the static panel. Everything also works without this file.
(() => {
  const root = document.documentElement
  const remember = (store, key, value) => {
    try {
      if (value === undefined) return store.getItem(key)
      store.setItem(key, value)
    } catch { /* only for this page then */ }
  }
  root.dataset.js = ''
  // In the head, before anything is drawn: a folded menu stays folded, and cells settle only once.
  if (remember(localStorage, 'hive-admin-small') === '1') root.dataset.small = ''
  if (remember(sessionStorage, 'hive-admin-settled')) root.dataset.settled = ''

  addEventListener('DOMContentLoaded', () => {
    if (document.querySelector('.cells')) remember(sessionStorage, 'hive-admin-settled', '1')

    const fold = document.querySelector('.fold')
    const show = () => fold?.setAttribute('aria-expanded', String(!('small' in root.dataset)))
    show()
    fold?.addEventListener('click', () => {
      root.toggleAttribute('data-small')
      remember(localStorage, 'hive-admin-small', 'small' in root.dataset ? '1' : '0')
      show()
    })

    const all = document.querySelector('[data-tick-all]')
    if (all) {
      const boxes = [...document.querySelectorAll('tbody .tick input')]
      all.hidden = false
      all.addEventListener('change', () => boxes.forEach((box) => { box.checked = all.checked }))
    }
  })
})()
