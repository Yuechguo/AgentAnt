import { afterEach, expect, it, vi } from 'vitest'
import * as v from 'valibot'
import accepted from '../../../contracts/examples/accepted.json'
import capabilities from '../../../contracts/examples/capabilities.json'
import claim from '../../../contracts/examples/claim.json'
import claimed from '../../../contracts/examples/claimed.json'
import error from '../../../contracts/examples/error.json'
import event from '../../../contracts/examples/event.json'
import inbox from '../../../contracts/examples/inbox.json'
import ownerGroups from '../../../contracts/examples/owner_groups.json'
import send from '../../../contracts/examples/send.json'
import sessionGroups from '../../../contracts/examples/session_groups.json'
import { connect } from '../src/api'
import * as wire from '../src/protocol'

const binding = { group_id: 'pd-routing', agent_id: 'route-a', membership_epoch: 1 }
const operation = { key: 'sandbox-1', message: v.parse(wire.message, send) }
const open = () => connect('test-session', new AbortController().signal, vi.fn())

function transport(features = capabilities.features) {
  const request = vi.fn<typeof fetch>()
    .mockResolvedValueOnce(Response.json({ ...capabilities, features }))
    .mockResolvedValueOnce(Response.json({ groups: [binding] }))
  vi.stubGlobal('fetch', request)
  return request
}

afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

it('shares the same message, receipt, delivery and claim identities with Rust', () => {
  expect(v.parse(wire.accepted, accepted)).toEqual(accepted)
  expect(v.parse(wire.inbox, inbox).deliveries).toEqual([{
    delivery_id: inbox.deliveries[0]?.delivery_id, seq: 1, message_id: accepted.message_id,
    thread_id: accepted.thread_id, type: send.type, body: send.body, reply_to: null, from_agent_id: binding.agent_id,
  }])
  expect(v.parse(wire.failure, error)).toMatchObject({ code: 'idempotency_conflict', retryable: false })
  expect(claim).toEqual({ item_version: 1, plan_rev: 'plan-4' })
  expect(claimed).toEqual({ status: 'claimed', item_id: 'item-1', item_version: claim.item_version + 1, assignment_epoch: 1 })
  expect(v.is(wire.resolution, { status: 'committed', result: claimed })).toBe(false)
})

it('discovers publicly, authenticates only API calls and pages by the opaque inbox cursor', async () => {
  const request = transport()
    .mockResolvedValueOnce(Response.json({ members: [binding, { agent_id: send.target.id }] }))
    .mockResolvedValueOnce(Response.json(inbox))
    .mockResolvedValueOnce(Response.json({ ...inbox, next_cursor: null }))
  const session = await open()
  expect(await session.members()).toEqual([send.target.id])
  expect(await session.inbox()).toEqual(inbox.deliveries)
  expect(request.mock.calls.map(([url]) => url)).toEqual([
    '/ant/v1/capabilities', '/ant/v1/me/groups', '/ant/v1/groups/pd-routing/members',
    '/ant/v1/groups/pd-routing/inbox', `/ant/v1/groups/pd-routing/inbox?after=${inbox.next_cursor}`,
  ])
  for (const [url, init] of request.mock.calls) {
    expect(init).toMatchObject({ mode: 'same-origin', redirect: 'error', credentials: 'omit', cache: 'no-store' })
    expect(new Headers(init?.headers).get('Authorization')).toBe(url === '/ant/v1/capabilities' ? null : 'Bearer test-session')
  }
})

it('rejects incompatible discovery before using a credential', async () => {
  const request = vi.fn<typeof fetch>().mockResolvedValue(Response.json({ ...capabilities, min_client_version: '0.10.0' }))
  vi.stubGlobal('fetch', request)
  await expect(open()).rejects.toThrow(/Update the console/)
  expect(request).toHaveBeenCalledTimes(1)
})

it('rejects an Owner login even if that person has exactly one Agent binding', async () => {
  expect(ownerGroups.groups).toEqual(sessionGroups.groups)
  const request = vi.fn<typeof fetch>()
    .mockResolvedValueOnce(Response.json(capabilities))
    .mockResolvedValueOnce(Response.json(ownerGroups))
    .mockResolvedValueOnce(Response.json(capabilities))
    .mockResolvedValueOnce(Response.json(sessionGroups))
  vi.stubGlobal('fetch', request)
  await expect(open()).rejects.toThrow(/Agent session token/)
  expect(request).toHaveBeenCalledTimes(2)
  expect((await open()).binding).toEqual(sessionGroups.groups[0])
})

it('resolves a lost response with the exact key and operation, without replaying the write', async () => {
  const request = transport().mockRejectedValueOnce(new TypeError('connection closed'))
    .mockResolvedValueOnce(Response.json({ status: 'committed', result: accepted }))
  expect(await (await open()).send(operation)).toEqual(accepted)
  expect(request.mock.calls.slice(2).map(([url, init]) => [
    url, init?.method, new Headers(init?.headers).get('Idempotency-Key'), JSON.parse(String(init?.body)),
  ])).toEqual([
    ['/ant/v1/groups/pd-routing/messages', 'POST', operation.key, send],
    ['/ant/v1/operations/resolve', 'POST', operation.key, { operation: 'send_message', group_id: binding.group_id }],
  ])
})

