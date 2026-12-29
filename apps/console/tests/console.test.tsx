// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import accepted from '../../../contracts/examples/accepted.json'
import capabilities from '../../../contracts/examples/capabilities.json'
import inbox from '../../../contracts/examples/inbox.json'
import send from '../../../contracts/examples/send.json'
import { App } from '../src/App'

const page = { ...inbox, next_cursor: null }
const empty = { ...page, deliveries: [] }

function mount(handle: (path: string, agent: string, init: RequestInit) => Response | Promise<Response>, stream = false) {
  vi.stubGlobal('fetch', async (path: string, init: RequestInit) => {
    if (path === '/ant/v1/capabilities') return Response.json(stream ? capabilities : { ...capabilities, event_schema_versions: [] })
    const agent = new Headers(init.headers).get('Authorization') === 'Bearer test-cache' ? 'cache-b' : 'route-a'
    if (path === '/ant/v1/me/groups') {
      return Response.json({ groups: [{ group_id: 'pd-routing', agent_id: agent, membership_epoch: 1 }] })
    }
    if (path.endsWith('/members')) return Response.json({ members: [{ agent_id: 'route-a' }, { agent_id: 'cache-b' }] })
    return handle(path, agent, init)
  })
  render(<App />)
}

const click = (name: string) => fireEvent.click(screen.getByRole('button', { name }))
const write = (value: string) => fireEvent.change(screen.getByRole('textbox'), { target: { value } })

