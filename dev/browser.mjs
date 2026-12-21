import assert from 'node:assert/strict'
import { createRequire } from 'node:module'

const { chromium } = createRequire(
  process.env.LNBITS_CORE_PATH + '/package.json',
)('playwright')
const config = createRequire(import.meta.url)('../config.json')
const { BASE_URL: base, ADMIN_TOKEN: token, ENTRY_ID: id } = process.env
assert.equal(new URL(base).hostname, '127.0.0.1')
const browser = await chromium.launch()
const errors = []

async function visit(path, width, owner, exercise) {
  const context = await browser.newContext({
    viewport: { width, height: width === 390 ? 844 : 960 },
  })
  try {
    if (owner)
      await context.addCookies([
        { name: 'cookie_access_token', value: token, url: base },
        { name: 'is_lnbits_user_authorized', value: 'true', url: base },
      ])
    await context.route('**/*', (route) =>
      new URL(route.request().url()).origin === base
        ? route.continue()
        : route.abort(),
    )
    const page = await context.newPage()
    page.setDefaultTimeout(20000)
    await page.addInitScript(() => {
      if (window === window.top)
        localStorage.setItem('lnbits.disclaimerShown', 'true')
    })
    page.on('pageerror', (err) => errors.push(err.message))
    page.on('console', (msg) => {
      if (/content security policy|violates.*directive/i.test(msg.text()))
        errors.push(msg.text())
    })
    await page.goto(base + path + '?dark=' + (width === 390))
    const frame = page.frameLocator('iframe.wasm-extension-frame')
    await exercise(frame, width, page)
    await frame
      .locator('body')
      .evaluate(() => document.fonts.ready.then(() => true))
    assert.ok(
      await frame
        .locator('html')
        .evaluate((el) => el.scrollWidth <= el.clientWidth + 1),
      'Horizontal overflow at ' + width,
    )
    assert.equal(await frame.getByRole('alert').count(), 0)
    if (process.env.SCREENSHOTS)
      await page.screenshot({
        path: 'dist/' + (owner ? 'owner' : 'public') + '-' + width + '.png',
      })
  } finally {
    await context.close()
  }
}

async function management(frame, width) {
  await frame.getByText('Fixture', { exact: true }).first().waitFor()
  await frame
    .getByRole('button', { name: 'Pause', exact: true })
    .first()
    .click()
  await frame
    .getByRole('button', { name: 'Resume', exact: true })
    .first()
    .click()
  await frame
    .getByRole('button', { name: 'Pause', exact: true })
    .first()
    .waitFor()
  await frame.getByRole('button', { name: 'Edit', exact: true }).click()
  await frame.getByRole('button', { name: 'Add wave' }).click()
  await frame
    .getByRole('heading', { name: 'Ticket wave 3', exact: true })
    .waitFor()
  await frame.getByRole('button', { name: 'Remove wave' }).last().click()
  await frame.getByLabel('Description').fill('Browser test ' + width)
  await frame.getByRole('button', { name: 'Save', exact: true }).click()
  await frame.getByText('Browser test ' + width, { exact: true }).waitFor()
}

let ticket
async function customer(frame, width, page) {
  await frame.getByText('Fixture', { exact: true }).first().waitFor()
  await frame.getByLabel('Full name').fill('Browser guest')
  await frame.getByLabel('Email').fill('browser@example.org')
  if (width === 390) await frame.getByLabel('Promo code').fill('FREE')
  await frame.getByRole('button', { name: 'Reserve ticket' }).click()
  await frame
    .getByRole('heading', {
      name: width === 390 ? 'paid' : 'pending',
      exact: true,
    })
    .waitFor()
  await frame.locator('.qr canvas').first().waitFor()
  const receipt = await frame.getByText('/ext/ticketdesk/r/').innerText()
  await page.reload()
  await frame.locator('.qr canvas').first().waitFor()
  assert.equal(await frame.getByText('/ext/ticketdesk/r/').innerText(), receipt)
  if (width === 390) {
    await frame.getByText('Browser guest', { exact: true }).waitFor()
    ticket = await frame.getByText(/^r_[a-zA-Z0-9_]+$/).innerText()
  }
}

try {
  for (const width of [1440, 390]) {
    const prefix = '/ext/' + config.id
    await visit(prefix, width, true, management)
    if (config.ui_routes.some((route) => route.path.includes('/p/')))
      await visit(prefix + '/p/' + id, width, false, customer)
    if (width === 390)
      await visit(prefix + '/scan/' + id, width, false, async (frame) => {
        await frame.getByLabel('Scanner code').fill(process.env.SCANNER_CODE)
        await frame.getByLabel('Ticket ID').fill(ticket)
        await frame
          .getByRole('button', { name: 'Check in', exact: true })
          .click()
        await frame
          .getByText('Admitted · Browser guest · Standard · Fixture', {
            exact: true,
          })
          .waitFor()
      })
  }
  assert.deepEqual(errors, [])
  console.log('Verified desktop and mobile LNbits frames', config.id)
} finally {
  await browser.close()
}
