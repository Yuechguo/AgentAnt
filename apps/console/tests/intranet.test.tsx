// @vitest-environment jsdom
/// <reference types="vitest/jsdom" />
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import capabilities from '../../../contracts/examples/capabilities.json'
import inbox from '../../../contracts/examples/inbox.json'
import { App } from '../src/App'

const origin = 'https://team.example:8443'
const password = '测试密码' // exactly 12 UTF-8 bytes
const owner = {
  status: 'logged_in', owner_id: 'lee', device_id: 'browser', workspace_id: 'team', login_id: crypto.randomUUID(),
  token: 'synthetic-owner-credential', expires_at: Math.floor(Date.now() / 1000) + 3600,
}
const binding = { group_id: 'mlse-team', agent_id: 'lee-dev', membership_epoch: 1 }
const request = {
  user_code: '123456ABCDEF', agent_id: binding.agent_id, group_id: binding.group_id, device_id: 'desk',
  action: 'request', registered: false, expires_at: owner.expires_at,
}
const issued = {
  ...binding, status: 'issued', device_id: owner.device_id, expires_at: owner.expires_at,
  token: 'synthetic-agent-credential', session_id: crypto.randomUUID(),
}
const helper = { ...binding, agent_id: 'lee-helper' }
const helperSession = { ...issued, ...helper, session_id: crypto.randomUUID(), token: 'synthetic-helper-credential' }
const created = (data: object) => Response.json(data, { status: 201 })
const click = (name: string | RegExp) => fireEvent.click(screen.getByRole('button', { name }))
function fill(label: string | RegExp, value: string, form?: string) {
  const scope = form ? within(screen.getByRole('form', { name: form })) : screen
  fireEvent.change(scope.getByLabelText(label), { target: { value } })
}
async function confirm(button: string) {
  click(button)
  expect(screen.getByRole('dialog')).toBeTruthy()
  await act(async () => { click('Confirm') })
}

type Call = { path: string; method: string; headers: Headers; body?: unknown; init: RequestInit }
const calls: Call[] = []
const unexpected: string[] = []
const writes = () => calls.filter(call => call.method !== 'GET')
let pageURL: string

function mount(handle: (call: Call) => Response | Promise<Response> | undefined) {
  pageURL = location.href
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    const path = url.replace(/^\/ant\/v1/, '')
    const method = init.method ?? 'GET'
    const call = { path, method, headers: new Headers(init.headers),
      body: init.body ? JSON.parse(String(init.body)) as unknown : undefined, init }
    calls.push(call)
    const result = handle(call)
    if (result) return result
    if (path === '/access/config') return Response.json({ mode: 'intranet', origin })
    if (path === '/capabilities') return Response.json({ ...capabilities, event_schema_versions: [] })
    if (path === '/access/login' || path === '/access/register') return created(owner)
    if (path === '/me/groups') return Response.json({ memberships: [], groups: [] })
    if (path === '/me/agents') return Response.json({ agents: [{ agent_id: binding.agent_id }] })
    if (path === '/me/invitations') return Response.json({ invitations: [] })
    if (path === `/logins/${owner.login_id}`) return Response.json({ status: 'logged_out', login_id: owner.login_id })
    unexpected.push(`${method} ${url}`)
    return new Response(null, { status: 404 })
  })
  render(<App />)
}

async function signIn() {
  await screen.findByLabelText('Owner ID')
  fill('Owner ID', owner.owner_id)
  fill('Password', password)
  click('Sign in')
  await screen.findByText('Mail Workbench')
}

