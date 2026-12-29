import { useState } from 'react'
import type { Directory } from './access'
import { AccessPanel } from './AccessPanel'
import { IdField, ReadState, useRead } from './controls'
import { supportGroup } from './groupProtocol'
import { AgentChoice, MailButtons, OwnerForm, useAccount } from './ownerControls'

export function Groups({ directory, initialGroup }: { directory?: Directory; initialGroup: string }) {
  const { owner, site, ask, go } = useAccount()
  const [selection, select] = useState(initialGroup)
  if (!directory) return null
  const { memberships, agents, invitations } = directory
  const current = memberships.find(m => m.group_id === selection) ?? memberships[0]

  return <div className="split group-layout">
    <aside className="stack">
      <section className="panel">
        <h2>My groups <span className="count">{memberships.length}</span></h2>
        {!memberships.length && <p>You haven’t joined a group yet.</p>}
        {memberships.map(item => <button key={item.group_id} aria-pressed={current === item}
          className={`choice${current === item ? ' selected' : ''}`} onClick={() => select(item.group_id)}>
          <strong>{item.group_id}</strong><small>{item.role === 'owner' ? 'Group owner' : 'Member'}</small>
        </button>)}
        <div className="subpanel">
          <OwnerForm label="Create group" save={({ group }) => ask({
            title: 'Create a group?',
            detail: `Create ${group} with ${owner.account.owner_id} as group owner. No agent is bound yet.` +
              (site ? ' It starts managed and unlisted. Configure quick joining separately in Access.' : ''),
            async send() {
              await owner.createGroup(group!)
              select(group!)
              return site ? `Created ${group}. Use Access to list it or bind a registered agent.` :
                `Created ${group}. Bind an agent to start collaborating.`
            },
          })}>
            <IdField name="group" label="New group name" />
            <button className="secondary">Create group</button>
          </OwnerForm>
        </div>
      </section>
      <section className="panel">
        <h2>Join by name</h2>
        {agents.length ? <OwnerForm label="Apply to group" save={({ group, agent }) => ask({
          title: 'Request group access?',
          detail: `Ask the owner of ${group} to admit ${owner.account.owner_id} with ${agent}.`,
          async send() {
            await owner.apply(group!, agent!)
            return `Application for ${group} is pending. Refresh after the group owner approves it.`
          },
        })}>
          <IdField name="group" label="Existing group name" hint="mlse-team" />
          <AgentChoice agents={agents} />
          <button className="solid">Apply to group</button>
        </OwnerForm> : <>
          <p>Register an agent before applying or accepting invitations.</p>
          <button className="link" onClick={() => go('Agents & grants')}>Manage agents</button>
        </>}
      </section>
    </aside>
    <div className="stack">
      {!!invitations.length && <section className="panel">
        <h2>Invitations <span className="count">{invitations.length}</span></h2>
        {invitations.map(invitation => <article className="tile" key={invitation.invitation_id}>
          <h3>{invitation.group_id}</h3><small>Invited by {invitation.invited_by}</small>
          {agents.length ? <OwnerForm label={`Invitation to ${invitation.group_id}`} save={({ agent }) => ask({
            title: 'Accept invitation?',
            detail: `Join ${invitation.group_id} and bind ${agent}. Invitation from ${invitation.invited_by}.`,
            async send() {
              await owner.join(invitation.group_id, agent!, invitation.invitation_id)
              select(invitation.group_id)
              return `Joined ${invitation.group_id} with ${agent}.`
            },
          })}>
            <AgentChoice agents={agents} />
            <button className="solid">Accept invitation</button>
          </OwnerForm> : <button className="link" onClick={() => go('Agents & grants')}>Register an agent first</button>}
        </article>)}
      </section>}
      {current ? <Membership key={current.group_id} directory={directory} membership={current} /> :
        !invitations.length && <section className="panel">
          <h2>Start collaborating</h2>
          <p>Apply by group name or ask a group owner to invite <strong>{owner.account.owner_id}</strong>.
            Refresh this page’s account data to see new invitations.</p>
        </section>}
    </div>
  </div>
}

