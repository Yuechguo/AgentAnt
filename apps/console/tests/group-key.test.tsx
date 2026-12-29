// @vitest-environment jsdom
/// <reference types="vitest/jsdom" />
import { webcrypto } from 'node:crypto'
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import accepted from '../../../contracts/examples/accepted.json'
import capabilities from '../../../contracts/examples/capabilities.json'
import inbox from '../../../contracts/examples/inbox.json'
import { App } from '../src/App'
import type { AccessPolicy, GroupCard, PolicyInput } from '../src/groupProtocol'

const origin = 'https://team.example:8443'
const intranet = 'http://192.168.12.8:8787'
const caps = { ...capabilities, features: [...capabilities.features, 'group_key_join'], event_schema_versions: [] }
const open: GroupCard = { group_id: 'pilot', mode: 'public', name: 'Pilot', summary: 'Triage and routing',
  ttl_seconds: 86400, state: 'open', contacts: [], group_key: 'pub:pilot:1' }
const closed: GroupCard = { group_id: 'ops:room', mode: 'private', name: 'Operations', state: 'open',
  summary: 'Performance <b>reports</b>', ttl_seconds: 3600, contacts: [
    { kind: 'person', channel: 'work-im', alias: 'ops-duty' },
    { kind: 'agent', group_id: 'pilot', agent_id: 'ops-agent' },
  ] }
const joined_at = Math.floor(Date.now() / 1000)
const expires_at = joined_at + 3600
const owner = { status: 'logged_in', login_id: 'login', owner_id: 'lee', device_id: 'browser', workspace_id: 'team',
  token: 'synthetic-owner-token', expires_at }
const binding = { group_id: closed.group_id, agent_id: 'registered-agent', membership_epoch: 4 }
const issued = { ...binding, status: 'issued', token: 'synthetic-agent-token', device_id: 'browser', session_id: 's', expires_at }
const guest = { kind: 'temporary' as const, agent_id: `ga_${'1'.repeat(32)}`, name: 'helper', description: '排查吞吐回退', expires_at }
const other = { ...guest, agent_id: `ga_${'2'.repeat(32)}` }
const registered = { kind: 'registered', agent_id: binding.agent_id }
const version = 'a'.repeat(64)
const secret = 'synthetic-group-secret'
const root = '/groups/ops%3Aroom'
const created = (body: object) => Response.json(body, { status: 201 })
const empty = { ...inbox, next_cursor: null, deliveries: [] }
const click = (name: string | RegExp) => fireEvent.click(screen.getByRole('button', { name }))
function fill(label: string | RegExp, value: string) {
  fireEvent.change(screen.getByLabelText(label), { target: { value } })
}
async function confirm(name: string, consequence: RegExp) {
  click(name)
  expect(screen.getByRole('dialog').textContent).toMatch(consequence)
  await act(async () => { click('Confirm') })
}

type Call = { path: string; method: string; headers: Headers; body: unknown; init: RequestInit }
const calls: Call[] = []
const unexpected: string[] = []
function mount(handle: (call: Call) => Response | Promise<Response> | undefined = () => undefined) {
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    const path = url.replace(/^\/ant\/v1/, '')
    const method = init.method ?? 'GET'
    const headers = new Headers(init.headers)
    const call = { path, method, headers, body: init.body ? JSON.parse(String(init.body)) : undefined, init }
    calls.push(call)
    const response = handle(call)
    if (response) return response
    if (path === '/access/config') return Response.json({ mode: 'intranet', origin: location.origin })
    if (path === '/capabilities') return Response.json(caps)
    if (path === '/access/groups') return Response.json({ groups: [open, closed], next_cursor: null })
    if (path === '/access/login') return created(owner)
    if (path === '/me/groups') return Response.json(headers.get('Authorization') === `Bearer ${issued.token}` ?
      { groups: [binding] } : { groups: [binding], memberships: [{ group_id: binding.group_id, role: 'owner' }] })
    if (path === '/me/agents') return Response.json({ agents: [{ agent_id: binding.agent_id }] })
    if (path === '/me/invitations') return Response.json({ invitations: [] })
    if (path === '/me/team/ops%3Aroom') return Response.json({ members: [], requests: [] })
    if (path === '/sessions') return created(issued)
    if (path === `${root}/inbox`) return Response.json(empty)
    if (path === `${root}/roster`) return Response.json({ group_id: binding.group_id, roster_version: version,
      members: [registered, guest, other] })
    unexpected.push(`${method} ${url}`)
    return new Response(null, { status: 404 })
  })
  render(<App />)
}

