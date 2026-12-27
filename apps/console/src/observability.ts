import * as v from 'valibot'
import { assetRef, count, identifier, positive, uuid } from './protocol.ts'

const percent = v.pipe(count, v.maxValue(100))
const cursor = v.nullish(uuid)
export const serviceKinds = ['knowledge', 'skill', 'dataset', 'tool', 'model', 'compute', 'expertise'] as const
export const kind = v.picklist(serviceKinds)
const service = v.strictObject({
  service_id: uuid, agent_id: identifier, role: v.nullish(identifier), capability: identifier, kind, version: identifier,
  mode: v.picklist(['interactive', 'autonomous', 'delegated']),
  online: v.boolean(), accepting: v.boolean(), load: percent, can_read: v.boolean(), can_invoke: v.boolean(),
})
export const registry = v.strictObject({ services: v.pipe(v.array(service), v.maxLength(50)), next_cursor: cursor })
export type Filters = { capability?: string; kind?: string }

const stepCount = v.pipe(positive, v.maxValue(64))
const fields = {
  run_id: uuid, name: identifier, requester: identifier, trigger_id: v.nullish(uuid), allow_partial: v.boolean(),
  status: v.picklist(['running', 'paused', 'ready', 'awaiting_approval', 'published', 'cancelled', 'failed']),
  revision: positive, created_at: count, deadline: count, total: stepCount, completed: count, required: stepCount,
}
function countsMatch(run: { total: number; completed: number; required: number }) {
  return run.completed <= run.total && run.required <= run.total
}
const summary = v.pipe(v.strictObject(fields), v.check(run => countsMatch(run)))
export const workflows = v.strictObject({ runs: v.pipe(v.array(summary), v.maxLength(50)), next_cursor: cursor })

// Check the complete wire shape, but never put input, output, free-form
// reasons, draft text or recipient lists in the console's view state.
const payload = v.pipe(v.unknown(), v.check(value => !Array.isArray(value)),
  v.record(identifier, v.union([v.string(), v.number(), v.boolean()])), v.minEntries(1), v.maxEntries(16))
const uint32 = v.pipe(count, v.maxValue(4_294_967_295))
const step = v.pipe(v.strictObject({
  run_id: uuid, service_id: uuid, requester: v.optional(identifier), deadline: v.optional(count),
  message_id: v.optional(uuid), result_id: v.nullish(uuid), lease_epoch: v.optional(count), lease_until: v.nullish(count),
  request_id: uuid, step_id: identifier, agent_id: identifier, capability: identifier, version: identifier,
  status: v.picklist(['pending', 'accepted', 'progress', 'result', 'declined', 'timeout', 'cancelled', 'uncertain', 'failed']),
  attempts: count, progress: percent, updated_at: count, asset_refs: v.pipe(v.array(assetRef), v.maxLength(32)),
  usage: v.nullable(v.strictObject({ tokens: uint32, cost_micros: count, duration_ms: uint32 })),
  input: payload, output: v.nullable(payload), reason: v.nullable(v.string()),
}), v.transform(({ input: _input, output: _output, reason: _reason, ...metadata }) => metadata))
const draft = v.pipe(v.strictObject({
  body: v.pipe(v.string(), v.nonEmpty()), digest: v.pipe(v.string(), v.regex(/^[a-f0-9]{64}$/)), revision: positive,
  recipients: v.pipe(v.array(identifier), v.minLength(1), v.maxLength(64)),
}), v.transform(({ digest, revision, recipients }) => ({ digest, revision, recipientCount: recipients.length })))
const event = v.strictObject({ type: identifier, step_id: v.nullable(identifier), at: count, revision: positive })
export const workflow = v.pipe(v.strictObject({
  ...fields, steps: v.pipe(v.array(step), v.maxLength(64)), events: v.pipe(v.array(event), v.maxLength(100)),
  draft: v.nullable(draft),
}), v.check(run => countsMatch(run) && run.total === run.steps.length &&
  new Set(run.steps.map(s => s.step_id)).size === run.total &&
  run.steps.every(s => s.run_id === run.run_id && (!s.requester || s.requester === run.requester) &&
    (s.deadline === undefined || s.deadline === run.deadline))))

export type Service = v.InferOutput<typeof service>
export type Run = v.InferOutput<typeof summary>
export type Workflow = v.InferOutput<typeof workflow>
export type Step = v.InferOutput<typeof step>
