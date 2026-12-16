<script setup lang="ts">
import { computed, reactive, ref } from 'vue'

type Mount = {
  id: number
  imported?: boolean
  path: string
  username: string
  fallback: string
  listenerLimit: string
  maxDuration: string
  signed: boolean
  signedTtl: string
  countriesAllow: string
  countriesDeny: string
  ipDeny: string
  encoderIps: string
}
type Relay = { id: number; mount: string; url: string; username: string; onDemand: boolean }

let nextId = 1
const newMount = (path = '/radio.mp3'): Mount => ({
  id: nextId++, path, username: 'source', fallback: '', listenerLimit: '', maxDuration: '',
  signed: false, signedTtl: '86400', countriesAllow: '', countriesDeny: '', ipDeny: '', encoderIps: '',
})

const defaults = () => ({
  listen: '127.0.0.1:8000',
  adminListen: '127.0.0.1:9090',
  logFilter: 'quikcast=info',
  tls: false,
  tlsCert: 'secrets/tls/fullchain.pem',
  tlsKey: 'secrets/tls/privkey.pem',
  proxy: false,
  proxyIps: '',
  proxyCloudflare: false,
  proxyProtocol: false,
  mgmt: false,
  mgmtRemote: false,
  mgmtAllowedIps: '',
  icecast: false,
  icecastUser: 'admin',
  ui: false,
  uiMode: 'private',
  uiUser: 'admin',
  uiSecureCookie: true,
  uiPublicUrl: '',
  access: false,
  accCountriesAllow: '',
  accCountriesDeny: '',
  accIpDeny: '',
  accAsnsDeny: '',
  accPerIp: '',
  sources: false,
  relays: false,
  hls: false,
  hlsUser: 'hls',
  hlsCors: '',
  maxListeners: '',
})
const s = reactive(defaults())
const mounts = ref<Mount[]>([newMount()])
const relays = ref<Relay[]>([])

const addMount = () => mounts.value.push(newMount(`/stream${mounts.value.length + 1}.mp3`))
const removeMount = (id: number) => (mounts.value = mounts.value.filter((m) => m.id !== id))
const addRelay = () =>
  relays.value.push({ id: nextId++, mount: mounts.value[0]?.path ?? '', url: '', username: '', onDemand: false })
const removeRelay = (id: number) => (relays.value = relays.value.filter((r) => r.id !== id))

function applyPreset(kind: 'local' | 'docker') {
  s.listen = kind === 'docker' ? '0.0.0.0:8000' : '127.0.0.1:8000'
  s.adminListen = '127.0.0.1:9090'
}

// ---- Import from an Icecast icecast.xml ----------------------------------
const importXml = ref('')
const xmlPre = ref<HTMLElement | null>(null)
const xmlHtml = computed(() => {
  const e = (x: string) => x.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
  return (
    e(importXml.value)
      .replace(/(&lt;!--[\s\S]*?--&gt;)|(&lt;\/?)([\w:.-]+)((?:[^&]|&(?!gt;))*?)(\/?&gt;)/g, (_a, c, open, name, attrs, close) => {
        if (c) return `<span class="tk-c">${c}</span>`
        const a = attrs.replace(/([\w:.-]+)(=)("[^"]*"|'[^']*')?/g, (_m: string, k: string, eq: string, v: string) =>
          `<span class="tk-k">${k}</span>${eq}${v ? `<span class="tk-s">${v}</span>` : ''}`)
        return `<span class="tk-p">${open}</span><span class="tk-t">${name}</span>${a}<span class="tk-p">${close}</span>`
      }) + '\n'
  )
})
function syncXmlScroll(ev: Event) {
  const ta = ev.target as HTMLTextAreaElement
  if (xmlPre.value) { xmlPre.value.scrollTop = ta.scrollTop; xmlPre.value.scrollLeft = ta.scrollLeft }
}
const importNote = ref({ icecastAdmin: false, sources: false })
const importReport = ref<{ level: 'ok' | 'warn' | 'error'; text: string }[]>([])