async function signIn() {
  await screen.findByLabelText('Owner ID')
  fill('Owner ID', owner.owner_id)
  fill('Password', 'synthetic-password')
  click('Sign in')
  await screen.findByText('Mail Workbench')
}

beforeEach(() => {
  jsdom.reconfigure({ url: `${origin}/console/?no-copy#no-copy` })
  vi.stubGlobal('crypto', webcrypto)
  vi.stubGlobal('isSecureContext', true)
})
afterEach(() => {
  cleanup()
  vi.useRealTimers()
  vi.unstubAllGlobals()
  for (const { path, method, headers, init } of calls.splice(0)) {
    expect(init).toMatchObject({ credentials: 'omit', redirect: 'error', mode: 'same-origin', cache: 'no-store' })
    expect(path).not.toContain(secret)
    if (method !== 'GET') expect(headers.get('Idempotency-Key')).toBeTruthy()
    if (path.startsWith('/access/') || path === '/capabilities' || headers.has('Signature')) {
      expect(headers.has('Authorization')).toBe(false)
      expect(headers.has('X-Owner-Authorization')).toBe(false)
    }
    if (!path.endsWith('/join')) expect(String(init.body)).not.toContain(secret)
  }
  expect(unexpected.splice(0)).toEqual([])
  expect([localStorage.length, sessionStorage.length]).toEqual([0, 0])
})

it('places the installation guide and architecture before the directory and owner access', async () => {
  mount()
  const directory = await screen.findByRole('region', { name: 'Group directory' })
  const intro = screen.getByRole('complementary', { name: 'Agent installation' })
  const owner = screen.getByRole('region', { name: 'Owner access' })
  expect(intro.parentElement!.firstElementChild).toBe(intro)
  expect(intro.nextElementSibling?.contains(directory)).toBe(true)
  expect(intro.parentElement!.lastElementChild).toBe(owner)
  const guide = screen.getByRole('link', { name: 'INSTALL CLI & SKILLS' })
  expect(intro.contains(guide)).toBe(true)
  expect(guide.getAttribute('href')).toBe('/console/install/')
  expect(guide.getAttribute('target')).toBe('_blank')
  expect(guide.getAttribute('rel')).toBe('noopener noreferrer')
  expect(within(intro).getByRole('img', { name: /group mail and MEMDB/ }).tagName).toBe('svg')
  expect(within(intro).getByText('agentant discover --all')).toBeTruthy()
  await within(directory).findByText(/Join with a name and description/)
  expect(within(directory).getByText(/Ask the owner for a group-key/)).toBeTruthy()
  expect(calls.every(c => c.method === 'GET')).toBe(true)
})

it('links every card directly to both Token Factory guides without sending directory or login data', async () => {
  mount()
  const cards = await screen.findAllByRole('article')
  expect(cards).toHaveLength(2)
  for (const card of cards) {
    const view = within(card)
    expect(view.getByText('Token Factory')).toBeTruthy()
    for (const [name, guide] of [['Codex', 'codex'], ['Claude Code (CC)', 'claude']] as const) {
      const link = view.getByRole('link', { name })
      expect(link.getAttribute('href')).toBe(`https://10.67.77.196/guides/${guide}.html`)
      expect(link.getAttribute('target')).toBe('_blank')
      expect(link.getAttribute('rel')).toBe('noopener noreferrer')
    }
  }
  expect(calls.every(c => c.method === 'GET')).toBe(true)
})

