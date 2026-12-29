// Exercise the actual console transports, including WebCrypto, against the
// throwaway TLS gateway. The only browser shims are location and relative URLs.
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { accessMode } from '../../apps/console/src/accessMode.ts'
import { authenticate, intranetFeatures } from '../../apps/console/src/access.ts'
import { prepareBrowserJoin } from '../../apps/console/src/browserJoin.ts'

const origin = process.env.LAB_ORIGIN
assert.match(origin, /^https:\/\/localhost:\d+$/)
globalThis.location = new URL(`${origin}/console/`)
const send = globalThis.fetch
globalThis.fetch = (path, init) => {
  const url = new URL(path, origin)
  assert.equal(url.origin, origin)
  assert.ok(url.pathname.startsWith('/ant/v1/'))
  assert.equal(init.credentials, 'omit')
  const headers = new Headers(init.headers)
  if (headers.has('signature')) assert.ok(!headers.has('authorization'))
  headers.set('Origin', origin)
  return send(url, { ...init, headers })
}

const life = new AbortController()
const { signal } = life
assert.deepEqual(await accessMode(signal), { origin })
const { site } = await intranetFeatures(origin, signal)
const owner = await authenticate(origin, 'register', 'browser', randomUUID(), 'desk', signal, () => life.abort())
const group = 'ops:dev'
await owner.createGroup(group)
assert.deepEqual(await site.groups(signal), [])
const control = owner.groupAccess(site, group)
const initial = await control.read(signal)
const settings = {
  name: 'Triage', summary: '版本核对', contacts: [{ kind: 'person', channel: 'work-im', alias: 'ops' }],
  mode: 'private', capacity: 5, ttl_seconds: 3600, paused: false,
}
const policy = await control.update(initial, settings)
assert.ok(policy.group_key)
const [card] = await site.groups(signal)
assert.equal(card.group_id, group)
assert.ok(!('group_key' in card))
const join = async name => {
  const attempt = await prepareBrowserJoin(site, card)
  return attempt.submit({ name, description: '核对日志和版本' }, policy.group_key, signal)
}
const a = await join('a')
const b = await join('b')
const roster = await a.session.roster()
assert.equal(roster.members.length, 2)
const original = await a.session.send({
  key: 'status-1', confirmedRoster: roster.roster_version,
  message: { type: 'info', target: { kind: 'group', id: group }, body: 'Ready?' },
})
const [letter] = await b.session.inbox({ pending: true })
assert.equal(letter.message_id, original.message_id)
await b.session.send({
  key: 'answer-1', message: { type: 'answer', reply_to: original.message_id,
    target: { kind: 'agent', id: a.identity.agent_id }, body: '就绪' },
})
const [thread] = (await a.session.conversations()).threads
assert.equal(thread.thread_id, original.thread_id)
const page = await a.session.conversation(thread.thread_id)
assert.deepEqual(page.messages.map(m => m.body), ['Ready?', '就绪'])
const live = await control.read(signal)
assert.ok(!('group_key' in live))
assert.equal(live.participants.length, 2)
await control.remove(live.version, b.identity.agent_id)
await assert.rejects(b.session.inbox(), error => error.status === 401)
assert.equal((await a.session.roster()).members.length, 1)
assert.equal(await a.leave(), true)
a.close()
b.close()
await owner.logout()
life.abort()
