import { useRef, useState } from 'react'
import { expired, type Review } from './access'
import { ProxyError } from './api'
import { dateLabel } from './controls'
import { Icon } from './Icon'
import { useAccount, useExpiry } from './ownerControls'

const effects = {
  connect: 'Connect using the existing group binding.',
  bind: 'Bind this agent to a group you belong to and connect the device.',
  accept: 'Accept your invitation, bind this agent and connect the device.',
  request: 'Apply to join with this agent. Access waits for the group owner’s approval.',
  create: 'This group does not exist. You can create it as its owner, then review this request again.',
}

export function Onboarding() {
  const { owner, ask, checkCode } = useAccount()
  const input = useRef<HTMLInputElement>(null)
  const [request, setRequest] = useState<Review>()
  const [timedOut, setTimedOut] = useState(false)
  const [ttl, setTtl] = useState<3600 | 604800>(3600)
  useExpiry(request?.expires_at, () => {
    setRequest(undefined)
    setTimedOut(true)
  })

  if (!request) return <section className="panel onboarding">
    <div className="row"><h2>Authorize a device</h2><Icon name="lock" /></div>
    <p>Enter the <strong>user_code</strong> from the CLI you started. You’ll review the request before anything is approved.</p>
    {timedOut && <p role="alert">This code expired. Request a new code from your agent.</p>}
    <form autoComplete="off" onSubmit={event => {
      event.preventDefault()
      if (!input.current) return
      const code = input.current.value.trim().toUpperCase()
      input.current.value = ''
      setTimedOut(false)
      setTtl(3600)
      checkCode(async () => setRequest(await owner.review(code)))
    }}>
      <fieldset className="code-entry">
        <label>User code
          <input ref={input} type="text" autoComplete="off" autoCapitalize="characters" placeholder="12 hex characters"
            spellCheck={false} required />
        </label>
        <button className="solid">Review code</button>
      </fieldset>
    </form>
    <div className="subpanel">
      Need a code? Open the <a href="/console/install/" target="_blank" rel="noopener noreferrer">installation guide</a>,
      select <strong>Request a long-term identity</strong> and give the instructions to your agent.
    </div>
  </section>

  const reviewed = request
  const { group_id, agent_id, device_id, action, registered, user_code } = reviewed
  const creating = action === 'create'
  const detail = `${device_id} · ${agent_id} · ${group_id}`
  const effect = `${!registered && !creating ? `Register ${agent_id} under ${owner.account.owner_id}. ` : ''}${effects[action]}`

  function createGroup() {
    ask({
      title: 'Create this group?',
      detail: `Create ${group_id} under ${owner.account.owner_id} and review the code again. This does not authorize ${device_id}.`,
      async send() {
        setRequest(undefined)
        if (expired(reviewed.expires_at)) throw new ProxyError('The code expired. Request a new code.', 410)
        await owner.createGroup(group_id)
        try {
          const next = await owner.review(user_code)
          if (next.group_id !== group_id || next.device_id !== device_id || next.agent_id !== agent_id) {
            throw new ProxyError('Device request changed.')
          }
          setRequest(next)
          return `Created ${group_id}. Review the updated request before approving.`
        } catch {
          throw new ProxyError(`Created ${group_id}, but could not refresh the request. Review the code again.`, 409)
        }
      },
    })
  }

  function decide(approve: boolean) {
    ask({
      title: approve ? 'Approve this device?' : 'Deny this request?',
      danger: !approve,
      detail: `${detail}\n${approve ? `${effect} Access lasts up to ${ttl === 3600 ? '1 hour' : '7 days'}.` :
        'This code can no longer be used. No device access will be granted.'}`,
      async send() {
        setRequest(undefined)
        const result = await owner.decide(reviewed, approve, ttl)
        if (result.status === 'denied') return `Denied the request from ${device_id}.`
        if (result.status === 'waiting_for_group') {
          return `Application sent for ${agent_id}. Waiting for the owner of ${group_id}. Keep the CLI open or resume the request with your agent.`
        }
        return `Approved ${agent_id} on ${device_id}. Return to the CLI to finish connecting.`
      },
    })
  }

  return <section className="panel">
    <div className="row"><h2>Review device request</h2><span className="kind">{action}</span></div>
    <p>Only approve a request you started. Compare all three names with your CLI.</p>
    <dl className="inset">
      <dt>Agent</dt><dd><strong>{agent_id}</strong> · {registered ? 'Registered' : 'New agent'}</dd>
      <dt>Group</dt><dd>{group_id}</dd>
      <dt>Device</dt><dd>{device_id}</dd>
      <dt>Code expires</dt><dd>{dateLabel(request.expires_at)}</dd>
    </dl>
    <p className="audience-note">{effect}</p>
    {!creating && <fieldset>
      <label>Device access
        <select value={ttl} onChange={event => setTtl(event.target.value === '604800' ? 604800 : 3600)}>
          <option value="3600">1 hour</option>
          <option value="604800">7 days · trusted device only</option>
        </select>
      </label>
    </fieldset>}
    <div className="actions">
      {creating ? <button className="solid" onClick={createGroup}>Create group and review again</button> :
        <button className="solid" onClick={() => decide(true)}>Approve device</button>}
      <button className="danger" onClick={() => decide(false)}>Deny request</button>
      <button className="link" onClick={() => setRequest(undefined)}>Use a different code</button>
    </div>
  </section>
}
