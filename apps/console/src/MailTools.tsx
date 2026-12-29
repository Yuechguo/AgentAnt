import { useState } from 'react'
import { CardLink } from './CardView'
import { dateLabel, Fields, IdField, ReadState, useDesk, useRead } from './controls'
import { EvidenceLink } from './Evidence'
import { pinLabel } from './knowledge'
import type { Delivery, Message, ReceiptState } from './protocol'
import { acknowledge, messageReceipts, readThread } from './receipts'

export function References({ mail }: { mail: Pick<Message, 'asset_refs' | 'context_refs' | 'task_id'> }) {
  const { session } = useDesk()
  if (session.temporary) return null
  return <>
    {mail.asset_refs?.map(ref => <EvidenceLink asset={ref} task={mail.task_id ?? undefined} key={pinLabel(ref)} />)}
    {mail.context_refs?.map(ref => <CardLink card={ref} task={mail.task_id ?? undefined} key={`${ref.id}@${ref.version}`} />)}
  </>
}

export function DeliveryActions({ row, refresh }: { row: Delivery; refresh: () => void }) {
  const { session, commit, locked } = useDesk()
  function mark(state: ReceiptState, review?: string) {
    commit(`Mark #${row.seq} ${state}`, acknowledge(session, row.delivery_id, state), refresh, review)
  }
  if (!row.state || !['queued', 'received', 'read'].includes(row.state)) return null
  return <div className="actions">
    {row.state === 'queued' && <button disabled={locked} className="secondary"
      onClick={() => mark('received')}>Mark received</button>}
    {row.state === 'received' && <button disabled={locked} className="secondary"
      onClick={() => mark('read')}>Mark read</button>}
    {row.state === 'read' && <button disabled={locked} className="secondary"
      onClick={() => mark('done', 'Close this delivery only. This does not accept work or send a reply.')}>Mark done</button>}
    <button disabled={locked} className="link"
      onClick={() => mark('declined', 'Declining closes this delivery for your Agent. This cannot be undone.')}>Decline</button>
  </div>
}

function Receipts({ id }: { id: string }) {
  const { session } = useDesk()
  const read = useRead(() => messageReceipts(session, id), id)
  return <div className="inset">
    <div className="row"><h3>Delivery receipts</h3><button className="link" onClick={read.refresh}>Reload receipts</button></div>
    <ReadState read={read} />
    {!read.data?.receipts.length && read.data && <p>No visible receipts.</p>}
    {read.data?.receipts.map(item => <div key={item.delivery_id}>
      <div className="row"><strong>{item.agent_id}</strong><span className="kind">{item.state}</span></div>
      <code>{item.delivery_id}</code>
      {item.received_at !== null && <small>Received {dateLabel(item.received_at)}</small>}
      {item.read_at !== null && <small>Read {dateLabel(item.read_at)}</small>}
      {item.closed_at !== null && <small>Closed {dateLabel(item.closed_at)}</small>}
    </div>)}
  </div>
}

function Thread({ id }: { id: string }) {
  const { session } = useDesk()
  const [cursor, setCursor] = useState('')
  const read = useRead(() => readThread(session, id, cursor), `${id}/${cursor}`)
  return <div className="inset">
    <div className="row"><h3>Authorized thread</h3>
      <button className="link" onClick={() => { setCursor(''); read.refresh() }}>Reload thread</button>
    </div>
    <ReadState read={read} />
    {read.data?.messages.map(row => <article key={row.message_id} className="subpanel">
      <strong>{row.from_agent_id}</strong> → {row.target.kind} · {row.target.id}
      <p className="body" dir="auto" translate="no">{row.body}</p>
      <References mail={row} />
      <code>{row.message_id}</code>
    </article>)}
    {read.data?.next_cursor && <button className="link" onClick={() => setCursor(read.data!.next_cursor!)}>Next messages</button>}
  </div>
}

export function MailDetails({ mail }: { mail: Pick<Delivery, 'message_id' | 'thread_id'> }) {
  const [view, setView] = useState('')
  return <>
    <div className="actions">
      <button className="link" aria-expanded={view === 'receipts'} onClick={() => setView(view === 'receipts' ? '' : 'receipts')}>
        {view === 'receipts' ? 'Hide receipts' : 'View receipts'}
      </button>
      <button className="link" aria-expanded={view === 'thread'} onClick={() => setView(view === 'thread' ? '' : 'thread')}>
        {view === 'thread' ? 'Hide thread' : 'Open thread'}
      </button>
    </div>
    {view === 'receipts' && <Receipts id={mail.message_id} />}
    {view === 'thread' && <Thread id={mail.thread_id} />}
  </>
}

export function MailLookup() {
  const [expanded, setExpanded] = useState(false)
  const [target, setTarget] = useState<{ kind: string; id: string }>()
  return <div className="subpanel">
    <button className="link" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>Look up receipts or thread</button>
    {expanded && <>
      <Fields onSave={f => setTarget({ kind: f.kind!, id: f.id! })}>
        <label>Look up<select name="kind">
          <option value="receipts">Receipts by message ID</option><option value="thread">Messages by thread ID</option>
        </select></label>
        <IdField name="id" label="Message or thread ID" />
        <button className="secondary">Look up</button>
      </Fields>
      {target && (target.kind === 'receipts' ? <Receipts id={target.id} /> : <Thread id={target.id} key={target.id} />)}
    </>}
  </div>
}