beforeEach(() => jsdom.reconfigure({ url: `${origin}/console/` }))
afterEach(() => {
  const html = document.body.innerHTML
  cleanup()
  vi.unstubAllGlobals()
  expect(unexpected.splice(0)).toEqual([])
  const keys = new Set<string>()
  for (const { path, method, headers, init } of calls.splice(0)) {
    expect(init).toMatchObject({ credentials: 'omit', mode: 'same-origin', cache: 'no-store', redirect: 'error',
      referrerPolicy: method === 'GET' ? 'no-referrer' : 'same-origin' })
    for (const secret of [password, request.user_code, owner.token, issued.token, helperSession.token]) {
      expect(path).not.toContain(secret)
      expect(html).not.toContain(secret)
    }
    if (['/access/config', '/access/login', '/access/register', '/capabilities'].includes(path)) {
      expect(headers.has('Authorization')).toBe(false)
    } else if (![issued, helperSession].some(s => headers.get('Authorization') === `Bearer ${s.token}`)) {
      expect(headers.get('Authorization')).toBe(`Bearer ${owner.token}`)
    }
    if (method !== 'GET') {
      expect(init.referrer).toBe('')
      expect(headers.get('content-type')).toBe('application/json')
      const key = headers.get('Idempotency-Key')
      expect(key).toBeTruthy()
      expect(keys.has(key!)).toBe(false)
      keys.add(key!)
    }
  }
  expect([localStorage.length, sessionStorage.length]).toEqual([0, 0])
  expect(location.href).toBe(pageURL)
})

it('uses the same intranet sign-in and device approval over private HTTP without secure-context APIs', async () => {
  const site = 'http://10.12.3.4:8787'
  jsdom.reconfigure({ url: `${site}/console/` })
  vi.stubGlobal('crypto', { getRandomValues: crypto.getRandomValues.bind(crypto) })
  mount(({ path }) => {
    if (path === '/access/config') return Response.json({ mode: 'intranet', origin: site })
    if (path === '/access/review') return Response.json({ ...request, action: 'bind' })
    if (path === '/access/decide') return created({ status: 'approved' })
  })
  await signIn()
  expect(screen.queryByLabelText('Temporary bearer token')).toBeNull()
  fill('User code', request.user_code)
  click('Review code')
  await screen.findByText('Approve device')
  await confirm('Approve device')
  await screen.findByText(/Approved lee-dev/)
  expect(writes().map(w => w.path)).toEqual(['/access/login', '/access/review', '/access/decide'])
  for (const w of writes()) expect(w.headers.get('Idempotency-Key')).toMatch(/^[0-9a-f]{32}$/)
})

it('approves and stops a device reply rule at the selected HTTP origin', async () => {
  const site = 'http://172.31.0.9:9090'
  jsdom.reconfigure({ url: `${site}/console/` })
  const device = { ...binding, device_id: 'desk', session_id: issued.session_id, expires_at: owner.expires_at }
  const listener = { approval_id: crypto.randomUUID(), from_agent_id: 'peer', max_replies_per_hour: 6 }
  let enabled = false
  mount(({ path }) => {
    if (path === '/access/config') return Response.json({ mode: 'intranet', origin: site })
    if (path === '/me/devices') return Response.json({ devices: [enabled ? { ...device, listener } : device] })
    if (path === '/me/listeners') {
      enabled = true
      return created({ status: 'approved', approval_id: listener.approval_id })
    }
    if (path === `/me/listeners/${listener.approval_id}`) {
      enabled = false
      return Response.json({ status: 'notify_only' })
    }
  })
  await signIn()
  click('Devices')
  fireEvent.click(await screen.findByText('Set up automatic replies'))
  fill('Allowed sender agent ID', 'peer')
  fill('Exact question', 'ping')
  fill('Fixed reply', 'pong')
  await confirm('Review reply rule')
  await screen.findByText(/online --approved/)
  expect(writes().at(-1)?.body).toEqual({ session_id: device.session_id, from_agent_id: 'peer',
    request: 'ping', answer: 'pong', max_replies_per_hour: 6 })
  await confirm('Stop automatic replies')
  await screen.findByText('Set up automatic replies')
  expect(writes().at(-1)).toMatchObject({ method: 'DELETE', path: `/me/listeners/${listener.approval_id}` })
})

