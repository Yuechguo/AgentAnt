import * as v from 'valibot'

export const uuid = v.pipe(v.string(), v.uuid())
// Keep old scoped view IDs readable alongside the current UUIDv8 digest format.
export const viewId = v.pipe(v.string(), v.regex(/^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i))
export const positive = v.pipe(v.number(), v.safeInteger(), v.minValue(1))
export const count = v.pipe(v.number(), v.safeInteger(), v.minValue(0))
export const identifier = v.pipe(v.string(), v.regex(/^(?!\.{1,2}$)[A-Za-z0-9._:-]{1,128}$/))
export const validIdentifier = (value: string) => v.is(identifier, value)

export const capabilities = v.object({
  api_version: v.literal('1'),
  min_client_version: v.pipe(v.string(), v.regex(/^\d+\.\d+\.\d+$/)),
  event_schema_versions: v.array(positive),
  features: v.array(v.string()),
})
export const groups = v.strictObject({
  // Only Owner responses include this field. Do not strip it and mistake
  // an Owner with exactly one binding for an Agent session.
  memberships: v.optional(v.unknown()),
  groups: v.array(v.strictObject({
    group_id: identifier,
    agent_id: identifier,
    membership_epoch: positive,
  })),
})
export const members = v.object({ members: v.array(v.object({ agent_id: identifier })) })
export const identity = v.object({
  workspace_id: identifier, group_id: identifier, owner_id: identifier, agent_id: identifier,
  session_id: uuid, view_id: viewId, membership_epoch: positive, policy_rev: count, device_id: identifier,
})
export const assetRef = v.strictObject({ source_id: identifier, asset_id: identifier, version: identifier })
export const contextRef = v.strictObject({ id: identifier, version: positive })
export const references = {
  asset_refs: v.optional(v.array(assetRef)),
  context_refs: v.optional(v.array(contextRef)),
}
export const receipts = ['received', 'read', 'done', 'declined'] as const
// A visible delivery can never be a revoked or expired one.
export const state = v.picklist(['queued', ...receipts])

export const kinds = ['info', 'question', 'answer', 'ack', 'note'] as const
export const content = { type: v.picklist(kinds), body: v.pipe(v.string(), v.nonEmpty()), ...references }
export const target = v.strictObject({ kind: v.picklist(['agent', 'group', 'task']), id: identifier })
export const message = v.strictObject({
  ...content,
  target,
  reply_to: v.nullish(uuid),
  thread_id: v.nullish(uuid),
  task_id: v.nullish(identifier),
})
const ids = { message_id: uuid, thread_id: uuid }
export const accepted = v.object({ ...ids, status: v.literal('accepted') })
export const resolution = v.variant('status', [
  v.object({ status: v.literal('committed'), result: accepted }),
  v.object({ status: v.literal('unknown') }),
])
export const lookup = v.object({ status: v.picklist(['committed', 'unknown']) })
export const inbox = v.object({
  view_id: viewId,
  position: v.optional(count),
  offset_cursor: v.nullish(uuid),
  next_cursor: v.nullable(uuid),
  deliveries: v.array(v.object({
    ...ids, ...content,
    delivery_id: uuid,
    seq: positive,
    from_agent_id: identifier,
    state: v.optional(state),
    target: v.optional(target),
    task_id: v.optional(identifier),
    reply_to: v.nullable(uuid),
  })),
})
export const threadEntry = {
  ...ids, ...content, reply_to: v.nullable(uuid), target, from_agent_id: identifier,
  task_id: v.optional(identifier), state: v.optional(state),
}
const summary = v.strictObject({
  thread_id: uuid, scope: v.picklist(['agent', 'group', 'task']), task_id: v.nullable(identifier),
  message_count: positive,
  latest: v.strictObject({
    message_id: uuid, from_agent_id: identifier, target, created_at: count,
    preview: v.pipe(v.string(), v.nonEmpty(), v.check(text => Array.from(text).length <= 160)),
  }),
})
export const conversations = v.strictObject({
  group_id: identifier, agent_id: identifier, membership_epoch: positive, next_cursor: v.nullable(uuid),
  threads: v.pipe(v.array(summary), v.maxLength(50)),
})
export const conversation = v.object({
  thread_id: uuid, next_cursor: v.nullable(uuid),
  messages: v.pipe(v.array(v.object({ ...threadEntry, created_at: count })), v.maxLength(50)),
})
export const hint = v.strictObject({
  event_id: uuid,
  type: v.picklist(['inbox.updated', 'item.claimed']),
  schema_version: v.literal(1),
  position: positive,
})
export const failure = v.object({
  code: v.string(),
  request_id: uuid,
  retryable: v.boolean(),
  safe_message: v.string(),
})

export type Message = v.InferOutput<typeof message>
export type Receipt = v.InferOutput<typeof accepted>
export type Delivery = v.InferOutput<typeof inbox>['deliveries'][number]
export type ThreadSummary = v.InferOutput<typeof summary>
export type ThreadMessage = v.InferOutput<typeof conversation>['messages'][number]
export type AssetRef = v.InferOutput<typeof assetRef>
export type ContextRef = v.InferOutput<typeof contextRef>
export type ReceiptState = typeof receipts[number]
