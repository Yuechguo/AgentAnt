import { EventSourceParserStream } from 'eventsource-parser/stream'
import * as v from 'valibot'
import pkg from '../package.json' with { type: 'json' }
import { atOrigin } from './accessMode.ts'
import { roster, rosterVersion, supportGroup, type Participant } from './groupProtocol.ts'
import * as views from './observability.ts'
import * as wire from './protocol.ts'

const timeoutMs = 15_000
const mockPath = '/model/v1/chat/completions'
export const mockPrompt = 'lab: compare window_ms=60000'

export class ProxyError extends Error {
  readonly status: number
  constructor(message: string, status = 0) {
    super(message)
    this.status = status
  }
}

export function explain(error: unknown) {
  return error instanceof ProxyError ? error.message : 'No response from the proxy. Check the connection and try again.'
}

export function uncertain(error: unknown) {
  return !(error instanceof ProxyError && error.status >= 400 && error.status < 500 && error.status !== 408)
}

// Scope a cooldown to one client. Keep the server's raw header out of the UI.
export function rateGuard() {
  let until = 0
  return (response?: Response) => {
    if (response && response.status !== 429) return
    if (response) {
      const wait = response.headers.get('Retry-After') ?? ''
      const next = /^\d+$/.test(wait) ? Date.now() + Number(wait) * 1000 : Date.parse(wait)
      until = Number.isFinite(next) ? next : Date.now() + 1000
    }
    const seconds = Math.ceil((until - Date.now()) / 1000)
    if (seconds > 0) throw new ProxyError(`Too many requests. Try again in ${seconds} seconds.`, 429)
  }
}

export function checkVersion(caps: v.InferOutput<typeof wire.capabilities>) {
  if (pkg.version.localeCompare(caps.min_client_version, 'en', { numeric: true }) < 0) {
    throw new ProxyError(`Update the console to ${caps.min_client_version} or later.`)
  }
}

// randomUUID is secure-context only. getRandomValues is also available on
// private HTTP origins; a 128-bit hex ID is a valid Idempotency-Key.
export function operationKey(): string {
  return crypto.randomUUID?.() ??
    Array.from(crypto.getRandomValues(new Uint8Array(16)), b => b.toString(16).padStart(2, '0')).join('')
}

// Omit Referer, but don't turn a same-origin POST's Origin into "null".
export function referrerOptions(method = 'GET'): RequestInit {
  return { referrer: '', referrerPolicy: method === 'GET' ? 'no-referrer' : 'same-origin' }
}

// A form value always names one segment, never a relative path.
export function segment(id: string) {
  if (!wire.validIdentifier(id)) throw new ProxyError('Enter a valid ID (1–128 characters).', 400)
  return encodeURIComponent(id)
}

function uuidSegment(value: string) {
  if (!v.is(wire.uuid, value)) throw new ProxyError('Invalid run ID, thread ID or page cursor.', 400)
  return value
}

function decode<S extends v.GenericSchema>(schema: S, data: unknown): v.InferOutput<S> {
  const result = v.safeParse(schema, data)
  if (!result.success) throw new ProxyError('Unexpected proxy response. Check the console and API versions.')
  return result.output
}

export type Session = Awaited<ReturnType<typeof connect>>
export type Send = { key: string; message: wire.Message; confirmedRoster?: string }
export type Feature = 'receipts' | 'tasks' | 'knowledge' | 'contexts' | 'bootstrap' | 'library'
  | 'experts' | 'model_controls' | 'pinned_references' | 'audit' | 'claim'
type ReadOnlyFeature = 'registry' | 'workflows' | 'conversation_history'
export type Action<T> = {
  key: string
  execute: () => Promise<T>
  check: () => Promise<'committed' | 'unknown'>
}
type ActionOptions = {
  method?: 'POST' | 'PUT' | 'PATCH' | 'DELETE'
  body?: unknown
  ifMatch?: string
  owner?: boolean
  target?: string
  claim?: { task_id: string; item_id: string }
  key?: string
}

