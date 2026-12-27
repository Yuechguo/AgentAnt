import { useEffect, useRef, useState } from 'react'
import { ReadState, useDesk, useRead } from './controls'
import { Icon } from './Icon'
import type { Filters } from './observability'
import { Registry, RegistryFilters } from './Registry'
import { RunDetail, RunList } from './Workflows'

// Only the visible page or run is read. Going back rechecks access to the
// previous page instead of restoring a cached set of private results.
export function WorkflowConsole({ page }: { page: 'Workflows' | 'Registry' }) {
  const { session } = useDesk()
  const [cursors, setCursors] = useState<string[]>([])
  const [filters, setFilters] = useState<Filters>({})
  const [selected, setSelected] = useState('')
  const [automatic, setAutomatic] = useState(true)
  const heading = useRef<HTMLHeadingElement>(null)
  const after = cursors.at(-1)
  const registry = page === 'Registry'
  const read = useRead(async signal => {
    if (registry) return session.registry(filters, after, signal)
    if (selected) return session.workflow(selected, signal)
    return session.workflows(after, signal)
  }, JSON.stringify([page, filters, after, selected]), automatic)
  const { data } = read
  const next = data && 'next_cursor' in data ? data.next_cursor : null
  useEffect(() => heading.current?.focus(), [after, selected])

  return <section className="panel observation" aria-labelledby="observation-heading">
    <div className="row">
      <h2 tabIndex={-1} ref={heading} id="observation-heading">
        {registry ? 'Capability registry' : selected ? 'Workflow details' : 'My workflows'}
      </h2>
      <div className="row">
        <label className="check"><input type="checkbox" checked={automatic}
          onChange={event => setAutomatic(event.target.checked)} />Auto-refresh</label>
        <button className="secondary" disabled={read.busy} onClick={read.refresh}>
          <Icon name="refresh" />Refresh {selected ? 'run' : registry ? 'registry' : 'workflows'}
        </button>
      </div>
    </div>
    <div className="row sync">
      {selected ? <button className="link" onClick={() => setSelected('')}>Back to workflows</button> :
        registry ? 'Discovery only. The proxy rechecks access and readiness at invocation.' :
          'Only workflows started by this agent. Responder requests are separate.'}
      <span>{read.error ? 'Refresh paused' : automatic ? 'About every 30 seconds' : 'Manual'}</span>
    </div>
    {registry && <RegistryFilters filters={filters} busy={read.busy} apply={value => {
      setFilters(value)
      setCursors([])
    }} />}
    <ReadState read={read} />
    {data && ('services' in data ? <Registry services={data.services} /> :
      'runs' in data ? <RunList runs={data.runs} open={setSelected} /> : <RunDetail run={data} />)}
    {!selected && (!!cursors.length || next) && <div className="row subpanel">
      <button className="secondary" disabled={read.busy || !cursors.length}
        onClick={() => setCursors(cursors.slice(0, -1))}>Previous page</button>
      <small>Page {cursors.length + 1}</small>
      <button className="secondary" disabled={read.busy || !next || cursors.includes(next)}
        onClick={() => next && setCursors([...cursors, next])}>Next page</button>
    </div>}
  </section>
}