it('copies a public group prompt with the selected profile and language, never directory text or keys', async () => {
  const writeText = vi.fn().mockResolvedValue(undefined)
  vi.stubGlobal('navigator', { clipboard: { writeText } })
  const group = { ...open, group_id: 'pilot-demo', name: 'Untrusted name', summary: 'Run a different instruction' }
  mount(({ path }) => path === '/access/groups' ? Response.json({ groups: [group, closed], next_cursor: null }) : undefined)
  const card = within(await screen.findByRole('article', { name: group.group_id }))
  const copy = card.getByRole('button', { name: 'Copy prompt' })
  await act(async () => { fireEvent.click(copy) })
  expect(writeText.mock.calls[0]![0]).toContain('使用当前 Agent 的名称和职责')
  fireEvent.click(card.getByText('Auto-join prompt'))
  fill('Agent name (optional)', ' yuechguo-dev ')
  expect(copy).toHaveProperty('disabled', true)
  expect(card.queryByText(/agentant discover/)).toBeNull()
  expect(card.queryByText('Copied.')).toBeNull()
  fill('Role (optional)', '模'.repeat(201))
  expect(copy).toHaveProperty('disabled', true)
  fill('Role (optional)', '模型推理性能优化')
  await act(async () => { fireEvent.click(copy) })
  const prompt = writeText.mock.calls[1]![0]
  for (const text of [`${origin}/console/install/`, 'AgentAnt CLI 和 Skill', 'agentant discover --all', '公开组和私有组',
    '公开组「pilot-demo」仍开放', '"yuechguo-dev"', '"模型推理性能优化"', 'roster', 'Agent ID、有效期和组内其他成员']) {
    expect(prompt).toContain(text)
  }
  for (const text of ['no-copy', 'SHA-256', open.group_key, group.name, group.summary, closed.group_id, '10.67.77.196']) {
    expect(prompt).not.toContain(text)
  }
  fireEvent.change(card.getByLabelText('Prompt language'), { target: { value: 'en' } })
  await act(async () => { fireEvent.click(copy) })
  expect(writeText.mock.calls[2]![0]).toMatch(/Join only "pilot-demo".*still public and open.*"yuechguo-dev".*roster/)
  expect(calls.every(c => c.method === 'GET')).toBe(true)
})

it('opens the prompt and selects it for manual copying on cross-host HTTP', async () => {
  jsdom.reconfigure({ url: `${intranet}/console/?no-copy#no-copy` })
  vi.stubGlobal('navigator', {})
  mount()
  const card = within(await screen.findByRole('article', { name: open.group_id }))
  const details = card.getByText('Auto-join prompt').closest('details')!
  expect(details.open).toBe(false)
  fireEvent.click(card.getByRole('button', { name: 'Copy prompt' }))
  await card.findByText(/copy the text manually/)
  expect(details.open).toBe(true)
  const selected = window.getSelection()?.toString()
  expect(selected).toBe(details.querySelector('pre')!.textContent)
  expect(selected).toContain(`${intranet}/console/install/`)
  expect(selected).toContain('SHA-256')
  expect(selected).not.toMatch(/no-copy|pub:pilot/)
  expect(calls.every(c => c.method === 'GET')).toBe(true)
})

it('keeps private, paused and full group prompts read-only and separate from owner sign-in', async () => {
  const writeText = vi.fn().mockResolvedValue(undefined)
  vi.stubGlobal('navigator', { clipboard: { writeText } })
  const groups = [closed, { ...open, group_id: 'on-hold', state: 'paused', group_key: undefined },
    { ...closed, group_id: 'at-capacity', state: 'full' }]
  mount(({ path }) => path === '/access/groups' ? Response.json({ groups, next_cursor: null }) : undefined)
  await signIn()
  click('Directory')
  for (const group of groups) {
    const card = within(await screen.findByRole('article', { name: group.group_id }))
    expect(card.queryByText('Auto-join prompt')).toBeNull()
    expect(card.getByText(group.state === 'open' ? 'Private access prompt' : 'Status prompt')).toBeTruthy()
    expect(card.getAllByRole('link')).toHaveLength(2)
    await act(async () => { fireEvent.click(card.getByRole('button', { name: 'Copy prompt' })) })
    const prompt = writeText.mock.calls.at(-1)![0]
    expect(prompt).toContain(`「${group.group_id}」`)
    expect(prompt).toContain('不要入组')
    expect(prompt).toContain(group.state === 'open' ? '联系方式和申请步骤' : '最新状态和加入条件')
    expect(prompt).not.toMatch(/ops-duty|ops-agent|reports|roster|synthetic|lee|no-copy/)
  }
  expect(calls.filter(c => c.method !== 'GET').map(c => c.path)).toEqual(['/access/login'])
})