it.each([
  ['http://192.168.5.10:8787', 'intranet', 'http://192.168.5.10:9090'],
  ['http://172.16.1.1:8888', 'intranet', 'https://172.16.1.1:8888'],
  ['http://10.0.0.1:8787', 'local', 'http://10.0.0.1:8787'],
  ['http://203.0.113.1:8787', 'intranet', 'http://203.0.113.1:8787'],
])('does not ask for a password or bearer at unconfirmed HTTP origin %s', async (site, mode, advertised) => {
  jsdom.reconfigure({ url: `${site}/console/` })
  mount(() => Response.json({ mode, origin: advertised }))
  await screen.findByText(/not the configured HTTP origin/)
  expect(document.querySelector('input')).toBeNull()
  expect(writes()).toHaveLength(0)
})

it.each(['local', 'enterprise', 'failure'])('preserves the original console for %s', async mode => {
  mount(() => mode === 'failure' ? Promise.reject(new Error()) : Response.json({ mode }))
  await screen.findByLabelText('Temporary bearer token')
  expect(calls).toHaveLength(1)
  expect(screen.queryByLabelText('Password')).toBeNull()
})

it('rejects an intranet configured for another HTTPS port without offering any credential entry', async () => {
  mount(() => Response.json({ mode: 'intranet', origin: 'https://team.example' }))
  await screen.findByText(/not the configured HTTPS origin/)
  expect(document.querySelector('input')).toBeNull()
  expect(calls).toHaveLength(1)
})

it('registers, reviews a CLI request and explicitly chooses the extended grant before applying', async () => {
  mount(({ path }) => {
    if (path === '/access/review') return Response.json(request)
    if (path === '/access/decide') return created({ status: 'waiting_for_group' })
  })
  await screen.findByLabelText('Password')
  click('Register')
  fill('Owner ID', 'Lee')
  fill('Password', password)
  click('Create account')
  await screen.findByRole('alert')
  expect(screen.getByLabelText('Password')).toHaveProperty('value', '')
  fill('Owner ID', owner.owner_id)
  for (const invalid of ['too short', '界'.repeat(43)]) {
    fill('Password', invalid)
    await act(async () => { click('Create account') })
    expect(screen.getByRole('alert').textContent).toContain('UTF-8')
  }
  expect(writes()).toHaveLength(0)
  fill('Password', password)
  click('Create account')
  await screen.findByText('Mail Workbench')
  expect(writes()[0]).toMatchObject({ path: '/access/register', body: { owner_id: 'lee', device_id: 'browser', password } })
  fill('User code', '12345')
  click('Review code')
  await screen.findByText(/12 hexadecimal/)
  expect(writes()).toHaveLength(1)
  fill('User code', request.user_code)
  click('Review code')
  await screen.findByText(/Register lee-dev under lee/)
  expect(screen.getByText('desk')).toBeTruthy()
  expect(screen.getByText('mlse-team')).toBeTruthy()
  expect(screen.getByLabelText('Device access')).toHaveProperty('value', '3600')
  click('Approve device')
  click('Cancel')
  expect(writes()).toHaveLength(2)
  fill('Device access', '604800')
  await confirm('Approve device')
  await screen.findByText(/Waiting for the owner of mlse-team/)
  expect(writes().slice(1).map(({ path, body }) => [path, body])).toEqual([
    ['/access/review', { user_code: request.user_code }],
    ['/access/decide', { user_code: request.user_code, action: 'request', approve: true, ttl_seconds: 604800 }],
  ])
})

it('creates a missing group separately and requires a fresh review and confirmation before binding', async () => {
  let exists = false
  mount(({ path }) => {
    if (path === '/access/review') return Response.json({ ...request, action: exists ? 'bind' : 'create' })
    if (path === '/groups') {
      exists = true
      return created({ status: 'created', group_id: binding.group_id })
    }
    if (path === '/access/decide') return created({ status: 'approved' })
  })
  await signIn()
  fill('User code', request.user_code)
  click('Review code')
  await screen.findByText('Create group and review again')
  expect(screen.queryByText('Approve device')).toBeNull()
  await confirm('Create group and review again')
  await screen.findByText('Approve device')
  expect(writes().map(c => c.path)).toEqual(['/access/login', '/access/review', '/groups', '/access/review'])
  await confirm('Approve device')
  expect(writes().at(-1)?.body).toEqual({ user_code: request.user_code, action: 'bind', approve: true, ttl_seconds: 3600 })
  expect(screen.getByLabelText('User code')).toHaveProperty('value', '')
})

