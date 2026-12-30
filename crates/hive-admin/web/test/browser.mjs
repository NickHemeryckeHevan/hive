// Uses the example panel in a real browser, the same way in every front:
// node test/browser.mjs <front> [folder for screenshots]
// Needs CHROMIUM (the browser), PANEL (the built hive-admin-demo), PLUGIN (the built
// examples/uploaded-plugin) and optionally PORT.
import { spawn } from 'node:child_process'
import assert from 'node:assert/strict'
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { chromium } from 'playwright-core'

const [front = 'static', shots = ''] = process.argv.slice(2)
const port = process.env.PORT ?? '8310'
const site = `http://127.0.0.1:${port}`
const folder = mkdtempSync(join(tmpdir(), 'hive-admin-'))
if (shots) mkdirSync(shots, { recursive: true })

async function start(file) {
  const server = spawn(process.env.PANEL, [front], {
    env: {
      PATH: process.env.PATH, HIVE_PORT: port, HIVE_SECRET_KEY: 'browser-test', HIVE_ADMIN_PASSWORD: 'leaf',
      HIVE_ADMIN_PLUGINS_FILE: file, HIVE_ADMIN_UPLOADS: `${file}.uploads`,
      HIVE_ADMIN_HISTORY: `${file}.history`, RUST_LOG: 'warn',
    },
    stdio: ['ignore', 'inherit', 'inherit'],
  })
  for (let i = 0; i < 100; i++) {
    if (await fetch(site).then((r) => r.ok, () => false)) return server
    await new Promise((done) => setTimeout(done, 100))
  }
  server.kill()
  throw new Error('the panel did not start')
}

