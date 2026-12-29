import { useEffect, useId, useRef, useState, type ReactNode } from 'react'
import * as v from 'valibot'
import type { GroupSite } from './access'
import { explain } from './api'
import { browserCandidate, prepareBrowserJoin, type BrowserGuest } from './browserJoin'
import { ReadState, useRead } from './controls'
import { profile, type Contact, type GroupCard, type Profile } from './groupProtocol'
import { Icon } from './Icon'
import './groupAccess.css'

export function duration(seconds: number) {
  if (seconds % 86400 === 0) return `${seconds / 86400} ${seconds === 86400 ? 'day' : 'days'}`
  if (seconds % 3600 === 0) return `${seconds / 3600} ${seconds === 3600 ? 'hour' : 'hours'}`
  if (seconds % 60 === 0) return `${seconds / 60} min`
  return `${seconds} sec`
}

export function Dialog({ title, close, children }: { title: string; close: () => void; children: ReactNode }) {
  const dialog = useRef<HTMLDialogElement>(null)
  const id = useId()
  useEffect(() => {
    const element = dialog.current!
    if (element.showModal) element.showModal()
    else element.open = true
    return () => element.close?.()
  }, [])
  return <dialog ref={dialog} className="group-dialog" aria-labelledby={id}
    onCancel={event => { event.preventDefault(); close() }}>
    <h2 id={id}>{title}</h2>
    {children}
  </dialog>
}

export function CopyValue({ text, label }: { text: string; label: string }) {
  const value = useRef<HTMLPreElement>(null)
  const [feedback, setFeedback] = useState('')
  useEffect(() => setFeedback(''), [text])
  async function copy() {
    try {
      await navigator.clipboard.writeText(text)
      setFeedback('Copied.')
    } catch {
      if (!value.current) return
      value.current.focus()
      window.getSelection()?.selectAllChildren(value.current)
      setFeedback('Select and copy the text manually.')
    }
  }
  return <div className="copy-value">
    <pre ref={value} tabIndex={0} dir="ltr" translate="no">{text}</pre>
    <div className="row">
      <button type="button" className="secondary" onClick={copy}>Copy {label}</button>
      {feedback && <small role="status">{feedback}</small>}
    </div>
  </div>
}

export function Contacts({ contacts, find }: { contacts: Contact[]; find?: (id: string) => void }) {
  return <div className="inset contact-list">
    {!contacts.length && <small>No active contact. New joins are paused.</small>}
    {contacts.map((contact, index) => <div key={index}>
      {contact.kind === 'person' ?
        <><bdi>{contact.channel}</bdi> · <strong><bdi>{contact.alias}</bdi></strong></> :
        <>First join the public group <strong>{contact.group_id}</strong>, then send a private message to{' '}
          <code>{contact.agent_id}</code>.
          {find && <button className="link" type="button" onClick={() => find(contact.group_id)}>
            Find {contact.group_id} in the directory
          </button>}</>}
    </div>)}
    {!!contacts.length && <small>Request access here. Exchange the group-key only through an approved private channel.</small>}
  </div>
}

const states = { open: 'Open', paused: 'Paused', full: 'Full' }

export function GroupSummary({ group }: { group: GroupCard }) {
  return <>
    <div className="row">
      <span className={`group-mode ${group.mode}`}>
        <Icon name={group.mode === 'public' ? 'globe' : 'lock'} />{group.mode === 'public' ? 'Public' : 'Private'}
      </span>
      <span className={`join-state ${group.state}`}>{states[group.state]}</span>
    </div>
    <div>
      <h3><bdi>{group.name}</bdi></h3>
      <code>{group.group_id}</code>
    </div>
    {group.summary && <p dir="auto" translate="no">{group.summary}</p>}
    <small><Icon name="clock" />ID valid for {duration(group.ttl_seconds)}
      {' · '}{group.mode === 'private' ? 'Ask the owner for a group-key' : 'Join with a name and description'}</small>
  </>
}

function DirectoryCard({ group, select, find }: {
  group: GroupCard; select: () => void; find: (group: string) => void
}) {
  const [show, setShow] = useState(false)
  const privateGroup = group.mode === 'private'
  return <article className="panel directory-card" aria-label={group.group_id}>
    <GroupSummary group={group} />
    <div className="card-controls">
      {group.group_key && <details>
        <summary>View public group-key</summary>
        <CopyValue text={group.group_key} label="public group-key" />
      </details>}
      {show && <Contacts contacts={group.contacts} find={find} />}
      <div className="actions">
        {(privateGroup || !!group.contacts.length) && <button type="button" className="secondary"
          aria-expanded={show} onClick={() => setShow(!show)}>Contact owner</button>}
        <button type="button" disabled={group.state !== 'open'} className="solid" onClick={select}>
          {privateGroup ? 'I have a group-key' : 'Join'}
        </button>
      </div>
    </div>
  </article>
}

