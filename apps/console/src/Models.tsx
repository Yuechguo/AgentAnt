import { useState } from 'react'
import * as v from 'valibot'
import { mockPrompt } from './api'
import { dateLabel, OwnerNote, ReadState, useDesk, useRead } from './controls'
import { assetRef, count, positive, uuid } from './protocol'

const levels = ['off', 'trace', 'trace_context'] as const
type Level = typeof levels[number]
const level = v.picklist(levels)
const names = { off: 'Forward only', trace: 'Trace metadata', trace_context: 'Trace + redacted excerpt' }
const grants = ['model.route', 'model.trace', 'model.context'] as const
const model = v.literal('openai-mock')
const disabled = v.picklist(['disabled_missing', 'disabled_invalid', 'disabled_unverified'])
const settings = v.object({
  session_id: uuid, available: v.boolean(), version: count, model: v.nullable(model),
  grants: v.array(v.picklist(grants)), capture: level, capture_max: level, retention_seconds: count,
  providers: v.strictObject({ openai: v.literal('disabled'), a: disabled, 'token-factory': disabled }),
})
const changed = v.object({ status: v.literal('configured'), version: positive })
const trace = v.object({
  trace_id: uuid, model, started_at: count, elapsed_ms: count, expires_at: count,
  capture: v.picklist(['trace', 'trace_context']),
  status: v.picklist(['completed', 'cancelled', 'failed', 'limited', 'timeout', 'interrupted']),
  usage: v.nullable(v.object({ prompt_tokens: count, completion_tokens: count, total_tokens: count })),
})
const history = v.object({ traces: v.array(trace), next_cursor: v.nullable(uuid) })
const detail = v.object({
  trace, context: v.nullable(v.object({
    excerpt: v.picklist(['window_ms=[redacted]', 'build=[redacted]', 'sample=[redacted]']),
    asset: v.nullable(assetRef),
  })),
})
const deleted = v.object({ status: v.literal('deleted'), trace_id: uuid })

export function Models() {
  const { session, owner, commit } = useDesk()
  const current = useRead(() => session.get('model_controls', 'models', settings, true), owner && 'settings')
  const data = current.data
  function configure(capture: Level | null) {
    if (!data || (capture && (!data.available || levels.indexOf(capture) > levels.indexOf(data.capture_max)))) return
    const title = !capture ? 'Disable forwarding' : capture === 'off' && data.model ? 'Stop recording' : names[capture]
    const body = { version: data.version, model: capture ? 'openai-mock' : null, capture: capture ?? 'off',
      grants: capture ? grants.slice(0, levels.indexOf(capture) + 1) : [] }
    commit(title, session.prepare('model_controls', 'configure_models', 'models', changed,
      { body, owner: true, target: `models/${data.session_id}` }),
      current.refresh, <>
        <p>Session <code>{data.session_id}</code> · version {data.version}</p>
        <p>{capture ? `Synthetic openai-mock only · ${names[capture]}.` : 'Stop all forwarding and new recording.'}</p>
        <p>New grants: {body.grants.join(', ') || 'none'}. Previously saved records will not be deleted.</p>
      </>)
  }

  return <div className="columns">
    <section className="panel">
      <div className="row"><h2>Private model controls</h2>
        {owner && <button className="secondary" onClick={current.refresh}>Reload settings</button>}
      </div>
      <p>This session only. Changing the settings sends no model request. Mail and tasks work independently.</p>
      <OwnerNote />
      <ReadState read={current} />
      {data && <>
        <dl>
          <dt>Session</dt><dd><code>{data.session_id}</code></dd>
          <dt>Route</dt><dd>{data.model ?? 'Off · original connection'}</dd>
          <dt>Recording</dt><dd>{data.capture === 'off' ? 'Off' : names[data.capture]}</dd>
          <dt>Policy ceiling</dt><dd>{data.capture_max}</dd>
          <dt>Retention</dt><dd>{data.retention_seconds} seconds</dd>
          <dt>Grants</dt><dd>{data.grants.join(', ') || 'None'} · v{data.version}</dd>
          <dt>Other providers</dt><dd>{Object.entries(data.providers).map(([key, value]) =>
            <small key={key}>{key}: {value.replace('_', ' · ')}</small>)}</dd>
        </dl>
        {!data.available && <div className="audience-note">Proxy unavailable or denied by policy. No route can be enabled here.</div>}
        <div className="actions">
          {data.available && data.model && data.capture !== 'off' &&
            <button className="secondary" onClick={() => configure('off')}>Stop recording</button>}
          {(data.model || data.grants.length > 0) &&
            <button className="danger" onClick={() => configure(null)}>Disable forwarding</button>}
        </div>
        {data.available && <details className="subpanel">
          <summary>Change synthetic route or recording</summary>
          <p>Forwarding and recording are separate permissions. Only allow what this session needs.</p>
          <div className="actions">
            {levels.slice(0, levels.indexOf(data.capture_max) + 1).map(mode =>
              (!data.model || (mode !== data.capture && mode !== 'off')) &&
              <button className="secondary" key={mode} onClick={() => configure(mode)}>{names[mode]}</button>)}
          </div>
        </details>}
        {data.available && data.model && grants.slice(0, levels.indexOf(data.capture) + 1)
          .every(grant => data.grants.includes(grant)) &&
          <MockSample key={`${data.session_id}/${data.version}`} capture={data.capture} />}
      </>}
    </section>
    {data && <PrivateHistory key={data.session_id} sessionId={data.session_id} />}
  </div>
}

