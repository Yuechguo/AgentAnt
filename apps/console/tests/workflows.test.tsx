// @vitest-environment jsdom
import { act, fireEvent, screen, within } from '@testing-library/react'
import { expect, it, vi } from 'vitest'
import capabilities from '../../../contracts/examples/capabilities.json'
import failure from '../../../contracts/examples/error.json'
import { connect } from '../src/api'
import { click, expand, fill, pin, proof, row, workspace } from './workspace'

const features = ['registry', 'workflows']
const service = {
  service_id: row.message_id, agent_id: 'route-a', role: 'reviewer', capability: 'perf:compare', version: 'v2',
  kind: 'tool', mode: 'delegated', online: true, accepting: true, load: 71, can_read: false, can_invoke: true,
}
const summary = {
  run_id: row.thread_id, requester: 'cache-b', name: 'window-check', status: 'awaiting_approval',
  revision: 8, created_at: 1700000000, deadline: 1700000060, total: 2, required: 2, completed: 1,
  allow_partial: true, trigger_id: null,
}
const step = {
  run_id: summary.run_id, requester: summary.requester, deadline: summary.deadline,
  step_id: 'compare', request_id: row.delivery_id, service_id: service.service_id, agent_id: service.agent_id,
  capability: service.capability, version: service.version, status: 'result', progress: 100, attempts: 2,
  lease_epoch: 2, lease_until: null, message_id: crypto.randomUUID(), result_id: crypto.randomUUID(),
  usage: { tokens: 88, cost_micros: 123, duration_ms: 250 }, updated_at: 1700000020, asset_refs: [pin],
  input: { context: 'private-input', limit: 5, warmup: true }, output: { text: 'private-output' }, reason: null,
}
const declined = {
  ...step, step_id: 'verify', request_id: crypto.randomUUID(), service_id: crypto.randomUUID(), agent_id: 'verify-c',
  message_id: crypto.randomUUID(), result_id: crypto.randomUUID(), status: 'declined', attempts: 1, progress: 0,
  asset_refs: [], usage: null, output: null, reason: 'private-reason',
}
const detail = {
  ...summary, steps: [step, declined], events: [
    { revision: 8, at: 1700000030, type: 'awaiting_approval', step_id: null },
    { revision: 1, at: 1700000000, type: 'started', step_id: null },
    { revision: 5, at: 1700000020, type: 'result', step_id: step.step_id },
  ],
  draft: { revision: 8, body: 'private-draft', recipients: ['private-recipient'], digest: 'a'.repeat(64) },
}
const runPath = `workflows/${summary.run_id}`
const list = { runs: [summary], next_cursor: null }
const marker = /private-(input|output|reason|draft|recipient)|synthetic-(session|owner)/

it.each([
  { advertised: ['inbox'], support: false },
  { advertised: ['workflows'], support: false },
  { advertised: ['registry'], support: false },
  { advertised: features, support: true },
])('negotiates each read independently, isolating support and legacy sessions ($advertised)', async ({ advertised, support }) => {
  const calls = await workspace(() => undefined, { features: advertised, support })
  for (const name of ['Registry', 'Workflows']) {
    expect(!!screen.queryByRole('button', { name })).toBe(!support && advertised.includes(name.toLowerCase()))
  }
  if (advertised.includes('inbox')) await screen.findByText('Your inbox is empty.')
  expect(calls.some(call => /registry|workflows/.test(call.path))).toBe(false)
})