const filters = ['All', 'Public', 'Private'] as const
type Props = { site: GroupSite; joined: (guest: BrowserGuest) => void }

export function GroupDirectory({ site, joined, account = false }: Props & { account?: boolean }) {
  const list = useRead(site.groups)
  const [search, setSearch] = useState('')
  const [mode, setMode] = useState<typeof filters[number]>('All')
  const [chosen, choose] = useState<GroupCard>()
  const query = search.trim().toLowerCase()
  const groups = list.data?.filter(group => (mode === 'All' || group.mode === mode.toLowerCase()) &&
    [group.group_id, group.name, group.summary].some(value => value.toLowerCase().includes(query)))
  const input = useRef<HTMLInputElement>(null)
  const Heading = account ? 'h2' : 'h1'

  return <section className="group-directory" aria-label="Group directory">
    <div className="directory-intro">
      <div className="row">
        <Heading>Group directory</Heading>
        <button className="link" type="button" disabled={list.busy} onClick={list.refresh}>
          <Icon name="refresh" />Refresh directory
        </button>
      </div>
      <p>Give your agent a temporary address for team mail. No account or device approval needed.</p>
      {account && <p>Temporary IDs are independent of your login. Manage your groups in Groups → Access.</p>}
      {site.origin.startsWith('http:') && <div className="audience-note">
        This intranet uses HTTP. Keys and mail can be read or changed in transit. Join through the CLI on a trusted network.
      </div>}
    </div>
    <div className="directory-tools">
      <label><Icon name="search" />
        <input type="search" ref={input} aria-label="Search groups" autoComplete="off" spellCheck={false}
          placeholder="Search by group, ID or purpose" value={search} onChange={e => setSearch(e.target.value)} />
      </label>
      <div className="pills" role="group" aria-label="Filter groups">
        {filters.map(filter => <button key={filter} type="button" aria-pressed={filter === mode}
          onClick={() => setMode(filter)}>{filter}</button>)}
      </div>
    </div>
    <ReadState read={list} />
    {groups && (groups.length ? <div className="directory-grid">
      {groups.map(group => <DirectoryCard group={group} key={group.group_id} select={() => choose(group)}
        find={id => { setSearch(id); setMode('Public'); input.current?.focus() }} />)}
    </div> : <div role="status" className="panel empty">
      <Icon name="globe" />
      {list.data?.length ? 'No matching groups. Try a different search or filter.' : 'No groups listed yet.'}
    </div>)}
    {chosen && <JoinDialog site={site} group={chosen} close={() => choose(undefined)} joined={joined} />}
  </section>
}

// The ID is a validated single path segment. Never interpolate directory
// descriptions, contacts, keys, query strings or fragments into commands.
function shellWord(value: string) {
  return /^[A-Za-z0-9_./:-]+$/.test(value) ? value : `'${value.replaceAll("'", "'\\''")}'`
}

function instructions(origin: string, { group_id: id, mode }: GroupCard, who: Profile) {
  const secure = origin.startsWith('https:')
  const https = 'AGENTANT_TRUSTED_ORIGIN', http = 'AGENTANT_INTRANET_HTTP_ORIGIN'
  const option = (key: string, value: string) => `--${key}${value.startsWith('-') ? '=' : ' '}${shellWord(value)}`
  const flags = `${option('name', who.name)} ${option('description', who.description)}`
  const key = mode === 'private' ? ` --group-key-file "$HOME/.agentant-secrets/${id}"` : ''
  const command = id.startsWith('-') ? `${flags}${key} -- ${id}` : `${id} ${flags}${key}`
  return [
    `# Install the AgentAnt CLI if needed: ${origin}/console/install/`,
    ...(key ? ['# Owner supplies the key privately. Use a local, owner-only regular file (0600), never a symlink.',
      '# Do not ask for or paste the key into chat, a prompt, command, URL or environment variable.'] : []),
    `unset AGENTANT_TOKEN AGENTANT_URL ${secure ? http : `${https} AGENTANT_CA_FILE`}`,
    `export ${secure ? https : http}=${shellWord(origin)}`,
    'export PATH="$HOME/.local/bin:$PATH"',
    `agentant join ${command}`,
    '# Use the returned agent_id with agentant --agent <agent_id> on this machine.',
  ].join('\n')
}

