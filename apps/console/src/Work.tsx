import { useState } from 'react'
import { segment } from './api'
import { Fields, IdField, OwnerNote, useDesk } from './controls'
import { AssetPicker, EvidenceLink } from './Evidence'
import { pinLabel } from './knowledge'
import { Choices } from './Plans'
import { validIdentifier, type AssetRef } from './protocol'
import { itemReceipt, type Handoff, type Item, type Plan, type Result, type Task } from './tasks'

type Props = { data: Task; refresh: () => void }
type ItemProps = { item: Item; path: string; refresh: () => void }
const version = ({ item_version, assignment_epoch }: Item) => ({ item_version, assignment_epoch })
const observation = (f: Record<string, string>) => ({
  original_version: f.original, finding: f.finding, conditions: f.conditions,
})

export function Work({ data, refresh }: Props) {
  const { session } = useDesk()
  const me = session.binding.agent_id
  const agreed = data.plans?.filter(plan => plan.status === 'agreed' &&
    (me === data.lead_id || plan.responsible.includes(me) || plan.deputies.includes(me))) ?? []
  const [chosen, setChosen] = useState('')
  const plan = agreed.find(p => p.topic_id === chosen)
  return <>
    <p>Invitations do not assign work. Only the current claimant can submit a result.</p>
    {data.items?.map(item => <WorkItem key={item.item_id} item={item} data={data} refresh={refresh} />)}
    {!data.items?.length && <p>No work items yet.</p>}
    {!agreed.length ? <p>Only the lead, deputies and responsible Agents may invite work on an agreed plan.</p> : <details className="subpanel">
      <summary>Invite participants to a new item</summary>
      <label>Agreed plan<select value={chosen} onChange={e => setChosen(e.target.value)}>
        <option value="">Select topic and revision</option>
        {agreed.map(p => <option key={p.topic_id} value={p.topic_id}>{p.topic_id} · {p.plan_rev}</option>)}
      </select></label>
      {plan && <Invite key={chosen} data={data} refresh={refresh} plan={plan} />}
    </details>}
  </>
}

function Invite({ data, refresh, plan }: Props & { plan: Plan }) {
  const { session, commit } = useDesk()
  const [candidates, setCandidates] = useState<string[]>([])
  const [dependencies, setDependencies] = useState<string[]>([])
  return <Fields onSave={f => {
    const body = { item_id: f.item, topic_id: plan.topic_id, plan_rev: plan.plan_rev,
      brief: f.brief, candidates, depends_on: dependencies }
    commit('Create work invitation', session.prepare('tasks', 'create_item', `tasks/${segment(data.task_id)}/items`,
      itemReceipt, { body }), refresh, `${f.item} · ${plan.plan_rev}\n${f.brief}\nInvite only: ${candidates.join(', ')}`)
  }}>
    <IdField label="Item ID" name="item" />
    <label>Brief<textarea name="brief" className="compact" required maxLength={1024} /></label>
    <Choices label="Invite to claim" values={candidates} change={setCandidates} options={plan.responsible} />
    {!!data.items?.length && <Choices label="Depends on" options={data.items.filter(i => i.plans_ready).map(i => i.item_id)}
      values={dependencies} change={setDependencies} />}
    <button className="solid" disabled={!candidates.length || dependencies.length > 16}>Invite to work</button>
  </Fields>
}