it('rejects mismatched or expired reviews and can deny without accepting an invitation', async () => {
  let preview = { ...request, user_code: '000000000000' }
  mount(({ path }) => {
    if (path === '/access/review') return Response.json(preview)
    if (path === '/access/decide') return created({ status: 'denied' })
  })
  await signIn()
  for (const invalid of [preview, { ...request, expires_at: 1 }]) {
    preview = invalid
    fill('User code', request.user_code)
    await act(async () => { click('Review code') })
    expect(screen.getByRole('alert')).toBeTruthy()
    expect(screen.queryByText('Approve device')).toBeNull()
  }
  preview = { ...request, action: 'accept' }
  fill('User code', request.user_code)
  click('Review code')
  await screen.findByText(/Accept your invitation/)
  await confirm('Deny request')
  expect(writes().at(-1)?.body).toEqual({ user_code: request.user_code, action: 'accept', approve: false, ttl_seconds: 3600 })
  expect(writes().filter(c => c.path === '/access/decide')).toHaveLength(1)
})

it('blocks duplicate decisions and never replays a write or reflects a failed response', async () => {
  const lost = Promise.withResolvers<Response>()
  mount(({ path }) => {
    if (path === '/access/review') return Response.json({ ...request, registered: true, action: 'connect' })
    if (path === '/access/decide') return lost.promise
  })
  await signIn()
  fill('User code', request.user_code)
  click('Review code')
  await screen.findByText('Approve device')
  click('Approve device')
  click('Confirm')
  expect(screen.queryByText('Confirm')).toBeNull()
  await act(async () => lost.resolve(Response.json({ safe_message: owner.token }, { status: 503 })))
  await screen.findByText(/Result not confirmed/)
  expect(screen.queryByText('Approve device')).toBeNull()
  expect(writes().filter(c => c.path === '/access/decide')).toHaveLength(1)
})

it('clears the login on pagehide and ignores a late 401 from the old device list', async () => {
  const late = Promise.withResolvers<Response>()
  let count = 0
  mount(({ path }) => {
    if (path === '/me/devices') return ++count === 1 ? late.promise : new Response(null, { status: 401 })
  })
  await signIn()
  await act(async () => { click('Devices') })
  const read = calls.at(-1)!
  expect(read.path).toBe('/me/devices')
  fireEvent(window, new Event('pagehide'))
  expect(read.init.signal?.aborted).toBe(true)
  await signIn()
  await act(async () => late.resolve(new Response(null, { status: 401 })))
  expect(screen.getByText('Mail Workbench')).toBeTruthy()
  click('Devices')
  await screen.findByText(/login expired or was revoked/)
  expect(screen.queryByText('Mail Workbench')).toBeNull()
})

it('opens the original Mail Workbench with an isolated session, revokes it on close and signs out', async () => {
  mount(({ path, headers }) => {
    if (path === '/me/groups') return Response.json(headers.get('Authorization') === `Bearer ${owner.token}`
      ? { memberships: [{ group_id: binding.group_id, role: 'member' }], groups: [binding] } : { groups: [binding] })
    if (path === '/sessions') return created(issued)
    if (path === '/capabilities') return Response.json({ ...capabilities, event_schema_versions: [] })
    if (path.endsWith('/members')) return Response.json({ members: [] })
    if (path.endsWith('/inbox')) return Response.json({ ...inbox, next_cursor: null })
    if (path === `/sessions/${issued.session_id}`) return Response.json({ status: 'revoked', session_id: issued.session_id })
  })
  await signIn()
  await confirm('Open Mail')
  await screen.findByText(inbox.deliveries[0]!.body)
  expect(writes().at(-1)).toMatchObject({ path: '/sessions', body: {
    group_id: binding.group_id, agent_id: binding.agent_id, device_id: owner.device_id,
  } })
  const reads = calls.filter(c => c.path.includes('/groups/'))
  expect(reads.every(c => c.headers.get('Authorization') === `Bearer ${issued.token}`)).toBe(true)
  expect(calls.some(c => c.headers.has('X-Owner-Authorization'))).toBe(false)
  click('Use Owner login')
  expect(screen.getByText('Remove Owner proof')).toBeTruthy()
  expect(document.querySelector('input[type=password]')).toBeNull()
  await confirm('Close Workbench')
  await screen.findByText('Mail Workbench')
  expect(writes().at(-1)).toMatchObject({ path: `/sessions/${issued.session_id}`, method: 'DELETE', body: {} })
  expect(reads.every(c => c.init.signal?.aborted)).toBe(true)
  await confirm('Sign out')
  expect(writes().at(-1)).toMatchObject({ path: `/logins/${owner.login_id}`, method: 'DELETE', body: {} })
  expect(screen.getByLabelText('Password')).toHaveProperty('value', '')
  expect(screen.queryByText('Mail Workbench')).toBeNull()
})