it('uses closed same-origin Agent GETs and removes private fields before handing a run to React', async () => {
  const request = vi.fn<typeof fetch>()
    .mockResolvedValueOnce(Response.json({ ...capabilities, features }))
    .mockResolvedValueOnce(Response.json({ groups: [{ group_id: 'group:a', agent_id: 'cache-b', membership_epoch: 1 }] }))
    .mockResolvedValueOnce(Response.json(detail))
    .mockResolvedValueOnce(Response.json({ services: [service], next_cursor: null }))
  const session = await connect('synthetic-session', new AbortController().signal, vi.fn(), request)
  session.setOwner('synthetic-owner')
  const view = await session.workflow(summary.run_id)
  expect(view.draft).toEqual({ revision: 8, digest: detail.draft.digest, recipientCount: 1 })
  expect(JSON.stringify(view)).not.toMatch(marker)
  for (const key of ['input', 'output', 'reason']) expect(view.steps[0]).not.toHaveProperty(key)
  await session.registry()
  await expect(session.workflow('../me/session')).rejects.toThrow(/Invalid run ID/)
  await expect(session.workflows('bad&after=1')).rejects.toThrow(/cursor/)
  await expect(session.registry({ capability: 'synthetic-session' })).rejects.toThrow(/Invalid registry/)
  expect(request.mock.calls.slice(2).map(([path]) => path)).toEqual([
    `/ant/v1/groups/group%3Aa/${runPath}`, '/ant/v1/groups/group%3Aa/registry',
  ])
  for (const [, init] of request.mock.calls.slice(2)) {
    expect(init).toMatchObject({ mode: 'same-origin', cache: 'no-store', redirect: 'error', credentials: 'omit',
      referrerPolicy: 'no-referrer' })
    expect(init?.method ?? 'GET').toBe('GET')
    expect(init?.body).toBeUndefined()
    expect(new Headers(init?.headers).get('Authorization')).toBe('Bearer synthetic-session')
    expect(new Headers(init?.headers).has('X-Owner-Authorization')).toBe(false)
  }
})

it('shows ordered activity, pinned versions, partial usage and the owner gate without approving anything', async () => {
  let published = false
  const calls = await workspace(({ path }) => {
    if (path === 'workflows') return Response.json(list)
    if (path === runPath) return Response.json(!published ? detail : {
      ...detail, status: 'published', revision: 9, events: [...detail.events,
        { revision: 9, at: 1700000185, type: 'published', step_id: null }],
    })
  }, { features })
  proof()
  click('Workflows')
  await screen.findByText('Pending approval')
  expect(screen.getByText('1/2 results')).toBeTruthy()
  expect(screen.getByText(/2 required · Partial results allowed/)).toBeTruthy()
  expect(calls.at(-1)?.path).toBe('workflows')
  click('View run window-check')
  await screen.findByText('Awaiting Owner approval. Not yet published.')
  expect(screen.getByText('Draft revision 8 · 1 recipient')).toBeTruthy()
  expect(screen.getByText(detail.draft.digest)).toBeTruthy()
  const events = within(screen.getByRole('list', { name: 'Workflow events' }))
  expect(events.getAllByRole('listitem').map(li => li.querySelector('strong')?.textContent))
    .toEqual(['started', 'result', 'awaiting_approval'])
  const steps = within(screen.getByRole('list', { name: 'Workflow steps' }))
  expect(steps.getAllByRole('heading').map(el => el.textContent)).toEqual(['1. compare', '2. verify'])
  expect(steps.getByText('route-a · perf:compare@v2')).toBeTruthy()
  expect(steps.getByText('Declined')).toBeTruthy()
  expect(steps.getByRole('progressbar', { name: 'compare progress' })).toHaveProperty('value', 100)
  expect(steps.getByText(/Attempts: 2/)).toBeTruthy()
  expect(steps.getByText(`git-methods/warmup@${pin.version}`)).toBeTruthy()
  expect(steps.getByText('88 tokens · cost 123 micros · 250 ms')).toBeTruthy()
  expect(steps.getByText('Usage unknown')).toBeTruthy()
  expect(screen.getByText(/1\/2 steps reported · total unknown/)).toBeTruthy()
  expand('Review and control in the CLI')
  expect(screen.getByText(`agentant workflow show ${summary.run_id}`)).toBeTruthy()
  expect(screen.getByText(`agentant workflow control ${summary.run_id} --key KEY --input FILE`)).toBeTruthy()
  expect(screen.getByText(`agentant --confirm-owner LOGIN_ID workflow approve ${summary.run_id} --key KEY --input FILE`)).toBeTruthy()
  expect(screen.queryByRole('button', { name: /Approve|Publish|Cancel run/ })).toBeNull()
  expect(document.body.textContent).not.toMatch(marker)
  published = true
  click('Refresh run')
  await screen.findByText('Approved and published.')
  expect(screen.getByText('3m 5s')).toBeTruthy()
  expect(screen.queryByText(/workflow approve|Overdue/)).toBeNull()
  expect(calls.every(call => call.method === 'GET' && !call.headers.has('X-Owner-Authorization'))).toBe(true)
  expect([sessionStorage.length, localStorage.length]).toEqual([0, 0])
})

