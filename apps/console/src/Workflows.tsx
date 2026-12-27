import { dateLabel } from './controls'
import { pinLabel } from './knowledge'
import type { Run, Step, Workflow } from './observability'

const labels = {
  running: 'Running', paused: 'Paused', ready: 'Ready', awaiting_approval: 'Pending approval',
  published: 'Published', cancelled: 'Cancelled', failed: 'Failed', pending: 'Pending',
  accepted: 'Accepted', progress: 'In progress', result: 'Result received', declined: 'Declined',
  timeout: 'Timed out', uncertain: 'Uncertain',
}

function State({ status }: { status: Run['status'] | Step['status'] }) {
  const tone = ['declined', 'timeout', 'failed'].includes(status) ? 'negative' :
    ['paused', 'uncertain', 'awaiting_approval'].includes(status) ? 'attention' :
      ['pending', 'cancelled'].includes(status) ? 'quiet' : ''
  return <span className={`kind ${tone}`}>{labels[status]}</span>
}

function Overview({ run }: { run: Run }) {
  // This is a local warning only. The proxy clock decides timeouts.
  const overdue = (run.status === 'running' || run.status === 'paused') && run.deadline * 1000 <= Date.now()
  return <>
    <div className="row">
      <h3>{run.name}</h3>
      <div className="row">
        <State status={run.status} />
        {overdue && <span className="kind negative">Overdue</span>}
      </div>
    </div>
    <small>Revision {run.revision} · {run.trigger_id ? 'Triggered' : 'Manual'} · {dateLabel(run.created_at)}</small>
    <div className="gauge">
      <progress value={run.completed} max={run.total} aria-label={`${run.name} results`} />
      {run.completed}/{run.total} results
    </div>
    <small>{run.required} required · {run.allow_partial ? 'Partial results allowed' : 'Threshold required'}</small>
    <small>Deadline: {dateLabel(run.deadline)}</small>
  </>
}

export function RunList({ runs, open }: { runs: Run[]; open: (id: string) => void }) {
  if (!runs.length) return <p role="status">No workflows are visible to this agent.</p>
  return <div className="split observations">
    {runs.map(run => <article key={run.run_id} className="tile">
      <Overview run={run} />
      <div className="row subpanel">
        <code>{run.run_id}</code>
        <button className="link" aria-label={`View run ${run.name}`} onClick={() => open(run.run_id)}>View run</button>
      </div>
    </article>)}
  </div>
}

function elapsed(start: number, end?: number) {
  if (end === undefined || end < start) return 'Unknown'
  const seconds = end - start
  const hours = Math.floor(seconds / 3600)
  const minutes = Math.floor(seconds / 60) % 60
  return `${hours ? `${hours}h ` : ''}${minutes || hours ? `${minutes}m ` : ''}${seconds % 60}s`
}

function Usage({ steps }: { steps: Step[] }) {
  const reports = steps.flatMap(step => step.usage ? [step.usage] : [])
  if (!reports.length) return <>Unknown · no provider reports</>
  const tokens = reports.reduce((sum, report) => sum + report.tokens, 0)
  const cost = reports.reduce((sum, report) => sum + BigInt(report.cost_micros), 0n)
  return <>
    {tokens.toLocaleString()} tokens · cost {cost.toLocaleString()} micros
    <small>{reports.length}/{steps.length} steps reported{reports.length < steps.length && ' · total unknown'}</small>
  </>
}

