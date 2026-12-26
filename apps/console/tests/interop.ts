// Node 24: JSON in, one metadata-only JSON response out. No Vite server or browser.
import * as v from 'valibot'
import { connect, ProxyError, uncertain, type Session } from '../src/api.ts'
import { openCard } from '../src/contexts.ts'
import { openAsset, pin, search } from '../src/knowledge.ts'
import { assetRef, contextRef, identifier, message, receipts, references, uuid } from '../src/protocol.ts'
import { acknowledge, messageReceipts, readThread } from '../src/receipts.ts'
import { bootstrap, myTasks } from '../src/tasks.ts'

const task_id = v.optional(identifier)
const input = v.variant('operation', [
  v.strictObject({ operation: v.literal('inbox'), pending: v.optional(v.boolean()), task_id }),
  v.strictObject({ operation: v.literal('send'), key: identifier, message }),
  v.strictObject({ operation: v.literal('reply'), key: identifier, message_id: uuid, body: v.string(), ...references }),
  v.strictObject({ operation: v.literal('receipt'), key: identifier, delivery_id: uuid, state: v.picklist(receipts) }),
  v.strictObject({ operation: v.literal('receipts'), message_id: uuid }),
  v.strictObject({ operation: v.literal('thread'), thread_id: uuid, after: v.optional(uuid) }),
  v.strictObject({ operation: v.literal('search'), query: v.string(), source_id: v.optional(identifier), task_id }),
  v.strictObject({ operation: v.literal('open'), asset: assetRef, task_id }),
  v.strictObject({ operation: v.literal('card'), card: contextRef, task_id }),
  v.strictObject({ operation: v.literal('tasks'), after: v.optional(identifier) }),
  v.strictObject({ operation: v.literal('resume'), task_id: identifier }),
])

async function dispatch(session: Session, request: v.InferOutput<typeof input>) {
  switch (request.operation) {
    case 'inbox': {
      const rows = await session.inbox({ pending: request.pending, task_id: request.task_id })
      return { deliveries: rows.map(({ body: _, ...entry }) => entry) }
    }
    case 'send':
      return await session.send(request) ?? { status: 'unknown' }
    case 'reply': {
      const parent = (await session.inbox()).find(row => row.message_id === request.message_id)
      if (!parent) throw new ProxyError('No authorized parent.', 404)
      return await session.send({ key: request.key, message: {
        target: { kind: 'agent', id: parent.from_agent_id }, reply_to: parent.message_id,
        task_id: parent.task_id, type: 'answer', body: request.body,
        asset_refs: request.asset_refs, context_refs: request.context_refs,
      } }) ?? { status: 'unknown' }
    }
    case 'receipt': {
      const action = acknowledge(session, request.delivery_id, request.state, request.key)
      try {
        return await action.execute()
      } catch (error) {
        if (!uncertain(error)) throw error
        return { status: await action.check().catch(() => 'unknown') }
      }
    }
    case 'receipts': return messageReceipts(session, request.message_id)
    case 'thread': {
      const page = await readThread(session, request.thread_id, request.after)
      return { ...page, messages: page.messages.map(({ body: _, ...entry }) => entry) }
    }
    case 'search': {
      const { operation: _, ...terms } = request
      const { degraded, hits } = await search(session, terms)
      return { degraded, hits: hits.map(hit => ({ ...pin(hit), kind: hit.kind, digest: hit.digest })) }
    }
    case 'open': {
      const asset = await openAsset(session, request.asset, request.task_id)
      return { ...pin(asset), digest: asset.digest, kind: asset.kind }
    }
    case 'card': {
      const card = await openCard(session, request.card, request.task_id)
      return { id: card.context_id, version: card.version, partial: card.partial, task_id: card.task_id }
    }
    case 'tasks': return myTasks(session, request.after)
    case 'resume': {
      const snapshot = await bootstrap(session, request.task_id)
      const { task, skills, cards, ...counts } = snapshot
      return { ...counts, role: task.role, status: task.status, my_items: task.my_items,
        plans: task.plans?.map(({ topic_id, plan_rev, digest }) => ({ topic_id, plan_rev, digest })),
        skills: skills.map(pin), cards: cards.map(({ id, version }) => ({ id, version })) }
    }
  }
}

export async function interop(data: unknown, origin: string, token: string) {
  const parsed = v.safeParse(input, data)
  if (!parsed.success || !/^http:\/\/127\.0\.0\.1:[1-9]\d{0,4}$/.test(origin) ||
      !/^[\x21-\x7e]+$/.test(token)) throw new ProxyError('Invalid lab input.', 400)
  const lifetime = new AbortController()
  try {
    const session = await connect(token, lifetime.signal, () => lifetime.abort(), (path, init) => {
      const url = new URL(path, origin)
      if (url.origin !== origin || !url.pathname.startsWith('/ant/v1/')) throw new ProxyError('Invalid URL.', 400)
      return fetch(url, init)
    })
    return await dispatch(session, parsed.output)
  } finally {
    lifetime.abort()
  }
}

if (import.meta.main) {
  try {
    const token = process.env.ANTCOLONY_LAB_TOKEN ?? ''
    let data = ''
    process.stdin.setEncoding('utf8')
    for await (const chunk of process.stdin) {
      data += chunk
      if (data.length > 256 * 1024) throw new ProxyError('Input too long.', 400)
    }
    const result = await interop(JSON.parse(data), process.env.ANTCOLONY_LAB_ORIGIN ?? '', token)
    const output = JSON.stringify(result)
    if (output.includes(token)) throw new ProxyError('Unsafe output.')
    process.stdout.write(`${output}\n`)
    if ('status' in result && result.status === 'unknown') process.exitCode = 6
  } catch (error) {
    const status = error instanceof ProxyError ? error.status : error instanceof SyntaxError ? 400 : 0
    process.stderr.write(`${JSON.stringify({ error: 'interop_failed', status })}\n`)
    process.exitCode = status === 400 ? 2 : status === 401 || status === 403 ? 3 : status >= 400 && status < 500 ? 4 : 5
  }
}
