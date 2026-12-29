import * as v from 'valibot'
import { count, identifier, positive } from './protocol.ts'

// The server also excludes support desks registered under other names.
export const supportGroup = (id: string) => id.toLowerCase() === 'fde-support'

// Limits on the wire count Unicode characters, not UTF-16 code units.
function text(max: number, required = true) {
  return v.pipe(v.string(), v.check(value => (!required || !!value.trim()) &&
    !/\p{Cc}/u.test(value) && Array.from(value).length <= max))
}

const name = text(64)
const summary = text(240, false)
const ttl_seconds = v.pipe(positive, v.minValue(3600), v.maxValue(604800))
const state = v.picklist(['open', 'paused', 'full'])
export const groupKey = v.pipe(v.string(), v.regex(/^[\x21-\x7e]{1,256}$/))
const contacts = v.pipe(v.array(v.variant('kind', [
  v.strictObject({ kind: v.literal('person'), channel: text(80), alias: text(80) }),
  v.strictObject({ kind: v.literal('agent'), group_id: identifier, agent_id: identifier }),
])), v.maxLength(4))

export const groupCard = v.pipe(v.strictObject({
  group_id: identifier, mode: v.picklist(['public', 'private']), name, summary, contacts, ttl_seconds, state,
  group_key: v.optional(groupKey),
}), v.check(group => (group.mode === 'public' && group.state === 'open') === (group.group_key !== undefined)))
export const directory = v.strictObject({ groups: v.array(groupCard), next_cursor: v.nullable(identifier) })
export type GroupCard = v.InferOutput<typeof groupCard>
export type Contact = GroupCard['contacts'][number]

export const profile = v.strictObject({ name: text(48), description: text(200) })
export type Profile = v.InferOutput<typeof profile>
const temporary = {
  agent_id: v.pipe(v.string(), v.regex(/^ga_[a-f0-9]{32}$/)), kind: v.literal('temporary'),
  ...profile.entries, expires_at: positive,
}
export const participant = v.strictObject({ ...temporary, group_id: identifier, joined_at: positive })
export type Participant = v.InferOutput<typeof participant>
export const rosterVersion = v.pipe(v.string(), v.regex(/^[a-f0-9]{64}$/))
export const roster = v.strictObject({
  group_id: identifier, roster_version: rosterVersion,
  members: v.array(v.variant('kind', [
    v.strictObject({ agent_id: identifier, kind: v.literal('registered') }),
    v.strictObject(temporary),
  ])),
})
export type Roster = v.InferOutput<typeof roster>

const settings = {
  mode: v.picklist(['managed', 'public', 'private']), name, summary, contacts, ttl_seconds,
  capacity: v.pipe(positive, v.maxValue(100)), paused: v.boolean(),
}
export const policyInput = v.pipe(v.strictObject(settings),
  v.check(policy => policy.mode !== 'private' || policy.contacts.length > 0))
export type PolicyInput = v.InferOutput<typeof policyInput>
const policy = {
  ...settings, group_id: identifier, version: count, state, generation: count,
  participants: v.array(v.strictObject(temporary)),
}
// A managed group's initial display name is its (potentially longer) ID.
export const accessPolicy = v.strictObject({ ...policy, name: v.union([name, identifier]) })
export const policyResult = v.strictObject({ ...policy, group_key: v.optional(groupKey) })
export type AccessPolicy = v.InferOutput<typeof accessPolicy>
