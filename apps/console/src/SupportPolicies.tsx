import { useState } from 'react'
import * as v from 'valibot'
import { dateLabel, Fields, IdField, OwnerNote, ReadState, useDesk, useRead } from './controls'
import { Choices } from './Plans'
import { identifier, positive, uuid, validIdentifier } from './protocol'

const policy = v.object({
  policy_id: uuid, expert_id: identifier, service: v.string(), scope: v.string(), dataset: v.literal('triage-fde'),
  requesters: v.array(identifier), quota: positive, expires_at: positive,
  exposure_id: v.nullable(uuid), exposure_expires_at: v.nullable(positive),
})
type Policy = v.InferOutput<typeof policy>
const approvals = v.object({ policies: v.array(policy) })
const approved = v.object({ status: v.literal('approved'), policy_id: uuid, expires_at: positive })
const opened = v.object({ status: v.literal('opened'), exposure_id: uuid, expires_at: positive })
const stopped = v.object({ status: v.literal('stopped'), exposure_id: uuid })
const revoked = v.object({ status: v.literal('revoked'), policy_id: uuid })

export function PlainText({ label, name, limit }: { label: string; name: string; limit: number }) {
  return <label>{label}<input required name={name} type="text" maxLength={limit} onChange={e => {
    const input = e.currentTarget
    const valid = input.value.trim() && !/[/\\@<>`\p{Cc}]/u.test(input.value) &&
      new TextEncoder().encode(input.value).length <= limit
    input.setCustomValidity(valid ? '' : `Enter plain text without links or paths, up to ${limit} UTF-8 bytes.`)
  }} /></label>
}

export function SupportPolicies({ changed }: { changed: () => void }) {
  const { owner, session, commit } = useDesk()
  const read = useRead(() => session.get('experts', 'experts/policies', approvals, true), owner && 'policies')
  function reload() {
    read.refresh()
    changed()
  }
  return <div className="subpanel">
    <div className="row">
      <h3>Service approvals</h3>
      {owner && <button className="link" onClick={read.refresh}>Reload approvals</button>}
    </div>
    <OwnerNote />
    <ReadState read={read} />
    {read.data?.policies.length === 0 && <p>No active approvals visible to this Owner.</p>}
    {read.data?.policies.map(row => <article key={row.policy_id} className="tile">
      <strong>{row.expert_id} · {row.service}</strong>
      <p>{row.scope} · {row.dataset}</p>
      <small>Approved until {dateLabel(row.expires_at)} · {row.quota} per requester</small>
      <small>Allowed requesters: {row.requesters.join(', ') || 'none'}</small>
      <p>{row.exposure_expires_at ? `Open until ${dateLabel(row.exposure_expires_at)}` : 'Closed'}</p>
      {row.expert_id === session.binding.agent_id ? row.exposure_id ?
        <button className="danger" onClick={() => commit('Stop expert service', session.prepare('experts',
          'stop_expert', `experts/exposure/${row.exposure_id}`, stopped, { method: 'DELETE', owner: true }), reload,
          `Close ${row.service} and remove access to all its current questions. Reopening does not restore them.`)}>
          Stop service
        </button> : <OpenService row={row} reload={reload} /> :
        <button className="danger" onClick={() => commit('Revoke expert approval', session.prepare('experts',
          'revoke_expert', `experts/policies/${row.policy_id}`, revoked, { method: 'DELETE', owner: true }), reload,
          `Revoke ${row.expert_id} · ${row.service} and all associated openings.`)}>Revoke approval</button>}
    </article>)}
    {read.data && <details className="subpanel">
      <summary>Support administrator · new approval</summary>
      <p>Only a registered administrator can approve a ceiling. The expert must open the service separately.</p>
      <Fields onSave={f => {
        const body = { expert_id: f.expert, service: f.service, scope: f.scope, dataset: 'triage-fde',
          requesters: f.ids!.trim().split(/[\s,]+/), quota: Number(f.quota), ttl_seconds: Number(f.ttl) }
        commit('Approve service limits', session.prepare('experts', 'approve_expert', 'experts/policies',
          approved, { owner: true, body }), reload, <>
          <p>{body.expert_id} · {body.service} · {body.scope} · triage-fde only.</p>
          <p>{body.requesters.join(', ')} · {body.quota} each for up to {body.ttl_seconds} seconds.</p>
        </>)
      }}>
        <IdField label="Expert Agent ID" name="expert" />
        <PlainText label="Service name" name="service" limit={128} />
        <PlainText label="Service scope" name="scope" limit={512} />
        <label>Requester IDs (comma separated)
          <input required name="ids" type="text" onChange={e => {
            const ids = e.currentTarget.value.trim().split(/[\s,]+/)
            e.currentTarget.setCustomValidity(ids.every(validIdentifier) && new Set(ids).size === ids.length &&
              ids.length <= 16 ? '' : 'Enter 1–16 distinct Agent IDs.')
          }} />
        </label>
        <Limits max={25} />
        <button className="solid">Review limits</button>
      </Fields>
    </details>}
  </div>
}

function Limits({ max }: { max: number }) {
  return <div className="split">
    <label>Quota per requester<input required name="quota" type="number" min="1" max={max} defaultValue="1" /></label>
    <label>Lifetime (seconds)<input required name="ttl" type="number" min="1" max="604800" defaultValue="1800" /></label>
  </div>
}

function OpenService({ row, reload }: { row: Policy; reload: () => void }) {
  const { session, commit } = useDesk()
  const [requesters, select] = useState<string[]>([])
  return <Fields onSave={f => {
    const body = { policy_id: row.policy_id, requesters, quota: Number(f.quota), ttl_seconds: Number(f.ttl) }
    commit('Open expert service', session.prepare('experts', 'open_expert', 'experts/exposure', opened,
      { owner: true, body }), reload,
      `Open ${row.service} for ${requesters.join(', ')} · ${body.quota} each for up to ${body.ttl_seconds} seconds. Prior usage still counts.`)
  }}>
    <Choices label="Open to" options={row.requesters} values={requesters} change={select} />
    <Limits max={row.quota} />
    <button className="solid" disabled={!requesters.length}>Review opening</button>
  </Fields>
}