async function use(browser, name, viewport, file) {
  const phone = viewport.width < 700
  const context = await browser.newContext({ viewport, hasTouch: phone, isMobile: phone, deviceScaleFactor: phone ? 2 : 1 })
  const page = await context.newPage()
  page.setDefaultTimeout(8000)
  const wrong = []
  page.on('pageerror', (e) => wrong.push(String(e)))
  // A refused form is a 422, which the browser also calls an error.
  page.on('console', (m) => { if (['error', 'warning'].includes(m.type()) && !m.text().includes('status of 422')) wrong.push(m.text()) })
  const shot = async (what) => {
    const wide = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)
    assert(wide <= 0, `${what} is ${wide}px too wide`)
    if (shots) await page.screenshot({ path: join(shots, `${front}-${name}-${what}.png`) })
  }
  const notice = (text) => page.locator('.notice', { hasText: text }).waitFor()
  const button = (text) => page.getByRole('button', { name: text, exact: true })
  const field = (label) => page.getByLabel(label, { exact: false }).first()
  const menu = async (label) => {
    if (phone) await button('Menu').click()
    await page.locator('.side').getByRole('link', { name: label }).click()
    await page.getByRole('heading', { name: label, exact: true }).waitFor()
  }

  // Logging in.
  await page.goto(`${site}/admin/products/`)
  await field('Password').waitFor()
  await shot('login')
  await field('Name').fill('admin')
  await field('Password').fill('leaf')
  await button('Log in').click()
  await page.getByRole('heading', { name: 'Products' }).waitFor()

  // The cells, exactly on their grid.
  await page.locator('.home-link').click()
  await page.locator('.cell').first().waitFor()
  await page.waitForTimeout(900)
  assert.equal(await page.locator('.cell').count(), 10)
  const boxes = await page.locator('.cell').evaluateAll((all) => all.map((c) => { const r = c.getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2, r.width] }))
  const [[mx, my, w]] = boxes
  const near = boxes.filter(([x, y], i) => i && Math.abs(Math.hypot(x - mx, y - my) - w) < 1.5)
  assert.equal(near.length, phone ? 4 : 6, 'cells that touch the middle one')
  assert(w >= 104, `cells are ${w}px`)
  await shot('home')

  // A list, and back with the keyboard.
  await page.locator('.cell a', { hasText: 'Orders' }).focus()
  await page.keyboard.press('Enter')
  await page.getByRole('heading', { name: 'Orders' }).waitFor()
  await page.locator('tbody tr').nth(9).waitFor()
  await shot('list')
  await page.locator('.pages').getByRole('link', { name: 'Next' }).click()
  await page.getByText('Page 2 of 3').waitFor()
  await page.locator('.filter').getByRole('link', { name: 'new' }).click()
  await page.getByText('3 orders').waitFor()
  await field('Search').fill('ada')
  await button('Search').click()
  await page.getByText('Nothing found.').or(page.getByText(/^\d+ orders?$/)).first().waitFor()
  await page.goBack()
  await page.getByText('3 orders').waitFor()

  // Add, change, delete.
  await menu('Products')
  await page.getByRole('link', { name: 'Add product' }).click()
  await page.getByRole('heading', { name: 'Add product' }).waitFor()
  await field('Name').fill('Palm')
  await field('Price').fill('cheap')
  await button('Save').click()
  await page.getByText('Enter a number.').waitFor()
  assert.equal(await field('Name').inputValue(), 'Palm', 'nothing typed is lost')
  await shot('form')
  await field('Price').fill('30')
  await field('Stock').fill('5')
  await field('For sale').check()
  await button('Save').click()
  await notice('Product “Palm” was added.')
  await page.getByRole('link', { name: 'Palm', exact: true }).click()
  assert.equal(await field('For sale').isChecked(), true)
  await field('Name').fill('Date palm')
  await button('Save').click()
  await notice('Product “Date palm” was changed.')
  await page.getByRole('link', { name: 'Date palm', exact: true }).click()
  await page.getByRole('link', { name: 'Delete' }).click()
  await page.getByText("This can't be undone.").waitFor()
  await shot('delete')
  await button('Delete').click()
  await notice('Product “Date palm” was deleted.')
  assert.equal(await page.getByRole('link', { name: 'Date palm' }).count(), 0)
  await menu('Log')
  await page.getByRole('heading', { name: 'Log' }).waitFor()
  assert.equal(await page.getByRole('link', { name: 'Add log line' }).count(), 0, 'read only')

  // An editor of the project itself for one field.
  if (front !== 'static') {
    await page.goto(`${site}/admin/orders/edit?id=3`)
    await page.getByRole('group', { name: 'Status' }).getByRole('button', { name: 'packed' }).click()
    await button('Save').click()
    await notice('Order “Sam Okafor” was changed.')
    await page.locator('tbody tr').nth(2).getByText('packed').waitFor()
  }

  // Several at once.
  await menu('Customers')
  await page.getByLabel('Select Jon Berg').check()
  await button('Delete selected').click()
  await page.getByRole('heading', { name: 'Delete this customer?' }).waitFor()
  await page.getByRole('link', { name: 'Keep' }).click()
  await page.getByRole('link', { name: 'Jon Berg' }).waitFor()

  // The plugin store.
  await menu('Plugins')
  await page.getByRole('heading', { name: 'Plugins' }).waitFor()
  await page.getByRole('switch', { name: 'Redirects' }).click()
  await page.getByText("Redirects can't be switched on yet.").waitFor()
  await menu('Plugins')
  await page.locator('.plugin', { hasText: 'Redirects' }).getByRole('link', { name: 'Settings' }).click()
  await field('Addresses').fill('/old -> /report\nnonsense')
  await button('Save').click()
  await page.getByText('Line 2: write it as').waitFor()
  await shot('plugin')
  await field('Addresses').fill('/old -> /report')
  await button('Save').click()
  await notice('The settings of Redirects were saved.')
  await page.getByRole('switch', { name: 'Redirects' }).click()
  await page.locator('[role=switch][aria-checked=true]').waitFor()
  const old = await fetch(`${site}/old?a=1`, { redirect: 'manual' })
  assert.deepEqual([old.status, old.headers.get('location')], [301, '/report?a=1'])

  // Earlier settings can be put back.
  await field('Addresses').fill('/older -> /report')
  await button('Save').click()
  await notice('The settings of Redirects were saved.')
  await page.getByText('Differs in: Addresses').waitFor()
  await shot('versions')
  await button('Put back').click()
  await notice('The earlier settings of Redirects are back.')
  assert.equal(await field('Addresses').inputValue(), '/old -> /report')

  // A plugin with a secret and a screen of its own.
  await page.locator('.crumb a').click()
  await page.locator('.plugin', { hasText: 'Webhook' }).getByRole('link', { name: 'Settings' }).click()
  await field('Address').fill('https://hooks.example.com/x')
  await page.getByLabel('Secret').fill('very-secret-value')
  await button('Save').click()
  await notice('The settings of Webhook were saved.')
  assert.equal(await page.getByLabel('Secret').inputValue(), '')
  assert(!(await page.content()).includes('very-secret-value'), 'a secret came back')
  await page.getByRole('switch', { name: 'Webhook' }).click()
  await notice('Webhook is on.')
  await button('Run now').click()
  await notice('Nothing to send again.')
  await shot('jobs')

  // Undo: right after it, and later in the history.
  await page.locator('.crumb a').click()
  await page.getByRole('switch', { name: 'Undo', exact: true }).click()
  await notice('Undo is on.')
  await menu('Products')
  await page.getByRole('link', { name: 'Ivy', exact: true }).click()
  await page.getByRole('link', { name: 'Delete' }).click()
  await page.getByText('You can undo this for 30 days.').waitFor()
  await button('Delete').click()
  await notice('Product “Ivy” was deleted.')
  assert.equal(await page.getByRole('link', { name: 'Ivy', exact: true }).count(), 0)
  await shot('undo')
  await page.locator('.notice').getByRole('button', { name: 'Undo' }).click()
  await notice('Product “Ivy” is back.')
  await page.getByRole('link', { name: 'Ivy', exact: true }).click()
  await field('Price').fill('9')
  await button('Save').click()
  await notice('Product “Ivy” was changed.')
  await menu('History')
  const history = page.frameLocator('iframe.tool')
  await history.getByText('Price: 8.0 → 9').waitFor()
  await shot('history')
  await history.getByRole('button', { name: 'Undo: Product changed, Ivy' }).click()
  await history.getByText('Product “Ivy” is as before.').waitFor()
  await history.getByText('Undone by admin').first().waitFor()
  await menu('Products')
  await page.locator('tbody tr', { hasText: 'Ivy' }).getByText('9', { exact: true }).waitFor({ state: 'detached' })

  // Logging in with an account people have already. Google itself is not asked anything.
  await menu('Plugins')
  await page.locator('.plugin', { hasText: 'Login with Google' }).getByRole('link', { name: 'Settings' }).click()
  await page.getByText('/admin/login/google/back').waitFor()
  await field('Address of this site').fill(site)
  await field('Who may log in').fill('ada@example.com')
  await field('Google: client ID').fill('test-id')
  await button('Save').click()
  await page.getByText('Fill this in too.').waitFor()
  await field('Google: client secret').fill('test-secret')
  await button('Save').click()
  await notice('were saved.')
  await page.getByRole('switch').first().click()
  await notice('is on.')
  await shot('sign-in')

  // What plugins keep about someone.
  await page.locator('.crumb a').click()
  await page.getByRole('link', { name: 'Find a person' }).click()
  await field('Email address').fill('ada@example.com')
  await button('Find').click()
  await page.getByText('Nothing found. Asked: Webhook, Undo.').waitFor()
  await shot('person')
  await menu('Plugins')
  await page.locator('.plugin.is-on').nth(3).waitFor()
  await page.getByText('Webhook: switched on').waitFor()
  await shot('plugins')
  assert.equal(statSync(file).mode & 0o777, 0o600)
  await menu('Deliveries')
  await page.getByText('Nothing sent yet.').waitFor()

  // A page that a plugin made itself, inside its screen.
  await menu('Plugins')
  await page.getByRole('switch', { name: 'Door sign' }).click()
  await notice('Door sign is on.')
  await menu('Door sign')
  const sign = page.frameLocator('iframe.tool')
  await sign.getByText('The sign says closed.').waitFor()
  await sign.getByRole('button', { name: 'Turn it' }).click()
  await sign.getByText('The sign says open.').waitFor()
  await shot('page')

  // A plugin that someone uploads: nothing happens before they say yes.
  const upload = async (buffer) => {
    await menu('Plugins')
    await page.getByText('Upload a plugin').click()
    await page.getByLabel('File').setInputFiles({ name: 'signal.wasm', mimeType: 'application/wasm', buffer })
    await button('Upload').click()
  }
  const signal = readFileSync(process.env.PLUGIN)
  await upload(Buffer.from('not a plugin'))
  await page.getByText('This is not a plugin').waitFor()
  await upload(signal)
  await page.getByRole('heading', { name: 'What it asks for' }).waitFor()
  await page.getByText('Answers everyone at GET /_p/signal/today.json.').waitFor()
  await page.getByText('Not checked by Hive.').waitFor()
  assert.equal((await fetch(`${site}/_p/signal/today.json`)).status, 404)
  await shot('upload')
  await button('Yes, install it').click()
  await notice('Order signal is installed.')
  await field('Address').fill('https://chat.invalid/in')
  await button('Save').click()
  await notice('The settings of Order signal were saved.')
  await page.getByRole('switch', { name: 'Order signal' }).click()
  await notice('Order signal is on.')
  assert.deepEqual(await (await fetch(`${site}/_p/signal/today.json`)).json(), { orders: 0 })
  await shot('uploaded')
  // A new version, that wants something else.
  const text = signal.toString('latin1').replaceAll('"version": "1.0.0"', '"version": "2.0.0"').replaceAll('today.json', 'later.json')
  await upload(Buffer.from(text, 'latin1'))
  await page.getByText('In place of version 1.0.0.').waitFor()
  assert.equal(await page.locator('.asks .badge').count(), 1)
  await shot('update')
  await button('No, throw it away').click()
  await page.getByRole('heading', { name: 'What it asks for' }).waitFor({ state: 'detached' })
  await menu('Orders per day')
  await page.getByText('No orders yet.').waitFor()
  await menu('Plugins')
  await page.locator('.plugin', { hasText: 'Order signal' }).getByRole('link', { name: 'Settings' }).click()
  await page.getByText('Remove this plugin').click()
  await shot('remove')
  await button('Remove').click()
  await notice('Order signal is removed.')
  assert.deepEqual(readdirSync(`${file}.uploads`), [])
  await menu('Deliveries')

  // The menu stays folded, also after a reload.
  if (!phone) {
    await button('Fold menu').click()
    await page.reload()
    await page.getByText('Nothing sent yet.').waitFor()
    assert((await page.locator('.side').boundingBox()).width < 60)
    await shot('folded')
    await button('Fold menu').click()
  } else {
    await button('Menu').click()
    await page.locator('.side a').first().waitFor()
    await shot('menu')
    await page.keyboard.press('Escape')
  }

  // The new cell, the account, and a cell of the app itself.
  await page.locator('.home-link').click()
  await page.locator('.cell a', { hasText: 'Deliveries' }).waitFor()
  assert.equal(await page.locator('.cell').count(), 13)
  await page.locator('.cell a', { hasText: 'Your account' }).click()
  await page.getByText('You are logged in as').waitFor()
  await page.locator('.home-link').click()
  await page.locator('.cell a', { hasText: 'Stock report' }).click()
  await page.getByRole('heading', { name: 'Stock report' }).waitFor()
  if (front !== 'static') await page.getByRole('link', { name: 'Moss carpet' }).waitFor()
  await shot('own')

  // An unknown address says so, and logging out ends it.
  await page.goto(`${site}/admin/`)
  await button('Log out').click()
  await field('Password').waitFor()
  await page.goto(`${site}/admin/orders/`)
  await field('Password').waitFor()
  await shot('ways')
  const way = page.getByRole('link', { name: 'Sign in with Google' })
  assert.equal(await page.getByRole('link', { name: /Sign in with/ }).count(), 1)
  let asked = ''
  await page.route(/\/admin\/login\/google\?/, async (route) => {
    const response = await route.fetch({ maxRedirects: 0 })
    asked = response.headers().location
    return route.fulfill({ response, status: 200, headers: {}, contentType: 'text/html', body: '<h1>Google</h1>' })
  })
  await way.click()
  await page.getByRole('heading', { name: 'Google' }).waitFor()
  assert(asked.startsWith('https://accounts.google.com/'), asked)
  const state = new URL(asked).searchParams
  assert.equal(state.get('redirect_uri'), `${site}/admin/login/google/back`)
  await page.goto(`${site}/admin/login/google/back?error=access_denied&state=${state.get('state')}`)
  await page.getByText('You stopped logging in with Google.').waitFor()
  await shot('refused')

  assert.deepEqual(wrong, [], 'errors in the console')
  await context.close()
}

const browser = await chromium.launch({
  executablePath: process.env.CHROMIUM,
  // Nothing outside this computer, whatever a page asks for.
  args: ['--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1'],
})
let failed = false
try {
  for (const [name, viewport] of [['1440', { width: 1440, height: 900 }], ['390', { width: 390, height: 844 }], ['360', { width: 360, height: 640 }]]) {
    const file = join(folder, `${name}.json`)
    const server = await start(file)
    try {
      await use(browser, name, viewport, file)
      console.log(`${front} at ${name}: works`)
    } catch (e) {
      failed = true
      console.error(`${front} at ${name}: ${e.stack}`)
      const page = browser.contexts().at(-1)?.pages()[0]
      if (page && shots) await page.screenshot({ path: join(shots, `${front}-${name}-FAILED.png`) })
      for (const c of browser.contexts()) await c.close()
    } finally {
      server.kill()
      await new Promise((done) => server.once('exit', done))
    }
  }
} finally {
  await browser.close()
  rmSync(folder, { recursive: true })
}
process.exit(failed ? 1 : 0)
