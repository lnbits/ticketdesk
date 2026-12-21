'use strict'
const { h, ref, createApp } = Vue
const { call, request, followTheme } = window.portBridge
const origin = new URL(location.href).origin
const page = ref({}),
  busy = ref(false),
  error = ref('')
const view = ref('loading'),
  offset = ref(0),
  search = ref(''),
  draft = ref(null)

let key, timer, serviceId, sessionKey
const url = (id) => origin + '/ext/ticketdesk/p/' + id
const card = (...children) => h('section', children)
const note = (text) => h('p', text)
const heading = (text) => h('h2', text)
const qr = (value) =>
  h('div', { class: 'qr' }, [
    h(QrcodeVue.default, { value, size: 228, level: 'M' }),
  ])
const details = (title, ...children) =>
  h('details', [h('summary', title), ...children])
async function run(fn) {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    await fn()
  } catch (e) {
    error.value = e.message || 'Operation failed'
  } finally {
    busy.value = false
  }
}
const button = (label, fn) =>
  h(
    'button',
    { type: 'button', disabled: busy.value, onClick: () => run(fn) },
    label,
  )
const link = (url, caption) =>
  button(caption, () => request({ action: 'navigation.open_new_tab', url }))
function field(state, name, label, type = 'text', extra = {}) {
  return h('label', [
    label,
    h('input', {
      name,
      type,
      value: state[name],
      checked: state[name] === true,
      autocomplete: 'off',
      ...extra,
      onInput: ({ target }) => {
        state[name] =
          type === 'checkbox'
            ? target.checked
            : type === 'number'
              ? target.valueAsNumber
              : target.value
      },
    }),
  ])
}
async function reload() {
  page.value = await call('/dashboard?offset=' + offset.value)
}
const guest = ref({ method: 'lightning' }),
  scanner = ref({}),
  notice = ref(''),
  confirm = ref('')
const stamp = () => Math.floor(Date.now() / 1000)
const local = (seconds) =>
  seconds ? new Date(seconds * 1000).toLocaleString() : ''
