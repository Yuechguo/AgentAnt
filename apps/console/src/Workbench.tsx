import { useRef, useState, type ReactNode } from 'react'
import * as v from 'valibot'
import { explain, type Session } from './api'
import { Cards } from './Cards'
import { dateLabel, Desk, OwnerNote, ReadState, useDesk, useRead, useWrites, type MailPage, type Page, type ResumeMail } from './controls'
import { Conversations } from './Conversations'
import { Evidence } from './Evidence'
import { Icon } from './Icon'
import { Library } from './Library'
import { Mailbox } from './Mailbox'
import { Models } from './Models'
import { uuid } from './protocol'
import { Sources } from './Sources'
import { Support } from './Support'
import { Tasks } from './Tasks'
import { WorkflowConsole } from './WorkflowConsole'

export function Workbench({ session, attachOwner, start = 'Mail', historyAgent }: {
  session: Session; attachOwner?: () => void; start?: MailPage; historyAgent?: ReactNode
}) {
  const { has, support, binding } = session
  const [page, setPage] = useState<Page>(support ? 'FDE support' : start)
  const [task, selectTask] = useState('')
  const [resumed, setResumed] = useState<ResumeMail>()
  const [owner, setOwner] = useState(false)
  const [entering, setEntering] = useState(false)
  const [error, setError] = useState('')
  const proof = useRef<HTMLInputElement>(null)
  const content = useRef<HTMLDivElement>(null)
  const { commit, locked, feedback, reset } = useWrites(session)
  const pages: Page[] = support ? ['FDE support'] : ['Mail']
  if (has('conversation_history')) pages.push('Conversations')
  if (has('tasks')) pages.push('Tasks & resume')
  if (has('workflows')) pages.push('Workflows')
  if (has('registry')) pages.push('Registry')
  if (has('contexts')) pages.push('Context cards')
  if (has('knowledge')) pages.push('Evidence', 'Sources')
  if (has('library')) pages.push('Library')
  if (has('model_controls')) pages.push('Private model')
  if (has('audit') || has('tasks') || has('bootstrap')) pages.push('Session')
  function open(next: Page, resume?: ResumeMail) {
    if (locked || !pages.includes(next)) return
    reset()
    setResumed(resume)
    setPage(next)
    content.current?.focus()
  }
  function addOwner() {
    if (session.temporary) return
    setError('')
    if (attachOwner) {
      attachOwner()
      setOwner(true)
      reset()
      return
    }
    setEntering(true)
    proof.current?.focus()
  }
  function changeProof(value?: string) {
    if (proof.current) proof.current.value = ''
    try {
      session.setOwner(value)
      setOwner(!!value)
      setEntering(false)
      reset()
    } catch (error) {
      setError(explain(error))
    }
  }

  return <Desk.Provider value={{ session, owner, addOwner, task, selectTask, resumed, open, locked, commit }}>
    <main className="wrap workbench">
      <div className="identity">
        <h1>{binding.agent_id}</h1>
        <span>Group <strong>{binding.group_id}</strong></span>
        {!session.temporary && (pages.length > 1 || has('experts')) && <button type="button" className="secondary owner" disabled={locked}
          aria-expanded={entering} onClick={() => owner ? changeProof() : entering ? setEntering(false) : addOwner()}>
          <Icon name="lock" />{owner ? 'Remove Owner proof' : attachOwner ? 'Use Owner login' : entering ? 'Cancel proof' : 'Owner proof'}
        </button>}
      </div>
      {entering && <form className="panel proof" autoComplete="off" onSubmit={event => {
        event.preventDefault()
        changeProof(proof.current?.value.trim())
      }}>
        <label>Owner login token
          <input ref={proof} autoFocus type="password" autoComplete="off" spellCheck={false} required
            onKeyDown={event => { if (event.key === 'Escape') setEntering(false) }} />
        </label>
        <button className="solid">Attach proof</button>
        <small>Use a separate synthetic Owner login, not a user proof. Held in memory for Owner requests only.
          The proxy verifies each action.</small>
        {error && <p role="alert">{error}</p>}
      </form>}
      {pages.length > 1 && <nav aria-label="Workspace">
        {pages.map(name => <button key={name} aria-current={page === name ? 'page' : undefined}
          disabled={locked} onClick={() => open(name)}>{name}</button>)}
      </nav>}
      {feedback}
      <div tabIndex={-1} className="workspace-page" ref={content} aria-label={page}>
        {!support && <Mailbox session={session} active={page === 'Mail'} />}
        {page === 'Conversations' && (has('conversation_history') ? <Conversations agentPicker={historyAgent} /> :
          <p role="alert">Conversation history is no longer available on this proxy. Reconnect to continue.</p>)}
        {page === 'Tasks & resume' && <Tasks />}
        {(page === 'Workflows' || page === 'Registry') && <WorkflowConsole key={page} page={page} />}
        {page === 'Context cards' && <Cards />}
        {page === 'Evidence' && <Evidence />}
        {page === 'Sources' && <Sources />}
        {page === 'Library' && <Library />}
        {page === 'Private model' && <Models />}
        {page === 'Session' && <SessionPanel intranet={!!attachOwner} />}
        {support && (has('experts') ? <Support /> : <section className="panel"><h2>FDE support</h2>
          <p>This proxy does not advertise expert support. Switch to an authorized support session on a compatible proxy.</p>
        </section>)}
      </div>
    </main>
  </Desk.Provider>
}