function WorkItem({ data, refresh, item }: Props & { item: Item }) {
  const { session, commit, owner } = useDesk()
  const me = session.binding.agent_id
  const mine = item.assignee_id === me
  const plan = data.plans?.find(p => p.topic_id === item.topic_id)
  const lead = data.lead_id === me || plan?.deputies.includes(me)
  const path = `tasks/${segment(data.task_id)}/items/${segment(item.item_id)}`
  const ready = item.plans_ready && item.dependencies_met
  const results = data.results?.filter(r => r.item_id === item.item_id) ?? []
  const checks = data.handoffs?.filter(h => h.item_id === item.item_id) ?? []
  const eligible = item.eligible.includes(me)
  const review = item.reviewers.includes(me)
  return <article className="tile">
    <div className="row"><h3>{item.item_id} · {item.assignee_id ?? 'Unassigned'}</h3><span className="kind">{item.state}</span></div>
    <small>{item.topic_id}/{item.plan_rev} · v{item.item_version} · assignment {item.assignment_epoch}</small>
    <p className="body">{item.brief}</p>
    <small>Invited: {item.eligible.join(', ')} · Reviewers: {item.reviewers.join(', ')}</small>
    {!!item.depends_on.length && <small>Depends on {item.depends_on.join(', ')}</small>}
    {!ready && <p className="audience-note">{!item.plans_ready ? 'Plan confirmation pending.' : 'Waiting for dependencies.'}</p>}
    {item.pause_reason && <p>Paused: {item.pause_reason}</p>}
    {item.state === 'available' && eligible && session.has('claim') && <div className="actions">
      <button className="solid" disabled={!ready} onClick={() => commit('Claim work',
        session.prepare('claim', 'claim_item', `${path}/claim`, itemReceipt, {
          body: { item_version: item.item_version, plan_rev: item.plan_rev },
          claim: { task_id: data.task_id, item_id: item.item_id },
        }), refresh, `Claim ${item.item_id} at ${item.plan_rev} for ${me}? No task will run automatically.`)}>Claim item</button>
    </div>}
    {item.state === 'claimed' && mine && <>
      <div className="actions"><button className="secondary" onClick={() => commit('Release item',
        session.prepare('tasks', 'release_item', `${path}/release`, itemReceipt, { body: version(item) }),
        refresh, `Return ${item.item_id} to the available pool. Another participant must claim it.`)}>Release item</button></div>
      {ready && <ResultForm item={item} path={`tasks/${segment(data.task_id)}/results`} refresh={refresh} />}
    </>}
    {results.map(result => <div className="subpanel" key={result.result_id}>
      <h4>Result · {result.agent_id} · {result.original_version}</h4>
      <code>{result.result_id}</code>
      <p className="body">{result.finding}</p><p>Conditions: {result.conditions}</p>
      {result.evidence.map(ref => <EvidenceLink key={pinLabel(ref)} asset={ref} task={data.task_id} />)}
      {result.review ? <p>{result.review.accept ? 'Accepted' : 'Rejected'} by {result.review.agent_id} · {result.review.verification}:
        {' '}{result.review.reason}</p> : result.result_id === item.result_id && item.state === 'submitted' &&
        review && item.plans_ready && ![result.agent_id, result.executor_id].includes(me) &&
        <Review item={item} result={result} path={`tasks/${segment(data.task_id)}/results/${result.result_id}/reviews`} refresh={refresh} />}
    </div>)}
    {(mine || lead) && ['available', 'claimed', 'submitted'].includes(item.state) && <details className="subpanel">
      <summary>Pause for exceptional handoff</summary><OwnerNote />
      <Fields disabled={!owner} onSave={f => commit('Pause item', session.prepare('tasks', 'suspend_item',
        `${path}/suspend`, itemReceipt, { body: { ...version(item), reason: f.reason }, owner: true }), refresh,
        `${item.item_id} · ${f.reason}\nThis invalidates the current assignment.`)}>
        <label>Pause reason<input type="text" required maxLength={1024} name="reason" /></label>
        <button className="danger">Pause item</button>
      </Fields>
    </details>}
    {checks.map(check => <div className="subpanel" key={check.handoff_id}>
      <h4>Reconciliation · {check.agent_id} · {check.outcome}</h4>
      <code>{check.handoff_id}</code>
      <p>{check.reason} · {check.checked_work}</p>
      <small>External operations: {check.external_ids.join(', ') || 'none reported'}</small>
      {check.evidence.map(ref => <EvidenceLink key={pinLabel(ref)} asset={ref} task={data.task_id} />)}
      {check.decision && <p>Reviewed by {check.reviewer}: {check.decision}</p>}
      {check.handoff_id === item.handoff_id && item.state === 'reassignment_pending' &&
        (check.outcome === 'unknown' ? <p className="audience-note">Result unknown. Do not repeat external work. A new check is required.</p> :
          review && ![check.previous_agent, check.agent_id].includes(me) &&
          <ForceRelease item={item} path={path} refresh={refresh} check={check} />)}
    </div>)}
    {lead && ['suspended', 'reassignment_pending'].includes(item.state) &&
      <Reassign item={item} path={path} refresh={refresh} />}
  </article>
}

function Observation() {
  return <>
    <IdField label="Original version" name="original" />
    <label>Finding<textarea name="finding" className="compact" required maxLength={4096} /></label>
    <label>Conditions<input type="text" name="conditions" maxLength={1024} required /></label>
  </>
}

function ResultForm({ item, path, refresh }: ItemProps) {
  const { task, session, commit } = useDesk()
  const [evidence, setEvidence] = useState<AssetRef[]>([])
  return <details className="subpanel">
    <summary>Submit result for independent review</summary>
    <Fields onSave={f => {
      const body = { ...version(item), item_id: item.item_id, plan_rev: item.plan_rev, result: observation(f), evidence }
      commit('Submit result', session.prepare('tasks', 'submit_result', path, itemReceipt, { body }), refresh,
        `${item.item_id} · ${item.plan_rev}\n${f.finding}\n${evidence.map(pinLabel).join(', ')}`)
    }}>
      <Observation />
      <small>Include at least one version all participants may read.</small>
      <AssetPicker task={task} assets={evidence} change={setEvidence} />
      <button className="solid" disabled={!evidence.length || evidence.length > 16}>Submit result</button>
    </Fields>
  </details>
}

