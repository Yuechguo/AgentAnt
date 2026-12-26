import { useState } from 'react'
import * as v from 'valibot'
import { Agents } from './Agents'
import { ProxyError } from './api'
import { Fields, ReadState, useDesk, useRead } from './controls'
import { AssetPicker, EvidenceLink } from './Evidence'
import { pinLabel } from './knowledge'
import { assetRef, identifier, uuid, type AssetRef } from './protocol'

const revision = { asset_id: uuid, version: v.pipe(v.string(), v.regex(/^[1-9][0-9]{0,18}$/)) }
const hash = v.pipe(v.string(), v.regex(/^[0-9a-f]{64}$/))
const kind = v.picklist(['method', 'summary', 'counterexample', 'skill'])
const status = v.picklist(['draft', 'submitted', 'approved', 'rejected'])
const entry = v.object({ ...revision, kind, status })
const reviews = v.object({ reviews: v.array(entry), next_cursor: v.nullable(uuid) })
const drafted = v.object({ ...revision, status: v.literal('draft') })
const decided = v.object({ ...revision, status: v.picklist(['submitted', 'approved', 'rejected', 'withdrawn']) })
const packet = v.object({ ...revision, status, digest: hash, review_digest: hash, candidate: v.strictObject({
  kind, name: v.string(), body: v.string(), verification: v.string(), counterexample: v.string(),
  trigger: v.string(), dependencies: v.array(assetRef), audience: v.array(identifier), reviewer: identifier,
  resources: v.array(v.object({ path: v.string(), body: v.string() })), allow_bind: v.boolean(), allow_install: v.boolean(),
}) })
type Entry = v.InferOutput<typeof entry>
const label = (row: Pick<Entry, 'asset_id' | 'version'>) => `${row.asset_id}@${row.version}`

export function Reviews() {
  const { session } = useDesk()
  const [cursor, setCursor] = useState('')
  const [selected, setSelected] = useState<Entry | 'new'>()
  const [receipt, setReceipt] = useState('')
  const list = useRead(() => session.get('library', `reviews${cursor ? `?after=${cursor}` : ''}`, reviews, true), cursor)
  function reload(after = '') {
    setCursor(after)
    setSelected(undefined)
    list.refresh()
  }
  return <div className="columns sidebar">
    <section className="panel">
      <div className="row"><h2>Drafts & review</h2><button className="link" onClick={() => reload()}>Reload list</button></div>
      <p>Your own revisions and items awaiting your independent review.</p>
      <ReadState read={list} />
      {list.data?.reviews.length === 0 && <p>No review packets.</p>}
      {list.data?.reviews.map(row => <button key={label(row)} className={`choice ${selected === row ? 'selected' : ''}`}
        aria-label={`${row.kind} ${row.status} · ${label(row)}`} aria-pressed={selected === row} onClick={() => setSelected(row)}>
        <span className="row">{row.kind}<span className="kind">{row.status}</span></span>
        <code>{label(row)}</code>
      </button>)}
      {list.data?.next_cursor && <button className="link" onClick={() => reload(list.data!.next_cursor!)}>More packets</button>}
      <div className="actions"><button className="secondary" onClick={() => setSelected('new')}>New draft</button></div>
    </section>
    <section className="panel">
      {receipt && <small role="status">{receipt}</small>}
      {!selected ? <p>Choose a packet to inspect the evidence, audience and permissions before acting.</p> :
        selected === 'new' ? <Draft saved={id => { setReceipt(`Draft · ${id}`); reload() }} /> :
          <Packet key={label(selected)} row={selected} saved={info => { setReceipt(info); reload() }} />}
    </section>
  </div>
}

