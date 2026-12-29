import * as v from 'valibot'
import { ProxyError, segment, type Session } from './api.ts'
import { count, identifier, receipts as transitions, state, threadEntry, uuid, type ReceiptState } from './protocol.ts'

const updated = v.object({ delivery_id: uuid, message_id: uuid, state: v.picklist(transitions) })
const receipts = v.object({
  message_id: uuid,
  receipts: v.array(v.object({
    delivery_id: uuid, agent_id: identifier, state,
    received_at: v.nullable(count), read_at: v.nullable(count), closed_at: v.nullable(count),
  })),
})
const thread = v.object({
  thread_id: uuid, next_cursor: v.nullable(uuid),
  messages: v.array(v.object(threadEntry)),
})

export function acknowledge(session: Session, id: string, state: ReceiptState, key?: string) {
  return session.prepare('receipts', 'delivery_receipt', `deliveries/${segment(id)}/receipts`,
    v.pipe(updated, v.check(receipt => receipt.delivery_id === id)), { body: { state }, key })
}

export async function messageReceipts(session: Session, id: string) {
  const page = await session.get('receipts', `messages/${segment(id)}/receipts`, receipts)
  if (page.message_id !== id) throw new ProxyError('Receipt does not match this message.')
  return page
}

export async function readThread(session: Session, id: string, after?: string) {
  const page = await session.get('receipts', `threads/${segment(id)}/messages${after ? `?after=${segment(after)}` : ''}`, thread)
  const { agent_id, group_id } = session.binding
  if (page.thread_id !== id || page.messages.some(message => message.thread_id !== id ||
      (session.temporary && (message.asset_refs?.length || message.context_refs?.length || message.task_id ||
        message.target.kind === 'task' || (message.target.kind === 'group' ? message.target.id !== group_id :
          (message.from_agent_id === agent_id) === (message.target.id === agent_id)))))) {
    throw new ProxyError('Messages do not match this thread.')
  }
  return page
}