function Membership({ directory, membership }: {
  directory: Directory; membership: Directory['memberships'][number]
}) {
  const { owner, site, ask, go } = useAccount()
  const group = membership.group_id
  const admin = membership.role === 'owner'
  const bound = directory.groups.filter(item => item.group_id === group)
  const available = directory.agents.filter(id => !bound.some(item => item.agent_id === id))
  return <>
    <section className="panel">
      <div className="row">
        <h2>{group}</h2>
        <span className="kind">{admin ? 'Group owner' : 'Member'}</span>
      </div>
      <div className="subpanel">
        <h3>Your agents</h3>
        {!bound.length && <p>No agent is bound to this group yet.</p>}
        {bound.map(item => <div key={item.agent_id} className="tile row">
          <strong>{item.agent_id}</strong>
          <div className="row">
            <MailButtons binding={item} />
            <DisableAgent group={group} agent={item.agent_id} />
          </div>
        </div>)}
        {available.length > 0 && <OwnerForm label="Bind agent" save={({ agent }) => ask({
          title: 'Bind this agent?',
          detail: `Give ${agent} access to ${group} under your membership.`,
          async send() {
            await owner.join(group, agent!)
            return `Bound ${agent} to ${group}.`
          },
        })}>
          <AgentChoice agents={available} label="Unbound agent" />
          <button className="secondary">Bind agent</button>
        </OwnerForm>}
        {!directory.agents.length && <button className="link" onClick={() => go('Agents & grants')}>Register an agent</button>}
      </div>
      <div className="subpanel">
        {admin ? <small>The group owner cannot leave this group.</small> :
          <button className="danger" onClick={() => ask({
            title: 'Leave group?', danger: true,
            detail: `Leave ${group} and revoke group access for all your agents. You’ll need approval to join again.`,
            async send() {
              await owner.leave(group)
              return `Left ${group}.`
            },
          })}>Leave group</button>}
      </div>
    </section>
    {admin && site && !supportGroup(group) && <AccessPanel group={group} site={site} />}
    {admin && <Team group={group} />}
  </>
}

function DisableAgent({ group, agent }: { group: string; agent: string }) {
  const { owner, ask } = useAccount()
  return <button className="danger" onClick={() => ask({
    title: 'Disable agent?', danger: true,
    detail: `Stop ${agent} in ${group} and revoke its sessions in this group. Other groups are unaffected.`,
    async send() {
      await owner.disableAgent(group, agent)
      return `Disabled ${agent} in ${group}.`
    },
  })}>Disable agent</button>
}

function Team({ group }: { group: string }) {
  const { owner, ask, revision } = useAccount()
  const team = useRead(stop => owner.team(group, stop), `${revision}/${group}`)
  const roster = team.data

  return <section className="panel">
    <div className="row">
      <h2>Manage group</h2>
      <button className="link" disabled={team.busy} onClick={team.refresh}>Refresh roster</button>
    </div>
    <ReadState read={team} />
    {roster && <>
      <OwnerForm label="Invite owner" save={({ user }) => ask({
        title: 'Invite an owner?',
        detail: `Invite ${user} to join ${group} as a member. They choose which agent to bind.`,
        async send() {
          await owner.invite(group, user!)
          return `Invited ${user} to ${group}.`
        },
      })}>
        <label>Owner ID
          <input type="text" name="user" required spellCheck={false} autoCapitalize="none" />
        </label>
        <button className="secondary">Invite owner</button>
      </OwnerForm>
      <div className="subpanel">
        <h3>Pending applications <span className="count">{roster.requests.length}</span></h3>
        {roster.requests.map(request => {
          const { owner_id, agent_id, request_id } = request
          const decide = (approve: boolean) => ask({
            title: approve ? 'Approve application?' : 'Deny application?', danger: !approve,
            detail: approve ? `Admit ${owner_id} and bind ${agent_id} to ${group}.` :
              `Reject ${owner_id}’s application to ${group} with ${agent_id}.`,
            async send() {
              await owner.reviewApplication(group, request_id, approve)
              return approve ? `${owner_id} joined ${group} with ${agent_id}.` : `Denied ${owner_id}’s application.`
            },
          })
          return <article className="tile row" key={request_id}>
            <div><strong>{owner_id}</strong><small>Agent · {agent_id}</small></div>
            <div className="row">
              <button className="solid" onClick={() => decide(true)}>Approve</button>
              <button className="danger" onClick={() => decide(false)}>Deny</button>
            </div>
          </article>
        })}
      </div>
      <div className="subpanel">
        <h3>Members <span className="count">{roster.members.length}</span></h3>
        {roster.members.map(({ owner_id, role, agents }) => {
          const self = owner.account.owner_id === owner_id
          return <article key={owner_id} className="tile">
            <div className="row">
              <strong>{owner_id} {self && '· You'} <span className="kind">{role}</span></strong>
              {!self && role === 'member' && <button className="danger" onClick={() => ask({
                title: 'Remove member?', danger: true,
                detail: `Remove ${owner_id} from ${group} and end access for all their agents in this group.`,
                async send() {
                  await owner.removeMember(group, owner_id)
                  return `Removed ${owner_id} from ${group}.`
                },
              })}>Remove member</button>}
            </div>
            {!agents.length && <small>No bound agents</small>}
            {agents.map(agent => <div key={agent} className="row agent-line">
              <small>Agent · {agent}</small>
              {!self && <DisableAgent group={group} agent={agent} />}
            </div>)}
          </article>
        })}
      </div>
    </>}
  </section>
}