function RunStep({ step, index }: { step: Step; index: number }) {
  const { usage } = step
  return <li className="tile">
    <div className="row"><h4>{index + 1}. {step.step_id}</h4><State status={step.status} /></div>
    <small>{step.agent_id} · {step.capability}@{step.version}</small>
    <div className="gauge">
      <progress value={step.progress} max={100} aria-label={`${step.step_id} progress`} />{step.progress}%
    </div>
    <small>Attempts: {step.attempts} · Updated {dateLabel(step.updated_at)}</small>
    <dl>
      <dt>Provider usage</dt><dd>{usage
        ? `${usage.tokens.toLocaleString()} tokens · cost ${usage.cost_micros.toLocaleString()} micros · ${usage.duration_ms.toLocaleString()} ms`
        : 'Usage unknown'}</dd>
      <dt>Evidence</dt><dd>{step.asset_refs.length ? step.asset_refs.map(pin =>
        <code key={pinLabel(pin)}>{pinLabel(pin)}</code>) : 'No pinned versions'}</dd>
    </dl>
  </li>
}

function Publication({ run }: { run: Workflow }) {
  const { draft, status, run_id } = run
  return <section className="inset">
    <h4>Draft &amp; publication</h4>
    <p>{status === 'published' ? 'Approved and published.' : status === 'awaiting_approval'
      ? 'Awaiting Owner approval. Not yet published.' : 'Not published.'}</p>
    {draft ? <>
      <small>Draft revision {draft.revision} · {draft.recipientCount} recipient{draft.recipientCount !== 1 && 's'}</small>
      <code>{draft.digest}</code>
    </> : <small>No current draft.</small>}
    <details className="subpanel">
      <summary>Review and control in the CLI</summary>
      <p>This view is read-only. Verify the current revision, draft, recipients and digest before acting.
        The proxy rechecks access for every request.</p>
      <code>agentant workflow show {run_id}</code>
      {!['published', 'cancelled', 'failed'].includes(status) &&
        <code>agentant workflow control {run_id} --key KEY --input FILE</code>}
      {status === 'awaiting_approval' && draft?.revision === run.revision &&
        <code>agentant --confirm-owner LOGIN_ID workflow approve {run_id} --key KEY --input FILE</code>}
    </details>
  </section>
}

export function RunDetail({ run }: { run: Workflow }) {
  const events = run.events.toSorted((a, b) => a.revision - b.revision)
  const terminal = ['published', 'cancelled', 'failed'].includes(run.status)
  const end = terminal ? events.findLast(e => !e.step_id && e.type === run.status)?.at : Math.floor(Date.now() / 1000)
  const uncertain = run.steps.some(step => step.status === 'uncertain')
  return <>
    <div className="split">
      <section className="run-summary">
        <Overview run={run} />
        <dl>
          <dt>Run</dt><dd><code>{run.run_id}</code></dd>
          <dt>Requester</dt><dd>{run.requester}</dd>
          <dt>Elapsed</dt><dd>{elapsed(run.created_at, end)}</dd>
          <dt>Provider-reported usage</dt><dd><Usage steps={run.steps} /></dd>
        </dl>
      </section>
      <Publication run={run} />
    </div>
    {(run.status === 'paused' || uncertain) && <p className="audience-note">
      <strong>Blocked.</strong> {uncertain ? 'An attempt has an uncertain outcome. Verify external work before retrying.' :
        'This run is paused. The original deadline still applies.'}
    </p>}
    <div className="columns subpanel">
      <section>
        <h3>Steps <span className="count">{run.steps.length}</span></h3>
        <ol className="run-steps" aria-label="Workflow steps">
          {run.steps.map((step, index) => <RunStep key={step.request_id} step={step} index={index} />)}
        </ol>
      </section>
      <section>
        <h3>Recent events <span className="count">{events.length}</span></h3>
        {events.length ? <>
          <small>Latest 100 events, oldest first</small>
          <ol className="run-history" aria-label="Workflow events" tabIndex={0}>
            {events.map(event => <li key={event.revision}>
              <div className="row"><strong>{event.type}</strong><small>Revision {event.revision}</small></div>
              <small>{event.step_id ?? 'Run'} · {dateLabel(event.at)}</small>
            </li>)}
          </ol>
        </> : <p>No events reported.</p>}
      </section>
    </div>
  </>
}