function importIcecast() {
  const rep: { level: 'ok' | 'warn' | 'error'; text: string }[] = []
  const ok = (text: string) => rep.push({ level: 'ok', text })
  const warn = (text: string) => rep.push({ level: 'warn', text })
  const doc = new DOMParser().parseFromString(importXml.value.trim(), 'application/xml')
  if (!importXml.value.trim() || doc.querySelector('parsererror') || doc.documentElement.nodeName !== 'icecast') {
    importReport.value = [{ level: 'error', text: 'That does not look like an icecast.xml file. Paste the whole file, starting at <icecast>.' }]
    return
  }
  const root = doc.documentElement
  const kids = (el: Element | null, name: string) => (el ? Array.from(el.children).filter((c) => c.nodeName === name) : [])
  const kid = (el: Element | null, name: string) => kids(el, name)[0] ?? null
  const txt = (el: Element | null, name: string) => kid(el, name)?.textContent?.trim() ?? ''
  const has = (el: Element | null, name: string) => kid(el, name) !== null

  Object.assign(s, defaults())
  mounts.value = []
  relays.value = []
  importNote.value = { icecastAdmin: false, sources: false }

  // Listeners
  const sockets = kids(root, 'listen-socket')
  const plain = sockets.filter((x) => txt(x, 'ssl') !== '1' && !txt(x, 'shoutcast-mount'))
  const tlsSock = sockets.find((x) => txt(x, 'ssl') === '1')
  const main = plain[0] ?? tlsSock
  if (main) {
    const bind = txt(main, 'bind-address') || '0.0.0.0'
    s.listen = `${bind.includes(':') ? `[${bind}]` : bind}:${txt(main, 'port') || '8000'}`
    ok(`Public address ${s.listen}.`)
  } else warn('No <listen-socket> found, so the public address is the default.')
  if (plain.length > 1) warn('Quikcast has one public port. Only the first <listen-socket> was used.')
  if (tlsSock) {
    s.tls = true
    const cert = txt(kid(root, 'paths'), 'ssl-certificate')
    ok('HTTPS turned on.')
    warn(`Icecast keeps the certificate and key in one PEM${cert ? ` (${cert})` : ''}. Quikcast wants them as two files: the chain and the private key. Split it or use your Let's Encrypt files.`)
    if (plain.length && tlsSock !== main) warn('Quikcast serves HTTPS on its one public port, not alongside a plain HTTP port.')
  }
  if (sockets.some((x) => txt(x, 'shoutcast-mount'))) warn('Shoutcast-compatible sockets are not supported. Encoders must use the Icecast protocol.')

  // Limits
  const clients = txt(kid(root, 'limits'), 'clients')
  if (/^\d+$/.test(clients)) { s.maxListeners = clients; ok(`Listener cap ${clients} (limits.max_listeners).`) }

  // Authentication
  const auth = kid(root, 'authentication')
  if (txt(auth, 'source-password')) {
    s.sources = true
    importNote.value.sources = true
    ok('Your global <source-password> let any encoder create any mount, so Dynamic mounts is on. Turn it off if you only want the mounts listed.')
  }
  if (txt(auth, 'admin-password')) {
    s.icecast = true
    s.icecastUser = txt(auth, 'admin-user') || 'admin'
    importNote.value.icecastAdmin = true
    ok('Admin user and password became the Icecast admin API, so panels that read Icecast keep working.')
  }

  // Mounts
  for (const x of kids(root, 'mount')) {
    const path = txt(x, 'mount-name')
    if (!path) continue
    if (/[*?]/.test(path)) { warn(`Mount pattern ${path} has no equivalent. Use Dynamic mounts or list the mounts you need.`); continue }
    const m = newMount(path)
    m.imported = true
    m.username = txt(x, 'username') || 'source'
    m.fallback = txt(x, 'fallback-mount')
    const max = txt(x, 'max-listeners')
    if (/^\d+$/.test(max)) m.listenerLimit = max
    const dur = txt(x, 'max-listener-duration')
    if (/^\d+$/.test(dur) && dur !== '0') m.maxDuration = dur
    const a = kid(x, 'authentication')
    if (a) warn(`Mount ${path}: listener authentication (${a.getAttribute('type') ?? 'unknown'}) is not carried over. Quikcast uses signed links instead (tick "Require signed links" if you need them).`)
    for (const k of ['intro', 'on-connect', 'on-disconnect', 'dump-file', 'burst-size'])
      if (has(x, k)) warn(`Mount ${path}: <${k}> is not supported and was dropped.`)
    mounts.value.push(m)
  }
  if (mounts.value.length) ok(`${mounts.value.length} mount${mounts.value.length === 1 ? '' : 's'} imported.`)
  const paths = mounts.value.map((m) => m.path)
  for (const m of mounts.value)
    if (m.fallback && !paths.includes(m.fallback)) {
      warn(`Mount ${m.path}: fallback ${m.fallback} is not a mount in this file, so it was added as one.`)
      const f = newMount(m.fallback); f.imported = true; mounts.value.push(f); paths.push(f.path)
    }

  // Relays
  const rl = kids(root, 'relay')
  if (rl.length) s.relays = true
  for (const x of rl) {
    const server = txt(x, 'server')
    const remote = txt(x, 'mount') || '/'
    const local = txt(x, 'local-mount') || remote
    if (!server) continue
    const port = txt(x, 'port') || '8000'
    const https = txt(x, 'port') === '443'
    if (!paths.includes(local)) { const m = newMount(local); m.imported = true; mounts.value.push(m); paths.push(local) }
    relays.value.push({
      id: nextId++, mount: local, url: `${https ? 'https' : 'http'}://${server}${port === '80' || https ? '' : ':' + port}${remote}`,
      username: txt(x, 'username'), onDemand: ['1', 'true'].includes(txt(x, 'on-demand')),
    })
  }
  if (rl.length) ok(`${relays.value.length} relay${relays.value.length === 1 ? '' : 's'} imported. Relay passwords need to go into secret files.`)
  if (kid(root, 'master-server') || kid(root, 'master-server-port')) warn('Master/slave relaying is not carried over. Use [[relays]] or replicas.')
  if (kid(root, 'directory')) warn('YP directory listings are not supported.')

  warn('Passwords from the XML are never copied into the output. Put them in the secret files listed under "Create the secrets".')
  importReport.value = rep
}

const list = (v: string) => v.split(/[\s,]+/).filter(Boolean)
const q = (v: string) => JSON.stringify(v)
const arr = (items: string[]) => `[${items.map(q).join(', ')}]`
const int = (v: string) => (/^\d+$/.test(v.trim()) ? v.trim() : '')