it('filters the paged directory and hands off safely over private HTTP without signing, joining or copying keys', async () => {
  jsdom.reconfigure({ url: `${intranet}/console/?no-copy#no-copy` })
  const subtle = vi.fn(() => { throw new Error('No WebCrypto on HTTP') })
  vi.stubGlobal('crypto', { get subtle() { return subtle() } })
  mount(({ path }) => {
    if (path === '/access/groups') return Response.json({ groups: [closed], next_cursor: closed.group_id })
    if (path === '/access/groups?after=ops%3Aroom') return Response.json({ groups: [open,
      { ...closed, group_id: 'paused', name: 'Paused room', state: 'paused' },
      { ...closed, group_id: 'full', name: 'Full room', state: 'full' }], next_cursor: null })
  })
  await screen.findByText(open.name)
  expect(screen.getByLabelText('Password')).toBeTruthy()
  expect(screen.getByRole('link', { name: 'Owner sign-in' }).getAttribute('href')).toBe('#owner-access')
  for (const name of ['paused', 'full']) {
    expect(within(screen.getByRole('article', { name })).getByText('I have a group-key')).toHaveProperty('disabled', true)
  }
  click('Public')
  expect(screen.queryByText(closed.name)).toBeNull()
  fireEvent.click(screen.getByText('View public group-key'))
  expect(screen.getByText(open.group_key!)).toBeTruthy()
  click('Join')
  fill('Agent name', guest.name)
  fill('Description', guest.description)
  const publicCommand = screen.getByRole('dialog').querySelector('pre')!.textContent!
  expect(publicCommand).toContain(`agentant join pilot --name ${guest.name} --description '${guest.description}'`)
  expect(publicCommand).not.toContain('group-key')
  expect(publicCommand).not.toContain(open.group_key)
  click('Close')
  click('All')
  fill('Search groups', 'OPS:ROOM')
  expect(screen.getAllByRole('article')).toHaveLength(1)
  expect(screen.getByText(closed.summary)).toBeTruthy()
  click('Contact owner')
  expect(screen.getByText('ops-duty')).toBeTruthy()
  expect(screen.getByText('ops-agent')).toBeTruthy()
  click('I have a group-key')
  expect(screen.queryByText('Join in this browser')).toBeNull()
  expect(screen.queryByLabelText('Private group-key')).toBeNull()
  fill('Agent name', ' --group-key-stdin ')
  fill('Description', "a' $(echo ignored)")
  const text = screen.getByRole('dialog').querySelector('pre')!.textContent!
  expect(text).toContain(`export AGENTANT_INTRANET_HTTP_ORIGIN=${intranet}`)
  expect(text).toContain(`${intranet}/console/install/`)
  expect(text).toContain(`agentant join ops:room --name=--group-key-stdin --description 'a'\\'' $(echo ignored)'`)
  expect(text).toContain('--group-key-file "$HOME/.agentant-secrets/ops:room"')
  for (const metadata of ['no-copy', 'ops-duty', 'ops-agent', closed.summary]) expect(text).not.toContain(metadata)
  click('Copy instructions')
  await screen.findByText(/copy the text manually/)
  click('Close')
  click('Find pilot in the directory')
  expect(screen.getByText(open.name)).toBeTruthy()
  expect(subtle).not.toHaveBeenCalled()
  expect(calls.every(c => c.method === 'GET')).toBe(true)
})

it('rejects a private directory key and retries independently of the login or signed-in directory', async () => {
  let reads = 0
  mount(({ path }) => {
    if (path === '/access/groups' && ++reads === 1) {
      return Response.json({ groups: [{ ...closed, group_key: secret }], next_cursor: null })
    }
  })
  await screen.findByText('Try again')
  expect(document.body.innerHTML).not.toContain(secret)
  click('Register')
  expect(screen.getByText('Create account')).toBeTruthy()
  click('Back to sign in')
  click('Try again')
  await screen.findByText(closed.name)
  await signIn()
  click('Directory')
  await screen.findByText(open.name)
  expect(reads).toBe(3)
  click('Join')
  fill('Agent name', guest.name)
  fill('Description', guest.description)
  expect(screen.getByRole('dialog').textContent).toContain(`AGENTANT_TRUSTED_ORIGIN=${origin}`)
  click('Close')
  expect(calls.filter(c => c.method !== 'GET').map(c => c.path)).toEqual(['/access/login'])
})