it('opens History from Groups and revokes the old Workbench before switching to another of my agents', async () => {
  const elsewhere = { ...binding, group_id: 'other-team', agent_id: 'other-agent' }
  const revoke = Promise.withResolvers<Response>()
  const path = `/groups/${binding.group_id}/threads`
  const thread_id = crypto.randomUUID()
  const message = {
    message_id: crypto.randomUUID(), from_agent_id: binding.agent_id, created_at: 1700000000,
    target: { kind: 'agent', id: 'bob-dev' },
  }
  mount(({ path: url, headers, body }) => {
    const auth = headers.get('Authorization')
    const first = auth === `Bearer ${issued.token}`
    if (url === '/me/groups') return Response.json(auth === `Bearer ${owner.token}` ? {
      groups: [binding, helper, elsewhere],
      memberships: [{ group_id: elsewhere.group_id, role: 'member' }, { group_id: binding.group_id, role: 'owner' }],
    } : { groups: [first ? binding : helper] })
    if (url === '/me/team/mlse-team') return Response.json({
      members: [{ owner_id: 'bob', role: 'member', agents: ['bob-dev'] }], requests: [],
    })
    if (url === '/sessions') return created((body as typeof binding).agent_id === binding.agent_id ? issued : helperSession)
    if (url === `/sessions/${issued.session_id}`) return revoke.promise
    if (url === `/sessions/${helperSession.session_id}`) return Response.json({ status: 'revoked' })
    if (url === path) return Response.json({
      ...(first ? binding : helper), next_cursor: null,
      threads: first ? [{ thread_id, scope: 'agent', task_id: null, message_count: 1,
        latest: { ...message, preview: 'First agent only' } }] : [],
    })
    if (url === `${path}/${thread_id}/messages?order=desc`) return Response.json({
      thread_id, next_cursor: null,
      messages: [{ ...message, thread_id, reply_to: null, type: 'question', body: 'First agent only' }],
    })
  })
  await signIn()
  const entry = `History for ${binding.agent_id} in ${binding.group_id}`
  await screen.findByRole('button', { name: entry })
  click('Groups')
  click(/^mlse-team/)
  await screen.findByText('Manage group')
  expect(screen.queryByRole('button', { name: /History for bob/ })).toBeNull()
  expect(calls.some(c => c.path.startsWith(path))).toBe(false)
  await confirm(entry)
  await screen.findByText('First agent only', { selector: 'p' })
  expect(screen.getByRole('button', { name: 'Conversations' }).getAttribute('aria-current')).toBe('page')
  const picker = screen.getByRole('combobox', { name: 'View as' })
  expect(within(picker).getAllByRole('option').map(o => o.textContent)).toEqual([binding.agent_id, helper.agent_id])
  fireEvent.change(picker, { target: { value: helper.agent_id } })
  click('Cancel')
  expect(picker).toHaveProperty('value', binding.agent_id)
  click('Use Owner login')
  fireEvent.change(picker, { target: { value: helper.agent_id } })
  await act(async () => { click('Confirm') })
  expect(document.body.textContent).not.toContain('First agent only')
  expect(writes().map(w => w.path)).toEqual(['/access/login', '/sessions', `/sessions/${issued.session_id}`])
  expect(calls.find(c => c.path === path)?.init.signal?.aborted).toBe(true)
  await act(async () => { revoke.resolve(Response.json({ status: 'revoked' })) })
  await screen.findByText(/No conversations visible/)
  expect(screen.getByRole('heading', { level: 1 }).textContent).toBe(helper.agent_id)
  expect(screen.getByText('Use Owner login')).toBeTruthy()
  const reads = calls.filter(c => c.path.startsWith(path))
  expect(reads.map(c => c.headers.get('Authorization'))).toEqual(
    [issued, issued, helperSession].map(s => `Bearer ${s.token}`))
  expect(reads.every(c => c.method === 'GET' && !c.headers.has('X-Owner-Authorization'))).toBe(true)
  await confirm('Close Workbench')
  await screen.findByRole('button', { name: entry })
  expect(writes().at(-1)).toMatchObject({ method: 'DELETE', path: `/sessions/${helperSession.session_id}` })
})

