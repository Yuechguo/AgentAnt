import { Fragment, useState } from 'react'
import * as v from 'valibot'
import { segment } from './api'
import { Fields, IdField, OwnerNote, useDesk } from './controls'
import { AssetPicker, EvidenceLink } from './Evidence'
import { pinLabel } from './knowledge'
import { identifier, positive, uuid, type AssetRef } from './protocol'
import type { Plan, Task, Topic } from './tasks'

type Props = { data: Task; refresh: () => void }
const introduction = { scope: 'Responsibility', version: 'Version', baseline: 'Baseline', metric: 'Metric',
  limits: 'Limits', excludes: 'Out of scope' }
const criterion = { metric: 'Metric', baseline: 'Baseline', verify: 'Verification method', success: 'Success',
  failure: 'Failure', invalid: 'Invalid if' }
const criteria = Object.keys(criterion) as (keyof typeof criterion)[]
const appended = v.object({ topic_id: identifier, round_no: positive, converged: v.boolean(), packet_id: uuid })
const revision = { topic_id: identifier, plan_rev: identifier }
const proposed = v.object({ ...revision, digest: v.string(), status: v.literal('pending') })
const agreement = v.object({ ...revision, status: v.picklist(['pending', 'agreed']) })

export function Choices({ label, options, values, change }: {
  label: string; options: string[]; values: string[]; change: (ids: string[]) => void
}) {
  return <div role="group" aria-label={label}>
    <strong>{label}</strong>
    <div className="checklist">{options.map(id => <label className="check" key={id}>
      <input type="checkbox" checked={values.includes(id)} onChange={e =>
        change(e.target.checked ? [...values, id] : values.filter(value => value !== id))} />{id}
    </label>)}</div>
  </div>
}

export function Discussion({ data, refresh }: Props) {
  const { session, commit } = useDesk()
  const me = session.binding.agent_id
  const path = `tasks/${segment(data.task_id)}`
  const ready = data.handshakes?.some(hello => hello.agent_id === me)
  return <>
    <h3 className="subpanel">1 · Introduce your scope</h3>
    {data.handshakes?.map(profile => <details key={profile.agent_id} className="tile">
      <summary>{profile.agent_id} · {profile.scope}</summary>
      <dl>{(Object.keys(introduction) as (keyof typeof introduction)[]).map(field =>
        <Fragment key={field}><dt>{introduction[field]}</dt><dd>{profile[field]}</dd></Fragment>)}</dl>
    </details>)}
    {!ready && <Fields onSave={body => commit('Share scope',
      session.prepare('tasks', 'task_handshake', `${path}/handshakes`, v.object({ status: v.literal('introduced') }), { body }),
      refresh, `Publish your introduction to ${data.participants?.join(', ')}. It cannot be edited in place.`)}>
      <div className="split">{Object.entries(introduction).map(([key, title]) =>
        <label key={key}>{title}<input type="text" name={key} maxLength={512} required /></label>)}</div>
      <button className="solid">Share my scope</button>
    </Fields>}
    <h3 className="subpanel">2 · Acknowledge differences</h3>
    <p>Each Owner must acknowledge the other side. Acknowledgment is not a plan signature.</p>
    {data.acknowledgments?.map(entry => <p key={`${entry.agent_id}/${entry.peer}`}>
      {entry.agent_id} → {entry.peer} · {entry.difference}: {entry.constraints}
    </p>)}
    {ready && <Fields onSave={body => commit('Acknowledge differences', session.prepare('tasks', 'task_acknowledge',
      `${path}/handshake-acks`, v.object({ status: v.literal('acknowledged') }), { body }), refresh,
      `${body.peer} · ${body.difference}: ${body.constraints}`)}>
      <div className="split">
        <label>Peer<select name="peer" required><option value="">Choose an introduction</option>
          {data.handshakes?.filter(h => h.agent_id !== me).map(h => <option key={h.agent_id}>{h.agent_id}</option>)}
        </select></label>
        <label>Difference<select name="difference" required>
          <option value="">Choose a status</option><option value="pending">Pending</option>
          <option value="incomparable">Incomparable</option><option value="resolved">Resolved</option>
        </select></label>
      </div>
      <label>Constraints<input type="text" name="constraints" required maxLength={1024} /></label>
      <button className="secondary">Acknowledge peer</button>
    </Fields>}
    <h3 className="subpanel">3 · Discuss a topic</h3>
    <p>Close objections, then add two consecutive quiet rounds by different Owners.</p>
    {data.rounds?.map(round => <article key={`${round.topic_id}/${round.round_no}`} className="tile">
      <strong>{round.topic_id} · #{round.round_no} · {round.agent_id}</strong>{round.restart && ' · restarted'}
      <p className="body">{round.proposal}</p>
      {round.objection && <p>{round.objection.action} {round.objection.objection_id}: {round.objection.reason}</p>}
      {round.evidence.map(asset => <EvidenceLink key={pinLabel(asset)} asset={asset} task={data.task_id} />)}
    </article>)}
    {ready && <RoundForm data={data} refresh={refresh} />}
  </>
}

