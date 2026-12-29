import { useEffect, useRef, useState } from 'react'
import { explain, ProxyError, type Session } from './api'
import { Fields, IdField, useDesk } from './controls'
import type { Roster } from './groupProtocol'
import { Icon } from './Icon'
import { DeliveryActions, MailDetails, MailLookup, References } from './MailTools'
import type { Delivery } from './protocol'

type Props = {
  session: Session
  recipients: string[]
  roster?: Roster
  onReply: (delivery: Delivery) => void
}

export function Inbox({ session, recipients, roster, onReply }: Props) {
  const { task, resumed } = useDesk()
  const receipts = session.has('receipts')
  const [pending, setPending] = useState(!!resumed)
  const [scope, setScope] = useState(resumed?.task ?? '')
  const [filtering, setFiltering] = useState(false)
  const [rows, setRows] = useState<Delivery[]>()
  const [error, setError] = useState('')
  const [automatic, setAutomatic] = useState(true)
  const [busy, setBusy] = useState(false)
  const [live, setLive] = useState(false)
  const refresh = useRef(() => {})

  useEffect(() => {
    if (!session.canRead) return
    const stream = new AbortController()
    const stopped = () => stream.signal.aborted || session.lifetime.aborted
    let loading = false, queued = false, listening = false
    let lastId = resumed?.cursor

    // Collapse overlapping hints into one trailing read. Only a fresh inbox may supply text.
    async function sync() {
      if (stopped()) return
      if (loading) { queued = true; return }
      loading = true
      setBusy(true)
      do {
        queued = false
        try {
          const deliveries = await session.inbox({ pending, task_id: scope })
          if (stopped()) return
          setRows(deliveries)
          setError('')
        } catch (error) {
          if (stopped()) return
          setRows(undefined)
          setError(explain(error))
        }
      } while (queued)
      loading = false
      setBusy(false)
    }

    async function listen() {
      if (!session.canStream || listening || stopped()) return
      listening = true
      try {
        await session.events(stream.signal, lastId, () => setLive(true), id => {
          lastId = id
          void sync()
        })
      } catch (error) {
        if (error instanceof ProxyError && (error.status === 410 || !error.status)) lastId = undefined
      }
      if (stopped()) return
      listening = false
      setLive(false)
      void sync()
    }

    refresh.current = sync
    setLive(false)
    void sync()
    let timer: number | undefined
    if (automatic) {
      void listen()
      window.addEventListener('focus', sync)
      // Reconcile even on a quiet stream, and retry dropped subscriptions at the next poll.
      timer = window.setInterval(() => { void sync(); void listen() }, 25_000 + Math.random() * 5_000)
    }
    return () => {
      stream.abort()
      window.clearInterval(timer)
      window.removeEventListener('focus', sync)
    }
  }, [session, automatic, pending, scope, resumed])

  function select(next: boolean, id: string) {
    setFiltering(false)
    if (pending === next && id === scope) return
    setRows(undefined)
    setError('')
    setPending(next)
    setScope(id)
  }

  if (!session.canRead) return <section className="panel"><h2>Inbox</h2><p>The proxy does not support inbox access.</p></section>
  return <section className="panel inbox" aria-label="Inbox">
    <div className="row">
      <h2>Inbox {rows && <span className="count">{rows.length}</span>}</h2>
      <button className="secondary" disabled={busy} onClick={() => refresh.current()}>
        <Icon name="refresh" />Refresh
      </button>
    </div>
    <div className="row sync">
      <label><input type="checkbox" checked={automatic} onChange={e => setAutomatic(e.target.checked)} />Auto-refresh</label>
      <span role="status" className={live ? 'live' : ''}>{!automatic ? 'Manual' : live ? 'Live' : 'Polling'}</span>
    </div>
    {receipts && <>
      <div className="row mail-filters">
        <div className="pills">
          <button aria-pressed={!pending} onClick={() => select(false, scope)}>All mail</button>
          <button aria-pressed={pending} onClick={() => select(true, scope)}>Pending</button>
        </div>
        {scope && <button className="link" onClick={() => select(pending, '')}>Clear task · {scope}</button>}
        {!session.temporary &&
          <button className="link" aria-expanded={filtering} onClick={() => setFiltering(!filtering)}>Filter by task</button>}
      </div>
      {filtering && <Fields onSave={f => select(pending, f.task!)}>
        <IdField label="Inbox task" name="task" initial={scope || task} />
        <button className="secondary">Apply task filter</button>
      </Fields>}
      <small>Reading here or sending a reply never closes a delivery.</small>
    </>}
    {error ? <p role="alert">{error}</p> : !rows?.length ?
      <div className="empty"><Icon name="inbox" />{rows ? pending ? 'No pending deliveries.' : 'Your inbox is empty.' : 'Checking your inbox…'}</div> :
      <ol aria-busy={busy}>
        {rows.map(row => <li key={row.delivery_id}>
          <div className="row">
            <strong>{row.from_agent_id}</strong>
            {roster?.members.some(m => m.agent_id === row.from_agent_id && m.kind === 'temporary') &&
              <span className="kind">Temporary</span>}
            <span className="kind">{row.type}</span>
            {row.state && <span className="kind">{row.state}</span>}
            <small>#{row.seq}</small>
          </div>
          <small>
            {row.target?.kind === 'group' ? `Group · ${row.target.id}` :
              row.target?.kind === 'task' ? `Task · ${row.target.id}` :
              row.task_id ? `Private · Task ${row.task_id}` : 'Private'}
          </small>
          <p className="body" dir="auto" translate="no">{row.body}</p>
          <References mail={row} />
          <div className="row">
            <details>
              <summary>Message details</summary>
              Message <code>{row.message_id}</code><br />
              Thread <code>{row.thread_id}</code>
              <br />Delivery <code>{row.delivery_id}</code>
              {row.reply_to && <><br />Reply to <code>{row.reply_to}</code></>}
              {receipts && <MailDetails mail={row} />}
            </details>
            {recipients.includes(row.from_agent_id) && <button className="link" onClick={() => onReply(row)}>
              {row.target && row.target.kind !== 'agent' ? 'Reply privately' : 'Reply'}
            </button>}
          </div>
          {receipts && <DeliveryActions row={row} refresh={() => refresh.current()} />}
        </li>)}
      </ol>}
    {receipts && <MailLookup />}
  </section>
}