it('keeps Open Mail but hides history shortcuts on a proxy without conversation history', async () => {
  mount(({ path }) => {
    if (path === '/capabilities') return Response.json({ ...capabilities, features: ['inbox'] })
    if (path === '/me/groups') return Response.json({ groups: [binding], memberships: [] })
  })
  await signIn()
  await screen.findByText('Open Mail')
  expect(screen.queryByText('History')).toBeNull()
  expect(writes()).toHaveLength(1)
})

it('applies by name, accepts an invitation with the selected agent, binds and leaves as a member', async () => {
  const group = 'ops:dev'
  const invitation = { group_id: group, invitation_id: crypto.randomUUID(), invited_by: 'alex' }
  const bound: string[] = []
  mount(({ path, body }) => {
    if (path === '/me/agents') return Response.json({ agents: [{ agent_id: binding.agent_id }, { agent_id: 'helper' }] })
    if (path === '/me/invitations') return Response.json({ invitations: bound.length ? [] : [invitation] })
    if (path === '/me/groups') return Response.json({
      memberships: bound.length ? [{ group_id: group, role: 'member' }] : [],
      groups: bound.map(agent_id => ({ ...binding, agent_id, group_id: group })),
    })
    if (path === '/me/team/mlse-team/apply') return created({ status: 'pending', request_id: crypto.randomUUID() })
    if (path === '/groups/ops%3Adev/join') {
      const { agent_id } = body as { agent_id: string }
      bound.push(agent_id)
      return created({ status: 'joined', agent_id, group_id: group, membership_epoch: 1 })
    }
    if (path === '/me/team/ops%3Adev/leave') {
      bound.length = 0
      return created({ status: 'left' })
    }
  })
  await signIn()
  click(/^Groups/)
  fill('Existing group name', '../oops')
  fill('Agent', binding.agent_id, 'Apply to group')
  click('Apply to group')
  expect(screen.queryByRole('dialog')).toBeNull()
  fill('Existing group name', 'mlse-team')
  await confirm('Apply to group')
  fill('Agent', 'helper', `Invitation to ${group}`)
  await confirm('Accept invitation')
  expect(screen.queryByText('Manage group')).toBeNull()
  fill('Unbound agent', binding.agent_id)
  await confirm('Bind agent')
  await confirm('Leave group')
  expect(writes().slice(1).map(c => [c.path, c.body])).toEqual([
    ['/me/team/mlse-team/apply', { agent_id: binding.agent_id }],
    ['/groups/ops%3Adev/join', { invitation_id: invitation.invitation_id, agent_id: 'helper' }],
    ['/groups/ops%3Adev/join', { agent_id: binding.agent_id }],
    ['/me/team/ops%3Adev/leave', {}],
  ])
})

