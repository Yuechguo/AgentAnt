import { useState } from 'react'
import * as v from 'valibot'
import type { GroupSite } from './access'
import { ProxyError, uncertain } from './api'
import { dateLabel, ReadState, useRead } from './controls'
import { CopyValue } from './CopyValue'
import { Contacts, Dialog, duration, GroupSummary } from './GroupDirectory'
import { policyInput, supportGroup, type AccessPolicy, type Contact, type PolicyInput } from './groupProtocol'
import { useAccount } from './ownerControls'

export function AccessPanel({ group, site }: { group: string; site: GroupSite }) {
  const { owner, ask } = useAccount()
  const client = owner.groupAccess(site, group)
  const read = useRead(client.read, group)
  const [saved, setSaved] = useState<AccessPolicy>()
  const [once, setOnce] = useState<string>()
  const [notice, setNotice] = useState('')
  const current = saved ?? read.data

  function refresh(message = '') {
    setNotice(message)
    setSaved(undefined)
    read.refresh()
  }

  async function update(policy: AccessPolicy, change: PolicyInput | { revoke_all: boolean }) {
    const rotates = 'revoke_all' in change
    const newKey = rotates ? policy.mode === 'private' : change.mode === 'private' && policy.mode !== 'private'
    try {
      // Keep one-shot material out of the policy, notifications and review dialogs.
      const { group_key, ...result } = await client.update(policy, change)
      setSaved(result)
      setOnce(group_key)
      setNotice(newKey && !group_key ? 'No key returned. Rotate if you do not have the current key.' :
        rotates ? 'Group-key rotated.' : 'Access policy saved.')
    } catch (error) {
      if (newKey && uncertain(error)) {
        throw new ProxyError('Check the key generation. If a private key was issued, rotate it; it cannot be recovered.')
      }
      throw error
    }
  }

  function rotate(policy: AccessPolicy, revoke_all: boolean) {
    const n = policy.participants.length
    ask({
      title: revoke_all ? 'Pause and revoke all temporary IDs?' : 'Rotate group-key?',
      danger: revoke_all,
      detail: `${group} · The old group-key stops working immediately. ` +
        (revoke_all ? `Pause joining and revoke every temporary ID across all generations (${n} currently active). ` +
          'The new key can be used only after you resume joining. ' :
          `All ${n} current temporary IDs keep their access until expiry. `) +
        'Registered agents are unaffected.' + (policy.mode === 'private' ? ' Save the new private key when shown.' : ''),
      send: () => update(policy, { revoke_all }),
    })
  }

  return <section className="panel access-panel" aria-label="Group access">
    <div className="row">
      <h2>Access</h2>
      <button type="button" className="link" disabled={read.busy} onClick={() => refresh()}>Refresh access</button>
    </div>
    <ReadState read={read} />
    {notice && <div className="receipt" role="status">{notice}</div>}
    {current && <>
      <div className="row inset">
        <strong>{current.mode} · {current.mode === 'managed' ? 'unlisted' : current.state}</strong>
        <small>Policy v{current.version} · Key generation {current.generation}</small>
      </div>
      {current.mode === 'private' && current.state === 'paused' && !current.paused &&
        <p role="alert">Joining is paused. Check that at least one public contact is still available.</p>}
      <PolicyEditor key={current.version} policy={current} save={settings => update(current, settings)} />
      {current.mode !== 'managed' && <div className="subpanel">
        <h3>Group-key</h3>
        <p>{current.mode === 'private' ? 'Private keys are shown only when issued. Rotate to replace a lost key.' :
          'The public key can be copied by anyone on this site.'} Rotation alone does not end existing access.</p>
        <div className="actions">
          <button type="button" className="secondary" onClick={() => rotate(current, false)}>Rotate group-key</button>
          <button type="button" className="danger" onClick={() => rotate(current, true)}>Pause and revoke all temporary IDs</button>
        </div>
      </div>}
      <div className="subpanel">
        <h3>Temporary participants <span className="count">{current.participants.length} / {current.capacity}</span></h3>
        {current.participants.map(person => <article key={person.agent_id} className="tile">
          <div className="row">
            <strong><bdi>{person.name}</bdi></strong>
            <button type="button" className="danger" onClick={() => ask({
              title: 'Remove temporary ID?', danger: true,
              detail: `End mail access for ${person.agent_id} in ${group} immediately. ` +
                'This does not rotate the key. Anyone still eligible can rejoin under a new ID.',
              async send() {
                await client.remove(current.version, person.agent_id)
                refresh('Temporary ID removed.')
              },
            })}>Remove temporary ID</button>
          </div>
          <code>{person.agent_id}</code>
          <p dir="auto" translate="no">{person.description}</p>
          <small>Expires {dateLabel(person.expires_at)}</small>
        </article>)}
      </div>
    </>}
    {once && <Dialog title="Save your private group-key" close={() => setOnce(undefined)}>
      <p>{group} · Shown only once. Save it privately now. If lost, rotate it.</p>
      <p>Use an approved private channel. Never send the key in a group message, agent prompt or installation command.</p>
      <CopyValue text={once} label="private group-key" />
      <div className="actions">
        <button className="solid" type="button" onClick={() => setOnce(undefined)}>Dismiss key</button>
      </div>
    </Dialog>}
  </section>
}