async function login(token: string) {
  fireEvent.change(screen.getByLabelText('Temporary bearer token'), { target: { value: token } })
  click('Connect')
  return screen.findByRole('combobox', { name: 'Recipient' })
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

it('keeps the public installation page independent of the workspace session', async () => {
  mount(() => Response.json(empty))
  const guide = () => screen.getByRole('link', { name: /install cli & skills/i })
  expect(guide().getAttribute('href')).toBe('/console/install/')
  expect(guide().getAttribute('rel')).toBe('noopener noreferrer')
  const intro = screen.getByRole('complementary', { name: 'Agent installation' })
  expect(intro.contains(guide())).toBe(true)
  expect(intro.parentElement!.firstElementChild).toBe(intro)
  expect(intro.textContent).toContain('one AgentAnt skill')
  expect(intro.textContent).not.toContain('discover --all')
  await login('test-cache')
  expect(screen.queryByRole('complementary', { name: 'Agent installation' })).toBeNull()
  expect(guide().getAttribute('href')).toBe('/console/install/')
  expect(guide().getAttribute('target')).toBe('_blank')
})

it('clears drafts and inbox on switch and ignores a late 401 even if the transport ignores cancellation', async () => {
  const late = Promise.withResolvers<Response>()
  let first = true
  let oldRequest: RequestInit | undefined
  mount((_, agent, init) => {
    if (agent === 'route-a') return Response.json(empty)
    if (first) { first = false; return Response.json(page) }
    oldRequest = init
    return late.promise
  })
  await login('test-cache')
  await screen.findByText(send.body)
  write('unsent draft')
  click('Refresh')
  click('Switch session')
  expect(oldRequest?.signal?.aborted).toBe(true)
  expect(screen.queryByText(send.body)).toBeNull()
  expect(screen.getByLabelText('Temporary bearer token')).toHaveProperty('value', '')
  await login('test-route')
  await act(async () => { late.resolve(new Response(null, { status: 401 })) })
  expect(screen.getByRole('heading', { level: 1 }).textContent).toBe('route-a')
  expect(screen.getByRole('textbox')).toHaveProperty('value', '')
  expect(screen.queryByText(send.body)).toBeNull()
  expect([localStorage.length, sessionStorage.length]).toEqual([0, 0])
})

it('locks an unknown write, checks without resending and retries only the identical operation on demand', async () => {
  const messages: RequestInit[] = []
  const checks: RequestInit[] = []
  mount((path, _, init) => {
    if (path.endsWith('/inbox')) return Response.json(empty)
    if (path.endsWith('/resolve')) {
      checks.push(init)
      return Response.json({ status: 'unknown' })
    }
    messages.push(init)
    if (messages.length === 1) throw new TypeError('response lost')
    return Response.json(accepted, { status: 201 })
  })
  const recipient = await login('test-route')
  write(send.body)
  expect(screen.getByRole('button', { name: 'Send message' })).toHaveProperty('disabled', true)
  fireEvent.change(recipient, { target: { value: send.target.id } })
  click('Send message')
  await screen.findByText('Check status')
  expect(screen.getByRole('textbox').closest('fieldset')?.disabled).toBe(true)
  await act(async () => { click('Check status') })
  expect(messages).toHaveLength(1)
  expect(checks).toHaveLength(2)
  click('Retry with same key')
  await screen.findByText(accepted.message_id)
  expect(messages.map(init => JSON.parse(String(init.body)))).toEqual([send, send])
  const keys = [...messages, ...checks].map(init => new Headers(init.headers).get('Idempotency-Key'))
  expect(keys[0]).toBeTruthy()
  expect(new Set(keys).size).toBe(1)
  expect(screen.getByRole('textbox')).toHaveProperty('value', '')
})

it('reconciles after stream loss, addresses a reply only to the sender, and clears revoked access', async () => {
  let reads = 0
  let reply: unknown
  mount((path, _, init) => {
    if (path.endsWith('/events')) throw new TypeError('stream unavailable')
    if (path.endsWith('/inbox')) return Response.json(++reads === 1 ? empty : page)
    reply = JSON.parse(String(init.body))
    return new Response(null, { status: 401 })
  }, true)
  const recipient = await login('test-cache')
  await screen.findByText(send.body)
  expect(screen.getByText('Polling')).toBeTruthy()
  click('Reply')
  expect(recipient).toHaveProperty('disabled', true)
  write('The windows differ.')
  click('Send message')
  await screen.findByText(/Access denied/)
  expect(reply).toEqual({
    target: { kind: 'agent', id: 'route-a' }, type: 'answer', body: 'The windows differ.', reply_to: accepted.message_id,
  })
  expect(screen.queryByText(send.body)).toBeNull()
})

it('sends one explicit group operation and returns to private addressing after acceptance', async () => {
  const sent: unknown[] = []
  mount((path, _, init) => {
    if (path.endsWith('/inbox')) return Response.json(empty)
    sent.push(JSON.parse(String(init.body)))
    return Response.json(accepted, { status: 201 })
  })
  await login('test-route')
  const audience = screen.getByRole('combobox', { name: 'Audience' })
  expect(audience).toHaveProperty('value', 'agent')
  fireEvent.change(audience, { target: { value: 'group' } })
  expect(screen.getByText(/All other agents/)).toBeTruthy()
  write('For everyone')
  expect(audience).toHaveProperty('disabled', true)
  click('Send to group')
  await screen.findByText(accepted.message_id)
  expect(sent).toEqual([{ target: { kind: 'group', id: 'pd-routing' }, type: 'question', body: 'For everyone' }])
  expect(audience).toHaveProperty('value', 'agent')
  expect(screen.getByRole('combobox', { name: 'Recipient' })).toHaveProperty('value', '')
})

it('uses a task target only on explicit selection and replies privately within its grant', async () => {
  const sent: unknown[] = []
  const target = { kind: 'task', id: 't-42' }
  mount((path, _, init) => {
    if (path.endsWith('/inbox')) return Response.json({
      ...page, deliveries: page.deliveries.map(row => ({ ...row, target, task_id: 't-42' })),
    })
    sent.push(JSON.parse(String(init.body)))
    return Response.json(accepted, { status: 201 })
  })
  await login('test-cache')
  await screen.findByText('Task · t-42')
  fireEvent.change(screen.getByRole('combobox', { name: 'Audience' }), { target: { value: 'task' } })
  fireEvent.change(screen.getByLabelText('Message'), { target: { value: 'Task question' } })
  const task = screen.getByRole('textbox', { name: /Task ID/ })
  fireEvent.change(task, { target: { value: '..' } })
  expect(screen.getByRole('button', { name: 'Send to task' })).toHaveProperty('disabled', true)
  fireEvent.change(task, { target: { value: 't-42' } })
  click('Send to task')
  await screen.findByText(/Accepted by the proxy/)
  click('Reply privately')
  expect(screen.queryByRole('combobox', { name: 'Audience' })).toBeNull()
  write('Private answer')
  click('Send message')
  await screen.findByText(/Accepted by the proxy/)
  expect(sent).toEqual([
    { target, type: 'question', body: 'Task question' },
    { target: { kind: 'agent', id: 'route-a' }, type: 'answer', body: 'Private answer',
      reply_to: accepted.message_id, task_id: target.id },
  ])
})