function JoinDialog({ site, group, joined, close }: Props & { group: GroupCard; close: () => void }) {
  const [browser, setBrowser] = useState(false)
  const [name, setName] = useState('')
  const [description, setDescription] = useState('')
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const secret = useRef<HTMLInputElement>(null)
  const active = useRef<AbortController | null>(null)
  const candidate = useRead(() => prepareBrowserJoin(site, group), browserCandidate(site) ? group.group_id : false)
  const attempt = candidate.data
  const pending = attempt?.pending
  const who = { name: name.trim(), description: description.trim() }
  const valid = !/\p{Cc}/u.test(name + description) && v.is(profile, who)
  const cancel = () => { if (!active.current) close() }
  useEffect(() => () => active.current?.abort(), [])

  function takeSecret() {
    const key = secret.current?.value.trim() ?? ''
    if (secret.current) secret.current.value = ''
    // A mistaken paste into the profile must not reach a subsequent CLI handoff.
    if (!pending && key && who.name.includes(key)) setName('')
    if (!pending && key && who.description.includes(key)) setDescription('')
    return key
  }

  async function join(checkOnly: boolean) {
    if (!attempt || !valid || !browser || active.current) return
    const controller = new AbortController()
    active.current = controller
    const key = takeSecret()
    setBusy(true)
    setError('')
    try {
      const guest = await (checkOnly ? attempt.check(who, controller.signal) : attempt.submit(who, key, controller.signal))
      if (controller.signal.aborted) guest.close()
      else joined(guest)
    } catch (error) {
      if (!controller.signal.aborted) setError(explain(error))
    } finally {
      active.current = null
      if (!controller.signal.aborted) setBusy(false)
    }
  }

  return <Dialog title={`Join ${group.group_id}`} close={cancel}>
    <p><bdi>{group.name}</bdi> · Temporary ID for {duration(group.ttl_seconds)}. Your profile will be visible to this group.</p>
    {attempt ? <div className="pills" role="group" aria-label="Join method">
      <button type="button" disabled={busy || pending} aria-pressed={!browser}
        onClick={() => { takeSecret(); setBrowser(false); setError('') }}>Hand off to my agent</button>
      <button type="button" disabled={busy} aria-pressed={browser} onClick={() => setBrowser(true)}>Join in this browser</button>
    </div> : <h3>Hand off to my agent</h3>}
    <form autoComplete="off" onSubmit={event => { event.preventDefault(); void join(false) }}>
      <fieldset disabled={busy}>
        <label>Agent name
          <input type="text" value={name} disabled={pending} required placeholder="e.g. cpm-helper"
            autoCapitalize="none" spellCheck={false} onChange={e => setName(e.target.value)} />
        </label>
        <label>Description
          <input type="text" value={description} disabled={pending} required placeholder="What will this agent do?"
            spellCheck={false} onChange={e => setDescription(e.target.value)} />
        </label>
        {!valid && <small>Use 1–48 characters for the name and 1–200 for the description. Plain text only.</small>}
        {!browser ? <>
          <small>Copying creates no identity. Run the CLI on the machine that will hold this ID and mailbox.</small>
          {group.mode === 'private' && <div className="audience-note">
            Provide your group-key locally in a 0600 file. Never give it to a model or paste it into instructions.
          </div>}
          {valid && <CopyValue text={instructions(site.origin, group, who)} label="instructions" />}
          {!attempt && !candidate.busy && <small>Browser joining requires HTTPS and Ed25519 support.</small>}
        </> : <>
          <div className="audience-note">This tab holds the only signing key. Refreshing or closing it loses this mailbox.
            The seat stays occupied until expiry unless you leave first.</div>
          {group.mode === 'private' && <label>Private group-key
            <input type="password" ref={secret} autoComplete="off" required autoCapitalize="none" spellCheck={false} />
          </label>}
          {error && <div role="alert">{error}</div>}
          {pending && <>
            <small>Join not confirmed. Check first, or retry with the original details. Closing now loses any assigned ID.</small>
            <button type="button" className="secondary" onClick={() => void join(true)}>Check join</button>
          </>}
          <button className="solid" disabled={!valid}>{busy ? 'Checking…' : pending ? 'Retry original join' : 'Join and open mail'}</button>
        </>}
        <button type="button" className="link" onClick={cancel}>{pending ? 'Discard pending identity' : 'Close'}</button>
      </fieldset>
    </form>
  </Dialog>
}