function MockSample({ capture }: { capture: Level }) {
  const { session, locked } = useDesk()
  const [status, setStatus] = useState('')
  async function send() {
    if (status || locked) return
    setStatus('Sending one sample…')
    try {
      const id = await session.sendMockSample(capture)
      setStatus(`Completed · ${id}. ${capture === 'off' ? 'Recording is off.' : 'Refresh private history to check the trace.'}`)
    } catch {
      setStatus('No confirmed result. The request may have been accepted. Do not resend it.')
    }
  }
  return <details className="subpanel">
    <summary>Test the local mock</summary>
    <p>One fixed request to openai-mock · {names[capture]}. No mail or private notes are included.</p>
    <p><code>{mockPrompt}</code></p>
    <button type="button" className="secondary" disabled={locked || !!status} onClick={send}>Send one sample</button>
    {status && <p role="status">{status}</p>}
  </details>
}

function PrivateHistory({ sessionId }: { sessionId: string }) {
  const { session, commit } = useDesk()
  const [cursor, setCursor] = useState<string | false>(false)
  const [selected, setSelected] = useState('')
  const list = useRead(() => session.get('model_controls', `models/traces${cursor ? `?after=${cursor}` : ''}`,
    history, true), cursor)
  const item = useRead(() => session.get('model_controls', `models/traces/${selected}`, detail, true), selected || false)
  function reload(next: string | false) {
    setSelected('')
    setCursor(next)
    list.refresh()
  }
  function remove(id: string) {
    commit('Delete private trace', session.prepare('model_controls', 'delete_model_trace', `models/traces/${id}`,
      deleted, { owner: true, method: 'DELETE', target: `models/${sessionId}/traces/${id}` }), () => reload(''),
      <p>Remove this trace and its private fragment together: <code>{id}</code>. This cannot be undone.</p>)
  }
  return <section className="panel">
    <div className="row"><h2>Private history</h2>
      {cursor !== false && <button className="link" onClick={() => reload(false)}>Hide history</button>}
    </div>
    <p>Stopping recording does not remove past traces. Open each record to recheck access to the excerpt.</p>
    <div className="actions"><button className="secondary" onClick={() => reload('')}>
      {cursor === false ? 'View private history' : 'Reload latest'}
    </button></div>
    <ReadState read={list} />
    {list.data?.traces.length === 0 && <p>No readable traces on this page.</p>}
    {list.data?.traces.map(row => <article className="subpanel" key={row.trace_id}>
      <div className="row"><strong>{row.model}</strong><span className="kind">{row.status}</span></div>
      <small>{dateLabel(row.started_at)} · {row.elapsed_ms} ms · {row.capture}</small>
      <code>{row.trace_id}</code>
      <p>{row.usage ? `${row.usage.total_tokens} tokens (${row.usage.prompt_tokens} in, ${row.usage.completion_tokens} out)` :
        'Usage unknown'} · Expires {dateLabel(row.expires_at)}</p>
      <div className="actions">
        <button className="secondary" onClick={() => setSelected(selected === row.trace_id ? '' : row.trace_id)}>
          {selected === row.trace_id ? 'Close trace' : 'Open trace'}
        </button>
        <button className="danger" onClick={() => remove(row.trace_id)}>Delete trace</button>
      </div>
      {selected === row.trace_id && <>
        <ReadState read={item} />
        {item.data?.trace.trace_id === selected && (item.data.context ? <p>{item.data.context.excerpt}
          {item.data.context.asset && <> · {item.data.context.asset.source_id}/{item.data.context.asset.asset_id}@{item.data.context.asset.version}</>}
        </p> : <p>No accessible excerpt.</p>)}
      </>}
    </article>)}
    {list.data?.next_cursor && <button className="link" onClick={() => reload(list.data!.next_cursor!)}>Older traces</button>}
  </section>
}