// Secret file names derived from the mount path: "/radio.mp3" -> "radio".
const slugs = computed(() => {
  const seen = new Map<string, number>()
  return mounts.value.map((m) => {
    let base = m.path.replace(/^\/+/, '').replace(/\.[^./]*$/, '').replace(/[^A-Za-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'mount'
    const n = (seen.get(base) ?? 0) + 1
    seen.set(base, n)
    return n > 1 ? `${base}-${n}` : base
  })
})

const secrets = computed(() => {
  const out: { path: string; generate: boolean; note: string }[] = []
  const gen = (path: string, note: string) => out.push({ path, generate: true, note })
  mounts.value.forEach((m, i) => {
    if (m.imported)
      out.push({ path: `secrets/${slugs.value[i]}-source`, generate: false, note: `encoder password for ${m.path} (reuse your Icecast one, or pick a new one of 16+ characters)` })
    else gen(`secrets/${slugs.value[i]}-source`, `encoder password for ${m.path}`)
    if (m.signed) gen(`secrets/${slugs.value[i]}-signing-key`, `signed-URL key for ${m.path}`)
  })
  if (s.mgmt) gen('secrets/management-token', 'management API token')
  if (s.icecast) {
    if (importNote.value.icecastAdmin) out.push({ path: 'secrets/icecast-admin', generate: false, note: 'Icecast admin API password (16+ characters; your old Icecast admin password if it is long enough)' })
    else gen('secrets/icecast-admin', 'Icecast admin API password (16+ characters)')
  }
  if (s.ui) gen('secrets/ui-password', 'console password')
  if (s.sources) {
    if (importNote.value.sources) out.push({ path: 'secrets/dynamic-source', generate: false, note: 'your Icecast <source-password>, or a new one of 16+ characters' })
    else gen('secrets/dynamic-source', 'password for dynamic mounts')
  }
  if (s.hls) gen('secrets/hls-ingest', 'HLS ingest password')
  if (s.relays)
    relays.value.forEach((r) => {
      if (r.username.trim())
        out.push({ path: `secrets/${relaySlug(r)}-upstream`, generate: false, note: `the upstream's own password for ${r.mount}` })
    })
  return out
})
const relaySlug = (r: Relay) => {
  const i = mounts.value.findIndex((m) => m.path === r.mount)
  return i >= 0 ? slugs.value[i] : 'relay'
}

const issues = computed(() => {
  const out: { level: 'error' | 'warn'; text: string }[] = []
  const err = (text: string) => out.push({ level: 'error', text })
  const warn = (text: string) => out.push({ level: 'warn', text })
  const paths = mounts.value.map((m) => m.path)
  mounts.value.forEach((m) => {
    const label = m.path || '(empty path)'
    if (!/^\/[^/]/.test(m.path) || m.path.endsWith('/') || /\/\//.test(m.path) || /\s/.test(m.path))
      err(`Mount ${label}: the path needs a leading "/", no trailing "/" and no spaces.`)
    if (paths.filter((p) => p === m.path).length > 1) err(`Mount ${label} is listed more than once.`)
    if (!/^[\x21-\x7e]{1,64}$/.test(m.username) || m.username.includes(':'))
      err(`Mount ${label}: the username must be 1–64 visible characters with no ":".`)
    if (m.fallback) {
      if (m.fallback === m.path) err(`Mount ${label} cannot be its own fallback.`)
      else if (!paths.includes(m.fallback)) err(`Mount ${label}: fallback ${m.fallback} is not one of your mounts.`)
    }
    for (const c of [...list(m.countriesAllow), ...list(m.countriesDeny)])
      if (!/^[A-Za-z]{2}$/.test(c)) err(`Mount ${label}: "${c}" is not a two-letter country code.`)
  })
  if (mounts.value.length > 64) err('At most 64 static mounts are allowed here; raise limits.max_mounts in the generated file to go higher.')
  if (!/^\S+:\d+$/.test(s.listen)) err('Public address must look like host:port, e.g. 0.0.0.0:8000.')
  if (!/^\S+:\d+$/.test(s.adminListen)) err('Admin address must look like host:port, e.g. 127.0.0.1:9090.')
  const loopback = /^(127\.|\[?::1\]?|localhost)/.test(s.adminListen)
  if (!loopback && !(s.mgmt && s.mgmtRemote))
    err('The admin address must be loopback unless remote management is on (Management API → allow remote).')
  if (s.mgmt && s.mgmtRemote && !s.tls)
    warn('Remote management without native HTTPS sends the token in clear text. Use a TLS proxy, a VPN or a firewall.')
  if (s.tls && (!s.tlsCert || !s.tlsKey)) err('HTTPS needs both a certificate and a key path.')
  if (s.proxy && !list(s.proxyIps).length && !s.proxyCloudflare && !s.proxyProtocol)
    warn('Proxy section is on but nothing is trusted yet, so it will be left out.')
  if (s.ui && !s.tls && !s.proxy && s.uiSecureCookie)
    warn('Console cookies are marked secure. Over plain HTTP, sign-in will not stick: use HTTPS or untick "secure cookie".')
  if (s.icecast && (!/^[\x21-\x7e]{1,64}$/.test(s.icecastUser) || s.icecastUser.includes(':')))
    err('Icecast admin username must be 1–64 visible characters with no ":".')
  if (s.icecast && s.icecastUser !== 'admin')
    warn('Many Icecast clients always log in as "admin". Change the username only if yours lets you set it.')
  if (s.ui && s.uiUser.includes(':')) err('Console username must not contain ":".')
  if (s.accAsnsDeny && list(s.accAsnsDeny).some((n) => !/^[1-9]\d*$/.test(n)))
    err('ASNs must be positive whole numbers, e.g. 16509, 14061.')
  for (const c of [...list(s.accCountriesAllow), ...list(s.accCountriesDeny)])
    if (!/^[A-Za-z]{2}$/.test(c)) err(`"${c}" is not a two-letter country code.`)
  if (s.relays) {
    if (!relays.value.length) warn('Relays are on but none is defined.')
    relays.value.forEach((r, i) => {
      if (!paths.includes(r.mount)) err(`Relay ${i + 1}: mount ${r.mount || '(none)'} is not one of your mounts.`)
      if (!/^https?:\/\/\S+$/.test(r.url)) err(`Relay ${i + 1}: the upstream needs a full http:// or https:// URL.`)
    })
    if (relays.value.length > 16) err('At most 16 relays are allowed.')
  }
  if (s.hls && s.hlsCors && !/^https?:\/\/[^/\s]+$/.test(s.hlsCors)) err('HLS CORS origin must be an origin like https://player.example (no path).')
  return out
})

const toml = computed(() => {
  const L: string[] = []
  const section = (title: string, comment?: string) => {
    if (L.length) L.push('')
    if (comment) L.push(`# ${comment}`)
    L.push(title)
  }
  L.push('# Generated by the Quikcast config generator.')
  L.push('# Check it without starting:  quikcast --config quikcast.toml --check')
  L.push('# Secret file paths are relative to this file.', '')
  L.push(`listen = ${q(s.listen)}`)
  L.push(`admin_listen = ${q(s.adminListen)}`)
  if (s.logFilter && s.logFilter !== 'quikcast=info') L.push(`log_filter = ${q(s.logFilter)}`)

  if (int(s.maxListeners)) {
    section('[limits]', 'Capacity.')
    L.push(`max_listeners = ${int(s.maxListeners)}`)
  }
  if (s.tls) {
    section('[tls]', 'Native HTTPS on the public listener.')
    L.push(`cert_file = ${q(s.tlsCert)}`, `key_file = ${q(s.tlsKey)}`)
  }
  if (s.proxy && (list(s.proxyIps).length || s.proxyCloudflare || s.proxyProtocol)) {
    section('[trusted_proxies]', 'Real listener addresses behind a proxy.')
    if (list(s.proxyIps).length) L.push(`ips = ${arr(list(s.proxyIps))}`)
    if (s.proxyCloudflare) L.push('providers = ["cloudflare"]')
    if (s.proxyProtocol) L.push('proxy_protocol = true')
  }
  if (s.mgmt) {
    section('[management]', 'Management API on admin_listen.')
    L.push('token_file = "secrets/management-token"')
    if (s.mgmtRemote) {
      L.push('allow_remote = true')
      if (list(s.mgmtAllowedIps).length) L.push(`allowed_ips = ${arr(list(s.mgmtAllowedIps))}`)
      if (s.tls) L.push('tls = true')
    }
  }
  if (s.icecast) {
    section('[icecast_admin]', 'Icecast-compatible admin API on the public listener.')
    if (s.icecastUser !== 'admin') L.push(`username = ${q(s.icecastUser)}`)
    L.push('password_file = "secrets/icecast-admin"')
  }
  if (s.ui) {
    section('[ui]', 'Operator console.')
    L.push('enabled = true', `mode = ${q(s.uiMode)}`, `username = ${q(s.uiUser)}`, 'password_file = "secrets/ui-password"')
    if (!s.uiSecureCookie) L.push('secure_cookie = false')
    if (s.uiPublicUrl) L.push(`public_url = ${q(s.uiPublicUrl)}`)
  }
  if (s.access) {
    const a: string[] = []
    if (list(s.accIpDeny).length) a.push(`ip_deny = ${arr(list(s.accIpDeny))}`)
    if (list(s.accCountriesAllow).length) a.push(`countries_allow = ${arr(list(s.accCountriesAllow).map((c) => c.toUpperCase()))}`)
    if (list(s.accCountriesDeny).length) a.push(`countries_deny = ${arr(list(s.accCountriesDeny).map((c) => c.toUpperCase()))}`)
    if (list(s.accAsnsDeny).length) a.push(`asns_deny = [${list(s.accAsnsDeny).join(', ')}]`)
    if (int(s.accPerIp)) a.push(`listeners_per_ip = ${int(s.accPerIp)}`)
    if (a.length) {
      section('[access]', 'Listener restrictions for every mount.')
      L.push(...a)
    }
  }
  if (s.sources) {
    section('[sources]', 'Encoders may create mounts that are not listed here.')
    L.push('allow_dynamic_mounts = true', 'username = "source"', 'secret_file = "secrets/dynamic-source"')
  }
  mounts.value.forEach((m, i) => {
    section('[[mounts]]')
    L.push(`path = ${q(m.path)}`)
    L.push(`username = ${q(m.username)}`)
    L.push(`secret_file = ${q(`secrets/${slugs.value[i]}-source`)}`)
    if (m.fallback) L.push(`fallback = ${q(m.fallback)}`)
    if (int(m.listenerLimit)) L.push(`listener_limit = ${int(m.listenerLimit)}`)
    if (int(m.maxDuration)) L.push(`max_listener_duration = ${int(m.maxDuration)}`)
    if (m.signed) {
      L.push('', '[mounts.listener_auth]', 'type = "signed_url"')
      L.push(`secret_file = ${q(`secrets/${slugs.value[i]}-signing-key`)}`)
      if (int(m.signedTtl)) L.push(`max_ttl_seconds = ${int(m.signedTtl)}`)
    }
    const a: string[] = []
    if (list(m.ipDeny).length) a.push(`ip_deny = ${arr(list(m.ipDeny))}`)
    if (list(m.countriesAllow).length) a.push(`countries_allow = ${arr(list(m.countriesAllow).map((c) => c.toUpperCase()))}`)
    if (list(m.countriesDeny).length) a.push(`countries_deny = ${arr(list(m.countriesDeny).map((c) => c.toUpperCase()))}`)
    if (a.length) L.push('', '[mounts.access]', ...a)
    if (list(m.encoderIps).length) L.push('', '[mounts.source_access]', `ip_allow = ${arr(list(m.encoderIps))}`)
  })
  if (s.relays)
    relays.value.forEach((r) => {
      section('[[relays]]', L.some((l) => l === '[[relays]]') ? undefined : 'Pull an upstream into a mount (the relay owns the mount, so no encoder connects to it).')
      L.push(`mount = ${q(r.mount)}`, `url = ${q(r.url)}`)
      if (r.username.trim()) L.push(`username = ${q(r.username.trim())}`, `secret_file = ${q(`secrets/${relaySlug(r)}-upstream`)}`)
      if (r.onDemand) L.push('on_demand = true')
    })
  if (s.hls) {
    section('[adaptive]', 'Independent HLS ingest.')
    L.push(`username = ${q(s.hlsUser)}`, 'secret_file = "secrets/hls-ingest"')
    if (s.hlsCors) L.push(`cors_origin = ${q(s.hlsCors)}`)
  }
  return L.join('\n') + '\n'
})

// Minimal TOML highlighter for the lines this generator emits.
const esc = (t: string) => t.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
const tomlHtml = computed(() =>
  toml.value
    .split('\n')
    .map((line) => {
      const t = line.trim()
      if (t.startsWith('#')) return `<span class="tk-c">${esc(line)}</span>`
      if (/^\[\[?[^\]]+\]\]?$/.test(t)) return `<span class="tk-t">${esc(line)}</span>`
      const m = line.match(/^(\s*)([A-Za-z0-9_.-]+)(\s*=\s*)(.*)$/)
      if (!m) return esc(line)
      const value = esc(m[4]).replace(
        /("(?:[^"\\]|\\.)*")|\b(true|false)\b|\b(\d+)\b/g,
        (_all, str, bool, num) =>
          str ? `<span class="tk-s">${str}</span>` : bool ? `<span class="tk-b">${bool}</span>` : `<span class="tk-n">${num}</span>`,
      )
      return `${m[1]}<span class="tk-k">${m[2]}</span>${esc(m[3])}${value}`
    })
    .join('\n'),
)

const secretsScript = computed(() => {
  const gen = secrets.value.filter((x) => x.generate)
  const dirs = [...new Set(secrets.value.map((x) => x.path.split('/').slice(0, -1).join('/')))]
  const lines = [`mkdir -p ${dirs.join(' ')}`]
  for (const x of gen) lines.push(`openssl rand -hex 32 > ${x.path}   # ${x.note}`)
  return lines.join('\n')
})
const manual = computed(() => secrets.value.filter((x) => !x.generate))

const hasErrors = computed(() => issues.value.some((i) => i.level === 'error'))
const copied = ref('')
async function copy(what: 'toml' | 'secrets') {
  try {
    await navigator.clipboard.writeText(what === 'toml' ? toml.value : secretsScript.value)
    copied.value = what
    setTimeout(() => (copied.value = ''), 1600)
  } catch {
    /* clipboard blocked: the text is selectable */
  }
}
function download() {
  const url = URL.createObjectURL(new Blob([toml.value], { type: 'text/plain' }))
  const a = Object.assign(document.createElement('a'), { href: url, download: 'quikcast.toml' })
  a.click()
  URL.revokeObjectURL(url)
}
</script>

<template>
  <div class="cg">
    <div class="cg-layout">
    <div class="cg-form">
      <!-- Import -->
      <section class="cg-card">
        <h3>Start from an Icecast config <span class="cg-hint">optional</span></h3>
        <label>Paste your icecast.xml
          <div class="cg-xml">
            <pre ref="xmlPre" aria-hidden="true"><code v-html="xmlHtml"></code></pre>
            <textarea v-model="importXml" rows="8" spellcheck="false" wrap="off" placeholder="<icecast> ... </icecast>" @scroll="syncXmlScroll"></textarea>
          </div>
        </label>
        <p class="cg-note">Converted in your browser. Nothing is uploaded, and passwords are never copied into the result.</p>
        <button type="button" class="cg-btn" @click="importIcecast">Convert to Quikcast</button>
        <ul v-if="importReport.length" class="cg-issues">
          <li v-for="(r, n) in importReport" :key="n" :class="r.level">{{ r.text }}</li>
        </ul>
      </section>

      <!-- Listeners -->
      <section class="cg-card">
        <h3>Listeners</h3>
        <div class="cg-row">
          <button type="button" class="cg-chip" @click="applyPreset('local')">Local test</button>
          <button type="button" class="cg-chip" @click="applyPreset('docker')">Docker / Dokploy</button>
        </div>
        <label>Public address <span class="cg-hint">listeners, encoders, HLS</span>
          <input v-model="s.listen" spellcheck="false" />
        </label>
        <label>Admin address <span class="cg-hint">health, metrics, management API</span>
          <input v-model="s.adminListen" spellcheck="false" />
        </label>
      </section>

      <!-- Mounts -->
      <section class="cg-card">
        <h3>Mounts <span class="cg-hint">one per stream</span></h3>
        <div v-for="(m, i) in mounts" :key="m.id" class="cg-sub">
          <div class="cg-sub-head">
            <strong>Mount {{ i + 1 }}</strong>
            <button v-if="mounts.length > 1" type="button" class="cg-link" @click="removeMount(m.id)">Remove</button>
          </div>
          <div class="cg-grid">
            <label>Path <input v-model="m.path" spellcheck="false" /></label>
            <label>Encoder username <input v-model="m.username" spellcheck="false" /></label>
            <label>Fallback mount <span class="cg-hint">optional</span>
              <select v-model="m.fallback">
                <option value="">None</option>
                <option v-for="o in mounts.filter((x) => x.id !== m.id)" :key="o.id" :value="o.path">{{ o.path }}</option>
              </select>
            </label>
            <label>Listener limit <span class="cg-hint">blank = default</span>
              <input v-model="m.listenerLimit" inputmode="numeric" placeholder="500" />
            </label>
          </div>
          <details>
            <summary>More options for this mount</summary>
            <div class="cg-grid">
              <label>Max listen time (s) <input v-model="m.maxDuration" inputmode="numeric" placeholder="14400" /></label>
              <label>Allowed countries <span class="cg-hint">GH, NG</span><input v-model="m.countriesAllow" placeholder="GH, NG" /></label>
              <label>Blocked countries <input v-model="m.countriesDeny" placeholder="XX" /></label>
              <label>Blocked IPs / CIDRs <input v-model="m.ipDeny" placeholder="198.51.100.7" /></label>
              <label>Encoder IPs allowed <span class="cg-hint">who may connect an encoder</span><input v-model="m.encoderIps" placeholder="203.0.113.10" /></label>
            </div>
            <label class="cg-check"><input v-model="m.signed" type="checkbox" /> Require signed, expiring links to listen</label>
            <label v-if="m.signed">Longest link lifetime (s) <input v-model="m.signedTtl" inputmode="numeric" /></label>
          </details>
        </div>
        <button type="button" class="cg-btn" @click="addMount">+ Add mount</button>
      </section>

      <!-- Optional features -->
      <section class="cg-card">
        <h3>HTTPS</h3>
        <label class="cg-check"><input v-model="s.tls" type="checkbox" /> Serve HTTPS directly <span class="cg-hint">leave off if a proxy terminates TLS</span></label>
        <div v-if="s.tls" class="cg-grid">
          <label>Certificate chain <input v-model="s.tlsCert" spellcheck="false" /></label>
          <label>Private key <input v-model="s.tlsKey" spellcheck="false" /></label>
        </div>
      </section>

      <section class="cg-card">
        <h3>Behind a proxy</h3>
        <label class="cg-check"><input v-model="s.proxy" type="checkbox" /> Read real listener addresses from a proxy</label>
        <template v-if="s.proxy">
          <label>Trusted proxy IPs / CIDRs <input v-model="s.proxyIps" placeholder="10.0.0.0/8, 127.0.0.1" spellcheck="false" /></label>
          <label class="cg-check"><input v-model="s.proxyCloudflare" type="checkbox" /> Cloudflare is in front</label>
          <label class="cg-check"><input v-model="s.proxyProtocol" type="checkbox" /> The proxy sends PROXY protocol</label>
        </template>
      </section>

      <section class="cg-card">
        <h3>Management API</h3>
        <label class="cg-check"><input v-model="s.mgmt" type="checkbox" /> Enable <span class="cg-hint">for a hosting panel or scripts</span></label>
        <template v-if="s.mgmt">
          <label class="cg-check"><input v-model="s.mgmtRemote" type="checkbox" /> Allow remote access <span class="cg-hint">admin address may leave loopback</span></label>
          <label v-if="s.mgmtRemote">Allowed IPs <span class="cg-hint">blank = any peer with the token</span><input v-model="s.mgmtAllowedIps" placeholder="203.0.113.10" /></label>
        </template>
      </section>

      <section class="cg-card">
        <h3>Icecast admin API</h3>
        <label class="cg-check"><input v-model="s.icecast" type="checkbox" /> Enable <span class="cg-hint">for AzuraCast and other Icecast panels</span></label>
        <template v-if="s.icecast">
          <label>Username <span class="cg-hint">most clients send "admin"</span><input v-model="s.icecastUser" spellcheck="false" /></label>
          <p class="cg-note">Served on the public port. It exposes listener IPs, so limit <code>/admin/</code> to your panel's address at the proxy or firewall.</p>
        </template>
      </section>

      <section class="cg-card">
        <h3>Operator console</h3>
        <label class="cg-check"><input v-model="s.ui" type="checkbox" /> Enable</label>
        <template v-if="s.ui">
          <div class="cg-grid">
            <label>Mode
              <select v-model="s.uiMode">
                <option value="private">private: sign-in and controls</option>
                <option value="public">public: status page</option>
                <option value="both">both</option>
              </select>
            </label>
            <label>Username <input v-model="s.uiUser" spellcheck="false" /></label>
          </div>
          <label>Public URL <span class="cg-hint">optional, for copy-URL links</span><input v-model="s.uiPublicUrl" placeholder="https://radio.example.com" spellcheck="false" /></label>
          <label class="cg-check"><input v-model="s.uiSecureCookie" type="checkbox" /> Secure cookie <span class="cg-hint">keep on behind HTTPS</span></label>
        </template>
      </section>

      <section class="cg-card">
        <h3>Listener restrictions</h3>
        <label class="cg-check"><input v-model="s.access" type="checkbox" /> Apply to every mount</label>
        <p v-if="s.access" class="cg-note">Countries use <a href="https://en.wikipedia.org/wiki/ISO_3166-1_alpha-2" target="_blank" rel="noopener">two-letter ISO codes</a>; networks use <a href="https://en.wikipedia.org/wiki/Autonomous_system_(Internet)" target="_blank" rel="noopener">AS numbers</a>.</p>
        <div v-if="s.access" class="cg-grid">
          <label>Allowed countries <input v-model="s.accCountriesAllow" placeholder="GH, NG" /></label>
          <label>Blocked countries <input v-model="s.accCountriesDeny" placeholder="XX" /></label>
          <label>Blocked IPs / CIDRs <input v-model="s.accIpDeny" placeholder="203.0.113.0/24" /></label>
          <label>Blocked networks (ASN) <input v-model="s.accAsnsDeny" placeholder="16509, 14061" /></label>
          <label>Max listeners per IP <input v-model="s.accPerIp" inputmode="numeric" placeholder="4" /></label>
        </div>
      </section>

      <section class="cg-card">
        <h3>Dynamic mounts</h3>
        <label class="cg-check"><input v-model="s.sources" type="checkbox" /> Let encoders create mounts you did not list</label>
      </section>

      <section class="cg-card">
        <h3>Relays</h3>
        <label class="cg-check"><input v-model="s.relays" type="checkbox" /> Pull another station into a mount</label>
        <template v-if="s.relays">
          <div v-for="(r, i) in relays" :key="r.id" class="cg-sub">
            <div class="cg-sub-head">
              <strong>Relay {{ i + 1 }}</strong>
              <button type="button" class="cg-link" @click="removeRelay(r.id)">Remove</button>
            </div>
            <div class="cg-grid">
              <label>Mount
                <select v-model="r.mount"><option v-for="m in mounts" :key="m.id" :value="m.path">{{ m.path }}</option></select>
              </label>
              <label>Upstream URL <input v-model="r.url" placeholder="https://upstream.example/live" spellcheck="false" /></label>
              <label>Upstream username <span class="cg-hint">if it needs a password</span><input v-model="r.username" spellcheck="false" /></label>
            </div>
            <label class="cg-check"><input v-model="r.onDemand" type="checkbox" /> Connect only while someone listens</label>
          </div>
          <button type="button" class="cg-btn" @click="addRelay">+ Add relay</button>
        </template>
      </section>

      <section class="cg-card">
        <h3>HLS ingest</h3>
        <label class="cg-check"><input v-model="s.hls" type="checkbox" /> Accept HLS pushed by a muxer</label>
        <div v-if="s.hls" class="cg-grid">
          <label>Username <input v-model="s.hlsUser" spellcheck="false" /></label>
          <label>CORS origin <span class="cg-hint">optional</span><input v-model="s.hlsCors" placeholder="https://player.example" spellcheck="false" /></label>
        </div>
      </section>
    </div>

    <aside class="cg-out">
      <div class="cg-out-inner">
        <ul v-if="issues.length" class="cg-issues">
          <li v-for="(i, n) in issues" :key="n" :class="i.level">{{ i.text }}</li>
        </ul>

        <div class="cg-out-head">
          <strong>quikcast.toml</strong>
          <span class="cg-actions">
            <button type="button" class="cg-btn" @click="copy('toml')">{{ copied === 'toml' ? 'Copied' : 'Copy' }}</button>
            <button type="button" class="cg-btn" @click="download">Download</button>
          </span>
        </div>
        <pre class="cg-pre" tabindex="0"><code v-html="tomlHtml"></code></pre>
        <p v-if="hasErrors" class="cg-fix">Fix the errors above before using this file.</p>

        <div class="cg-out-head">
          <strong>Create the secrets</strong>
          <button type="button" class="cg-btn" @click="copy('secrets')">{{ copied === 'secrets' ? 'Copied' : 'Copy' }}</button>
        </div>
        <pre class="cg-pre" tabindex="0"><code>{{ secretsScript }}</code></pre>
        <p v-for="x in manual" :key="x.path" class="cg-note">
          Write {{ x.note }} into <code>{{ x.path }}</code>. Only the value, no quotes.
        </p>
        <p v-if="s.tls" class="cg-note">Place your certificate and key at the paths you gave under HTTPS.</p>

        <div class="cg-out-head"><strong>Validate</strong></div>
        <pre class="cg-pre"><code>quikcast --config quikcast.toml --check</code></pre>
      </div>
    </aside>
    </div>
  </div>
</template>

<style scoped>
.cg { container-type: inline-size; margin: 24px 0; }
.cg-layout { display: grid; gap: 20px; }
@container (min-width: 880px) {
  .cg-layout { grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); align-items: start; }
  .cg-out-inner { position: sticky; top: calc(var(--nav-h) + 16px); max-height: calc(100vh - var(--nav-h) - 32px); overflow: auto; }
}
.cg-form { display: grid; gap: 14px; }
.cg-card { border: 1px solid var(--line); border-radius: 10px; padding: 14px 16px; background: var(--bg-soft); display: grid; gap: 10px; }
.cg-card h3 { margin: 0; padding: 0; border: 0; font-size: 15px; letter-spacing: 0; line-height: 1.4; }
.cg label { display: grid; gap: 4px; font-size: 13px; font-weight: 500; color: var(--text); }
.cg-hint { font-weight: 400; color: var(--text-3); font-size: 12px; }
.cg-xml { position: relative; display: grid; }
.cg-xml pre, .cg-xml textarea {
  grid-area: 1 / 1; margin: 0; width: 100%; box-sizing: border-box; padding: 8px 10px; border: 1px solid var(--line); border-radius: 6px;
  font-family: var(--font-mono); font-size: 12px; line-height: 1.6; white-space: pre; tab-size: 2; overflow: auto; height: 190px;
}
.cg-xml pre { background: var(--bg); pointer-events: none; overflow: hidden; }
.cg-xml pre code { font: inherit; color: var(--text); }
.cg .cg-xml textarea { background: transparent; color: transparent; caret-color: var(--text); resize: none; position: relative; }
.cg .cg-xml textarea::placeholder { color: var(--text-3); }
.cg .cg-xml textarea::selection { background: color-mix(in srgb, var(--brand-text) 30%, transparent); }
.cg-xml pre :deep(.tk-c) { color: var(--text-3); }
.cg-xml pre :deep(.tk-p) { color: var(--text-3); }
.cg-xml pre :deep(.tk-t) { color: var(--brand-text); font-weight: 600; }
.cg-xml pre :deep(.tk-k) { color: #0369a1; }
.cg-xml pre :deep(.tk-s) { color: #15803d; }
.dark .cg-xml pre :deep(.tk-k) { color: #7dd3fc; }
.dark .cg-xml pre :deep(.tk-s) { color: #86efac; }
.cg input:not([type='checkbox']), .cg select {
  width: 100%; box-sizing: border-box; padding: 7px 10px; font: inherit; font-size: 13px;
  border: 1px solid var(--line); border-radius: 6px; background: var(--bg); color: var(--text);
}
.cg input:focus-visible, .cg select:focus-visible, .cg button:focus-visible, .cg-pre:focus-visible { outline: 2px solid var(--brand-text); outline-offset: 1px; }
.cg-check { display: flex !important; align-items: center; gap: 8px; font-weight: 500; }
.cg-check input { width: 16px; height: 16px; accent-color: var(--brand-text); flex: none; }
.cg-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(190px, 1fr)); gap: 10px; }
.cg-row { display: flex; gap: 8px; flex-wrap: wrap; }
.cg-sub { border: 1px solid var(--line); border-radius: 8px; padding: 12px; background: var(--bg); display: grid; gap: 10px; }
.cg-sub-head { display: flex; justify-content: space-between; align-items: center; font-size: 13px; }
.cg .cg-sub details { margin: 0; padding: 0; border: 0; }
.cg summary { cursor: pointer; font-size: 13px; color: var(--brand-text); margin-bottom: 10px; }
.cg details > .cg-grid, .cg details > label { margin-bottom: 10px; }
.cg-btn, .cg-chip {
  font: inherit; font-size: 13px; font-weight: 500; padding: 5px 12px; border-radius: 6px; cursor: pointer;
  border: 1px solid var(--line); background: var(--bg); color: var(--text); justify-self: start;
}
.cg-btn:hover, .cg-chip:hover { border-color: var(--brand-text); color: var(--brand-text); }
.cg-chip { border-radius: 999px; }
.cg-link { background: none; border: 0; padding: 0; font: inherit; font-size: 12px; color: var(--text-2); cursor: pointer; text-decoration: underline; }
.cg-link:hover { color: var(--danger-text); }
.cg-out-inner { display: grid; gap: 10px; }
.cg-out-head { display: flex; justify-content: space-between; align-items: center; gap: 8px; margin-top: 6px; font-size: 13px; }
.cg-actions { display: flex; gap: 6px; }
.cg-pre { margin: 0; padding: 12px 14px; border-radius: 8px; background: var(--bg-soft); overflow: auto; font-size: 12.5px; line-height: 1.6; max-height: 460px; }
.cg-pre code { font-family: var(--font-mono); white-space: pre-wrap; overflow-wrap: anywhere; color: var(--text); }
.cg-pre :deep(.tk-c) { color: var(--text-3); font-style: italic; }
.cg-pre :deep(.tk-t) { color: var(--brand-text); font-weight: 600; }
.cg-pre :deep(.tk-k) { color: #0369a1; }
.cg-pre :deep(.tk-s) { color: #15803d; }
.cg-pre :deep(.tk-n) { color: #b45309; }
.cg-pre :deep(.tk-b) { color: #7c3aed; }
.dark .cg-pre :deep(.tk-k) { color: #7dd3fc; }
.dark .cg-pre :deep(.tk-s) { color: #86efac; }
.dark .cg-pre :deep(.tk-n) { color: #fcd34d; }
.dark .cg-pre :deep(.tk-b) { color: #c4b5fd; }
.cg-issues { list-style: none; margin: 0; padding: 0; display: grid; gap: 6px; }
.cg-issues li { margin: 0; padding: 8px 12px; border-radius: 6px; font-size: 13px; line-height: 1.5; border: 1px solid; }
.cg-issues .error { background: var(--danger-bg); border-color: var(--danger-line); color: var(--danger-text); }
.cg-issues .ok { background: var(--bg); border-color: var(--line); color: var(--text-2); }
.cg-issues .warn { background: var(--warn-bg); border-color: var(--warn-line); color: var(--warn-text); }
.cg-note, .cg-fix { margin: 0; font-size: 13px; line-height: 1.6; color: var(--text-2); }
.cg-fix { color: var(--danger-text); font-weight: 500; }
.cg-note code { font-size: 12px; }
</style>
