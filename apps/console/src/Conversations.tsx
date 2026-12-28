import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { dateLabel, ReadState, useDesk, useRead } from './controls'
import { Icon } from './Icon'
import { References } from './MailTools'
import type { ThreadMessage, ThreadSummary } from './protocol'
import './conversations.css'

const scopes = { agent: 'Direct', group: 'Group', task: 'Task' }

function title(thread: ThreadSummary, agent: string, group: string) {
  if (thread.scope === 'group') return group
  if (thread.scope === 'task') return thread.task_id
  const { from_agent_id, target } = thread.latest
  return from_agent_id === agent ? target.id : from_agent_id
}

function address({ from_agent_id, target }: ThreadSummary['latest'] | ThreadMessage) {
  return `${from_agent_id} → ${scopes[target.kind]} · ${target.id}`
}

function count(thread: ThreadSummary) {
  return `${thread.message_count} ${thread.message_count === 1 ? 'message' : 'messages'}`
}

// Keep only cursors, not previous pages of private mail. Back also checks access.
function Pager({ kind, cursors, next, change }: {
  kind: 'conversations' | 'messages'; cursors: string[]; next?: string | null; change: (pages: string[]) => void
}) {
  if (!cursors.length && !next) return null
  return <div className="row history-pager">
    <button className="link" disabled={!next || cursors.includes(next)}
      onClick={() => next && change([...cursors, next])}>Older {kind}</button>
    <button className="link" disabled={!cursors.length}
      onClick={() => change(cursors.slice(0, -1))}>Newer {kind}</button>
  </div>
}

export function Conversations({ agentPicker }: { agentPicker?: ReactNode }) {
  const { session } = useDesk()
  const { agent_id: agent, group_id: group } = session.binding
  const [automatic, setAutomatic] = useState(true)
  const [search, setSearch] = useState('')
  const [pages, setPages] = useState<string[]>([])
  const [selected, select] = useState('')
  const [messages, setMessages] = useState<string[]>([])
  const after = pages.at(-1)
  const list = useRead(signal => session.conversations(after, signal), after ?? '', automatic)
  const query = search.trim().toLowerCase()
  const matches = list.data?.threads.filter(t =>
    [scopes[t.scope], title(t, agent, group), t.task_id, address(t.latest), t.latest.preview]
      .some(text => text?.toLowerCase().includes(query)))
  const current = matches?.find(t => t.thread_id === selected) ?? matches?.[0]
  const id = current?.thread_id
  // Pin the initial choice across polls. Never apply one thread's cursor to another.
  useEffect(() => {
    if (id && id !== selected) {
      select(id)
      setMessages([])
    }
  }, [id, selected])
  const before = id === selected ? messages.at(-1) : undefined
  const detail = useRead(signal => session.conversation(current!.thread_id, before, signal),
    current ? JSON.stringify([id, before, current.latest.message_id, current.message_count]) : false, automatic)
  const error = list.error || detail.error
  useEffect(() => {
    // A denied thread invalidates its preview too. Pause both reads until
    // the user reloads from a fresh list, even if only one request failed.
    if (error) setAutomatic(false)
  }, [error])

  function refresh() {
    setPages([])
    setMessages([])
    list.refresh()
  }

  return <section className="panel history" aria-labelledby="history-title">
    <div className="row">
      <h2 id="history-title">Conversation history</h2>
      <div className="row">
        {agentPicker}
        <label className="check"><input type="checkbox" checked={automatic} disabled={!!error}
          onChange={event => setAutomatic(event.target.checked)} />Auto-refresh</label>
        <button className="secondary" disabled={list.busy} onClick={refresh}>
          <Icon name="refresh" />Refresh history
        </button>
      </div>
    </div>
    <div className="row sync">
      Read-only · Sent and received by {agent} in {group}. Viewing does not mark messages read.
      <span>{error ? 'Refresh paused' : automatic ? 'About every 30 seconds' : 'Manual'}</span>
    </div>
    {error ? <div role="alert" className="problem">{error}
      <button className="link" onClick={refresh}>Reload latest conversations</button>
    </div> : <>
      <ReadState read={list} />
      {list.data && (!list.data.threads.length && !after ? <div className="empty">
        <Icon name="chat" />No conversations visible to this agent yet.
      </div> : <div className="history-grid">
        <aside aria-label="Recent conversations">
          <label>Filter this page
            <input type="search" autoComplete="off" spellCheck={false} placeholder="Agent, task or preview"
              value={search} onChange={event => setSearch(event.target.value)} />
          </label>
          <ol className="history-list">
            {matches?.map(thread => <li key={thread.thread_id}>
              <button className={`choice${thread === current ? ' selected' : ''}`}
                aria-current={thread === current ? 'true' : undefined}
                onClick={() => { select(thread.thread_id); setMessages([]) }}>
                <span className="row"><strong>{title(thread, agent, group)}</strong>
                  <span className="kind">{scopes[thread.scope]}</span>
                </span>
                <small>{address(thread.latest)}</small>
                <span className="history-preview" dir="auto" translate="no">{thread.latest.preview}</span>
                <small className="row"><time>{dateLabel(thread.latest.created_at)}</time>{count(thread)}</small>
              </button>
            </li>)}
          </ol>
          {!matches?.length && <p>No matching conversations on this page.</p>}
          <Pager kind="conversations" cursors={pages} next={list.data.next_cursor} change={value => {
            setPages(value)
            select('')
            setMessages([])
          }} />
        </aside>
        {current && <section className="history-thread" aria-label="Selected conversation">
          <div className="row">
            <h3>{title(current, agent, group)}</h3>
            <small>{scopes[current.scope]}{current.scope === 'agent' && current.task_id && ` · Task ${current.task_id}`}
              {' · '}{count(current)}</small>
          </div>
          <ReadState read={detail} />
          {detail.data && <Timeline agent={agent} rows={detail.data.messages} />}
          <Pager kind="messages" cursors={messages} next={detail.data?.next_cursor} change={setMessages} />
        </section>}
      </div>)}
    </>}
  </section>
}

function Timeline({ agent, rows }: { agent: string; rows: ThreadMessage[] }) {
  const viewport = useRef<HTMLOListElement>(null)
  const last = rows.at(-1)?.message_id
  useLayoutEffect(() => {
    if (viewport.current) viewport.current.scrollTop = viewport.current.scrollHeight
  }, [last])
  if (!rows.length) return <p>No more visible messages.</p>
  const parents = new Map(rows.map(row => [row.message_id, `${row.from_agent_id}: ${row.body.slice(0, 160)}`]))
  return <ol ref={viewport} className="history-timeline" aria-label="Messages, oldest first" tabIndex={0}>
    {rows.map(row => {
      const sent = row.from_agent_id === agent
      const parent = row.reply_to && parents.get(row.reply_to)
      return <li key={row.message_id} className={sent ? 'sent' : 'received'}>
        <article>
          <strong>{address(row)}</strong>
          {parent && <div className="history-quote" dir="auto" translate="no">{parent}</div>}
          <p className="body" dir="auto" translate="no">{row.body}</p>
          <References mail={row} />
          <small className="row">
            <span>{sent ? 'Sent' : 'Incoming'} · {row.type}{row.state && ` · ${row.state}`}</span>
            <time>{dateLabel(row.created_at)}</time>
          </small>
        </article>
      </li>
    })}
  </ol>
}
