import * as v from 'valibot'
import { ProxyError, segment, type Session } from './api.ts'
import { assetRef, identifier, positive, uuid, type ContextRef } from './protocol.ts'

export const sharedFields = {
  goal: 'Goal', plan_rev: 'Plan', progress: 'Progress', next: 'Next step',
  constraints: 'Constraints', decisions: 'Decisions', facts: 'Facts', hypotheses: 'Hypotheses',
  negative_results: 'Negative results', open_questions: 'Open questions', refs: 'Evidence',
}
const fields = v.array(v.picklist(Object.keys(sharedFields) as (keyof typeof sharedFields)[]))
const lines = v.array(v.string())
const content = v.partial(v.object({
  goal: v.string(), plan_rev: v.nullable(identifier), progress: v.nullable(v.string()), next: v.nullable(v.string()),
  constraints: lines, decisions: lines, hypotheses: lines, negative_results: lines, open_questions: lines,
  facts: v.array(v.object({ text: v.string(), ref: v.nullish(identifier) })), refs: v.array(assetRef),
}))
const mode = v.picklist(['snapshot', 'follow'])
const revision = { context_id: identifier, version: positive }
export const card = v.object({
  ...revision, ...content.entries, parent_version: v.nullable(positive), group_id: identifier, task_id: identifier,
  author_agent_id: identifier, mode, grant_id: v.nullable(uuid), partial: v.boolean(), updated_at: v.string(),
  expires_at: v.string(), allow_forward: v.literal(false), changed_fields: v.optional(fields),
})
export type Card = v.InferOutput<typeof card>
export type CardContent = v.InferOutput<typeof content>
export const cards = v.object({ contexts: v.array(card), next_cursor: v.nullable(identifier) })
export const published = v.object({ status: v.literal('published'), ...revision, grant_ids: v.array(uuid) })
export const revoked = v.object({ status: v.literal('revoked'), ...revision })
export const granted = v.object({ status: v.literal('granted'), grant_id: uuid, ...revision })
export const delta = v.object({
  ...revision, group_id: identifier, task_id: identifier, mode: v.literal('follow'), partial: v.literal(true),
  grant_id: uuid, allow_forward: v.literal(false), reset: v.boolean(), changes: content,
})
const parties = { author_agent_id: identifier, reader_agent_id: identifier, mode, fields, expires_at: v.string() }
const request = v.object({ ...parties, request_id: uuid, context_id: v.nullable(identifier) })
export type ShareRequest = v.InferOutput<typeof request>
export const requests = v.object({ requests: v.array(request), next_cursor: v.nullable(uuid) })
export const grants = v.object({
  grants: v.array(v.object({ ...parties, ...revision, request_id: v.nullable(uuid), grant_id: uuid })),
  next_cursor: v.nullable(uuid),
})

export async function listCards(session: Session, task: string, after?: string) {
  const query = new URLSearchParams({ task_id: task })
  if (after) query.set('after', after)
  const page = await session.get('contexts', `contexts?${query}`, cards)
  if (page.contexts.some(card => card.group_id !== session.binding.group_id || card.task_id !== task)) {
    throw new ProxyError('Cards do not match this task and group.')
  }
  return page
}

export async function openCard(session: Session, ref: ContextRef, task?: string) {
  const result = await session.get('contexts', `contexts/${segment(ref.id)}?version=${ref.version}`, card)
  if (result.context_id !== ref.id || result.version !== ref.version || result.group_id !== session.binding.group_id ||
      (task && task !== result.task_id)) throw new ProxyError('Returned card does not match this reference.')
  return result
}
