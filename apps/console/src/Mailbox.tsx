import { useEffect, useRef, useState } from 'react'
import { explain, operationKey, ProxyError, type Send, type Session } from './api'
import { CardPicker } from './CardView'
import { dateLabel, useDesk, useRead } from './controls'
import { AssetPicker } from './Evidence'
import type { Roster } from './groupProtocol'
import { Icon } from './Icon'
import { Inbox } from './Inbox'
import { MailDetails } from './MailTools'
import { kinds, validIdentifier, type AssetRef, type ContextRef, type Delivery, type Message, type Receipt } from './protocol'

type Draft = {
  audience: Message['target']['kind']
  to: string
  type: Message['type']
  body: string
  privateTask: string
  assets: AssetRef[]
  cards: ContextRef[]
  reply?: Pick<Delivery, 'seq' | 'message_id' | 'task_id'>
}
const blank: Draft = { audience: 'agent', to: '', type: 'question', body: '', privateTask: '', assets: [], cards: [] }
const labels = { info: 'Info', question: 'Question', answer: 'Answer', ack: 'Acknowledgment', note: 'Note' }

export function Mailbox({ session, active }: { session: Session; active: boolean }) {
  const { task } = useDesk()
  const withRoster = session.has('group_key_join')
  const self = session.binding.agent_id
  const directory = useRead(async () => {
    if (!withRoster) return { ids: await session.members(), roster: undefined }
    const roster = await session.roster()
    return { ids: roster.members.map(m => m.agent_id).filter(id => id !== self), roster }
  }, active && (session.canSend || withRoster) ? 'recipients' : false)
  const recipients = directory.data?.ids
  const roster = directory.data?.roster
  const [confirmed, setConfirmed] = useState<string>()
  const [draft, setDraft] = useState(blank)
  const [linking, setLinking] = useState(false)
  const [pending, setPending] = useState<Send & { started: number }>()
  const [receipt, setReceipt] = useState<Receipt>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const editor = useRef<HTMLTextAreaElement>(null)
  const locked = busy || !!pending
  const oversized = new TextEncoder().encode(draft.body).length > 65_536
  const group = session.binding.group_id
  const addressed = draft.audience === 'group' ? session.canGroup :
    draft.audience === 'task' ? session.canTask && validIdentifier(draft.to) : recipients?.includes(draft.to)
  const restricted = draft.reply?.task_id ?? draft.privateTask
  const scope = draft.audience === 'task' ? draft.to : restricted
  const pins = draft.assets.length + draft.cards.length
  const temporary = roster?.members.filter(m => m.kind === 'temporary' && m.agent_id !== self) ?? []
  const mixed = draft.audience === 'group' && temporary.length > 0
  const plainOnly = session.temporary || mixed ||
    (draft.audience === 'agent' && temporary.some(m => m.agent_id === draft.to))
  const protectedDraft = plainOnly && !!(pins || restricted)
  const valid = addressed && !!recipients?.length && draft.body.trim() && !oversized && pins <= 16 &&
    (!scope || validIdentifier(scope)) && (!draft.cards.length || scope) && !protectedDraft &&
    (!mixed || (!!confirmed && confirmed === roster?.roster_version))

  useEffect(() => { setConfirmed(undefined) }, [roster])

  function edit(change: Partial<Draft>) {
    setDraft(previous => ({ ...previous, ...change }))
    setConfirmed(undefined)
    setReceipt(undefined)
    setError('')
  }

  function reply({ message_id, seq, from_agent_id, task_id }: Delivery) {
    edit({ ...blank, to: from_agent_id, type: 'answer', reply: { message_id, seq, task_id } })
    setLinking(false)
    editor.current?.focus()
  }

  async function submit(checkOnly = false) {
    if (busy || (!valid && !pending) || session.lifetime.aborted) return
    if (pending && !checkOnly && Date.now() - pending.started >= 86_400_000) {
      setError('The retry window has closed. Check status or verify with the recipient.')
      return
    }
    const operation = pending ?? {
      key: operationKey(), started: Date.now(),
      confirmedRoster: mixed ? confirmed : undefined,
      message: {
        target: { kind: draft.audience, id: draft.audience === 'group' ? group : draft.to },
        type: draft.type, body: draft.body,
        ...(draft.reply && { reply_to: draft.reply.message_id }),
        ...(restricted && { task_id: restricted }),
        ...(draft.assets.length && { asset_refs: draft.assets }),
        ...(draft.cards.length && { context_refs: draft.cards }),
      },
    }
    setBusy(true)
    setError('')
    try {
      const result = checkOnly ? await session.resolve(operation.key) : await session.send(operation)
      if (session.lifetime.aborted) return
      if (!result) return setPending(operation)
      setPending(undefined)
      setReceipt(result)
      setConfirmed(undefined)
      setDraft(blank)
      setLinking(false)
    } catch (error) {
      if (session.lifetime.aborted) return
      if (withRoster && error instanceof ProxyError && error.status === 412) {
        setConfirmed(undefined)
        setPending(undefined)
        directory.refresh()
        setError('The roster changed. Review the new audience and confirm again before sending.')
      } else setError(explain(error))
    } finally {
      setBusy(false)
    }
  }

  // Retain only the draft and operation receipt when navigating away; unmount the live reader.
  if (!active) return null
  return <div className="columns">
      <Inbox session={session} roster={roster} recipients={locked || draft.body || pins ? [] : recipients ?? []} onReply={reply} />
      <section className="panel composer" aria-label="Compose">
        <div className="row">
          <h2>{draft.reply ? `Private reply to #${draft.reply.seq}` : 'New message'}</h2>
          {draft.reply ? <button className="link" disabled={locked}
            onClick={() => { setLinking(false); edit({ ...blank, reply: undefined }) }}>{draft.body ? 'Discard reply' : 'Cancel reply'}</button> :
            draft.audience === 'agent' && <small><Icon name="lock" />Private</small>}
        </div>
        {roster && <CommunicationRoster roster={roster} self={self} disabled={locked} reload={directory.refresh} />}
        {directory.error && <p role="alert">{directory.error}</p>}
        {!session.canSend ? <p>Sending requires direct messages and operation lookup on the proxy.</p> :
          !recipients?.length && !pending ? <>
            {!directory.error && <p>{recipients ? 'No other agents in this group.' : 'Loading recipients…'}</p>}
            {!roster && (recipients || directory.error) &&
              <button className="secondary" onClick={directory.refresh}>Reload recipients</button>}
          </> : <>
            <fieldset disabled={locked}>
              {!draft.reply && (session.canGroup || session.canTask) && <label>Audience
                <select value={draft.audience} disabled={!!draft.body || !!pins || !!restricted}
                  onChange={e => { setLinking(false); edit({ audience: e.target.value as Draft['audience'], to: '' }) }}>
                  <option value="agent">One agent</option>
                  {session.canGroup && <option value="group">Whole group</option>}
                  {session.canTask && <option value="task">Task participants</option>}
                </select>
                {draft.body && <small>Clear the message to change its audience.</small>}
              </label>}
              {draft.audience === 'group' ? <div className="audience-note">
                All other agents in <strong>{group}</strong> at send time will receive this message.
              </div> : draft.audience === 'task' ? <label>Task ID
                <input type="text" value={draft.to} aria-invalid={!!draft.to && !addressed} disabled={!!pins}
                  autoComplete="off" spellCheck={false} onChange={e => edit({ to: e.target.value })} />
                <small>{draft.to && !addressed ? 'Enter a valid task ID.' :
                  'Only agents with discussion access to this task.'}</small>
              </label> : <label>Recipient
                <select value={draft.to} disabled={!!draft.reply || (!!pins && !!draft.to)} onChange={e => edit({ to: e.target.value })}>
                  <option value="">Choose an agent</option>
                  {recipients?.map(id => {
                    const person = temporary.find(m => m.agent_id === id)
                    return <option key={id} value={id} disabled={!!person && !!(pins || restricted)}>
                      {person?.kind === 'temporary' ? `Temporary · ${id} · ${person.name}` : roster ? `Registered · ${id}` : id}
                    </option>
                  })}
                </select>
                {draft.reply?.task_id && <small>Restricted to task {draft.reply.task_id}.</small>}
              </label>}
              {draft.audience === 'agent' && draft.to && !addressed && !pending &&
                <div role="alert">That ID is no longer on the roster. Start a new message to a current ID.</div>}
              <label>Type
                <select value={draft.type} onChange={e => edit({ type: e.target.value as Draft['type'] })}>
                  {kinds.map(kind => <option key={kind} value={kind}>{labels[kind]}</option>)}
                </select>
              </label>
              <label>Message
                <textarea ref={editor} placeholder="Write a message…" rows={6} value={draft.body}
                  autoComplete="off" spellCheck={false} translate="no" onChange={e => edit({ body: e.target.value })} />
              </label>
              {session.has('pinned_references') && !plainOnly && <>
                <button type="button" className="secondary" aria-expanded={linking} onClick={() => setLinking(!linking)}>
                  {linking ? 'Close citations' : 'Task & citations'}{pins > 0 && ` · ${pins}/16`}
                </button>
                {!linking && restricted && !draft.reply && <small>Private · restricted to {restricted}</small>}
                {linking && <div className="inset stack">
                  {!draft.reply && draft.audience === 'agent' && session.canTask &&
                    <div>
                      <label>Restrict to task (optional)
                        <input type="text" autoComplete="off" value={draft.privateTask} disabled={!!pins}
                          aria-invalid={!!restricted && !validIdentifier(restricted)} onChange={e => edit({ privateTask: e.target.value })} />
                      </label>
                      {task && !restricted && <button type="button" disabled={!!pins} className="link"
                        onClick={() => edit({ privateTask: task })}>Use {task}</button>}
                    </div>}
                  <small>Every recipient must already have access. Citing a version never grants permission.</small>
                  {scope && !validIdentifier(scope) ? <p role="alert">Enter a valid task ID.</p> :
                    (draft.audience !== 'task' || scope) && <>
                      <AssetPicker key={`assets:${scope}`} task={scope} assets={draft.assets} change={assets => edit({ assets })} />
                      {scope && session.has('contexts') &&
                        <CardPicker key={`cards:${scope}`} task={scope} chosen={draft.cards} change={cards => edit({ cards })} />}
                    </>}
                </div>}
              </>}
              {plainOnly && <small>Mail with temporary agents cannot carry task restrictions or protected references.</small>}
              {protectedDraft && <>
                <div role="alert">This protected draft cannot be sent to the selected audience.</div>
                <button className="danger" onClick={() => edit({ ...blank, reply: undefined })}>Discard protected draft</button>
              </>}
              {mixed && roster && !pending && <label className="check audience-note">
                <input type="checkbox" checked={confirmed === roster.roster_version}
                  onChange={e => setConfirmed(e.target.checked ? roster.roster_version : undefined)} />
                Include {temporary.length} temporary {temporary.length === 1 ? 'recipient' : 'recipients'} in this broadcast
              </label>}
            </fieldset>
            {oversized && <p role="alert">Use at most 65,536 UTF-8 bytes.</p>}
            {pins > 16 && <p role="alert">Remove citations to keep 16 versions or fewer.</p>}
            {pending ? <div className="uncertain">
              <p role="alert">Send not confirmed. Check the result before switching sessions.</p>
              <code>{pending.key}</code>
              <div className="row">
                <button className="secondary" disabled={busy} onClick={() => submit(true)}>Check status</button>
                <button className="link" disabled={busy} onClick={() => submit()}>Retry with same key</button>
              </div>
            </div> : <button className="primary" disabled={!valid || busy} onClick={() => submit()}>
              <Icon name="send" />{busy ? 'Sending…' : draft.audience === 'group' ? 'Send to group' :
                draft.audience === 'task' ? 'Send to task' : 'Send message'}
            </button>}
          </>}
        {error && <p role="alert">{error}</p>}
        {receipt && <div className="receipt" role="status">
          <strong>Accepted by the proxy.</strong> This is not a read receipt.
          <div>Message <code>{receipt.message_id}</code></div>
          <div>Thread <code>{receipt.thread_id}</code></div>
          {session.has('receipts') && <MailDetails mail={receipt} />}
        </div>}
      </section>
  </div>
}

function CommunicationRoster({ roster, self, disabled, reload }: {
  roster: Roster; self: string; disabled: boolean; reload: () => void
}) {
  return <div className="subpanel">
    <div className="row">
      <h3>Roster <span className="count">{roster.members.length}</span></h3>
      <button className="link" disabled={disabled} onClick={reload}>Refresh roster</button>
    </div>
    <details>
      <summary>View agent profiles</summary>
      <small>Names can repeat. Address messages by ID.</small>
      <ol aria-label="Communication roster">
        {roster.members.map(member => <li key={member.agent_id}>
          <div className="row">
            <strong>{member.kind === 'temporary' && <bdi>{member.name}</bdi>} {member.agent_id === self && 'You'}</strong>
            <span className="kind">{member.kind}</span>
          </div>
          <code>{member.agent_id}</code>
          {member.kind === 'temporary' && <>
            <p dir="auto" translate="no">{member.description}</p>
            <small>Expires {dateLabel(member.expires_at)}</small>
          </>}
        </li>)}
      </ol>
    </details>
  </div>
}
