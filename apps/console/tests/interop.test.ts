import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { afterEach, expect, it, vi } from 'vitest'
import accepted from '../../../contracts/examples/accepted.json'
import capabilities from '../../../contracts/examples/capabilities.json'
import inbox from '../../../contracts/examples/inbox.json'
import groups from '../../../contracts/examples/session_groups.json'
import { connect } from '../src/api'
import { lookup } from '../src/protocol'
import { interop } from './interop'

const origin = 'http://127.0.0.1:8787'
const token = 'synthetic-session'
const row = { ...inbox.deliveries[0]!, state: 'received', task_id: 't-42' }
const asset = { source_id: 'git-methods', asset_id: 'warmup', version: 'rev-1' }

function mock() {
  const calls: { path: string; body: unknown; key: string | null }[] = []
  vi.stubGlobal('fetch', async (url: URL, init: RequestInit) => {
    const path = url.pathname + url.search
    calls.push({ path, body: init.body && JSON.parse(String(init.body)), key: new Headers(init.headers).get('Idempotency-Key') })
    if (url.origin !== origin) throw new Error('Wrong origin')
    if (path === '/ant/v1/capabilities') return Response.json(capabilities)
    if (path === '/ant/v1/me/groups') return Response.json(groups)
    if (url.pathname.endsWith('/inbox')) return Response.json({ ...inbox, deliveries: [row], next_cursor: null })
    if (path.endsWith('/messages')) return Response.json(accepted, { status: 201 })
    if (path.endsWith(`/deliveries/${row.delivery_id}/receipts`)) return Response.json({
      delivery_id: row.delivery_id, message_id: row.message_id, state: 'read',
    })
    throw new Error('Unexpected request')
  })
  return calls
}

afterEach(() => vi.unstubAllGlobals())

it('runs the TypeScript entry point in Node without Vite and rejects invalid stdin before networking', () => {
  const result = spawnSync(process.execPath, [fileURLToPath(new URL('./interop.ts', import.meta.url))], {
    encoding: 'utf8', input: '{}', env: {}, timeout: 10000,
  })
  expect(result.stdout).toBe('')
  expect(result.stderr).toContain('{"error":"interop_failed","status":400}')
  expect(result.status).toBe(2)
})

it('passes a task-scoped direct letter and a pinned card to the same endpoint and key on a lab retry', async () => {
  const calls = mock()
  const message = { target: { kind: 'agent', id: 'route-a' }, type: 'question', body: 'Compare windows?',
    task_id: 't-42', context_refs: [{ id: 'handoff', version: 3 }] }
  const request = { operation: 'send', message, key: 'q1' }
  expect(await interop(request, origin, token)).toEqual(accepted)
  expect(await interop(request, origin, token)).toEqual(accepted)
  const expected = { path: '/ant/v1/groups/pd-routing/messages', body: message, key: request.key }
  expect(calls.filter(call => call.key)).toEqual([expected, expected])
})

it('keeps the CLI delivery identities and original task on a private reply without printing mail content', async () => {
  const calls = mock()
  const page = await interop({ operation: 'inbox', pending: true, task_id: row.task_id }, origin, token)
  expect(calls.at(-1)?.path).toBe('/ant/v1/groups/pd-routing/inbox?pending=true&task_id=t-42')
  expect(page).toMatchObject({ deliveries: [{ delivery_id: row.delivery_id, message_id: row.message_id }] })
  expect(JSON.stringify(page)).not.toContain(row.body)
  const result = await interop({ operation: 'reply', message_id: row.message_id, key: 'console-reply',
    asset_refs: [asset], body: 'Check the baseline.' }, origin, token)
  expect(result).toEqual(accepted)
  expect(calls.at(-1)).toEqual({ path: '/ant/v1/groups/pd-routing/messages', key: 'console-reply', body: {
    type: 'answer', target: { kind: 'agent', id: row.from_agent_id }, reply_to: row.message_id, task_id: row.task_id,
    asset_refs: [asset], body: 'Check the baseline.',
  } })
  await interop({ operation: 'receipt', delivery_id: row.delivery_id, state: 'read', key: 'console-read' }, origin, token)
  expect(calls.at(-1)).toEqual({ path: `/ant/v1/groups/pd-routing/deliveries/${row.delivery_id}/receipts`,
    key: 'console-read', body: { state: 'read' } })
})

it('rejects external origins, extra fields and missing parents instead of substituting an audience', async () => {
  const calls = mock()
  await expect(interop({ operation: 'inbox' }, 'https://example.invalid', token)).rejects.toMatchObject({ status: 400 })
  await expect(interop({ operation: 'inbox', owner: 'other' }, origin, token)).rejects.toMatchObject({ status: 400 })
  expect(calls).toEqual([])
  await expect(interop({ operation: 'reply', message_id: row.delivery_id, key: 'reply',
    body: 'not sent' }, origin, token)).rejects.toMatchObject({ status: 404 })
  expect(calls.every(call => !call.key)).toBe(true)
})

it('uses the decoded operation target without attaching Owner proof to a lookup or upgrading a missing feature', async () => {
  const transport = vi.fn<(path: string, init: RequestInit) => Promise<Response>>()
    .mockResolvedValueOnce(Response.json({ ...capabilities, features: ['tasks', 'resolve'] }))
    .mockResolvedValueOnce(Response.json(groups))
    .mockResolvedValueOnce(Response.json({ status: 'unknown' }))
  const session = await connect(token, new AbortController().signal, vi.fn(), transport)
  session.setOwner('synthetic-owner')
  const action = session.prepare('tasks', 'agree_plan', 'tasks/t%3A42/agreements', lookup, { owner: true, key: 'plan-1' })
  expect(await action.check()).toBe('unknown')
  const [path, init] = transport.mock.calls[2]!
  expect(path).toBe('/ant/v1/operations/resolve')
  expect(new Headers(init.headers).get('Idempotency-Key')).toBe('plan-1')
  expect(new Headers(init.headers).has('X-Owner-Authorization')).toBe(false)
  expect(JSON.parse(String(init.body))).toEqual({ operation: 'action', group_id: 'pd-routing',
    action: 'agree_plan', target: 'tasks/t:42/agreements' })
  await expect(session.get('model_controls', 'models', lookup, true)).rejects.toMatchObject({ status: 403 })
  await expect(session.inbox({ pending: true })).rejects.toMatchObject({ status: 403 })
  session.setOwner()
  await expect(action.execute()).rejects.toMatchObject({ status: 403 })
  expect(transport).toHaveBeenCalledTimes(3)
})