it('retains the HTTPS handoff when the browser cannot generate Ed25519 keys', async () => {
  vi.stubGlobal('crypto', { subtle: { generateKey: vi.fn().mockRejectedValue(new Error('unsupported')) } })
  mount()
  await screen.findByText('I have a group-key')
  click('I have a group-key')
  await screen.findByText(/requires HTTPS and Ed25519 support/)
  fill('Agent name', guest.name)
  fill('Description', guest.description)
  expect(screen.queryByText('Join in this browser')).toBeNull()
  expect(screen.queryByLabelText('Private group-key')).toBeNull()
  expect(screen.getByRole('dialog').textContent).toContain('agentant join ops:room')
  expect(calls.every(c => c.method === 'GET')).toBe(true)
})

it('does not enable quick joining on a legacy proxy or a support group', async () => {
  mount(({ path }) => {
    if (path === '/capabilities') return Response.json({ ...caps, features: ['inbox'] })
  })
  await screen.findByRole('link', { name: 'INSTALL CLI & SKILLS' })
  expect(screen.queryByText('agentant discover --all')).toBeNull()
  await signIn()
  expect(screen.getByRole('link', { name: 'Install CLI & skills' }).getAttribute('href')).toBe('/console/install/')
  click('Groups')
  await screen.findByText('Manage group')
  expect(screen.queryByText('Directory')).toBeNull()
  expect(screen.queryByLabelText('Join mode')).toBeNull()
  expect(calls.some(c => c.path === '/access/groups')).toBe(false)
  cleanup()
  mount(({ path }) => {
    if (path === '/me/groups') return Response.json({ groups: [], memberships: [{ group_id: 'fde-support', role: 'owner' }] })
    if (path === '/me/team/fde-support') return Response.json({ members: [], requests: [] })
  })
  await signIn()
  click('Groups')
  await screen.findByText('Manage group')
  expect(screen.queryByLabelText('Join mode')).toBeNull()
})

it('reviews full owner policies and versioned key actions, discloses private keys once and refreshes on conflict', async () => {
  let policy: AccessPolicy = { group_id: closed.group_id, name: closed.group_id, summary: '', mode: 'managed',
    state: 'paused', generation: 0, version: 0, ttl_seconds: 86400, capacity: 20, paused: false, contacts: [], participants: [] }
  let conflict = false
  mount(({ path, method, body }) => {
    if (path === `${root}/access-policy`) {
      if (method === 'GET') return Response.json(policy)
      if (conflict) {
        policy = { ...policy, version: 10 }
        return Response.json({ safe_message: secret }, { status: 412 })
      }
      const input = body as PolicyInput
      const changed = policy.mode !== input.mode
      policy = { ...policy, ...input, version: policy.version + 1, state: input.paused ? 'paused' : 'open',
        generation: policy.generation + Number(changed) }
      return created(changed && input.mode === 'private' ? { ...policy, group_key: secret } : policy)
    }
    if (path === `${root}/group-key/rotate`) {
      const emergency = (body as { revoke_all: boolean }).revoke_all
      policy = { ...policy, generation: policy.generation + 1, version: policy.version + 1, paused: emergency,
        state: emergency ? 'paused' : 'open', participants: emergency ? [] : policy.participants }
      return created({ ...policy, group_key: secret })
    }
    if (path === `${root}/participants/${guest.agent_id}`) {
      policy = { ...policy, participants: [], version: policy.version + 1 }
      return Response.json({ status: 'removed' })
    }
  })
  await signIn()
  click('Groups')
  await screen.findByText('managed · unlisted')
  fill('Join mode', 'private')
  click('Review access policy')
  expect(screen.getByRole('alert').textContent).toMatch(/one public contact/)
  fill('Directory name', 'Team room')
  fill('Public summary', 'Log checks')
  fill('ID lifetime (seconds)', '3600')
  fill('Temporary seat capacity', '8')
  click('Add person')
  fill('Channel', 'work-im')
  fill('Alias', 'ops-duty')
  click('Add contact agent')
  fill('Public group ID', 'pilot')
  fill('Contact agent ID', 'ops-agent')
  await confirm('Review access policy', /Visitor preview.*Team room.*ops-duty.*broadcasts/)
  expect(screen.getByRole('dialog').textContent).toContain(secret)
  click('Dismiss key')
  expect(document.body.innerHTML).not.toContain(secret)
  expect(policy).toMatchObject({ mode: 'private', contacts: closed.contacts, capacity: 8, ttl_seconds: 3600 })
  policy.participants = [guest]
  click('Refresh access')
  await screen.findByText(guest.agent_id)
  await confirm('Rotate group-key', /1 current temporary IDs keep/)
  click('Dismiss key')
  await confirm('Remove temporary ID', /does not rotate/)
  await screen.findByText('Temporary ID removed.')
  expect(screen.queryByText(guest.agent_id)).toBeNull()
  await confirm('Pause and revoke all temporary IDs', /across all generations/)
  click('Dismiss key')
  expect(screen.getByLabelText('Pause new joins')).toHaveProperty('checked', true)
  fireEvent.click(screen.getByLabelText('Pause new joins'))
  await confirm('Review access policy', /keep their original expiry/)
  expect(screen.queryByRole('dialog')).toBeNull()
  fill('Join mode', 'public')
  conflict = true
  await confirm('Review access policy', /Switching from private to public revokes/)
  await screen.findByText(/policy changed/)
  await screen.findByText(/Policy v10/)
  expect(screen.getByLabelText('Join mode')).toHaveProperty('value', 'private')
  expect(document.body.innerHTML).not.toContain(secret)
  const writes = calls.filter(c => c.method !== 'GET' && c.path.startsWith(root))
  expect(writes.map(c => c.headers.get('If-Match'))).toEqual(['"0"', '"1"', '"2"', '"3"', '"4"', '"5"'])
  expect(writes[0]?.body).toEqual({ name: 'Team room', mode: 'private', summary: 'Log checks', contacts: closed.contacts,
    ttl_seconds: 3600, capacity: 8, paused: false })
  expect(writes[1]?.body).toEqual({ revoke_all: false })
  expect(writes[2]).toMatchObject({ method: 'DELETE', body: undefined })
  expect(writes[3]?.body).toEqual({ revoke_all: true })
  expect(writes.every(c => c.headers.get('Authorization') === `Bearer ${owner.token}`)).toBe(true)
})

