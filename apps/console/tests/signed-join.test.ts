import { createHash, createPublicKey, verify } from 'node:crypto'
import * as v from 'valibot'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import accepted from '../../../contracts/examples/accepted.json'
import capabilities from '../../../contracts/examples/capabilities.json'
import inbox from '../../../contracts/examples/inbox.json'
import { prepareBrowserJoin } from '../src/browserJoin'
import type { GroupCard } from '../src/groupProtocol'
import { acknowledge } from '../src/receipts'

const origin = 'https://team.example:8443'
const site = { origin, caps: { ...capabilities, api_version: '1' as const,
  features: [...capabilities.features, 'group_key_join'] }, groups: async () => [] }
const card: GroupCard = { group_id: 'ops:dev', name: 'Operations', mode: 'private', contacts: [],
  summary: 'A test', state: 'open', ttl_seconds: 3600 }
const profile = { name: 'cpm-helper', description: '定位吞吐回退' }
const joined_at = Math.floor(Date.now() / 1000)
const identity = { ...profile, group_id: card.group_id, agent_id: `ga_${'9'.repeat(32)}`,
  kind: 'temporary', joined_at, expires_at: joined_at + 3600 }
const secret = 'synthetic-private-join-key'
const created = (body: object) => Response.json(body, { status: 201 })
const version = 'e'.repeat(64)
const root = '/ant/v1/groups/ops%3Adev'

beforeEach(() => vi.stubGlobal('location', new URL(`${origin}/console/?never=copy#this`)))
afterEach(() => vi.unstubAllGlobals())

// Independently reconstruct the fixed RFC 9421 base from the actual method,
// raw path, bytes and headers. Verify with Node's native Ed25519 API.
function verifyRequest(path: string, init: RequestInit) {
  expect(init).toMatchObject({ credentials: 'omit', redirect: 'error', mode: 'same-origin', cache: 'no-store',
    referrer: '', referrerPolicy: init.method === 'GET' ? 'no-referrer' : 'same-origin' })
  const headers = new Headers(init.headers)
  for (const name of ['Authorization', 'X-Owner-Authorization', 'Cookie']) expect(headers.has(name)).toBe(false)
  const publicKey = headers.get('AgentAnt-Public-Key')!
  const raw = Buffer.from(publicKey, 'base64')
  expect(raw.length).toBe(32)
  expect(raw.toString('base64')).toBe(publicKey)
  expect(headers.has('Idempotency-Key')).toBe(init.method !== 'GET')
  expect(headers.get('Content-Digest')).toBe(init.body === undefined ? null :
    `sha-256=:${createHash('sha256').update(String(init.body)).digest('base64')}:`)
  const fields = ['agentant-public-key', 'content-digest', 'idempotency-key', 'if-match', 'last-event-id']
    .filter(field => headers.has(field))
  const sigInput = headers.get('Signature-Input')!
  const [, created, nonce] = /;created=(\d+);expires=\d+;nonce="([a-f0-9]{32})";/.exec(sigInput)!
  expect(Math.abs(Number(created) - Date.now() / 1000)).toBeLessThan(60)
  const keyid = createHash('sha256').update(raw).digest('hex')
  const params = `("@method" "@target-uri" "${fields.join('" "')}");created=${created};expires=${Number(created) + 60};` +
    `nonce="${nonce}";keyid="${keyid}";alg="ed25519"`
  expect(sigInput).toBe(`sig1=${params}`)
  const base = `"@method": ${init.method}\n"@target-uri": ${origin}${path}\n` +
    fields.map(field => `"${field}": ${headers.get(field)}\n`).join('') + `"@signature-params": ${params}`
  const sig = /^sig1=:([a-zA-Z0-9+/]{86}==):$/.exec(headers.get('Signature')!)![1]!
  const key = createPublicKey({ key: { kty: 'OKP', crv: 'Ed25519', x: raw.toString('base64url') }, format: 'jwk' })
  expect(verify(null, Buffer.from(base), key, Buffer.from(sig, 'base64'))).toBe(true)
  return { headers, publicKey, nonce, body: init.body, path }
}