it('pages initiated runs, reports blocked and overdue work and rechecks the page when returning', async () => {
  const next = `workflows?after=${summary.run_id}`
  const active = { ...summary, run_id: row.message_id, trigger_id: row.delivery_id, status: 'running', completed: 0 }
  const calls = await workspace(({ path }) => {
    if (path === 'workflows') return Response.json({ runs: [summary], next_cursor: summary.run_id })
    if (path === next) return Response.json({ runs: [active], next_cursor: null })
    if (path === `workflows/${active.run_id}`) return Response.json({
      ...active, events: [], draft: null, steps: [
        { ...step, run_id: active.run_id, status: 'accepted', progress: 0, usage: null, output: null,
          result_id: null, lease_until: active.deadline },
        { ...declined, run_id: active.run_id, status: 'uncertain', reason: null, result_id: null },
      ],
    })
  }, { features })
  click('Workflows')
  await screen.findByText('Pending approval')
  click('Next page')
  await screen.findByText('Overdue')
  expect(screen.getByText(/Triggered/)).toBeTruthy()
  click('View run window-check')
  await screen.findByText('Accepted')
  expect(screen.getByText('Blocked.')).toBeTruthy()
  expect(screen.getByText('Uncertain')).toBeTruthy()
  expect(screen.getByText('Unknown · no provider reports')).toBeTruthy()
  expect(screen.queryByText(/0 tokens/)).toBeNull()
  expect(screen.getByText('No events reported.')).toBeTruthy()
  click('Back to workflows')
  await screen.findByText('Overdue')
  expect(calls.filter(c => c.path === next)).toHaveLength(2)
  click('Previous page')
  await screen.findByText('Pending approval')
})

it('filters the whole registry only on submit and carries the filters across cursors', async () => {
  const query = 'registry?capability=perf%3Acompare&kind=tool'
  const calls = await workspace(({ path }) => {
    if (path === 'registry') return Response.json({ services: [{ ...service, role: null, capability: 'draft',
      online: false, accepting: false, load: 0, can_read: true, can_invoke: false }], next_cursor: null })
    if (path === query) return Response.json({ services: [service], next_cursor: service.service_id })
    if (path === `${query}&after=${service.service_id}`) return Response.json({ services: [], next_cursor: null })
  }, { features })
  click('Registry')
  await screen.findByText('Offline')
  expect(screen.getByText('Not accepting requests')).toBeTruthy()
  expect(screen.getByText('Read: allowed · Invoke: denied')).toBeTruthy()
  fill('Capability', service.capability)
  fill('Kind', service.kind)
  expect(calls.filter(c => c.path.startsWith('registry'))).toHaveLength(1)
  click('Apply filters')
  await screen.findByText('Online')
  expect(screen.getByText('route-a · reviewer')).toBeTruthy()
  expect(screen.getByText('tool · delegated')).toBeTruthy()
  expect(screen.getByText('Accepting requests')).toBeTruthy()
  expect(screen.getByText('71%')).toBeTruthy()
  expect(screen.getByText('Read: denied · Invoke: allowed')).toBeTruthy()
  click('Next page')
  await screen.findByText(/No matching services/)
  expect(screen.queryByText('route-a · reviewer')).toBeNull()
  click('Clear filters')
  await screen.findByText('Offline')
  expect(calls.filter(c => c.path.startsWith('registry')).map(c => c.path)).toEqual([
    'registry', query, `${query}&after=${service.service_id}`, 'registry',
  ])
})

