// The comment button of a staging site. It only shows for people with a link, or who are logged in to the
// panel. Your own button can use it too: `hiveStaging.open()`, or `hiveStaging.send({ text, page, picture })`.
(() => {
  if (window.hiveStaging) return
  const HERE = new URL('.', document.currentScript?.src || new URL('/_p/staging/', location.href))
  const WIDEST = 1800
  // On a frontend at another address there is no cookie of ours. The code in the link is kept here, and goes along each time.
  const KEY = 'hive-staging'
  const token = HERE.origin === location.origin ? null : (() => {
    const address = new URL(location.href)
    const given = address.searchParams.get('review')
    try {
      if (given) localStorage.setItem(KEY, given)
      return given ?? localStorage.getItem(KEY)
    } catch { return given } finally {
      if (given) { address.searchParams.delete('review'); history.replaceState(history.state, '', address) }
    }
  })()

  const TEXTS = {
    en: { button: 'Comment', shot: 'Take a picture of this page', words: 'Only write', title: 'What should be different?', mark: 'Drag over the picture to mark what you mean.', text: 'Your comment', send: 'Send', cancel: 'Cancel', without: 'Leave the picture out', choose: 'Choose a picture', sent: 'Sent. Thank you!', here: 'Comments on this page', none: 'There are no comments on this page yet.', close: 'Close', wrong: 'That didn’t work. Try it again.', again: 'What is not right yet?', yes: 'This is good', no: 'Not yet', refused: 'No picture was made. You can choose one, or only write.', states: { new: 'To do', doing: 'Being worked on', check: 'Ready for you to check', done: 'Done', no: 'Won’t be done' } },
    nl: { button: 'Opmerking', shot: 'Maak een foto van deze pagina', words: 'Enkel schrijven', title: 'Wat moet er anders?', mark: 'Sleep over de foto om aan te duiden wat je bedoelt.', text: 'Je opmerking', send: 'Versturen', cancel: 'Annuleren', without: 'Laat de foto weg', choose: 'Kies een foto', sent: 'Verstuurd. Bedankt!', here: 'Opmerkingen op deze pagina', none: 'Er zijn nog geen opmerkingen op deze pagina.', close: 'Sluiten', wrong: 'Dat is niet gelukt. Probeer het opnieuw.', again: 'Wat klopt er nog niet?', yes: 'Dit is goed', no: 'Nog niet', refused: 'Er is geen foto gemaakt. Kies er zelf een, of schrijf enkel.', states: { new: 'Te doen', doing: 'Wordt aan gewerkt', check: 'Klaar om na te kijken', done: 'Klaar', no: 'Wordt niet gedaan' } },
    fr: { button: 'Commentaire', shot: 'Prendre une image de cette page', words: 'Écrire seulement', title: 'Que faut-il changer ?', mark: 'Faites glisser sur l’image pour montrer ce que vous voulez dire.', text: 'Votre commentaire', send: 'Envoyer', cancel: 'Annuler', without: 'Sans l’image', choose: 'Choisir une image', sent: 'Envoyé. Merci !', here: 'Commentaires sur cette page', none: 'Il n’y a pas encore de commentaires sur cette page.', close: 'Fermer', wrong: 'Cela n’a pas marché. Réessayez.', again: 'Qu’est-ce qui ne va pas encore ?', yes: 'C’est bon', no: 'Pas encore', refused: 'Aucune image n’a été prise. Choisissez-en une, ou écrivez seulement.', states: { new: 'À faire', doing: 'En cours', check: 'Prêt à vérifier', done: 'Terminé', no: 'Ne sera pas fait' } },
    de: { button: 'Kommentar', shot: 'Bild dieser Seite machen', words: 'Nur schreiben', title: 'Was soll anders sein?', mark: 'Ziehen Sie über das Bild, um zu zeigen, was Sie meinen.', text: 'Ihr Kommentar', send: 'Senden', cancel: 'Abbrechen', without: 'Bild weglassen', choose: 'Bild auswählen', sent: 'Gesendet. Danke!', here: 'Kommentare zu dieser Seite', none: 'Zu dieser Seite gibt es noch keine Kommentare.', close: 'Schließen', wrong: 'Das hat nicht geklappt. Versuchen Sie es noch einmal.', again: 'Was stimmt noch nicht?', yes: 'Das ist gut', no: 'Noch nicht', refused: 'Es wurde kein Bild gemacht. Wählen Sie eins aus oder schreiben Sie nur.', states: { new: 'Zu tun', doing: 'In Arbeit', check: 'Bereit zum Prüfen', done: 'Fertig', no: 'Wird nicht gemacht' } },
  }
  const texts = () => TEXTS[(document.documentElement.lang || 'en').slice(0, 2).toLowerCase()] ?? TEXTS.en

  function make(name, about = {}, ...inside) {
    const { label, ...rest } = about
    const element = Object.assign(document.createElement(name), rest)
    if (label) element.setAttribute('aria-label', label)
    element.append(...inside.filter((part) => part != null))
    return element
  }

  async function ask(path, body) {
    const headers = token ? { authorization: `Bearer ${token}` } : {}
    const answer = await fetch(new URL(path, HERE), body
      ? { method: 'POST', headers: { ...headers, 'content-type': 'application/json' }, body: JSON.stringify(body) }
      : { headers, cache: 'no-store' })
    if (!answer.ok) throw new Error(`staging: ${answer.status}`)
    return answer.json()
  }

  /** Send a comment. Only `text` is needed. */
  const send = (comment) => ask('comment', {
    page: location.pathname, query: location.search.slice(1), width: innerWidth, height: innerHeight, ...comment,
  })

  // --- the picture ---

  const canShoot = () => Boolean(navigator.mediaDevices?.getDisplayMedia)

  function smaller(source, width, height) {
    const part = Math.min(1, WIDEST / width)
    const canvas = make('canvas', { width: Math.round(width * part), height: Math.round(height * part) })
    canvas.getContext('2d').drawImage(source, 0, 0, canvas.width, canvas.height)
    return canvas
  }

  /** The browser asks which tab, and then this is one picture of it. */
  async function shoot() {
    const stream = await navigator.mediaDevices.getDisplayMedia({
      video: { displaySurface: 'browser' }, audio: false, preferCurrentTab: true, selfBrowserSurface: 'include',
    })
    try {
      const video = make('video', { srcObject: stream, muted: true, playsInline: true })
      await video.play()
      // The question of the browser is still going away.
      await new Promise((done) => setTimeout(done, 400))
      if (video.requestVideoFrameCallback) await Promise.race([
        new Promise((done) => video.requestVideoFrameCallback(done)), new Promise((done) => setTimeout(done, 500))])
      return smaller(video, video.videoWidth, video.videoHeight)
    } finally {
      stream.getTracks().forEach((track) => track.stop())
    }
  }

  async function fromFile(blob) {
    const image = await createImageBitmap(blob)
    return smaller(image, image.width, image.height)
  }

  /** `main > section:nth-of-type(2) > h2`, for whoever has to find it in the code. */
  function selector(element) {
    const parts = []
    for (let at = element; at && at !== document.documentElement && parts.length < 6; at = at.parentElement) {
      if (at.id) { parts.unshift(`#${CSS.escape(at.id)}`); break }
      const same = [...(at.parentElement?.children ?? [])].filter((other) => other.localName === at.localName)
      parts.unshift(at.localName + (same.length > 1 ? `:nth-of-type(${same.indexOf(at) + 1})` : ''))
    }
    return parts.join(' > ')
  }

  // --- what people see ---

  const host = document.createElement('hive-staging')
  const root = host.attachShadow({ mode: 'open' })
  let busy = false

  const button = make('button', { type: 'button', className: 'open', onclick: () => open() })
  const box = make('dialog', { className: 'box' })
  // Nothing of what is typed here is for the keys of the page itself.
  for (const kind of ['keydown', 'keyup', 'keypress']) host.addEventListener(kind, (event) => event.stopPropagation())

  function show(...inside) {
    box.replaceChildren(...inside)
    if (!box.open) box.showModal()
  }
  const close = () => box.close()
  const top = (title) => make('div', { className: 'top' }, make('h2', { textContent: title }),
    make('button', { type: 'button', className: 'plain', textContent: texts().close, onclick: close }))

  /** The question, and what is on this page already. */
  async function open() {
    const t = texts()
    const list = make('div', { className: 'list' })
    show(top(t.title), make('div', { className: 'ways' },
      canShoot() ? make('button', { type: 'button', className: 'main', textContent: t.shot, onclick: withPicture }) : null,
      make('button', { type: 'button', className: canShoot() ? '' : 'main', textContent: canShoot() ? t.words : t.button, onclick: () => write() })), list)
    try { fill(list, (await ask(`comments?page=${encodeURIComponent(location.pathname)}`)).comments) } catch { /* the button still works */ }
  }

  function fill(list, comments) {
    const t = texts()
    list.replaceChildren(make('h3', { textContent: t.here }), comments.length ? '' : make('p', { textContent: t.none }),
      ...comments.map((comment) => make('article', { className: `is-${comment.state}` },
        make('p', { className: 'about' }, make('b', { textContent: `#${comment.number}` }), ` ${comment.by} `,
          make('span', { className: 'state', textContent: t.states[comment.state] ?? comment.state })),
        make('p', { className: 'text', textContent: comment.text }),
        ...comment.answers.map((answer) => make('p', { className: 'answer' }, make('b', { textContent: answer.by }), ` ${answer.text}`)),
        comment.state === 'check' ? checked(comment) : null)))
    const ready = comments.filter((comment) => comment.state === 'check').length
    button.replaceChildren(t.button, ...(ready ? [make('span', { className: 'count', textContent: ready, title: t.states.check })] : []))
  }

  function checked(comment) {
    const t = texts()
    const say = async (good, text = '') => {
      try { await ask('answer', { number: comment.number, good, text }); await open() } catch { place.append(make('p', { className: 'wrong', textContent: t.wrong })) }
    }
    const place = make('div', { className: 'ways' },
      make('button', { type: 'button', className: 'main', textContent: t.yes, onclick: () => say(true) }),
      make('button', { type: 'button', textContent: t.no, onclick: () => {
        const text = make('textarea', { rows: 2, required: true, maxLength: 5000, label: t.again, placeholder: t.again })
        place.replaceChildren(make('form', { onsubmit: (event) => { event.preventDefault(); say(false, text.value) } },
          text, make('button', { className: 'main', textContent: t.send })))
        text.focus()
      } }))
    return place
  }

  async function withPicture() {
    if (busy) return
    busy = true
    close()
    host.hidden = true
    let canvas = null
    try { canvas = await shoot() } catch { /* they said no, or this browser can't */ }
    host.hidden = false
    busy = false
    write(canvas, canvas ? '' : texts().refused)
  }

  function write(picture = null, about = '') {
    const t = texts()
    let area = null
    const text = make('textarea', { rows: 4, required: true, maxLength: 5000 })
    const said = make('p', { className: 'said', textContent: about })
    said.setAttribute('role', 'status')
    const place = make('div', { className: 'picture' })
    const file = make('input', { type: 'file', accept: 'image/*', hidden: true, onchange: () => use(file.files[0]) })

    async function use(blob) {
      if (!blob) return
      try { picture = await fromFile(blob); area = null; said.textContent = ''; draw() } catch { said.textContent = t.wrong }
    }
    function draw() {
      if (!picture) return place.replaceChildren(make('button', { type: 'button', textContent: t.choose, onclick: () => file.click() }), file)
      const canvas = make('canvas', { width: picture.width, height: picture.height, label: t.mark })
      canvas.setAttribute('role', 'img')
      const pen = canvas.getContext('2d')
      const paint = () => {
        pen.drawImage(picture, 0, 0)
        if (!area) return
        const [x, y, w, h] = [area.x * canvas.width, area.y * canvas.height, area.w * canvas.width, area.h * canvas.height]
        pen.fillStyle = 'rgba(15, 25, 22, .45)'
        pen.fillRect(0, 0, canvas.width, canvas.height)
        if (w && h) pen.drawImage(picture, x, y, w, h, x, y, w, h)
        Object.assign(pen, { strokeStyle: '#e0562f', lineWidth: Math.max(3, canvas.width / 400) })
        pen.strokeRect(x, y, w, h)
      }
      const at = (event) => {
        const here = canvas.getBoundingClientRect()
        const part = (n, size) => Math.min(1, Math.max(0, n / size))
        return [part(event.clientX - here.left, here.width), part(event.clientY - here.top, here.height)]
      }
      let from = null
      canvas.onpointerdown = (event) => { from = at(event); canvas.setPointerCapture(event.pointerId); event.preventDefault() }
      canvas.onpointermove = (event) => {
        if (!from) return
        const to = at(event)
        area = { x: Math.min(from[0], to[0]), y: Math.min(from[1], to[1]), w: Math.abs(to[0] - from[0]), h: Math.abs(to[1] - from[1]) }
        paint()
      }
      canvas.onpointerup = canvas.onpointercancel = () => { from = null; if (area && area.w * area.h < 0.0002) { area = null; paint() } text.focus() }
      paint()
      place.replaceChildren(make('p', { textContent: t.mark }), canvas,
        make('button', { type: 'button', className: 'plain', textContent: t.without, onclick: () => { picture = null; area = null; draw() } }))
    }

    /** What is under the middle of the mark, if the picture is of what this window shows. */
    function element() {
      if (!area || !picture || Math.abs(picture.width / picture.height - innerWidth / innerHeight) > 0.02) return ''
      // Nothing behind an open dialog can be found. Nobody sees this: it is all before the next picture on the screen.
      box.close()
      const under = document.elementsFromPoint((area.x + area.w / 2) * innerWidth, (area.y + area.h / 2) * innerHeight)
      box.showModal()
      return selector(under.find((one) => one !== host) ?? null)
    }

    const go = make('button', { className: 'main', textContent: t.send })
    const form = make('form', { onsubmit: async (event) => {
      event.preventDefault()
      go.disabled = true
      try {
        await send({ text: text.value, area, element: element(), picture: picture?.toDataURL('image/jpeg', 0.88) })
        show(top(t.sent))
        setTimeout(close, 1600)
      } catch { said.textContent = t.wrong; go.disabled = false }
    } }, place, make('label', {}, t.text, text), said,
      make('div', { className: 'ways' }, go, make('button', { type: 'button', textContent: t.cancel, onclick: close })))
    form.addEventListener('paste', (event) => use([...event.clipboardData.files].find((one) => one.type.startsWith('image/'))))
    draw()
    show(top(t.title), form)
    text.focus()
  }

  async function start() {
    const { name } = await ask('me')
    if (!name) return
    root.append(make('link', { rel: 'stylesheet', href: new URL('button.css', HERE).href }), button, box)
    button.textContent = texts().button
    // Without a button of its own when the page has one: <button data-hive-staging>
    const own = () => { button.hidden = Boolean(document.querySelector('[data-hive-staging]')) }
    own()
    document.addEventListener('click', (event) => { if (event.target.closest?.('[data-hive-staging]')) { event.preventDefault(); open() } })
    document.body.append(host)
    new MutationObserver(() => {
      own()
      // A frontend that draws the whole page again takes it out.
      if (!host.isConnected) document.body.append(host)
    }).observe(document.body, { childList: true, subtree: true })
    const { comments } = await ask(`comments?page=${encodeURIComponent(location.pathname)}`)
    fill(make('div'), comments)
  }

  window.hiveStaging = { open, send, shoot }
  const begin = () => start().catch((error) => console.error(error))
  document.body ? begin() : addEventListener('DOMContentLoaded', begin)
})()