it('signs exact join, query, mixed send, receipt, event cursor and leave requests with one non-exportable key', async () => {
  const generate = vi.spyOn(crypto.subtle, 'generateKey')
  const delivery = inbox.deliveries[0]!
  const send = vi.fn<(url: string, init: RequestInit) => Promise<Response>>()
    .mockResolvedValueOnce(created(identity))
    .mockResolvedValueOnce(Response.json({ ...inbox, deliveries: [], next_cursor: null }))
    .mockResolvedValueOnce(created(accepted))
    .mockResolvedValueOnce(Response.json({ delivery_id: delivery.delivery_id, message_id: delivery.message_id, state: 'read' }))
    .mockResolvedValueOnce(new Response(': draining\n\n', { headers: { 'Content-Type': 'text/event-stream' } }))
    .mockResolvedValueOnce(Response.json({ status: 'left' }))
  vi.stubGlobal('fetch', send)
  const attempt = await prepareBrowserJoin(site, card)
  expect(generate).toHaveBeenCalledWith('Ed25519', false, ['sign', 'verify'])
  generate.mockRestore()
  const guest = await attempt.submit(profile, secret, new AbortController().signal)
  const { session } = guest
  await session.inbox({ pending: true })
  await session.send({ key: 'send-1', confirmedRoster: version, message: {
    type: 'info', target: { kind: 'group', id: card.group_id }, body: '测试「消息」',
  } })
  await acknowledge(session, delivery.delivery_id, 'read', 'receipt-1').execute()
  await session.events(new AbortController().signal, delivery.message_id, vi.fn(), vi.fn())
  await guest.leave()
  guest.close()
  const requests = send.mock.calls.map(([path, init]) => verifyRequest(path, init))
  expect(requests.map(r => r.path)).toEqual([
    '/ant/v1/access/groups/ops%3Adev/join', `${root}/inbox?pending=true`, `${root}/messages`,
    `${root}/deliveries/${delivery.delivery_id}/receipts`, '/ant/v1/events', '/ant/v1/access/participant',
  ])
  expect(new Set(requests.map(r => r.publicKey)).size).toBe(1)
  expect(new Set(requests.map(r => r.nonce)).size).toBe(requests.length)
  expect(JSON.parse(String(requests[0]?.body))).toEqual({ ...profile, public_key: requests[0]?.publicKey, group_key: secret })
  expect(requests[2]?.headers.get('If-Match')).toBe(`"${version}"`)
  expect(requests[4]?.headers.get('Last-Event-ID')).toBe(delivery.message_id)
  expect(requests[5]?.body).toBeUndefined()
  for (const { path, headers, body } of requests.slice(1)) {
    expect(JSON.stringify([path, [...headers], body])).not.toContain(secret)
  }
})

it('checks a lost join before retrying the same body and business key with a fresh nonce', async () => {
  const send = vi.fn<(url: string, init: RequestInit) => Promise<Response>>()
    .mockResolvedValueOnce(new Response(null, { status: 503 }))
    .mockResolvedValueOnce(new Response(null, { status: 401 }))
    .mockResolvedValueOnce(new Response(null, { status: 401 }))
    .mockResolvedValueOnce(created(identity))
  vi.stubGlobal('fetch', send)
  const attempt = await prepareBrowserJoin(site, card)
  const signal = new AbortController().signal
  await expect(attempt.submit(profile, secret, signal)).rejects.toMatchObject({ status: 401 })
  expect(attempt.pending).toBe(true)
  await expect(attempt.submit(profile, 'different', signal)).rejects.toMatchObject({ status: 409 })
  expect(send).toHaveBeenCalledTimes(2)
  const guest = await attempt.submit(profile, secret, signal)
  guest.close()
  const requests = send.mock.calls.map(([path, init]) => verifyRequest(path, init))
  expect(requests.slice(1, 3).map(r => r.path)).toEqual(['/ant/v1/access/participant', '/ant/v1/access/participant'])
  expect(new Set(requests.map(r => r.nonce)).size).toBe(4)
  expect(requests[0]?.body).toBe(requests[3]?.body)
  expect(requests[0]?.headers.get('Idempotency-Key')).toBe(requests[3]?.headers.get('Idempotency-Key'))
})

