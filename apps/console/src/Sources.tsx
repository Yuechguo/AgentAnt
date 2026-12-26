import { useState } from 'react'
import * as v from 'valibot'
import { Agents } from './Agents'
import { segment } from './api'
import { Fields, IdField, OwnerNote, ReadState, useDesk, useRead } from './controls'
import { preview, progress, sources } from './knowledge'
import { identifier, uuid } from './protocol'

const registered = v.object({ source_id: identifier, binding_id: uuid })
const requested = v.object({ preview_id: uuid })
const approved = v.object({ source_id: identifier, run_id: uuid })
const cancelled = v.object({ run_id: uuid, state: v.literal('cancelled') })
const withdrawn = v.object({ ...registered.entries, state: v.literal('withdrawn') })
type Job = { stage: 'previews' | 'runs'; id: string }

export function Sources() {
  const { session, owner } = useDesk()
  const list = useRead(() => session.get('knowledge', 'sources', sources))
  const [binding, setBinding] = useState('')
  const source = list.data?.sources.find(item => item.binding_id === binding)
  function reload(key: string) {
    setBinding(key)
    list.refresh()
  }
  return <div className="columns sidebar">
    <section className="panel">
      <div className="row"><h2>Sources</h2><button className="link" onClick={list.refresh}>Reload sources</button></div>
      <ReadState read={list} />
      {list.data?.sources.length === 0 && <p>No visible bindings. Register an approved site alias to start.</p>}
      {list.data?.sources.map(item => <button key={item.binding_id}
        className={`choice ${binding === item.binding_id ? 'selected' : ''}`} onClick={() => setBinding(item.binding_id)}>
        <strong>{item.source_id}</strong>
        <small>{item.mode} · {item.available ? item.version : 'Not readable'}</small>
        {item.follow_changes && <small>{item.pending_preview ? 'Changes awaiting review' : 'Following Git changes'}</small>}
      </button>)}
      <div className="actions"><button className="secondary" onClick={() => setBinding('')}>New source</button></div>
    </section>
    <section className="panel">
      <h2>{source ? source.source_id : 'Register a source'}</h2>
      {source && <><small>Binding <code>{source.binding_id}</code></small>
        <p>Current publication: {source.available ? source.version : 'No readable version'}</p></>}
      <OwnerNote />
      {owner && list.data && (source
        ? <SourceAdmin key={binding} source={source.source_id} pending={source.pending_preview} removed={() => reload('')} />
        : <Registration created={reload} />)}
    </section>
  </div>
}

function Registration({ created }: { created: (binding: string) => void }) {
  const { session, task, commit } = useDesk()
  const [readers, setReaders] = useState<string[]>([])
  const [site, setSite] = useState('')
  return <>
    <p>Only provisioned synthetic aliases are accepted. Include your own Agent to read the publication.</p>
    <Fields onSave={fields => {
      const follow = site === 'git-methods' && fields.follow === 'on'
      const body = { source_id: site, readers, task_id: fields.task || undefined, follow_changes: follow || undefined }
      commit('Register source', session.prepare('knowledge', 'register_source', 'sources', registered, { owner: true, body }),
        result => created(result.binding_id),
        <p>{site} · {fields.task || 'No task restriction'} · Readers: {readers.join(', ')}.
          The binding is fixed; changing readers requires withdrawal.
          {follow && ' Follow changes: deletions take effect immediately; replacements require review.'}</p>)
    }}>
      <label>Site alias
        <select required value={site} onChange={event => setSite(event.target.value)}>
          <option value="">Choose an approved site</option>
          <option value="git-methods">git-methods · method snapshot</option>
          <option value="svc-results">svc-results · task summaries</option>
        </select>
      </label>
      <IdField key={site} label={site === 'svc-results' ? 'Task ID' : 'Task ID (optional)'} name="task"
        optional={site !== 'svc-results'} initial={site === 'svc-results' ? task : ''} />
      {site === 'git-methods' && <label><input type="checkbox" name="follow" /> Follow Git changes.
        Allow the site to propose updates and retire deleted items. Publication still needs approval.</label>}
      <Agents label="Readers" chosen={readers} change={setReaders} includeSelf />
      <button className="solid" disabled={!site || !readers.length}>Review registration</button>
    </Fields>
  </>
}

