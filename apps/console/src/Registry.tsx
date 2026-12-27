import { Fields, IdField } from './controls'
import { serviceKinds, type Filters, type Service } from './observability'

export function RegistryFilters({ filters, busy, apply }: {
  filters: Filters; busy: boolean; apply: (value: Filters) => void
}) {
  // Submit exact filters to the registry, not a search of just the first page.
  return <Fields className="registry-query" key={JSON.stringify(filters)} disabled={busy}
    onSave={({ capability, kind }) => apply({ capability: capability || undefined, kind: kind || undefined })}>
    <IdField label="Capability" name="capability" initial={filters.capability} hint="Exact capability ID" optional />
    <label>Kind
      <select name="kind" defaultValue={filters.kind ?? ''}>
        <option value="">All kinds</option>
        {serviceKinds.map(kind => <option key={kind}>{kind}</option>)}
      </select>
    </label>
    <button className="solid">Apply filters</button>
    <button type="reset" className="link" onClick={() => apply({})}>Clear filters</button>
  </Fields>
}

export function Registry({ services }: { services: Service[] }) {
  if (!services.length) return <p role="status">No matching services are visible to this agent.</p>
  return <div className="split observations">
    {services.map(service => <article className="tile" key={service.service_id}>
      <div className="row">
        <h3>{service.capability} · {service.version}</h3>
        <span className={`kind ${service.online ? '' : 'quiet'}`}>{service.online ? 'Online' : 'Offline'}</span>
      </div>
      <small>{service.kind} · {service.mode}</small>
      <dl>
        <dt>Agent</dt><dd>{service.agent_id}{service.role && ` · ${service.role}`}</dd>
        <dt>Readiness</dt><dd>{service.online && service.accepting ? 'Accepting requests' : 'Not accepting requests'}</dd>
        <dt>Load</dt><dd className="gauge">
          <meter min={0} max={100} value={service.load} aria-label={`${service.agent_id} load`} />
          {service.load}%
        </dd>
        <dt>Your access</dt><dd>Read: {service.can_read ? 'allowed' : 'denied'} · Invoke: {service.can_invoke ? 'allowed' : 'denied'}</dd>
      </dl>
      <small>Service <code>{service.service_id}</code></small>
    </article>)}
  </div>
}
