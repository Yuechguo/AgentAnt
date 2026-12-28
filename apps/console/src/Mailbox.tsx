import { useEffect, useRef, useState } from 'react'
import { explain, operationKey, type Send, type Session } from './api'
import { CardPicker } from './CardView'
import { useDesk } from './controls'
import { AssetPicker } from './Evidence'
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
  const [recipients, setRecipients] = useState<string[]>()
  const [draft, setDraft] = useState(blank)
  const [linking, setLinking] = useState(false)
  const [pending, setPending] = useState<Send & { started: number }>()
  const [receipt, setReceipt] = useState<Receipt>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const editor = useRef<HTMLTextAreaElement>(null)
  const directory = useRef(0)
  const locked = busy || !!pending
  const oversized = new TextEncoder().encode(draft.body).length > 65_536
  const group = session.binding.group_id
  const addressed = draft.audience === 'group' ? session.canGroup :
    draft.audience === 'task' ? session.canTask && validIdentifier(draft.to) : recipients?.includes(draft.to)
  const restricted = draft.reply?.task_id ?? draft.privateTask
  const scope = draft.audience === 'task' ? draft.to : restricted
  const pins = draft.assets.length + draft.cards.length
  const valid = addressed && draft.body.trim() && !oversized && pins <= 16 &&
    (!scope || validIdentifier(scope)) && (!draft.cards.length || scope)

  async function loadMembers() {
    const request = ++directory.current
    setError('')
    setRecipients(undefined)
    try {
      const members = await session.members()
      if (request === directory.current) setRecipients(members)
    } catch (error) {
      if (request === directory.current && !session.lifetime.aborted) setError(explain(error))
    }
  }

  useEffect(() => {
    if (active && session.canSend) void loadMembers()
    return () => { directory.current++ }
  }, [session, active])

  function edit(change: Partial<Draft>) {
    setDraft(previous => ({ ...previous, ...change }))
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
      setDraft(blank)
      setLinking(false)
    } catch (error) {
      if (!session.lifetime.aborted) setError(explain(error))
    } finally {
      setBusy(false)
    }
  }

  // Retain only the draft and operation receipt when navigating away; unmount the live reader.
  if (!active) return null
  return <div className="columns">
      <Inbox session={session} recipients={locked || draft.body || pins ? [] : recipients ?? []} onReply={reply} />
      <section className="panel composer" aria-label="Compose">
        <div className="row">
          <h2>{draft.reply ? `Private reply to #${draft.reply.seq}` : 'New message'}</h2>
          {draft.reply ? <button className="link" disabled={locked}
            onClick={() => { setLinking(false); edit({ ...blank, reply: undefined }) }}>{draft.body ? 'Discard reply' : 'Cancel reply'}</button> :
            draft.audience === 'agent' && <small><Icon name="lock" />Private</small>}
        </div>
        {!session.canSend ? <p>Sending requires direct messages and operation lookup on the proxy.</p> :
          !recipients?.length && !pending ? <>
            {!error && <p>{recipients ? 'No other agents in this group.' : 'Loading recipients…'}</p>}
            {(recipients || error) && <button className="secondary" onClick={loadMembers}>Reload recipients</button>}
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
                  {recipients?.map(id => <option key={id}>{id}</option>)}
                </select>
                {draft.reply?.task_id && <small>Restricted to task {draft.reply.task_id}.</small>}
              </label>}
              <label>Type
                <select value={draft.type} onChange={e => edit({ type: e.target.value as Draft['type'] })}>
                  {kinds.map(kind => <option key={kind} value={kind}>{labels[kind]}</option>)}
                </select>
              </label>
              <label>Message
                <textarea ref={editor} placeholder="Write a message…" rows={6} value={draft.body}
                  autoComplete="off" spellCheck={false} translate="no" onChange={e => edit({ body: e.target.value })} />
              </label>
              {session.has('pinned_references') && <>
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