function dateField(state, name, label) {
  const dt = state[name] ? new Date(state[name] * 1000) : null
  return h('label', [
    label,
    h('input', {
      type: 'datetime-local',
      value: dt
        ? new Date(dt.getTime() - dt.getTimezoneOffset() * 60000)
            .toISOString()
            .slice(0, 16)
        : '',
      onInput: (e) =>
        (state[name] = e.target.value ? Date.parse(e.target.value) / 1000 : 0),
    }),
  ])
}
function select(state, name, label, options, change) {
  return h('label', [
    label,
    h(
      'select',
      {
        name,
        value: state[name],
        onChange: (e) => {
          state[name] = e.target.value
          change?.()
        },
      },
      options.map(([value, caption]) => h('option', { value }, caption)),
    ),
  ])
}
function artwork(id) {
  if (!id) return null
  return h('canvas', {
    class: 'art',
    key: id,
    ref: async (canvas) => {
      if (!canvas || canvas.dataset.loaded) return
      canvas.dataset.loaded = true
      try {
        const image = await createImageBitmap(
          await request({ action: 'assets.get_data', assetId: id }),
        )
        canvas.width = image.width
        canvas.height = image.height
        canvas.getContext('2d').drawImage(image, 0, 0)
        image.close()
      } catch {
        canvas.hidden = true
      }
    },
  })
}
function imageField(state, name, label) {
  return h('div', [
    artwork(state[name]),
    h('label', [
      label + ' (public)',
      h('input', {
        type: 'file',
        accept: 'image/*',
        onChange: (e) =>
          run(async () => {
            const file = e.target.files[0]
            if (file)
              state[name] = (
                await request({ action: 'assets.upload', file, isPublic: true })
              ).id
          }),
      }),
    ]),
    state[name] && button('Remove artwork', () => (state[name] = '')),
  ])
}
async function manage(action, e = {}, body = {}) {
  const res = await call('/manage', 'POST', {
    id: e.id,
    revision: e.revision,
    action,
    ...body,
  })
  confirm.value = ''
  await reload()
  return res
}
function newWave() {
  return {
    title: 'Standard',
    opens: 0,
    closes: stamp() + 86400 * 30,
    capacity: 100,
    price: 1000,
    currency: 'SAT',
    fiatCurrency: 'USD',
  }
}
function edit(e) {
  draft.value = e
    ? JSON.parse(JSON.stringify(e))
    : {
        wallet: page.value.wallets.find((w) => w.type === 'lightning')?.id,
        minimum: 0,
        autoLimit: 0,
        waves: [newWave()],
        promos: [],
        chain: '',
        fiat: '',
      }
}
function editor(d) {
  const { wallets, providers } = page.value
  const options = wallets
    .filter((w) => w.type === 'lightning')
    .map((w) => [w.id, w.name])
  return card(
    heading(d.id ? 'Edit event' : 'New event'),
    h('div', { class: 'fields' }, [
      field(d, 'title', 'Event name'),
      field(d, 'description', 'Description'),
      field(d, 'location', 'Location'),
      !d.id && select(d, 'wallet', 'Lightning wallet', options),
      dateField(d, 'starts', 'Starts'),
      dateField(d, 'ends', 'Ends'),
      field(d, 'minimum', 'Minimum tickets to run', 'number', { min: 0 }),
      select(d, 'chain', 'On-chain wallet', [
        ['', 'Disabled'],
        ...wallets
          .filter((w) => w.type === 'onchain' && w.ready)
          .map((w) => [w.id, w.name]),
      ]),
      d.chain &&
        field(d, 'zeroConf', 'Accept unconfirmed deposits (risky)', 'checkbox'),
      select(d, 'fiat', 'Fiat checkout', [
        ['', 'Disabled'],
        ...providers.map((p) => [p, p]),
      ]),
      imageField(d, 'banner', 'Upload banner'),
    ]),
    note(
      'Times use this browser’s local time zone. Minimum sales are checked at the end of the last wave.',
    ),
    ...d.waves.map((w, i) =>
      h('article', { key: i }, [
        heading('Ticket wave ' + (i + 1)),
        h('div', { class: 'fields' }, [
          field(w, 'title', 'Wave title'),
          dateField(w, 'opens', 'Sales open'),
          dateField(w, 'closes', 'Sales close'),
          field(w, 'capacity', 'Capacity', 'number', { min: 1 }),
          field(w, 'price', 'Ticket price', 'number', { min: 0, step: 0.01 }),
          field(w, 'currency', 'Currency (SAT or fiat)'),
          d.fiat && field(w, 'allowFiat', 'Accept fiat', 'checkbox'),
          d.fiat &&
            w.allowFiat &&
            field(w, 'fiatCurrency', 'Fiat currency for SAT prices'),
          imageField(w, 'image', 'Upload ticket artwork'),
        ]),
        d.waves.length > 1 && button('Remove wave', () => d.waves.splice(i, 1)),
      ]),
    ),
    button('Add wave', () => d.waves.push(newWave())),
    details(
      'Promo codes',
      ...d.promos.map((p, i) =>
        h('div', { class: 'fields' }, [
          field(p, 'code', 'Code'),
          field(p, 'percent', 'Discount (%)', 'number', {
            min: 0.01,
            max: 100,
            step: 0.01,
          }),
          field(p, 'active', 'Enabled', 'checkbox'),
          button('Remove code', () => d.promos.splice(i, 1)),
        ]),
      ),
      button('Add code', () => d.promos.push({ percent: 10, active: true })),
    ),
    details(
      'Automatic refunds',
      note(
        'Set zero to keep refunds manual. A positive limit permits one refund per unused Lightning ticket for a canceled event, including when minimum sales are missed. The wallet grant applies across events and is a per-payment limit. Routing fees may apply.',
      ),
      field(d, 'autoLimit', 'Maximum refund per ticket (sats)', 'number', {
        min: 0,
        max: 100000000,
      }),
    ),
    details(
      'Notifications',
      h('div', { class: 'fields' }, [
        field(d, 'email', 'Email', 'checkbox'),
        field(d, 'nostr', 'Nostr DM', 'checkbox'),
        field(d, 'subject', 'Subject'),
        field(d, 'message', 'Message'),
      ]),
    ),
    button(d.id ? 'Save' : 'Create', async () => {
      const previous = page.value.entries.find((e) => e.id === d.id)
      if (d.autoLimit > 0 && d.autoLimit !== previous?.autoLimit) {
        if (!Number.isSafeInteger(d.autoLimit) || d.autoLimit > 100000000)
          throw Error('Invalid refund limit')
        const grant = await request({
          action: 'permissions.request_background_payment',
          grant: {
            walletId: d.wallet,
            maxAmount: d.autoLimit,
            destinationPolicy: 'external_allowed',
          },
        })
        if (!grant.approved) throw Error('Spending permission declined')
      }
      await manage(d.id ? 'edit' : 'create', d, { ...d, origin })
      draft.value = null
    }),
    button('Cancel', () => (draft.value = null)),
  )
}
function confirmButton(label, id, fn) {
  return confirm.value === id
    ? [
        button('Confirm ' + label, fn),
        button('Back', () => (confirm.value = '')),
      ]
    : button(label, () => (confirm.value = id))
}
async function admit(scan) {
  if (scan)
    scanner.value.ticket = (await request({ action: 'ui.scan_qr' })).value
  const { ticket, code } = scanner.value
  notice.value = ''
  const res =
    view.value === 'owner'
      ? await manage('checkin', {}, { ticket })
      : await call('/scan/' + key, 'POST', { ticket, code })
  scanner.value.ticket = ''
  notice.value =
    'Admitted · ' + res.guest + ' · ' + res.wave + ' · ' + res.event
}
function scannerPage() {
  return card(
    heading('Ticket scanner'),
    h('div', { class: 'fields' }, [
      view.value === 'scanner' &&
        field(scanner.value, 'code', 'Scanner code', 'password'),
      field(scanner.value, 'ticket', 'Ticket ID'),
    ]),
    button('Check in', () => admit(false)),
    button('Scan QR', () => admit(true)),
    notice.value && heading(notice.value),
  )
}
function entry(e) {
  const scan = origin + '/ext/ticketdesk/scan/' + e.id
  return h('section', { key: e.id }, [
    artwork(e.banner),
    heading(e.title),
    note(e.description),
    note([local(e.starts), e.location].filter(Boolean).join(' · ')),
    note(
      [
        e.cancelled ? 'Canceled' : e.active ? 'Active' : 'Paused',
        e.remaining + ' available',
        e.sold + ' sold',
      ].join(' · '),
    ),
    e.autoLimit > 0 && [
      note(
        'Automatic refunds up to ' +
          e.autoLimit +
          ' sats per eligible ticket if canceled.',
      ),
      button('Stop automatic refunds', () => manage('stopRefunds', e)),
    ],
    !e.cancelled && [
      button('Edit', () => edit(e)),
      button(e.active ? 'Pause' : 'Resume', () => manage('toggle', e)),
      link(url(e.id), 'Public page'),
      details('Share registration', note(url(e.id)), qr(url(e.id))),
      details(
        'Share scanner with staff',
        note(scan),
        qr(scan),
        note('Private code · ' + e.scanner),
        button('Replace code', () => manage('rotate', e)),
      ),
      confirmButton('Cancel event', e.id + 'cancel', () => manage('cancel', e)),
    ],
    e.remaining === e.capacity &&
      confirmButton('Delete', e.id + 'delete', () => manage('delete', e)),
  ])
}
function ticket(o) {
  const act = async (action) => {
    try {
      await manage(action, {}, { ticket: o.id })
    } catch (err) {
      await reload()
      throw err
    }
  }
  const e = page.value.entries.find((e) => e.id === o.parent) || o.event
  const paid = ['paid', 'admitted'].includes(o.status)
  return h('article', { key: o.id }, [
    h(
      'strong',
      [o.details.name, o.details.wave, e?.title].filter(Boolean).join(' · '),
    ),
    note(
      [
        o.status,
        o.amount + ' sats',
        o.provider,
        o.refundStatus && 'Refund ' + o.refundStatus,
      ]
        .filter(Boolean)
        .join(' · '),
    ),
    note(o.id),
    o.automaticState &&
      !o.refundStatus &&
      note(
        o.automaticState === 'resolving'
          ? 'Automatic refund unresolved. Check wallet records before taking action.'
          : o.automaticState,
      ),
    details(
      'Booking details',
      note(o.details.email),
      note(o.details.npub),
      note(o.details.promo),
      note(o.hash),
      note(o.refundHash),
      note('Email · ' + (o.emailStatus || 'Not sent')),
      note('Nostr · ' + (o.nostrStatus || 'Not sent')),
    ),
    o.depositSeen &&
      ['pending', 'expired'].includes(o.status) &&
      note(
        o.received +
          ' sats seen, ' +
          o.confirmed +
          ' confirmed. Check this address before taking action.',
      ),
    (o.status === 'pending' ||
      (o.status === 'expired' && o.provider === 'onchain')) &&
      button('Refresh payment', () => act('refresh')),
    o.status === 'issuing' &&
      note('Issuance uncertain. Reconcile this reservation manually.'),
    paid &&
      !e?.cancelled && [
        o.status === 'paid' && button('Check in guest', () => act('checkin')),
        link(origin + '/ext/ticketdesk/r/' + o.id, 'View ticket'),
        (e?.email || e?.nostr) &&
          confirmButton('Resend ticket', o.id + 'mail', () => act('notify')),
      ],
    ((e?.cancelled && paid) || o.status === 'late payment') &&
      o.amount > 0 &&
      !o.refundStatus && [
        note(
          o.details.refund
            ? 'Refund to ' + o.details.refund
            : 'No refund address. Reconcile manually.',
        ),
        o.details.refund &&
          confirmButton(
            'Refund ' + Math.floor(o.msat / 1000) + ' sats',
            o.id + 'refund',
            () => act('refund'),
          ),
      ],
    o.refundStatus &&
      o.refundStatus !== 'refunded' &&
      button('Check refund', () => act('reconcile')),
  ])
}
function owner() {
  const { entries, orders } = page.value
  const visible = orders.filter((o) =>
    [o.id, o.details.name, o.details.email, o.status]
      .join(' ')
      .toLowerCase()
      .includes(search.value.toLowerCase()),
  )
  return [
    draft.value ? editor(draft.value) : button('New event', () => edit()),
    button('Refresh', reload),
    offset.value > 0 &&
      button('Previous', () => {
        offset.value -= 25
        return reload()
      }),
    page.value.more &&
      button('Next', () => {
        offset.value += 25
        return reload()
      }),
    scannerPage(),
    ...entries.map(entry),
    card(
      heading('Tickets'),
      field(search, 'value', 'Search this page', 'search'),
      button('Export CSV', () =>
        request({
          action: 'ui.download_csv',
          filename: 'tickets.csv',
          columns: ['Ticket', 'Name', 'Email', 'Wave', 'Status', 'Sats'],
          rows: visible.map((o) => [
            o.id,
            o.details.name,
            o.details.email,
            o.details.wave,
            o.status,
            o.amount,
          ]),
        }),
      ),
      button('Recover pending bookings', () => manage('recover')),
      ...visible.map(ticket),
    ),
  ]
}
async function poll() {
  clearTimeout(timer)
  page.value = await call('/receipt/' + key)
  if (page.value.status === 'pending') timer = setTimeout(() => run(poll), 4000)
}
async function order() {
  guest.value.attempt ??= crypto.randomUUID().replaceAll('-', '')
  await request({
    action: 'storage.session.set',
    key: sessionKey,
    value: guest.value.attempt,
  })
  const res = await call('/submit/' + key, 'POST', guest.value)
  key = res.id
  view.value = 'receipt'
  page.value = { status: 'pending' }
  await poll()
}
function receipt() {
  const p = page.value
  return card(
    heading(p.title),
    heading(p.status),
    p.confirmation && note(p.confirmation),
    p.refundStatus && note('Refund · ' + p.refundStatus),
    p.status === 'issuing' && [
      note(
        'Issuance uncertain. Contact the organizer before making another reservation.',
      ),
      button('Check status', poll),
    ],
    p.received != null &&
      note(
        p.received +
          ' of ' +
          p.amount +
          ' sats seen, ' +
          p.confirmed +
          ' confirmed. Do not send again. Contact the organizer for partial or missing payments.',
      ),
    p.status === 'late payment' &&
      note(
        'Payment arrived after expiry. Contact the organizer for a refund review.',
      ),
    p.status === 'pending' && [
      p.pr &&
        (p.pr.startsWith('https://')
          ? link(p.pr, 'Open checkout')
          : [qr(p.pr), details('Payment request', note(p.pr))]),
      button('Check payment', poll),
    ],
    p.ticket && [
      artwork(p.image),
      heading(p.guest),
      note(p.wave),
      qr(p.ticket),
      note(p.ticket),
    ],
    note('Save your private receipt link'),
    note(origin + '/ext/ticketdesk/r/' + key),
    sessionKey &&
      ['paid', 'admitted', 'expired'].includes(p.status) &&
      confirmButton('Book another seat', key + 'new', async () => {
        const service = await call('/view/' + serviceId)
        await request({
          action: 'storage.session.set',
          key: sessionKey,
          value: '',
        })
        clearTimeout(timer)
        key = serviceId
        page.value = service
        guest.value = {
          method: 'lightning',
          wave: service.waves.find((w) => w.open)?.id,
        }
        confirm.value = ''
        view.value = 'public'
      }),
  )
}
function customerPage() {
  const p = page.value,
    g = guest.value,
    choices = p.waves.filter((w) => w.open)
  const w = choices.find((w) => w.id === g.wave)
  const methods = [['lightning', 'Lightning']]
  if (w?.price > 0 && p.onchain) methods.push(['onchain', 'On-chain'])
  if (w?.price > 0 && w.allowFiat && p.fiat) methods.push(['fiat', p.fiat])
  return card(
    artwork(p.banner),
    heading(p.title),
    note(p.description),
    note(
      [p.location, local(p.starts), local(p.ends)].filter(Boolean).join(' · '),
    ),
    p.minimum > 0 && note('Requires ' + p.minimum + ' sales to go ahead.'),
    !w
      ? note('No tickets currently available.')
      : [
          select(
            g,
            'wave',
            'Ticket wave',
            choices.map((w) => [
              w.id,
              w.title + ' · ' + w.price + ' ' + w.currency,
            ]),
            () => (g.method = 'lightning'),
          ),
          note(w.remaining + ' available · Sales close ' + local(w.closes)),
          h('div', { class: 'fields' }, [
            field(g, 'name', 'Full name'),
            field(g, 'email', 'Email', 'email'),
            p.nostr && field(g, 'npub', 'Nostr npub (optional)'),
            field(g, 'promo', 'Promo code (optional)'),
            field(g, 'refund', 'Lightning refund address (optional)'),
            w.price > 0 && select(g, 'method', 'Pay with', methods),
          ]),
          g.method === 'onchain' &&
            note(
              'Unpaid on-chain reservations expire after 24 hours and a fresh empty scan. Save the private receipt.',
            ),
          button(w.price > 0 ? 'Reserve ticket' : 'Register', order),
        ],
  )
}
createApp({
  render: () =>
    h('main', [
      h('small', 'LNbits · FakeWallet only'),
      h('h1', 'Ticket Desk'),
      error.value && h('aside', { role: 'alert' }, error.value),
      view.value === 'loading'
        ? note('Connecting…')
        : view.value === 'owner'
          ? owner()
          : view.value === 'receipt'
            ? receipt()
            : view.value === 'scanner'
              ? scannerPage()
              : customerPage(),
    ]),
})
  .use(Quasar)
  .mount('#app')
run(async () => {
  const context = await followTheme()
  const { receipt, id, scanner } = context.routeParams || {}
  key = receipt || id || scanner
  if (context.public && scanner) {
    view.value = 'scanner'
    return
  }
  if (context.public && receipt) {
    view.value = 'receipt'
    await poll()
    return
  }
  if (context.public) {
    serviceId = key
    sessionKey = 'booking.' + key
    const saved = await request({
      action: 'storage.session.get',
      key: sessionKey,
    })
    if (saved.value) {
      const prior = await call('/submit/' + key, 'POST', {
        attempt: saved.value,
        recoverOnly: true,
      })
      if (prior.id) {
        key = prior.id
        view.value = 'receipt'
        await poll()
        return
      }
      guest.value.attempt = saved.value
    }
    page.value = await call('/view/' + key)
    guest.value.wave = page.value.waves.find((w) => w.open)?.id
  } else await reload()
  view.value = context.public ? 'public' : 'owner'
})