const audit = v.object({ events: v.array(v.object({ operation: v.string(), request_id: uuid, at: v.string() })) })

function SessionPanel({ intranet }: { intranet: boolean }) {
  const { session, owner, commit } = useDesk()
  const identity = useRead(session.identity)
  const id = identity.data
  const history = useRead(() => session.get('audit', 'audit', audit, true), owner && session.has('audit') && 'audit')
  return <div className="columns">
    <section className="panel">
      <div className="row"><h2>Session details</h2>
        <button className="secondary" onClick={identity.refresh}>Reload</button>
      </div>
      <ReadState read={identity} />
      {id && <dl>
        <dt>Workspace</dt><dd>{id.workspace_id}</dd>
        <dt>Owner</dt><dd>{id.owner_id}</dd>
        <dt>Agent</dt><dd>{id.agent_id} · membership {id.membership_epoch}</dd>
        <dt>Group</dt><dd>{id.group_id} · policy {id.policy_rev}</dd>
        <dt>Device</dt><dd>{id.device_id}</dd>
        <dt>Session</dt><dd><code>{id.session_id}</code></dd>
        <dt>Inbox view</dt><dd><code>{id.view_id}</code></dd>
      </dl>}
      <p>{intranet ? 'Close the Workbench to revoke this session and discard its drafts.' :
        'Switch sessions to clear temporary credentials and drafts. Switching does not revoke the server session.'}</p>
      <p>Missing an action? Check this group's permissions and the proxy version. Optional features require separate approval.</p>
      {session.has('receipts') && <div className="subpanel">
        <h3>Mail automation</h3>
        <p>The console never starts automatic processing. An Owner can stop an existing processing grant.</p>
        <OwnerNote />
        <div className="actions"><button className="danger" disabled={!owner} onClick={() =>
          commit('Stop mail automation', session.prepare('receipts', 'mail_stop', 'inbox/automation/stop',
            v.object({ status: v.literal('notify_only') }), { owner: true, body: {} }), history.refresh,
          'Stop processing for this binding, including existing holders. Notifications can continue.')}>Stop automation</button></div>
      </div>}
    </section>
    {session.has('audit') && <section className="panel">
      <div className="row"><h2>My recent operations</h2>
        {owner && <button className="link" onClick={history.refresh}>Refresh records</button>}
      </div>
      <OwnerNote />
      <ReadState read={history} />
      {history.data && (!history.data.events.length ? <p>No events for this membership.</p> :
        <ol>{history.data.events.map(event => <li key={event.request_id}>
          <strong>{event.operation}</strong><small>{dateLabel(event.at)}</small>
          <code>{event.request_id}</code>
        </li>)}</ol>)}
    </section>}
  </div>
}