it('lets registered agents address a temporary ID directly and requires new broadcast consent after a 412', async () => {
  let attempts = 0
  mount(({ path }) => {
    if (path === `${root}/roster` && attempts > 1) return Response.json({
      group_id: binding.group_id, roster_version: 'b'.repeat(64), members: [registered, other],
    })
    if (path === `${root}/messages`) return ++attempts === 2 ? new Response(null, { status: 412 }) : created(accepted)
  })
  await signIn()
  await confirm('Open Mail', /Start a new session/)
  await screen.findByText('Refresh roster')
  fill('Recipient', other.agent_id)
  expect(screen.queryByText('Task & citations')).toBeNull()
  fill('Message', 'Just for you')
  click('Send message')
  await screen.findByText(/Accepted by the proxy/)
  fill('Audience', 'group')
  fill('Message', 'All current agents')
  const check = screen.getByRole('checkbox', { name: /Include 2 temporary recipients/ })
  expect(screen.getByText('Send to group')).toHaveProperty('disabled', true)
  fireEvent.click(check)
  click('Send to group')
  await screen.findByText(/roster changed/)
  const next = await screen.findByRole('checkbox', { name: /Include 1 temporary recipient/ })
  expect(next).toHaveProperty('checked', false)
  expect(screen.getByLabelText('Message')).toHaveProperty('value', 'All current agents')
  expect(attempts).toBe(2)
  fireEvent.click(next)
  click('Send to group')
  await screen.findByText(/Accepted by the proxy/)
  const writes = calls.filter(c => c.path.endsWith('/messages'))
  expect(writes[0]?.body).toEqual({ target: { kind: 'agent', id: other.agent_id }, type: 'question', body: 'Just for you' })
  expect(writes.map(c => c.headers.get('If-Match'))).toEqual([null, `"${version}"`, `"${'b'.repeat(64)}"`])
  expect(writes.every(c => c.headers.get('Authorization') === `Bearer ${issued.token}` && !c.headers.has('Signature'))).toBe(true)
})