function Packet({ row, saved }: { row: Entry; saved: (info: string) => void }) {
  const { session, commit } = useDesk()
  const read = useRead(async () => {
    const value = await session.get('library', `reviews/${row.asset_id}/versions/${row.version}`, packet, true)
    if (label(row) !== label(value) || value.candidate.kind !== row.kind) throw new ProxyError('Mismatched review packet.')
    return value
  })
  if (!read.data) return <ReadState read={read} />
  const { candidate, status, review_digest } = read.data
  const reviewer = candidate.reviewer === session.binding.agent_id
  function decide(action: 'approve' | 'reject' | 'submit' | 'withdraw') {
    const body = { action, asset_id: row.asset_id, version: row.version,
      review_digest: action === 'approve' || action === 'reject' ? review_digest : undefined }
    commit(`Confirm ${action}`, session.prepare('library', 'review_asset', 'reviews', decided, { body, owner: true }),
      result => saved(`${result.status} · ${label(result)}`), <>
        <p>{candidate.name} · {label(row)} · reviewer {candidate.reviewer}</p>
        <p>Audience: {candidate.audience.join(', ')}. Bind: {candidate.allow_bind ? 'yes' : 'no'}.
          Install: {candidate.allow_install ? 'yes' : 'no'}.</p>
        {body.review_digest && <code>{body.review_digest}</code>}
        {action === 'withdraw' && <p>Immediately revoke this revision and its dependent uses.</p>}
      </>)
  }
  return <>
    <div className="row"><h2>{candidate.name}</h2><span className="kind">{status}</span></div>
    <code>{label(row)}</code>
    <p className="body" translate="no">{candidate.body}</p>
    <dl>
      <dt>Reviewer</dt><dd>{candidate.reviewer}</dd>
      <dt>Audience</dt><dd>{candidate.audience.join(', ')}</dd>
      <dt>Verification</dt><dd>{candidate.verification}</dd>
      <dt>Counterexample</dt><dd>{candidate.counterexample}</dd>
      {candidate.trigger && <><dt>Trigger</dt><dd>{candidate.trigger}</dd></>}
      <dt>Allow binding</dt><dd>{candidate.allow_bind ? 'Yes' : 'No'}</dd>
      <dt>Allow installation</dt><dd>{candidate.allow_install ? 'Yes' : 'No'}</dd>
      <dt>Review digest</dt><dd><code>{review_digest}</code></dd>
    </dl>
    {candidate.dependencies.map(ref => <EvidenceLink key={pinLabel(ref)} asset={ref} />)}
    {candidate.resources.map(file => <div key={file.path} className="inset">
      <strong>{file.path}</strong><p className="body" translate="no">{file.body}</p>
    </div>)}
    <div className="actions">
      {!reviewer && status === 'draft' && <button className="solid" onClick={() => decide('submit')}>Submit for review</button>}
      {reviewer && status === 'submitted' && <>
        <button className="solid" onClick={() => decide('approve')}>Approve revision</button>
        <button className="secondary" onClick={() => decide('reject')}>Reject revision</button>
      </>}
      {!reviewer && <button className="danger" onClick={() => decide('withdraw')}>Withdraw revision</button>}
    </div>
  </>
}

function Draft({ saved }: { saved: (id: string) => void }) {
  const { session, commit } = useDesk()
  const [readers, setReaders] = useState<string[]>([])
  const [skill, setSkill] = useState(false)
  const [refs, setRefs] = useState<AssetRef[]>([])
  const valid = readers.length > 0 && readers.length < 32 && refs.length <= 8 && refs.every(r => r.source_id !== 'library')
  return <>
    <h2>New private draft</h2>
    <p>Write a separate, shareable edition. Submission and publication require separate decisions.</p>
    <Fields onSave={f => {
      const body = { kind: f.kind, name: f.name, body: f.body, trigger: f.trigger, verification: f.verify,
        counterexample: f.counter, reviewer: f.reviewer, audience: [session.binding.agent_id, ...readers],
        dependencies: refs, allow_bind: skill && f.bind === 'on', allow_install: false }
      commit('Save private draft', session.prepare('library', 'draft_asset', 'assets/drafts', drafted, { body, owner: true }),
        result => saved(label(result)), <>
          <p>{body.name} · {body.kind} · proposed audience: {body.audience.join(', ')}. Reviewer: {body.reviewer}.</p>
          <p className="body">{body.body}</p>
        </>)
    }}>
      <label>Kind<select name="kind" onChange={e => setSkill(e.target.value === 'skill')}>
        {kind.options.map(value => <option key={value}>{value}</option>)}
      </select></label>
      <label>Name<input type="text" name="name" required maxLength={80} /></label>
      {skill && <>
        <label>Trigger<input type="text" name="trigger" required maxLength={160} /></label>
        <label className="check"><input type="checkbox" name="bind" />Allow binding after approval</label>
        <small>Plain prose only. No installation or scripts.</small>
      </>}
      <label>Shareable text<textarea name="body" required maxLength={16384} /></label>
      <label>Verification<input type="text" name="verify" required maxLength={1024} /></label>
      <label>Counterexample<input type="text" name="counter" required maxLength={1024} /></label>
      <Agents label="Additional readers (include the reviewer)" chosen={readers} change={setReaders} />
      <label>Independent reviewer<select name="reviewer" required>
        <option value="">Select another Owner’s Agent</option>
        {readers.map(id => <option key={id}>{id}</option>)}
      </select></label>
      <small>Up to 8 imported versions. No task-only evidence or library re-sharing.</small>
      <AssetPicker assets={refs} change={setRefs} />
      <button className="solid" disabled={!valid}>Review draft</button>
    </Fields>
  </>
}