it('rejects a private key pasted into a profile and obeys Retry-After without retrying automatically', async () => {
  const send = vi.fn<typeof fetch>().mockResolvedValueOnce(new Response(null, {
    status: 429, headers: { 'Retry-After': '60' },
  }))
  vi.stubGlobal('fetch', send)
  const attempt = await prepareBrowserJoin(site, card)
  const stop = new AbortController().signal
  await expect(attempt.submit({ ...profile, description: `secret: ${secret}` }, secret, stop))
    .rejects.toMatchObject({ status: 400 })
  expect(send).not.toHaveBeenCalled()
  await expect(attempt.submit(profile, secret, stop)).rejects.toMatchObject({ status: 429 })
  await expect(attempt.submit(profile, secret, stop)).rejects.toMatchObject({ status: 429 })
  expect(send).toHaveBeenCalledTimes(1)
})

it('re-signs a mixed broadcast retry while preserving its original byte string, key and quoted roster condition', async () => {
  const send = vi.fn<(url: string, init: RequestInit) => Promise<Response>>()
    .mockResolvedValueOnce(created(identity))
    .mockRejectedValueOnce(new TypeError('lost'))
    .mockResolvedValueOnce(Response.json({ status: 'unknown' }))
    .mockResolvedValueOnce(created(accepted))
  vi.stubGlobal('fetch', send)
  const attempt = await prepareBrowserJoin(site, card)
  const guest = await attempt.submit(profile, secret, new AbortController().signal)
  const operation = { key: 'one-send', confirmedRoster: version, message: {
    type: 'info' as const, target: { kind: 'group' as const, id: card.group_id }, body: 'A single broadcast',
  } }
  expect(await guest.session.send(operation)).toBeNull()
  expect(await guest.session.send(operation)).toEqual(accepted)
  guest.close()
  const attempts = send.mock.calls.slice(1).map(([path, init]) => verifyRequest(path, init))
  expect(attempts.map(r => r.path)).toEqual([`${root}/messages`, '/ant/v1/operations/resolve', `${root}/messages`])
  expect(attempts.map(r => r.headers.get('If-Match'))).toEqual([`"${version}"`, null, `"${version}"`])
  expect(attempts.every(r => r.headers.get('Idempotency-Key') === operation.key)).toBe(true)
  expect(attempts[0]?.body).toBe(attempts[2]?.body)
  expect(new Set(attempts.map(r => r.nonce)).size).toBe(3)
})

it('does not turn a temporary signature into generic workspace or owner access', async () => {
  const send = vi.fn<typeof fetch>().mockResolvedValueOnce(created(identity))
  vi.stubGlobal('fetch', send)
  const attempt = await prepareBrowserJoin(site, card)
  const guest = await attempt.submit(profile, secret, new AbortController().signal)
  const { session } = guest
  expect(session.canTask).toBe(false)
  expect(() => session.setOwner('owner')).toThrow()
  expect(() => session.prepare('receipts', 'mail_stop', 'inbox/automation/stop', v.unknown())).toThrow()
  await expect(session.get('receipts', 'members', v.unknown())).rejects.toMatchObject({ status: 403 })
  await expect(session.inbox({ task_id: 't' })).rejects.toMatchObject({ status: 403 })
  await expect(session.query('knowledge', 'search', v.unknown(), {})).rejects.toMatchObject({ status: 403 })
  await expect(session.send({ key: 'protected', message: { type: 'info', target: { kind: 'agent', id: 'other' },
    body: 'restricted', asset_refs: [{ source_id: 'src', asset_id: 'a', version: '1' }] } })).rejects.toThrow()
  await expect(session.send({ key: 'bad', confirmedRoster: 'not-a-version',
    message: { type: 'info', target: { kind: 'group', id: card.group_id }, body: 'test' } })).rejects.toThrow()
  vi.stubGlobal('location', new URL('https://elsewhere.example/console/'))
  await expect(session.roster()).rejects.toMatchObject({ status: 403 })
  expect(send).toHaveBeenCalledTimes(1)
  guest.close()
})