function RoundForm({ data, refresh }: Props) {
  const { session, commit } = useDesk()
  const [existing, setExisting] = useState('')
  const [action, setAction] = useState('')
  const [evidence, setEvidence] = useState<AssetRef[]>([])
  const current = data.topics?.find(topic => topic.topic_id === existing)
  const revisit = current && current.status !== 'draft'
  return <Fields onSave={f => {
    const body = { topic_id: existing || f.topic, expected_round: current?.round_no ?? 0, proposal: f.proposal,
      restart: action === 'restart', evidence, objection: action && action !== 'restart'
        ? { objection_id: f.objection, action, reason: f.reason } : undefined }
    commit('Add discussion round', session.prepare('tasks', 'task_round', `tasks/${segment(data.task_id)}/rounds`,
      appended, { body }), refresh, revisit && 'Reopen this topic, invalidate prior agreements and pause dependent work.')
  }}>
    <label>Topic<select value={existing} onChange={e => { setExisting(e.target.value); setAction('') }}>
      <option value="">New topic</option>
      {data.topics?.map(topic => <option key={topic.topic_id} value={topic.topic_id}>
        {topic.topic_id} · round {topic.round_no} · {topic.status}
      </option>)}
    </select></label>
    {!existing && <IdField name="topic" label="New topic ID" />}
    <label>Proposal<textarea name="proposal" className="compact" required maxLength={2048} /></label>
    <label>Round action<select value={action} required={!!revisit} onChange={e => setAction(e.target.value)}>
      <option value="">{revisit ? 'Choose how to reopen' : 'No objection'}</option>
      {revisit && <option value="restart">Restart discussion</option>}
      <option value="open">Open objection</option><option value="reopen">Reopen objection</option>
      {!revisit && <option value="resolve">Resolve my objection</option>}
    </select></label>
    {action && action !== 'restart' && <>
      <IdField name="objection" label="Objection ID" />
      <label>Reason<input type="text" name="reason" required maxLength={1024} /></label>
    </>}
    <details><summary>Attach evidence ({evidence.length})</summary>
      <AssetPicker task={data.task_id} assets={evidence} change={setEvidence} />
    </details>
    <button className="solid" disabled={evidence.length > 16}>Add round</button>
  </Fields>
}

function PlanDiff({ before, after }: { before: Plan; after: Plan }) {
  const fields = (plan: Plan) => ({ Text: plan.body, ...plan.criteria, Responsible: plan.responsible.join(', '),
    Reviewers: plan.reviewers.join(', '), Deputies: plan.deputies.join(', ') })
  const old: Record<string, string> = fields(before)
  const changes = Object.entries(fields(after)).filter(([field, value]) => old[field] !== value)
  return <details className="subpanel">
    <summary>Changes since {before.plan_rev} · {changes.length} fields</summary>
    {changes.map(([field, value]) => <div key={field}>
      <strong>{field}</strong><del>{old[field] || '—'}</del><ins>{value || '—'}</ins>
    </div>)}
  </details>
}

