import * as v from 'valibot'
import { ProxyError, segment, type Session } from './api.ts'
import { assetRef, count, identifier, positive, uuid, type AssetRef } from './protocol.ts'

const digest = v.pipe(v.string(), v.regex(/^[a-f0-9]{64}$/))
const metadata = {
  asset_id: identifier, kind: v.picklist(['method', 'counterexample', 'skill', 'summary']), digest, locator: v.string(),
}
const fields = { ...assetRef.entries, ...metadata }
const asset = v.object({ ...fields, body: v.string() })
const results = v.object({ hits: v.array(v.object({ ...fields, snippet: v.string() })), degraded: v.boolean() })
export const sources = v.object({ sources: v.array(v.object({
  source_id: identifier, mode: v.picklist(['summary', 'snapshot']), binding_id: uuid,
  version: v.nullable(identifier), available: v.boolean(),
  follow_changes: v.optional(v.boolean()), pending_preview: v.optional(uuid),
})) })
export const preview = v.object({
  preview_id: uuid, state: v.picklist(['queued', 'leased', 'ready', 'approved', 'stale']),
  manifest_digest: v.nullable(digest), source_revision: v.nullable(identifier), policy_rev: positive,
  readers: v.pipe(v.array(identifier), v.minLength(1), v.maxLength(100), v.check(ids => new Set(ids).size === ids.length)),
  selected: v.pipe(v.array(v.strictObject({ ...metadata, size_bytes: positive })), v.maxLength(128)),
})
export const progress = v.object({
  run_id: uuid, version: identifier, last_failure: v.nullable(v.string()),
  state: v.picklist(['queued', 'uploading', 'staged', 'indexing', 'published', 'cancelled', 'failed', 'needs_review']),
  received: v.array(v.object({ batch_no: count, digest })), missing: v.array(count),
})

export type Search = { query: string; source_id?: string; task_id?: string }

export function search(session: Session, input: Search) {
  return session.query('knowledge', 'knowledge/search', results, input)
}

export function pin({ source_id, asset_id, version }: AssetRef): AssetRef {
  return { source_id, asset_id, version }
}

export function pinLabel(ref: AssetRef) {
  return `${ref.source_id}/${ref.asset_id}@${ref.version}`
}

export async function openAsset(session: Session, ref: AssetRef, task?: string) {
  const query = new URLSearchParams({ source_id: ref.source_id })
  if (task) query.set('task_id', task)
  const path = `assets/${segment(ref.asset_id)}/versions/${segment(ref.version)}?${query}`
  const result = await session.get('knowledge', path, asset)
  if (pinLabel(result) !== pinLabel(ref)) throw new ProxyError('Returned evidence did not match this version.')
  return result
}