it('rejects wrong initiators, mixed step scopes, unrecognized or reflected fields and unsafe cursors', async () => {
  const request = vi.fn<typeof fetch>()
    .mockResolvedValueOnce(Response.json({ ...capabilities, features }))
    .mockResolvedValueOnce(Response.json({ groups: [{ group_id: 'g', agent_id: 'cache-b', membership_epoch: 1 }] }))
  const session = await connect('synthetic-session', new AbortController().signal, vi.fn(), request)
  request.mockResolvedValueOnce(Response.json({ runs: [{ ...summary, requester: 'other' }] }))
  await expect(session.workflows()).rejects.toThrow(/session/)
  for (const change of [{ run_id: row.message_id }, { requester: 'other' }, { session_id: row.message_id },
    { progress: 101 }, { input: ['raw'] }]) {
    request.mockResolvedValueOnce(Response.json({ ...detail, steps: [{ ...step, ...change }, declined] }))
    await expect(session.workflow(summary.run_id)).rejects.toThrow(/Unexpected proxy response/)
  }
  request.mockResolvedValueOnce(Response.json(detail))
  await expect(session.workflow(row.message_id)).rejects.toThrow(/requested run/)
  request.mockResolvedValueOnce(Response.json({ services: [{ ...service, role: 'synthetic-session' }] }))
  await expect(session.registry()).rejects.toThrow(/Unsafe proxy response/)
  request.mockResolvedValueOnce(Response.json({ services: [], next_cursor: '../outside' }))
  await expect(session.registry()).rejects.toThrow(/Unexpected proxy response/)
})

it('aborts a late run read on navigation and clears a revoked session', async () => {
  const late = Promise.withResolvers<Response>()
  let reads = 0
  const calls = await workspace(({ path }) => {
    if (path === 'workflows') return Response.json(list)
    if (path === runPath) return late.promise
    if (path === 'registry') return ++reads === 1 ? Response.json({ services: [service] }) : new Response(null, { status: 401 })
  }, { features })
  click('Workflows')
  await screen.findByText('Pending approval')
  await act(async () => { click('View run window-check') })
  expect(screen.getByRole('status').textContent).toContain('Checking')
  click('Registry')
  expect(calls.find(c => c.path === runPath)?.signal?.aborted).toBe(true)
  await act(async () => { late.resolve(Response.json(detail)) })
  await screen.findByText('Online')
  expect(screen.queryByText(summary.name)).toBeNull()
  click('Refresh registry')
  await screen.findByText(/Access denied/)
  expect(screen.queryByText(service.service_id)).toBeNull()
  expect(screen.getByLabelText('Temporary bearer token')).toHaveProperty('value', '')
})

it('does not overlap slow polls, clears data on denial and waits for manual retry', async () => {
  const pending = Promise.withResolvers<Response>()
  let reads = 0
  await workspace(({ path }) => {
    if (path === 'workflows') return ++reads === 1 ? Response.json(list) :
      reads === 2 ? pending.promise : Response.json({ runs: [], next_cursor: null })
  }, { features })
  vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
  try {
    await act(async () => { click('Workflows') })
    const auto = screen.getByLabelText('Auto-refresh')
    fireEvent.click(auto)
    await act(async () => { await vi.advanceTimersByTimeAsync(61_000) })
    expect(reads).toBe(1)
    fireEvent.click(auto)
    await act(async () => { await vi.advanceTimersByTimeAsync(31_000) })
    expect(screen.getByRole('button', { name: 'Refresh workflows' })).toHaveProperty('disabled', true)
    await act(async () => { await vi.advanceTimersByTimeAsync(90_000) })
    expect(reads).toBe(2)
    await act(async () => { pending.resolve(Response.json({ ...failure, safe_message: 'private-input' }, { status: 403 })) })
    expect(screen.getByRole('alert').textContent).toContain('no longer available')
    expect(document.body.textContent).not.toMatch(marker)
    expect(screen.queryByText(summary.name)).toBeNull()
    await act(async () => { await vi.advanceTimersByTimeAsync(120_000) })
    expect(reads).toBe(2)
    await act(async () => { click('Try again') })
    expect(screen.getByText(/No workflows are visible/)).toBeTruthy()
  } finally {
    vi.useRealTimers()
  }
})