export function Plans({ data, refresh }: Props) {
  const { session, commit, owner } = useDesk()
  return <>
    {!data.topics?.length && <p>No topics. Introduce your scope and start a round in Discussion.</p>}
    {data.topics?.map(topic => {
      const live = data.plans?.find(plan => plan.topic_id === topic.topic_id)
      const previous = data.plan_history?.find(plan => plan.topic_id === topic.topic_id && plan.plan_rev === live?.previous_rev)
      const signable = live && topic.converged && topic.status === 'pending' && live.status === 'pending' &&
        [...live.responsible, ...live.reviewers, ...live.deputies].includes(session.binding.agent_id)
      return <article key={topic.topic_id} className="tile">
        <div className="row"><h3>{topic.topic_id} · {topic.plan_rev ?? 'No plan'}</h3>
          <span className="kind">{topic.status} · round {topic.round_no}</span>
        </div>
        {data.objections?.filter(o => o.topic_id === topic.topic_id && !o.resolved).map(o =>
          <p key={o.objection_id} className="audience-note">Open: {o.objection_id} · {o.raised_by}</p>)}
        {live && <>
          {live.provisioned && <p>Provisioned fixture. This is not proof of a human signature.</p>}
          <p className="body">{live.body}</p><code>{live.digest}</code>
          <dl>
            {criteria.map(key => <Fragment key={key}><dt>{criterion[key]}</dt><dd>{live.criteria[key]}</dd></Fragment>)}
            <dt>Responsible</dt><dd>{live.responsible.join(', ')}</dd>
            <dt>Reviewers</dt><dd>{live.reviewers.join(', ')}</dd>
            <dt>Deputies</dt><dd>{live.deputies.join(', ') || 'None'}</dd>
            <dt>Signed by</dt><dd>{live.agreed_by.join(', ') || 'No Owner signatures'}</dd>
          </dl>
          {previous && <PlanDiff before={previous} after={live} />}
          {signable && <>
            <OwnerNote />
            <div className="actions"><button className="solid" disabled={!owner} onClick={() => {
              const body = { topic_id: topic.topic_id, plan_rev: live.plan_rev, digest: live.digest, decision: 'AGREE' }
              commit('Sign this plan', session.prepare('tasks', 'agree_plan', `tasks/${segment(data.task_id)}/agreements`,
                agreement, { body, owner: true }), refresh, <>
                  <p>I personally agree to {topic.topic_id} · {live.plan_rev}. This is not a claim.</p>
                  <p className="body">{live.body}</p><code>{live.digest}</code>
                </>)
            }}>Agree as Owner</button></div>
          </>}
        </>}
        {topic.status === 'draft' ? topic.converged
          ? <PlanForm data={data} refresh={refresh} topic={topic} previous={live} />
          : <p>Not converged. Continue in Discussion.</p> :
          <p>Reopen in Discussion before proposing a revision.</p>}
      </article>
    })}
  </>
}

function PlanForm({ data, refresh, topic, previous }: Props & { topic: Topic; previous?: Plan }) {
  const { session, commit } = useDesk()
  const people = data.participants ?? []
  const [responsible, setResponsible] = useState(previous?.responsible.filter(id => people.includes(id)) ?? [])
  const [reviewers, setReviewers] = useState(previous?.reviewers.filter(id => people.includes(id)) ?? [])
  const [deputies, setDeputies] = useState(previous?.deputies.filter(id => people.includes(id)) ?? [])
  return <Fields onSave={f => {
    const body = { topic_id: topic.topic_id, plan_rev: f.revision, previous_rev: topic.plan_rev,
      expected_round: topic.round_no, body: f.body, criteria: Object.fromEntries(criteria.map(key => [key, f[key]])),
      responsible, reviewers, deputies }
    commit('Propose immutable plan', session.prepare('tasks', 'revise_plan', `tasks/${segment(data.task_id)}/plans`,
      proposed, { body }), refresh, `${topic.topic_id} · ${f.revision}\n${f.body}\nThis starts a new confirmation round.`)
  }}>
    <IdField label="New plan revision" name="revision" />
    <label>Plan text<textarea name="body" required maxLength={8192} defaultValue={previous?.body} /></label>
    <div className="split">{criteria.map(key => <label key={key}>{criterion[key]}
      <input type="text" name={key} required maxLength={512} defaultValue={previous?.criteria[key]} />
    </label>)}</div>
    <Choices label="Responsible" values={responsible} change={setResponsible} options={people} />
    <Choices label="Independent reviewers" values={reviewers} change={setReviewers} options={people} />
    <Choices label="Deputies (optional)" values={deputies} change={setDeputies} options={people} />
    <button className="solid" disabled={!responsible.length || !reviewers.length}>Propose revision</button>
  </Fields>
}