function Review({ item, result, path, refresh }: ItemProps & { result: Result }) {
  const { session, commit, owner } = useDesk()
  const [decision, setDecision] = useState('')
  return <details className="subpanel">
    <summary>Independent result review</summary><OwnerNote />
    <Fields disabled={!owner} onSave={f => {
      const body = { ...version(item), accept: decision === 'yes', reason: f.reason,
        verification: f.verification, skip_reason: f.skip || undefined }
      commit(body.accept ? 'Accept result' : 'Reject result',
        session.prepare('tasks', 'review_result', path, itemReceipt, { body, owner: true }), refresh,
        `${result.result_id} · ${body.verification}\n${body.reason}`)
    }}>
      <label>Decision<select value={decision} required onChange={event => setDecision(event.target.value)}>
        <option value="">Choose</option><option value="no">Reject</option>
        <option value="yes" disabled={!item.dependencies_met}>Accept</option>
      </select></label>
      <label>Verification<select name="verification" key={decision} required>
        <option value="">What did you check?</option>
        {decision === 'no' && <option value="referenced">Reference only</option>}
        <option value="inspected">Inspected</option><option value="reproduced">Reproduced</option>
      </select></label>
      <label>Review reason<input type="text" name="reason" required maxLength={2048} /></label>
      {decision === 'yes' && <label>Why skip creating a knowledge draft?<input type="text" name="skip" required maxLength={512} /></label>}
      <button className="solid">Record review</button>
    </Fields>
  </details>
}

function Reassign({ item, path, refresh }: ItemProps) {
  const { task, session, commit, owner } = useDesk()
  const [outcome, setOutcome] = useState('')
  const [ids, setIds] = useState('')
  const [evidence, setEvidence] = useState<AssetRef[]>([])
  const external = ids.split(/[,\s]+/).filter(Boolean)
  const invalid = !external.every(validIdentifier) || external.length > 16 || new Set(external).size !== external.length
  const observed = outcome === 'completed' && !item.result_id
  return <details className="subpanel">
    <summary>Document an exceptional handoff</summary><OwnerNote />
    <Fields disabled={!owner} onSave={f => {
      const body = { ...version(item), reason: f.reason, checked_work: f.checked, external_ids: external,
        evidence, outcome, observed_result: observed ? observation(f) : undefined }
      commit('Request handoff', session.prepare('tasks', 'reassign_item', `${path}/reassignment`, itemReceipt,
        { body, owner: true }), refresh, `${item.item_id} · ${outcome}\n${f.checked}\nThis requires independent review.`)
    }}>
      <label>Reason<input type="text" name="reason" maxLength={1024} required /></label>
      <label>Work checked<textarea name="checked" className="compact" maxLength={2048} required /></label>
      <label>External operation IDs (comma-separated)
        <input type="text" value={ids} aria-invalid={invalid} onChange={e => setIds(e.target.value)} />
      </label>
      {invalid && <small>Enter up to 16 distinct IDs.</small>}
      <label>External outcome<select required value={outcome} onChange={e => setOutcome(e.target.value)}>
        <option value="">Choose after checking</option>
        <option value="unknown">Unknown · hold work</option>
        {!item.result_id && <option value="safe_to_resume">Verified safe to resume</option>}
        <option value="completed">Completed · send to result review</option>
      </select></label>
      {observed && <><Observation /><small>Include at least one authorized version.</small></>}
      <AssetPicker task={task} assets={evidence} change={setEvidence} />
      <button className="solid" disabled={invalid || evidence.length > 16 || (observed && !evidence.length)}>Request handoff</button>
    </Fields>
  </details>
}

function ForceRelease({ item, check, path, refresh }: ItemProps & { check: Handoff }) {
  const { session, commit, owner } = useDesk()
  const title = check.outcome === 'completed' ? 'Send to result review' : 'Approve release for a new claim'
  return <>
    <OwnerNote />
    <Fields disabled={!owner} onSave={f => commit(title, session.prepare('tasks', 'force_release', `${path}/force-release`,
      itemReceipt, { owner: true, body: { ...version(item), handoff_id: check.handoff_id, reason: f.reason } }),
    refresh, `${item.item_id} · ${check.handoff_id}\n${f.reason}\nNo one will be assigned automatically.`)}>
      <label>Independent check<input type="text" required maxLength={2048} name="reason" /></label>
      <button className="solid" disabled={!item.plans_ready}>{title}</button>
    </Fields>
  </>
}
