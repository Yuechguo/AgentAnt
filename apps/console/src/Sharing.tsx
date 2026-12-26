import { useState } from 'react'
import * as v from 'valibot'
import { CardBody } from './CardView'
import { granted, grants, requests, sharedFields, type Card, type ShareRequest } from './contexts'
import { dateLabel, Fields, IdField, ReadState, useDesk, useRead } from './controls'
import { Choices } from './Plans'
import { uuid } from './protocol'

const requested = v.object({ status: v.literal('requested'), request_id: uuid })
const cancelled = v.object({ status: v.literal('cancelled'), request_id: uuid })
const ended = v.object({ status: v.literal('revoked'), grant_id: uuid })

function Lifetime() {
  return <label>Lifetime (seconds, up to 7 days)
    <input type="number" name="ttl" required min="1" max="604800" defaultValue="3600" />
  </label>
}

export function Sharing({ cards, changed }: { cards: Card[]; changed: () => void }) {
  const { session, task, commit } = useDesk()
  const me = session.binding.agent_id
  const own = cards.filter(card => !card.partial && card.author_agent_id === me)
  const [sentAfter, setSentAfter] = useState('')
  const [grantedAfter, setGrantedAfter] = useState('')
  function query(after: string) {
    return new URLSearchParams({ task_id: task, ...after && { after } })
  }
  const pending = useRead(() => session.get('contexts', `context-requests?${query(sentAfter)}`, requests), sentAfter)
  const active = useRead(() => session.get('contexts', `grants?${query(grantedAfter)}`, grants), grantedAfter)
  function reload() {
    setSentAfter('')
    setGrantedAfter('')
    pending.refresh()
    active.refresh()
    changed()
  }
  return <div className="split">
    <div>
      <h3 className="subpanel">Active readers</h3>
      <ReadState read={active} />
      {active.data?.grants.length === 0 && <p>No active grants for this task.</p>}
      {active.data?.grants.map(grant => <article className="tile" key={grant.grant_id}>
        <strong>{grant.author_agent_id} → {grant.reader_agent_id}</strong>
        <small>{grant.context_id}@{grant.version} · {grant.mode}</small>
        <p>{grant.fields.join(', ') || 'All fields of this snapshot'}</p>
        <small>Expires {dateLabel(grant.expires_at)}</small>
        <div className="actions"><button className="danger" onClick={() =>
          commit('Revoke grant', session.prepare('contexts', 'revoke_context_grant', `grants/${grant.grant_id}`,
            ended, { method: 'DELETE' }), reload,
          `Stop ${grant.reader_agent_id}'s ${grant.mode} access under this grant to ${grant.context_id}. Other grants are independent.`)}>
          Revoke grant
        </button></div>
      </article>)}
      {active.data?.next_cursor && <button className="link" onClick={() => setGrantedAfter(active.data!.next_cursor!)}>More readers</button>}
      {!!own.length && <details className="subpanel">
        <summary>Share an existing snapshot</summary>
        <GrantForm cards={own} reload={reload} />
      </details>}
      <RequestForm reload={reload} />
    </div>
    <div>
      <div className="row subpanel"><h3>Pending requests</h3><button className="link" onClick={reload}>Refresh access</button></div>
      <ReadState read={pending} />
      {pending.data?.requests.length === 0 && <p>No pending requests.</p>}
      {pending.data?.requests.map(request => <article className="tile" key={request.request_id}>
        <strong>{request.reader_agent_id} requested {request.mode} from {request.author_agent_id}</strong>
        <p>{request.context_id ?? 'A selected card'} · {request.fields.join(', ') || 'full snapshot'}</p>
        <small>Expires {dateLabel(request.expires_at)}</small>
        {request.author_agent_id === me && <GrantForm cards={own.filter(c =>
          !request.context_id || c.context_id === request.context_id)} request={request} reload={reload} />}
        <button className="link" onClick={() => commit('Close request', session.prepare('contexts',
          'cancel_context_request', `context-requests/${request.request_id}`, cancelled, { method: 'DELETE' }),
        reload, 'Close this request without granting access.')}>
          {request.author_agent_id === me ? 'Decline request' : 'Cancel request'}
        </button>
      </article>)}
      {pending.data?.next_cursor && <button className="link" onClick={() => setSentAfter(pending.data!.next_cursor!)}>More requests</button>}
    </div>
  </div>
}

function RequestForm({ reload }: { reload: () => void }) {
  const { task, session, commit } = useDesk()
  const [mode, setMode] = useState('snapshot')
  const [fields, setFields] = useState<string[]>([])
  return <details className="subpanel">
    <summary>Request a snapshot or follow</summary>
    <Fields onSave={f => {
      const body = { author_agent_id: f.author, task_id: task, context_id: f.card || undefined, mode, fields,
        ttl_seconds: Number(f.ttl) }
      commit('Request context', session.prepare('contexts', 'request_context', 'context-requests', requested, { body }),
        () => { setFields([]); reload() })
    }}>
      <IdField label="Author Agent ID" name="author" />
      <label>Mode<select value={mode} onChange={e => setMode(e.target.value)}>
        <option value="snapshot">Snapshot</option><option value="follow">Follow selected fields</option>
      </select></label>
      <IdField label={mode === 'follow' ? 'Card ID' : 'Card ID (optional)'} name="card" optional={mode !== 'follow'} />
      <Choices label={mode === 'follow' ? 'Select at least one field' : 'Fields (empty means full snapshot)'}
        options={Object.keys(sharedFields)} values={fields} change={setFields} />
      <Lifetime />
      <button className="solid" disabled={mode === 'follow' && !fields.length}>Send request</button>
    </Fields>
  </details>
}

function GrantForm({ cards, request, reload }: { cards: Card[]; request?: ShareRequest; reload: () => void }) {
  const { session, task, commit } = useDesk()
  if (!cards.length) return <p>No matching author-owned snapshot on this page.</p>
  return <Fields onSave={f => {
    const selected = cards.find(card => card.context_id === f.card)
    if (!selected) return
    const fields = request?.fields ?? []
    const body = { context_id: selected.context_id, version: selected.version,
      reader_agent_id: request?.reader_agent_id ?? f.reader, request_id: request?.request_id,
      mode: request?.mode ?? 'snapshot', fields, ttl_seconds: Number(f.ttl) }
    const projection = fields.length ? Object.fromEntries(fields.map(field => [field, selected[field]])) : selected
    if (fields.includes('facts') && !fields.includes('refs')) {
      projection.facts = selected.facts?.map(({ text }) => ({ text }))
    }
    commit('Grant read access', session.prepare('contexts', 'grant_context', 'grants', granted, { body }), reload,
      <>
        <p>{body.reader_agent_id} · {body.mode} · {body.context_id}@{body.version} · up to {body.ttl_seconds} seconds</p>
        {body.mode === 'follow' && <p className="audience-note">Includes future changes to {fields.join(', ')}.</p>}
        <CardBody data={projection} task={task} />
      </>)
  }}>
    {!request && <IdField label="Reader Agent ID" name="reader" />}
    <label>{request ? 'My snapshot' : 'Snapshot to share'}<select name="card" required>
      <option value="">Choose a revision</option>
      {cards.map(card => <option key={card.context_id} value={card.context_id}>{card.context_id}@{card.version} · {card.goal}</option>)}
    </select></label>
    <Lifetime />
    <button className="solid">{request ? 'Review reader access' : 'Preview direct grant'}</button>
  </Fields>
}