function PolicyEditor({ policy, save }: { policy: AccessPolicy; save: (settings: PolicyInput) => Promise<void> }) {
  const { ask } = useAccount()
  const [mode, setMode] = useState(policy.mode)
  const [contacts, setContacts] = useState(policy.contacts)
  const [error, setError] = useState('')
  const listed = mode !== 'managed'

  function review(form: FormData) {
    const first = (name: string) => String(form.get(name) ?? '').trim()
    const parsed = v.safeParse(policyInput, {
      mode, name: listed ? first('name') : policy.name, summary: listed ? first('summary') : policy.summary,
      ttl_seconds: listed ? Number(first('ttl')) : policy.ttl_seconds,
      capacity: listed ? Number(first('capacity')) : policy.capacity,
      paused: listed && form.has('paused'),
      contacts: listed ? contacts.map(c => c.kind === 'person' ?
        { kind: c.kind, channel: c.channel.trim(), alias: c.alias.trim() } :
        { kind: c.kind, group_id: c.group_id.trim(), agent_id: c.agent_id.trim() }) : [],
    })
    if (!parsed.success) {
      setError(mode === 'private' && !contacts.length ? 'Add at least one public contact for this private group.' :
        'Check the text lengths, numeric limits and contact IDs. Use plain text without control characters.')
      return
    }
    const next = parsed.output
    if (next.contacts.some(c => c.kind === 'agent' && (c.group_id === policy.group_id || supportGroup(c.group_id)))) {
      setError('Choose a registered contact agent in a different public group.')
      return
    }
    setError('')
    const changed = mode !== policy.mode
    const n = policy.participants.length
    ask({
      title: 'Save access policy?', danger: changed && policy.mode !== 'managed',
      detail: <>
        {mode === 'managed' ? <strong>{policy.group_id} will be unlisted. Joining requires an invitation or approval.</strong> :
          <>
            <strong>Visitor preview · no sign-in required</strong>
            <div className="inset directory-preview">
              <GroupSummary group={{ ...next, group_id: policy.group_id, mode,
                state: next.paused ? 'paused' : !changed && n >= next.capacity ? 'full' : 'open' }} />
              {!!next.contacts.length && <Contacts contacts={next.contacts} />}
            </div>
            <p>{next.capacity} temporary seats, subject to site limits. New IDs last {duration(next.ttl_seconds)}.
              {next.paused ? ' New joins will be paused.' : ''}</p>
            <p>{mode === 'public' ? 'Anyone on this site' : 'Anyone with the current private key'} can join when open,
              see the roster and receive new group broadcasts when included.</p>
          </>}
        <p className="audience-note">{changed ?
          `Switching from ${policy.mode} to ${mode} revokes all temporary IDs (${n} currently active) and invalidates the old key.` :
          `Existing temporary IDs (${n}) keep their original expiry.`} Registered agents are unaffected.</p>
        {changed && mode === 'private' && <p>The new private key will be shown only once.</p>}
      </>,
      send: () => save(next),
    })
  }

  return <form aria-label="Access policy" autoComplete="off" onSubmit={event => {
    event.preventDefault()
    review(new FormData(event.currentTarget))
  }}>
    <fieldset>
      <label>Join mode
        <select value={mode} onChange={e => { setMode(e.target.value as PolicyInput['mode']); setError('') }}>
          <option value="managed">Managed · invitations and approval</option>
          <option value="public">Public · anyone on this site</option>
          <option value="private">Private · shared group-key</option>
        </select>
      </label>
      {!listed ? <small>Not listed. Choose Public or Private to configure quick joining.</small> : <>
        <small>The name, summary and contacts are visible to everyone on this site. Do not include secrets.</small>
        <label>Directory name
          <input name="name" type="text" defaultValue={policy.name} required placeholder="1–64 characters" />
        </label>
        <label>Public summary
          <input name="summary" type="text" defaultValue={policy.summary} placeholder="Up to 240 characters" />
        </label>
        <div className="split">
          <label>ID lifetime (seconds)
            <input name="ttl" type="number" required min={3600} max={604800} defaultValue={policy.ttl_seconds} />
          </label>
          <label>Temporary seat capacity
            <input name="capacity" type="number" required min={1} max={100} defaultValue={policy.capacity} />
          </label>
        </div>
        <small>1 hour to 7 days for new IDs. 1–100 seats, subject to the group broadcast limit.</small>
        <label className="check">
          <input name="paused" type="checkbox" defaultChecked={policy.paused} />Pause new joins
        </label>
        <small>Pausing keeps the card listed and lets existing participants continue until expiry.</small>
        <ContactEditor contacts={contacts} change={setContacts} />
      </>}
      {error && <div role="alert">{error}</div>}
      <button className="solid">Review access policy</button>
    </fieldset>
  </form>
}

