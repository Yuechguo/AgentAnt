import * as v from 'valibot'
import { ProxyError, segment, type Session } from './api.ts'
import { card } from './contexts.ts'
import { assetRef, count, identifier as id, positive, uuid, viewId } from './protocol.ts'

const ids = v.array(id)
const text = v.string()
const taskRow = v.object({
  task_id: id, role: v.picklist(['participant', 'observer']), status: text, updated_at: count, my_items: v.optional(ids),
})
const listing = v.object({ tasks: v.array(taskRow), next_cursor: v.nullable(id) })
const phase = v.picklist(['draft', 'pending', 'agreed'])
const topic = v.object({ topic_id: id, round_no: count, converged: v.boolean(), status: phase, plan_rev: v.nullable(id) })
const plan = v.object({
  topic_id: id, plan_rev: id, previous_rev: v.nullable(id), body: text, digest: text, legacy_md5: v.nullable(text),
  criteria: v.object({ metric: text, baseline: text, verify: text, success: text, failure: text, invalid: text }),
  responsible: ids, reviewers: ids, deputies: ids, author: id, provisioned: v.boolean(), round_no: count,
})
const current = v.object({ ...plan.entries, status: phase, agreed_by: ids })
const itemState = v.picklist(['available', 'claimed', 'suspended', 'reassignment_pending', 'submitted', 'accepted'])
const itemFields = { item_id: id, item_version: positive, assignment_epoch: count }
const item = v.object({
  ...itemFields, brief: text, topic_id: id, plan_rev: id, state: itemState, assignee_id: v.nullable(id),
  eligible: ids, reviewers: ids, depends_on: ids, plans_ready: v.boolean(), dependencies_met: v.boolean(),
  pause_reason: v.nullable(text), result_id: v.nullable(uuid), handoff_id: v.nullable(uuid),
})
const evidence = v.array(assetRef)
const handoff = v.object({
  ...itemFields, handoff_id: uuid, agent_id: id, previous_agent: v.nullable(id), reason: text, checked_work: text,
  external_ids: ids, outcome: v.picklist(['unknown', 'completed', 'safe_to_resume']), evidence,
  reviewer: v.nullable(id), decision: v.nullable(text),
})
const result = v.object({
  ...itemFields, result_id: uuid, agent_id: id, executor_id: v.nullable(id), original_version: text, plan_rev: id,
  finding: text, conditions: text, evidence,
  review: v.nullable(v.object({
    agent_id: id, accept: v.boolean(), reason: text, verification: text, skip_reason: v.nullable(text), review_mode: text,
  })),
})
const handshake = v.object({
  agent_id: id, scope: text, version: text, baseline: text, metric: text, limits: text, excludes: text,
})
const acknowledgment = v.object({ agent_id: id, peer: id, difference: text, constraints: text })
const round = v.object({
  topic_id: id, round_no: positive, agent_id: id, proposal: text, evidence, restart: v.boolean(),
  objection: v.nullable(v.object({ objection_id: id, action: text, reason: text })),
})
const objection = v.object({ topic_id: id, objection_id: id, raised_by: id, resolved: v.boolean(), last_round: positive })
const task = v.object({
  ...taskRow.entries, lead_id: v.optional(id), participants: v.optional(ids), observers: v.optional(ids),
  topics: v.optional(v.array(topic)), plans: v.optional(v.array(current)), items: v.optional(v.array(item)),
  handshakes: v.optional(v.array(handshake)), acknowledgments: v.optional(v.array(acknowledgment)),
  rounds: v.optional(v.array(round)), objections: v.optional(v.array(objection)),
  plan_history: v.optional(v.array(plan)), handoffs: v.optional(v.array(handoff)), results: v.optional(v.array(result)),
  consultations: v.optional(ids),
})
export const skills = v.array(v.object({ ...assetRef.entries, digest: text, name: text, trigger: text }))
const snapshot = v.object({
  task_id: id, task, cards: v.array(v.object({ id, version: positive, card })), skills,
  unread: count, pending: count, view_id: viewId, event_cursor: v.nullable(uuid), policy_rev: positive,
  knowledge_available: v.boolean(),
})
export const itemReceipt = v.object({
  ...itemFields, status: itemState, result_id: v.optional(uuid), handoff_id: v.optional(uuid),
})
export type Task = v.InferOutput<typeof task>
export type Plan = v.InferOutput<typeof plan>
export type Topic = v.InferOutput<typeof topic>
export type Item = v.InferOutput<typeof item>
export type Result = v.InferOutput<typeof result>
export type Handoff = v.InferOutput<typeof handoff>

export function myTasks(session: Session, after?: string) {
  return session.get('tasks', `tasks?mine=true${after ? `&after=${segment(after)}` : ''}`, listing)
}

export async function taskDetails(session: Session, id: string) {
  const value = await session.get('tasks', `tasks/${segment(id)}`, task)
  if (value.task_id !== id) throw new ProxyError('The task changed. Reload the task list.')
  return value
}

export async function bootstrap(session: Session, id: string) {
  const value = await session.query('bootstrap', 'context/bootstrap', snapshot, { task_id: id })
  if (value.task_id !== id || value.task.task_id !== id || value.cards.some(c =>
    c.card.task_id !== id || c.card.group_id !== session.binding.group_id ||
    c.card.context_id !== c.id || c.card.version !== c.version)) throw new ProxyError('Inconsistent task snapshot.')
  return value
}