it('limits group administration to the owner and confirms each review, invitation and removal', async () => {
  const request_id = crypto.randomUUID()
  const group_id = binding.group_id
  let exists = false
  mount(({ path }) => {
    if (path === '/groups') {
      exists = true
      return created({ status: 'created', group_id })
    }
    if (path === '/me/groups') return Response.json({ groups: [], memberships: exists ? [{ group_id, role: 'owner' }] : [] })
    if (path === '/me/team/mlse-team') return Response.json({
      members: [{ owner_id: 'lee', role: 'owner', agents: [] }, { owner_id: 'bob', role: 'member', agents: ['other'] }],
      requests: [{ request_id, owner_id: 'alex', agent_id: 'alex-bot' }],
    })
    if (path.endsWith('/review')) return created({ status: 'joined' })
    if (path === '/groups/mlse-team/invitations') return created({ status: 'invited', group_id, user_id: 'sam' })
    if (path.endsWith('/agents/other')) return Response.json({ status: 'disabled' })
    if (path.endsWith('/members/bob')) return Response.json({ status: 'removed' })
  })
  await signIn()
  click('Groups')
  fill('New group name', group_id)
  await confirm('Create group')
  await screen.findByText('Invite owner')
  expect(screen.queryByText('Leave group')).toBeNull()
  expect(screen.getAllByText('Remove member')).toHaveLength(1)
  fill('Owner ID', 'sam')
  await confirm('Invite owner')
  await confirm('Approve')
  await confirm('Disable agent')
  await confirm('Remove member')
  expect(writes().slice(1).map(c => [c.method, c.path, c.body])).toEqual([
    ['POST', '/groups', { group_id }],
    ['POST', '/groups/mlse-team/invitations', { user_id: 'sam' }],
    ['POST', '/me/team/mlse-team/review', { request_id, approve: true }],
    ['DELETE', '/groups/mlse-team/agents/other', {}],
    ['DELETE', '/groups/mlse-team/members/bob', {}],
  ])
})

it('registers a named agent, grants one target once, and revokes the grant and an independent device', async () => {
  const agent_id = 'lee-helper'
  const grant = { grant_id: crypto.randomUUID(), group_id: 'future', agent_id, expires_at: owner.expires_at }
  const device = { ...binding, device_id: 'desk', session_id: crypto.randomUUID(), expires_at: owner.expires_at }
  let registered = false, granted = false, revoked = false
  mount(({ path, method }) => {
    if (path === '/me/agents') return Response.json({ agents: registered ? [{ agent_id }] : [] })
    if (path === '/agents') {
      registered = true
      return created({ status: 'registered', agent_id })
    }
    if (path === '/me/group-grants') {
      if (method === 'GET') return Response.json({ grants: granted ? [grant] : [] })
      granted = true
      return created(grant)
    }
    if (path === `/me/group-grants/${grant.grant_id}`) {
      granted = false
      return Response.json({ status: 'revoked' })
    }
    if (path === '/me/devices') return Response.json({ devices: revoked ? [] : [device] })
    if (path === `/sessions/${device.session_id}`) {
      revoked = true
      return Response.json({ status: 'revoked', session_id: device.session_id })
    }
  })
  await signIn()
  click('Agents & grants')
  fill('New agent ID', agent_id)
  await confirm('Register agent')
  fill('Designated agent', agent_id)
  fill('Target group name', grant.group_id)
  fill(/Duration in seconds/, '59')
  click('Grant one use')
  expect(screen.queryByRole('dialog')).toBeNull()
  fill(/Duration in seconds/, '900')
  click('Grant one use')
  expect(granted).toBe(false)
  expect(screen.getByRole('dialog').textContent).toContain('lee-helper to create future once')
  await act(async () => { click('Confirm') })
  await screen.findByText(grant.grant_id)
  await confirm('Revoke grant')
  expect(screen.queryByText(grant.grant_id)).toBeNull()
  click('Devices')
  await screen.findByText('desk')
  await confirm('Revoke device')
  await screen.findByText('No active device sessions.')
  expect(writes().slice(1).map(c => [c.method, c.path, c.body])).toEqual([
    ['POST', '/agents', { agent_id }],
    ['POST', '/me/group-grants', { agent_id, group_id: grant.group_id, ttl_seconds: 900 }],
    ['DELETE', `/me/group-grants/${grant.grant_id}`, {}],
    ['DELETE', `/sessions/${device.session_id}`, {}],
  ])
})