it('does not silently resolve or replay a conflict', async () => {
  const request = transport().mockResolvedValueOnce(Response.json(error, { status: 409 }))
  await expect((await open()).send(operation)).rejects.toThrow(error.safe_message)
  expect(request).toHaveBeenCalledTimes(3)
})

it('never splits, retargets or drops a task restriction for a direct-only proxy', async () => {
  const request = transport(['direct_messages', 'inbox', 'resolve'])
  const session = await open()
  expect([session.canGroup, session.canTask]).toEqual([false, false])
  for (const message of [
    { ...operation.message, target: { kind: 'group' as const, id: binding.group_id } },
    { ...operation.message, target: { kind: 'task' as const, id: 't-42' } },
    { ...operation.message, task_id: 't-42' },
    { ...operation.message, thread_id: accepted.thread_id },
  ]) {
    await expect(session.send({ key: operation.key, message })).rejects.toThrow(/not available/)
  }
  expect(request).toHaveBeenCalledTimes(2)
})

it('never starts a lookup for a send after the session has been discarded', async () => {
  const lost = Promise.withResolvers<Response>()
  const request = transport().mockReturnValueOnce(lost.promise)
  const lifetime = new AbortController()
  const session = await connect('test-session', lifetime.signal, vi.fn())
  const sending = session.send(operation)
  lifetime.abort()
  lost.reject(new TypeError('response lost'))
  await expect(sending).rejects.toMatchObject({ name: 'AbortError' })
  expect(request).toHaveBeenCalledTimes(3)
})

it('bounds an SSE handshake but cancels a quiet reader only when asked', async () => {
  const cancel = vi.fn()
  transport()
    .mockImplementationOnce((_, init) => new Promise<Response>((_, reject) => {
      init?.signal?.addEventListener('abort', () => reject(init.signal?.reason))
    }))
    .mockResolvedValueOnce(new Response(new ReadableStream({ cancel }), {
      headers: { 'Content-Type': 'text/event-stream' },
    }))
  const session = await open()
  const stop = new AbortController()
  vi.useFakeTimers()
  const timeout = expect(session.events(stop.signal, undefined, vi.fn(), vi.fn())).rejects.toMatchObject({ name: 'AbortError' })
  await vi.advanceTimersByTimeAsync(15_001)
  await timeout
  const ready = Promise.withResolvers<void>()
  const reading = session.events(stop.signal, undefined, ready.resolve, vi.fn())
  await ready.promise
  await vi.advanceTimersByTimeAsync(30_000)
  expect(cancel).not.toHaveBeenCalled()
  stop.abort()
  await expect(reading).rejects.toMatchObject({ name: 'AbortError' })
  expect(cancel).toHaveBeenCalledOnce()
})

it('distinguishes resync from rolling drain without advancing the notification cursor', async () => {
  const control = (reason: string) => new Response(`: ${reason}\nretry: 750\n\n`, {
    headers: { 'Content-Type': 'text/event-stream' },
  })
  transport().mockResolvedValueOnce(control('draining')).mockResolvedValueOnce(control('resync_required'))
  const session = await open()
  const notify = vi.fn()
  const events = () => session.events(new AbortController().signal, event.event_id, vi.fn(), notify)
  await events()
  await expect(events()).rejects.toMatchObject({ status: 410 })
  expect(notify).not.toHaveBeenCalled()
})

it('handles fragmented SSE and never treats event text or an invalid ID as a message', async () => {
  function stream(data: unknown, id = event.event_id) {
    const bytes = new TextEncoder().encode(`: ping\r\n\r\nid: ${id}\r\ndata: ${JSON.stringify(data)}\r\n\r\n`)
    return new Response(new ReadableStream({
      start(controller) {
        for (const byte of bytes) controller.enqueue(Uint8Array.of(byte))
        controller.close()
      },
    }), { headers: { 'Content-Type': 'text/event-stream; charset=utf-8' } })
  }
  const request = transport().mockResolvedValueOnce(stream(event))
    .mockResolvedValueOnce(stream({ ...event, body: send.body }))
    .mockResolvedValueOnce(stream(event, inbox.view_id))
  const session = await open()
  const notify = vi.fn()
  const events = (last?: string) => session.events(new AbortController().signal, last, vi.fn(), notify)
  await events()
  await expect(events(event.event_id)).rejects.toThrow()
  await expect(events()).rejects.toThrow()
  expect(notify.mock.calls).toEqual([[event.event_id]])
  const headers = new Headers(request.mock.calls[3]?.[1]?.headers)
  expect(headers.get('Last-Event-ID')).toBe(event.event_id)
  expect(headers.get('Authorization')).toBe('Bearer test-session')
})
