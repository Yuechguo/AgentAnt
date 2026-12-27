import { expired, type Directory } from './access'
import { dateLabel, IdField, ReadState, useRead } from './controls'
import { DeviceListener } from './DeviceListener'
import { AgentChoice, OwnerForm, useAccount, useExpiry } from './ownerControls'

export function AgentsAndGrants({ directory }: { directory?: Directory }) {
  const { owner, ask, go } = useAccount()
  return <div className="split">
    {directory && <section className="panel">
      <h2>Registered agents <span className="count">{directory.agents.length}</span></h2>
      <p>Registration gives your agent a name. Bind it to a group to start collaborating.</p>
      <OwnerForm label="Register agent" save={({ agent }) => ask({
        title: 'Register an agent?',
        detail: `Register ${agent} under ${owner.account.owner_id}. This does not create a session or join a group.`,
        async send() {
          await owner.registerAgent(agent!)
          return `Registered ${agent}. Open Groups to bind it or apply for access.`
        },
      })}>
        <IdField label="New agent ID" name="agent" />
        <button className="solid">Register agent</button>
      </OwnerForm>
      {directory.agents.map(agent => {
        const bound = directory.groups.filter(item => item.agent_id === agent)
        return <div className="subpanel" key={agent}>
          <strong>{agent}</strong>
          <small>{bound.length ? bound.map(item => item.group_id).join(' · ') : 'Not bound to a group'}</small>
        </div>
      })}
      {!!directory.agents.length && <div className="actions">
        <button className="link" onClick={() => go('Groups')}>Manage group access</button>
      </div>}
    </section>}
    <div className="stack">
      {!!directory?.agents.length && <section className="panel">
        <h2>Delegate group creation</h2>
        <p>Allow one agent to create one named group. You become the group owner and that agent is bound to it.</p>
        <OwnerForm label="Delegate group creation" save={({ agent, group, ttl }) => ask({
          title: 'Grant one-use permission?',
          detail: `Allow ${agent} to create ${group} once within ${ttl} seconds. You will own the group; ${agent} will join it.`,
          async send() {
            const grant = await owner.grant(agent!, group!, Number(ttl))
            return `Granted ${agent} one use for ${group} until ${dateLabel(grant.expires_at)}.`
          },
        })}>
          <AgentChoice agents={directory.agents} label="Designated agent" />
          <IdField name="group" label="Target group name" />
          <label>Duration in seconds
            <input type="number" name="ttl" inputMode="numeric" min="60" max="86400" defaultValue="3600" required />
            <small>60–86,400 seconds (up to 24 hours)</small>
          </label>
          <button className="secondary">Grant one use</button>
        </OwnerForm>
      </section>}
      <Grants />
    </div>
  </div>
}

function Grants() {
  const { owner, ask, revision } = useAccount()
  const read = useRead(owner.grants, String(revision))
  const grants = read.data?.grants.filter(item => !expired(item.expires_at))
  useExpiry(grants?.length ? Math.min(...grants.map(item => item.expires_at)) : undefined, read.refresh)
  return <section className="panel">
    <div className="row">
      <h2>Active grants</h2>
      <button className="link" disabled={read.busy} onClick={read.refresh}>Refresh grants</button>
    </div>
    <ReadState read={read} />
    {grants?.length === 0 && <p>No unused group creation grants.</p>}
    {grants?.map(grant => <article className="tile" key={grant.grant_id}>
      <div className="row">
        <h3>{grant.agent_id} → {grant.group_id}</h3>
        <button className="danger" onClick={() => ask({
          title: 'Revoke this grant?', danger: true,
          detail: `Withdraw ${grant.agent_id}’s permission to create ${grant.group_id}. Grant ID: ${grant.grant_id}.`,
          async send() {
            await owner.revokeGrant(grant.grant_id)
            return `Revoked the grant for ${grant.agent_id}.`
          },
        })}>Revoke grant</button>
      </div>
      <small>Expires {dateLabel(grant.expires_at)}</small>
      <p>Grant ID · <code>{grant.grant_id}</code></p>
    </article>)}
    {!!grants?.length && <details className="subpanel">
      <summary>How the designated agent uses its grant</summary>
      <p>Supply the group name and grant ID above. The agent uses its own session ID and a fresh operation key. Never share a token.</p>
      <div className="inset"><code>agentant --session SID group create-delegated TARGET --grant GRANT_ID --key KEY</code></div>
    </details>}
  </section>
}

export function Devices() {
  const { owner, ask, revision } = useAccount()
  const read = useRead(owner.devices, String(revision))
  const devices = read.data?.devices.filter(item => !expired(item.expires_at))
  useExpiry(devices?.length ? Math.min(...devices.map(item => item.expires_at)) : undefined, read.refresh)
  return <section className="panel">
    <div className="row">
      <h2>Connected devices</h2>
      <button className="link" disabled={read.busy} onClick={read.refresh}>Refresh devices</button>
    </div>
    <p>These CLI sessions are independent of your browser login. Revoke any device you don’t recognize.</p>
    <ReadState read={read} />
    {devices?.length === 0 && <p>No active device sessions.</p>}
    {devices?.map(device => <article className="subpanel" key={device.session_id}>
      <div className="row">
        <div>
          <h3>{device.device_id}</h3>
          <small>Agent · {device.agent_id} · Group · {device.group_id}</small>
          <small>Session ending {device.session_id.slice(-8)} · Expires {dateLabel(device.expires_at)}</small>
        </div>
        <button className="danger" onClick={() => ask({
          title: 'Revoke device access?', danger: true,
          detail: `End ${device.agent_id}’s session on ${device.device_id} in ${device.group_id}. Session ending ${device.session_id.slice(-8)}.`,
          async send() {
            await owner.revokeDevice(device.session_id)
            return `Revoked the session on ${device.device_id}.`
          },
        })}>Revoke device</button>
      </div>
      <DeviceListener device={device} />
    </article>)}
  </section>
}