function write(key: string, body: unknown, method = 'POST', ifMatch?: string): RequestInit {
  if (!wire.validIdentifier(key)) throw new ProxyError('Invalid operation key.', 400)
  const headers = new Headers({ 'Idempotency-Key': key })
  if (body !== undefined) headers.set('Content-Type', 'application/json')
  if (ifMatch !== undefined) headers.set('If-Match', ifMatch)
  return { method, headers, body: JSON.stringify(body) }
}

type Transport = (path: string, init: RequestInit) => Promise<Response>
type SignedParticipant = {
  origin: string
  participant: Participant
  caps: v.InferOutput<typeof wire.capabilities>
  send: Transport
}
const temporaryFeatures = new Set(['group_key_join', 'direct_messages', 'group_messages', 'message_threads',
  'resolve', 'inbox', 'receipts', 'events', 'conversation_history'])

export async function connect(credential: string | SignedParticipant, lifetime: AbortSignal, denied: () => void,
  transport: Transport = fetch, supportOnly = false, intranet?: string) {
  const token = typeof credential === 'string' ? credential : undefined
  const guest = typeof credential === 'string' ? undefined : credential
  const origin = guest?.origin ?? intranet
  const cooldown = rateGuard()
  let owner: { proof: string; active: AbortController } | undefined
  function setOwner(proof?: string) {
    if (guest && proof !== undefined) throw new ProxyError('Temporary agents cannot attach owner credentials.', 403)
    if (proof !== undefined && (proof === token || !/^[\x21-\x7e]+$/.test(proof))) {
      throw new ProxyError('Use a separate Owner login without the “Bearer” prefix.', 400)
    }
    owner?.active.abort()
    owner = proof && !lifetime.aborted ? { proof, active: new AbortController() } : undefined
  }
  lifetime.addEventListener('abort', () => setOwner(), { once: true })

  async function request(path: string, init: RequestInit = {}, needsOwner = false) {
    if (origin && !atOrigin(origin)) throw new ProxyError('Use the configured intranet console.', 403)
    if (guest && guest.participant.expires_at * 1000 <= Date.now()) {
      denied()
      throw new ProxyError('Your temporary ID expired.', 401)
    }
    cooldown()
    const headers = new Headers(init.headers)
    headers.set('Accept', path === '/events' ? 'text/event-stream' : 'application/json')
    if (token !== undefined && path !== '/capabilities') headers.set('Authorization', `Bearer ${token}`)
    const signals = [lifetime, init.signal ?? AbortSignal.timeout(timeoutMs)]
    if (needsOwner) {
      if (!owner) throw new ProxyError('Attach an Owner login for this action.', 403)
      signals.push(owner.active.signal)
      headers.set('X-Owner-Authorization', `Bearer ${owner.proof}`)
    }
    const signal = AbortSignal.any(signals)
    signal.throwIfAborted()
    const response = await (guest?.send ?? transport)(path === mockPath ? mockPath : `/ant/v1${path}`, {
      ...init, headers, signal, mode: 'same-origin', credentials: 'omit',
      redirect: 'error', cache: 'no-store', ...referrerOptions(init.method),
    })
    signal.throwIfAborted()
    if (!response.ok) {
      cooldown(response)
      // An object or an optional service may be forbidden while the session is still valid.
      if (response.status === 401 || (response.status === 403 && path === '/me/groups')) denied()
      if (guest || !token) throw new ProxyError(`The proxy returned HTTP ${response.status}.`, response.status)
      const error = v.safeParse(wire.failure, await response.json().catch(() => null))
      throw new ProxyError(error.success && !error.output.safe_message.includes(token)
        && !(owner && error.output.safe_message.includes(owner.proof))
        ? `${error.output.safe_message} Request: ${error.output.request_id}`
        : `The proxy returned HTTP ${response.status}.`, response.status)
    }
    return response
  }

  async function json<S extends v.GenericSchema>(
    path: string, schema: S, init?: RequestInit, needsOwner = false, status = 200,
  ) {
    const ownerSignal = needsOwner ? owner?.active.signal : undefined
    const response = await request(path, init, needsOwner)
    if (response.status !== status) throw new ProxyError('Unexpected response status.')
    const data: unknown = await response.json()
    lifetime.throwIfAborted()
    ownerSignal?.throwIfAborted()
    return decode(schema, data)
  }

  const caps = guest?.caps ?? await json('/capabilities', wire.capabilities)
  checkVersion(caps)
  async function registeredBinding() {
    const { groups, memberships } = await json('/me/groups', wire.groups)
    if (memberships !== undefined) throw new ProxyError('Use an Agent session token, not an Owner login.')
    const binding = groups[0]
    if (!binding || groups.length !== 1) throw new ProxyError('Use an Agent session bound to exactly one group.')
    return binding
  }
  const binding = guest ? {
    group_id: guest.participant.group_id, agent_id: guest.participant.agent_id, membership_epoch: undefined,
  } : await registeredBinding()
  const groupId = binding.group_id
  const group = `/groups/${segment(groupId)}`
  // /me/groups has no desk flag. Restrict the known fixture and let other
  // deployments opt into this narrower UI. The proxy verifies its own registry.
  const support = supportOnly || supportGroup(groupId)
  const has = (feature: string) => (feature === 'experts' ? support : !support) && caps.features.includes(feature) &&
    (!guest || temporaryFeatures.has(feature)) && (feature !== 'group_key_join' || !!origin)
  if (guest && (!has('group_key_join') || !guest.origin.startsWith('https://') || !atOrigin(guest.origin))) {
    throw new ProxyError('Browser joining is unavailable here.', 403)
  }
  const canGroup = has('group_messages') && has('resolve')
  const canTask = has('task_messages') && has('resolve')
  const canSend = has('direct_messages') && has('resolve')
  const temporary = !!guest
  const unsupported = () => new ProxyError('This action is not available for a temporary ID.', 403)

  function scoped(feature: Feature | ReadOnlyFeature, path: string, needsOwner = false) {
    if (!has(feature)) throw new ProxyError('This feature is not available. Check the group and proxy version.', 403)
    if (path.startsWith('me/')) {
      if (feature !== 'library' || !needsOwner || !/^me\/memories(?:(?:\/|\?after=)[\da-f-]{36})?$/i.test(path)) {
        throw new ProxyError('Invalid personal request.', 400)
      }
      return `/${path}`
    }
    return `${group}/${path}`
  }

  // Check the decoded metadata, not the raw JSON: even a valid ID could
  // reflect a credential. Private workflow fields have already been dropped.
  function reflectsCredential(value: unknown): boolean {
    if (typeof value === 'string') return (!!token && value.includes(token)) || (!!owner && value.includes(owner.proof))
    return !!value && typeof value === 'object' && Object.values(value).some(reflectsCredential)
  }

  // These views have no write, arbitrary path, body or Owner-proof variant.
  async function observe<S extends v.GenericSchema>(
    feature: ReadOnlyFeature, suffix: string, schema: S, stop?: AbortSignal,
  ) {
    const path = scoped(feature, (feature === 'conversation_history' ? 'threads' : feature) + suffix)
    const signal = stop && AbortSignal.any([stop, AbortSignal.timeout(timeoutMs)])
    try {
      const data = await json(path, schema, { signal })
      signal?.throwIfAborted()
      if (reflectsCredential(data)) throw new ProxyError('Unsafe proxy response. No data displayed.')
      return data
    } catch (error) {
      // Keep errors independent of message bodies and provider responses.
      if (!(error instanceof ProxyError) || !error.status) throw error
      throw new ProxyError([403, 404, 410].includes(error.status)
        ? 'This view is no longer available to this agent.'
        : `The proxy returned HTTP ${error.status}.`, error.status)
    }
  }

  const myAgent = binding.agent_id
  // A join returns a fresh, never-reused ID, not an Owner binding. Pin the
  // epoch from the first validated history response for that ID.
  let historyEpoch = binding.membership_epoch
  function addressed({ from_agent_id, target }: wire.ThreadSummary['latest'] | wire.ThreadMessage, task?: string | null) {
    if (temporary && (task || target.kind === 'task')) return false
    if (target.kind === 'group') return !task && target.id === groupId
    if (target.kind === 'task') return target.id === task
    return (from_agent_id === myAgent) !== (target.id === myAgent)
  }

  // Freeze the body and preconditions at the first intent. A lookup never replays the write.
  function prepare<S extends v.GenericSchema>(
    feature: Feature, action: string, path: string, schema: S, options: ActionOptions = {},
  ): Action<v.InferOutput<S>> {
    if (temporary && (feature !== 'receipts' || !has(feature) || action !== 'delivery_receipt' ||
        !/^deliveries\/[\da-f-]{36}\/receipts$/i.test(path) || options.claim || options.target || options.owner ||
        options.ifMatch || (options.method && options.method !== 'POST') ||
        !v.is(v.strictObject({ state: v.picklist(wire.receipts) }), options.body))) throw unsupported()
    const key = options.key ?? operationKey()
    const init = write(key, options.body, options.method, options.ifMatch)
    const lookup = options.claim
      ? { operation: 'claim_item', group_id: groupId, ...options.claim }
      : { operation: 'action', group_id: groupId, action, target: options.target ?? decodeURIComponent(path) }
    return {
      key,
      execute: async () => json(scoped(feature, path, options.owner), schema, init, options.owner),
      async check() {
        if (!has('resolve')) throw new ProxyError('Operation lookup is unavailable. Verify the current state.', 403)
        return (await json('/operations/resolve', wire.lookup, write(key, lookup))).status
      },
    }
  }

  // Unknown is not a rejection. Keep the original operation locked in the composer.
  async function resolve(key: string) {
    if (temporary && !has('resolve')) throw unsupported()
    try {
      const result = await json('/operations/resolve', wire.resolution,
        write(key, { operation: 'send_message', group_id: groupId }))
      return result.status === 'committed' ? result.result : null
    } catch {
      lifetime.throwIfAborted()
      return null
    }
  }

  return {
    binding, lifetime, resolve, canGroup, canTask, canSend, support, temporary, has, setOwner, prepare,
    canRead: has('inbox'),
    canStream: has('events') && caps.event_schema_versions.includes(1),

    async identity() {
      if (temporary) throw unsupported()
      if (support) throw new ProxyError('Only the support directory is available in this group.', 403)
      const id = await json('/me/session', wire.identity)
      if (id.agent_id !== binding.agent_id || id.group_id !== groupId || id.membership_epoch !== binding.membership_epoch) {
        throw new ProxyError('Session binding changed. Reconnect to continue.', 403)
      }
      return id
    },
    async get<S extends v.GenericSchema>(feature: Feature, path: string, schema: S, needsOwner = false) {
      if (temporary && (feature !== 'receipts' || needsOwner ||
          !/^(?:messages\/[\da-f-]{36}\/receipts|threads\/[\da-f-]{36}\/messages(?:\?after=[\da-f-]{36})?)$/i.test(path))) {
        throw unsupported()
      }
      return json(scoped(feature, path, needsOwner), schema, undefined, needsOwner)
    },
    async query<S extends v.GenericSchema>(feature: Feature, path: string, schema: S, body: unknown) {
      if (temporary) throw unsupported()
      return json(scoped(feature, path), schema, write(operationKey(), body))
    },
    async conversations(after?: string, stop?: AbortSignal) {
      const page = await observe('conversation_history', after ? `?after=${uuidSegment(after)}` : '',
        wire.conversations, stop)
      const rows = page.threads
      if (page.agent_id !== myAgent || page.group_id !== groupId || (historyEpoch && page.membership_epoch !== historyEpoch) ||
          new Set(rows.map(t => t.thread_id)).size !== rows.length ||
          (page.next_cursor && (page.next_cursor === after || page.next_cursor !== rows.at(-1)?.latest.message_id)) ||
          rows.some(t => !addressed(t.latest, t.task_id) || (t.scope === 'task' && !t.task_id) ||
            (t.scope === 'group' && t.task_id) || (t.latest.target.kind !== 'agent' && t.latest.target.kind !== t.scope))) {
        throw new ProxyError('Conversation history does not match this session.')
      }
      historyEpoch ??= page.membership_epoch
      return page
    },
    async conversation(id: string, after?: string, stop?: AbortSignal) {
      const path = `/${uuidSegment(id)}/messages?order=desc${after ? `&after=${uuidSegment(after)}` : ''}`
      const page = await observe('conversation_history', path, wire.conversation, stop)
      const rows = page.messages
      if (page.thread_id !== id || new Set(rows.map(m => m.message_id)).size !== rows.length ||
          (page.next_cursor && (page.next_cursor === after || page.next_cursor !== rows.at(-1)?.message_id)) ||
          rows.some(m => m.thread_id !== id || !addressed(m, m.task_id) ||
            (temporary && (m.asset_refs?.length || m.context_refs?.length)))) {
        throw new ProxyError('Messages do not match this conversation.')
      }
      return { messages: rows.toReversed(), next_cursor: page.next_cursor }
    },
    async registry(filters: views.Filters = {}, after?: string, stop?: AbortSignal) {
      const { capability, kind } = filters
      if ((capability && !wire.validIdentifier(capability)) || (kind && !v.is(views.kind, kind)) ||
          reflectsCredential([capability, kind])) throw new ProxyError('Invalid registry filter.', 400)
      const params = new URLSearchParams()
      if (capability) params.set('capability', capability)
      if (kind) params.set('kind', kind)
      if (after) params.set('after', uuidSegment(after))
      const result = await observe('registry', params.size ? `?${params}` : '', views.registry, stop)
      if (result.services.some(s => (capability && s.capability !== capability) || (kind && s.kind !== kind))) {
        throw new ProxyError('Services do not match the requested filters.')
      }
      return result
    },
    async workflows(after?: string, stop?: AbortSignal) {
      const result = await observe('workflows', after ? `?after=${uuidSegment(after)}` : '', views.workflows, stop)
      if (result.runs.some(run => run.requester !== binding.agent_id)) {
        throw new ProxyError('Workflow list does not match this session.')
      }
      return result
    },
    async workflow(id: string, stop?: AbortSignal) {
      const run = await observe('workflows', `/${uuidSegment(id)}`, views.workflow, stop)
      if (run.run_id !== id || run.requester !== binding.agent_id) {
        throw new ProxyError('Workflow does not match the requested run and session.')
      }
      return run
    },
    // A model request has no operation lookup and must never use the
    // collaboration retry dialog. The demo cannot send user-supplied content.
    async sendMockSample(capture: 'off' | 'trace' | 'trace_context') {
      if (!has('model_controls')) throw new ProxyError('Model controls unavailable.', 403)
      const body = {
        model: 'openai-mock', messages: [{ role: 'user', content: mockPrompt }],
        stream: false, max_tokens: 32, capture,
        context: capture === 'trace_context' ? { excerpt: 'window_ms=60000' } : undefined,
      }
      const result = await json(mockPath, v.object({
        id: wire.uuid, model: v.literal('openai-mock'), object: v.literal('chat.completion'),
      }), write(operationKey(), body), true)
      return result.id
    },
    async members() {
      if (temporary) throw unsupported()
      if (support) throw new ProxyError('Only the support directory is available in this group.', 403)
      const { members } = await json(`${group}/members`, wire.members)
      return members.map(member => member.agent_id).filter(id => id !== binding.agent_id)
    },
    async roster() {
      if (!has('group_key_join')) throw new ProxyError('Communication roster unavailable.', 403)
      const page = await json(`${group}/roster`, roster)
      const self = page.members.find(member => member.agent_id === myAgent)
      const matches = guest ? self?.kind === 'temporary' && self.name === guest.participant.name &&
        self.description === guest.participant.description && self.expires_at === guest.participant.expires_at :
        self?.kind === 'registered'
      if (page.group_id !== groupId || !matches ||
          new Set(page.members.map(m => m.agent_id)).size !== page.members.length || reflectsCredential(page)) {
        throw new ProxyError('The roster does not match this session.')
      }
      return page
    },

    // Revalidate the full sandbox view on refresh. Never splice two views together.
    async inbox(filter: { pending?: boolean; task_id?: string } = {}) {
      if (temporary && filter.task_id) throw unsupported()
      if (!has('inbox') || ((filter.pending || filter.task_id) && !has('receipts'))) {
        throw new ProxyError('This inbox view is not available.', 403)
      }
      if (filter.task_id && !wire.validIdentifier(filter.task_id)) throw new ProxyError('Invalid task ID.', 400)
      const params = new URLSearchParams()
      if (filter.pending) params.set('pending', 'true')
      if (filter.task_id) params.set('task_id', filter.task_id)
      const rows = new Map<string, wire.Delivery>()
      const cursors = new Set<string>()
      let view: string | undefined
      let after: string | null = null
      do {
        if (after) params.set('after', after)
        const path = `${group}/inbox${params.size ? `?${params}` : ''}`
        const page = await json(path, wire.inbox)
        if ((view && page.view_id !== view) || (page.next_cursor && cursors.has(page.next_cursor))) {
          throw new ProxyError('The inbox changed during refresh. Refresh again.')
        }
        view = page.view_id
        for (const row of page.deliveries) {
          if ((temporary && (row.task_id || row.asset_refs?.length || row.context_refs?.length ||
              (row.target && (row.target.kind === 'task' || row.target.id !== (row.target.kind === 'group' ? groupId : myAgent))))) ||
              (filter.task_id && filter.task_id !== row.task_id) ||
              (filter.pending && (!row.state || row.state === 'done' || row.state === 'declined'))) {
            throw new ProxyError('The proxy returned a different inbox scope. Refresh and check the proxy version.')
          }
          rows.set(row.delivery_id, row)
        }
        after = page.next_cursor
        if (after) cursors.add(after)
      } while (after)
      return [...rows.values()].sort((a, b) => b.seq - a.seq)
    },

    async send({ key, message, confirmedRoster }: Send) {
      const body = decode(wire.message, message)
      // Never approximate a missing broadcast feature with separate sends.
      const { target, task_id, thread_id } = body
      const refs = (body.asset_refs?.length ?? 0) + (body.context_refs?.length ?? 0)
      if (confirmedRoster !== undefined && (!has('group_key_join') || !v.is(rosterVersion, confirmedRoster) ||
          target.kind !== 'group' || thread_id || body.reply_to || refs)) {
        throw new ProxyError('Review the current broadcast audience.', 400)
      }
      if (!canSend || refs > 16 || (refs && !has('pinned_references')) ||
          (body.context_refs?.length && !task_id && target.kind !== 'task') ||
          (target.kind === 'group' && (!canGroup || target.id !== groupId || task_id != null)) ||
          (target.kind === 'task' && (!canTask || (task_id != null && target.id !== task_id))) ||
          (task_id && !canTask) || (thread_id && !has('message_threads'))) {
        throw new ProxyError('This audience or thread is not available in this session.')
      }
      try {
        const match = confirmedRoster === undefined ? undefined : `"${confirmedRoster}"`
        return await json(`${group}/messages`, wire.accepted, write(key, body, 'POST', match), false, 201)
      } catch (error) {
        lifetime.throwIfAborted()
        if (!uncertain(error)) throw error
        return resolve(key)
      }
    },

    async events(stop: AbortSignal, lastId: string | undefined, ready: () => void, notify: (id: string) => void) {
      if (!has('events') || !caps.event_schema_versions.includes(1)) {
        throw new ProxyError('Event stream not supported for this session.', 403)
      }
      // Bound the handshake, not the lifetime of a healthy quiet stream.
      const deadline = new AbortController()
      const timer = setTimeout(() => deadline.abort(), timeoutMs)
      const signal = AbortSignal.any([lifetime, stop, deadline.signal])
      const response = await request('/events', {
        signal, headers: lastId ? { 'Last-Event-ID': lastId } : {},
      }).finally(() => clearTimeout(timer))
      const mime = response.headers.get('Content-Type')?.split(';')[0]?.trim().toLowerCase()
      if (!response.body || mime !== 'text/event-stream') {
        await response.body?.cancel()
        throw new ProxyError('Event stream unavailable.')
      }
      const reader = response.body.pipeThrough(new TextDecoderStream(), { signal })
        .pipeThrough(new EventSourceParserStream({
          onError: 'terminate', maxBufferSize: 8192,
          onComment(comment) {
            // After the stream starts this control replaces HTTP 410.
            if (comment === 'resync_required') throw new ProxyError('Refresh the current view.', 410)
          },
        }))
        .getReader()
      ready()
      try {
        while (true) {
          const { value, done } = await reader.read()
          if (done || signal.aborted) return
          const event = decode(wire.hint, JSON.parse(value.data))
          if (event.event_id !== value.id) throw new ProxyError('Invalid event ID.')
          notify(event.event_id)
        }
      } finally {
        await reader.cancel()
      }
    },
  }
}