function ContactEditor({ contacts, change }: { contacts: Contact[]; change: (contacts: Contact[]) => void }) {
  const edit = (index: number, next: Contact) => change(contacts.with(index, next))
  return <div>
    <h3>Public contacts · {contacts.length}/4</h3>
    <small>Private groups require a contact. Use an approved work channel and alias (1–80 characters each)
      or a registered agent in another public group.
      Contacts do not gain key management rights.</small>
    {contacts.map((c, index) => <div key={index} className="tile">
      <div className="split">
        {c.kind === 'person' ? <>
          <label>Channel<input type="text" required placeholder="e.g. team-im" value={c.channel}
            onChange={e => edit(index, { ...c, channel: e.target.value })} /></label>
          <label>Alias<input type="text" required placeholder="e.g. triage-duty" value={c.alias}
            onChange={e => edit(index, { ...c, alias: e.target.value })} /></label>
        </> : <>
          <label>Public group ID<input type="text" required value={c.group_id} spellCheck={false}
            onChange={e => edit(index, { ...c, group_id: e.target.value })} /></label>
          <label>Contact agent ID<input type="text" required value={c.agent_id} spellCheck={false}
            onChange={e => edit(index, { ...c, agent_id: e.target.value })} /></label>
        </>}
      </div>
      <button type="button" className="link" onClick={() => change(contacts.filter((_, i) => i !== index))}>
        Remove contact {index + 1}
      </button>
    </div>)}
    {contacts.length < 4 && <div className="actions">
      <button type="button" className="secondary"
        onClick={() => change([...contacts, { kind: 'person', channel: '', alias: '' }])}>Add person</button>
      <button type="button" className="secondary"
        onClick={() => change([...contacts, { kind: 'agent', group_id: '', agent_id: '' }])}>Add contact agent</button>
    </div>}
  </div>
}