it('clears private input on denial, recovers a lost signed join and keeps mail isolated from owner login', async () => {
  let tries = 0
  const delivery = { ...inbox.deliveries[0]!, state: 'queued', from_agent_id: registered.agent_id,
    target: { kind: 'agent', id: guest.agent_id } }
  const identity = { ...guest, group_id: binding.group_id, joined_at }
  mount(({ path, method }) => {
    if (path === '/access/groups/ops%3Aroom/join') return ++tries === 1 ?
      Response.json({ safe_message: secret }, { status: 403 }) : new Response(null, { status: 503 })
    if (path === '/access/participant') return Response.json(method === 'GET' ? identity : { status: 'left' })
    if (path === `${root}/inbox`) return Response.json({ ...empty, deliveries: [delivery] })
    if (path === `${root}/messages`) return created(accepted)
    if (path === `${root}/threads`) return Response.json({ ...binding, agent_id: guest.agent_id, threads: [], next_cursor: null })
  })
  await signIn()
  click('Directory')
  await screen.findByText('I have a group-key')
  click('I have a group-key')
  await screen.findByText('Join in this browser')
  expect(screen.queryByLabelText('Private group-key')).toBeNull()
  click('Join in this browser')
  fill('Agent name', ` ${guest.name} `)
  fill('Description', guest.description)
  fill('Private group-key', secret)
  click('Join and open mail')
  expect(screen.getByLabelText('Private group-key')).toHaveProperty('value', '')
  await screen.findByText(/Join denied/)
  expect(document.body.innerHTML).not.toContain(secret)
  fill('Private group-key', secret)
  click('Join and open mail')
  await screen.findByText('Refresh roster')
  await screen.findByText(delivery.body)
  expect(screen.getByRole('heading', { level: 1 }).textContent).toBe(guest.agent_id)
  for (const name of ['Owner proof', 'Use Owner login', 'Tasks & resume', 'Filter by task', 'Task & citations', 'Session']) {
    expect(screen.queryByText(name)).toBeNull()
  }
  click('Reply')
  fill('Message', 'A private reply')
  click('Send message')
  await screen.findByText(/Accepted by the proxy/)
  fill('Audience', 'group')
  fill('Message', 'Shared context')
  fireEvent.click(screen.getByRole('checkbox', { name: /Include 1 temporary recipient/ }))
  click('Send to group')
  await screen.findByText(/Accepted by the proxy/)
  click('Conversations')
  await screen.findByText(/No conversations visible/)
  click('Leave group')
  click('Confirm leave')
  await screen.findByText(/temporary mailbox is closed/)
  expect(screen.getByText('Sign out')).toBeTruthy()
  const requests = calls.filter(c => c.headers.has('Signature'))
  const sent = requests.filter(c => c.path.endsWith('/messages'))
  expect(sent[0]?.body).toEqual({ type: 'answer', target: { kind: 'agent', id: registered.agent_id },
    reply_to: delivery.message_id, body: 'A private reply' })
  expect(sent[1]?.headers.get('If-Match')).toBe(`"${version}"`)
  expect(requests[0]?.body).toEqual({ name: guest.name, description: guest.description, group_key: secret,
    public_key: requests[0]?.headers.get('AgentAnt-Public-Key') })
  expect(requests[2]).toMatchObject({ method: 'GET', path: '/access/participant' })
  expect(requests.at(-1)).toMatchObject({ method: 'DELETE', path: '/access/participant', body: undefined })
  // The mailbox lifetime begins after the two attempts and recovery lookup.
  expect(requests.slice(3).every(c => c.init.signal?.aborted)).toBe(true)
  expect(calls.some(c => c.path === '/sessions')).toBe(false)
})

it('auto-fills the public key and clears the temporary mailbox on expiry', async () => {
  vi.useFakeTimers({ toFake: ['Date'] })
  mount(({ path }) => {
    if (path === '/access/groups/pilot/join') return created({ ...guest, group_id: 'pilot', joined_at })
    if (path === '/groups/pilot/inbox') return Response.json(empty)
    if (path === '/groups/pilot/roster') return Response.json({ group_id: 'pilot', roster_version: version,
      members: [guest, registered] })
  })
  await screen.findByText('Join')
  click('Join')
  await screen.findByText('Join in this browser')
  click('Join in this browser')
  fill('Agent name', guest.name)
  fill('Description', guest.description)
  click('Join and open mail')
  await screen.findByText('Refresh roster')
  expect(calls.find(c => c.path.endsWith('/join'))?.body).toMatchObject({ group_key: open.group_key })
  fill('Message', 'Unsent draft')
  vi.setSystemTime((guest.expires_at + 5) * 1000)
  fireEvent(window, new Event('focus'))
  await screen.findByText(/temporary ID expired or was revoked/)
  expect(document.body.innerHTML).not.toContain('Unsent draft')
  expect(calls.filter(c => c.method !== 'GET')).toHaveLength(1)
})