function SourceAdmin({ source, pending, removed }: { source: string; pending: string | undefined; removed: () => void }) {
  const { session, commit } = useDesk()
  const [job, setJob] = useState<Job>()
  const path = `sources/${segment(source)}`
  function request(sync: boolean) {
    commit(sync ? 'Request sync' : 'Request preview',
      session.prepare('knowledge', sync ? 'sync_source' : 'preview_source', sync ? `${path}/sync` : 'sources/preview',
        requested, { owner: true, body: sync ? {} : { source_id: source } }),
      result => setJob({ stage: 'previews', id: result.preview_id }),
      <p>Start a fresh preview for {source}. This supersedes previous previews and stops unfinished imports.
        The existing publication remains until a replacement is approved and published.</p>)
  }
  return <>
    <div className="actions">
      <button className="solid" onClick={() => request(false)}>Request preview</button>
      <button className="secondary" onClick={() => request(true)}>Request sync</button>
      {pending && <button className="secondary" onClick={() => setJob({ stage: 'previews', id: pending })}>
        Review changes
      </button>}
    </div>
    <details className="subpanel">
      <summary>Reopen a preview or run by ID</summary>
      <Fields onSave={f => setJob({ stage: f.stage === 'runs' ? 'runs' : 'previews', id: f.id! })}>
        <label>Job type<select name="stage"><option value="previews">Preview</option><option value="runs">Import run</option></select></label>
        <IdField label="Job ID" name="id" />
        <button className="secondary">Inspect job</button>
      </Fields>
    </details>
    {job?.stage === 'previews' && <Preview key={job.id} path={path} id={job.id}
      started={id => setJob({ stage: 'runs', id })} />}
    {job?.stage === 'runs' && <Run key={job.id} path={path} id={job.id} />}
    <div className="subpanel"><button className="danger" onClick={() => commit('Withdraw source',
      session.prepare('knowledge', 'withdraw_source', path, withdrawn, { method: 'DELETE', owner: true }), removed,
      <p>Stop imports and revoke this group's binding for {source}. Existing references may become unreadable.</p>)}>
      Withdraw source
    </button></div>
  </>
}

function Preview({ path, id, started }: { path: string; id: string; started: (run: string) => void }) {
  const { session, commit } = useDesk()
  const read = useRead(() => session.get('knowledge', `${path}/previews/${segment(id)}`, preview, true))
  const data = read.data
  const ready = data?.preview_id === id && data.state === 'ready' && data.readers.length > 0 &&
    data.manifest_digest && data.source_revision
  return <div className="subpanel">
    <div className="row"><h3>Preview · {data?.state ?? 'checking'}</h3>
      <button className="link" onClick={read.refresh}>Refresh preview</button>
    </div>
    <code>{id}</code>
    <ReadState read={read} />
    {data && <>
      <dl>
        <dt>Readers</dt><dd>{data.readers.join(', ')}</dd>
        <dt>Policy</dt><dd>v{data.policy_rev}</dd>
        <dt>Revision</dt><dd>{data.source_revision ?? 'Waiting for collector'}</dd>
        <dt>Manifest</dt><dd><code>{data.manifest_digest ?? 'Not ready'}</code></dd>
      </dl>
      {data.selected.map(item => <article className="tile" key={item.asset_id}>
        <strong>{item.asset_id}</strong>
        <small>{item.kind} · {item.size_bytes} bytes · {item.locator}</small>
        <code>{item.digest}</code>
      </article>)}
      {ready ? <Fields onSave={fields => {
        const body = { preview_id: data.preview_id, manifest_digest: data.manifest_digest,
          readers: data.readers, ttl_seconds: Number(fields.ttl) }
        commit('Approve manifest', session.prepare('knowledge', 'approve_source', `${path}/approvals`, approved,
          { owner: true, body }), result => started(result.run_id),
          <p>{data.selected.length} objects at {data.source_revision} · {body.ttl_seconds} seconds.
            Readers: {body.readers.join(', ')}. Digest <code>{body.manifest_digest}</code></p>)
      }}>
        <label>Approval lifetime (seconds)<input type="number" name="ttl" min="1" max="86400" required defaultValue="3600" /></label>
        <button className="solid">Review approval</button>
      </Fields> : <p>Approval requires a current, ready manifest. Refresh after the Collector responds.</p>}
    </>}
  </div>
}

function Run({ path, id }: { path: string; id: string }) {
  const { session, commit } = useDesk()
  const run = `${path}/runs/${segment(id)}`
  const read = useRead(() => session.get('knowledge', run, progress, true))
  const data = read.data
  return <div className="subpanel">
    <div className="row"><h3>Import · {data?.state ?? 'checking'}</h3>
      <button className="link" onClick={read.refresh}>Refresh run</button>
    </div>
    <code>{id}</code>
    <ReadState read={read} />
    {data && <>
      <p>Version: {data.version} · {data.received.length} batches received. Missing: {data.missing.join(', ') || 'none'}.</p>
      {data.last_failure && <p role="alert">Last failure: {data.last_failure}</p>}
      {data.state === 'published' ? <p>Published. Reload sources to verify current access.</p> :
        <p>Only a published run is available for authorized readers.</p>}
      {data.run_id === id && ['queued', 'uploading', 'staged', 'indexing'].includes(data.state) &&
        <button className="danger" onClick={() => commit('Cancel import',
          session.prepare('knowledge', 'cancel_run', `${run}/cancel`, cancelled, { body: {}, owner: true }),
          read.refresh, <p>Stop unpublished run <code>{id}</code>.</p>)}>Cancel import</button>}
    </>}
  </div>
}
