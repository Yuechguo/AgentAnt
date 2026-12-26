import { useState } from 'react'
import * as v from 'valibot'
import { CardView } from './CardView'
import { dateLabel, Fields, IdField, ReadState, useDesk, useRead } from './controls'
import { EvidenceLink } from './Evidence'
import { pinLabel } from './knowledge'
import { Discussion, Plans } from './Plans'
import { identifier } from './protocol'
import { bootstrap, myTasks, taskDetails, type Task } from './tasks'
import { Work } from './Work'

const created = v.object({ task_id: identifier, status: v.literal('created') })

export function Tasks() {
  const { session, task, selectTask } = useDesk()
  const [cursor, setCursor] = useState('')
  const [creating, setCreating] = useState(false)
  const list = useRead(() => myTasks(session, cursor), cursor)
  function choose(id: string) {
    setCreating(false)
    selectTask(id)
  }
  return <div className="columns sidebar">
    <section className="panel">
      <div className="row"><h2>My tasks</h2>
        <button className="link" onClick={() => { setCursor(''); list.refresh() }}>Refresh tasks</button>
      </div>
      <ReadState read={list} />
      {list.data?.tasks.length === 0 && <p>No visible tasks. Create one or ask the lead for an invitation.</p>}
      {list.data?.tasks.map(row => <button key={row.task_id} onClick={() => choose(row.task_id)}
        className={`choice ${!creating && task === row.task_id ? 'selected' : ''}`}>
        <span className="row">{row.task_id}<span className="kind">{row.status}</span></span>
        <small>{row.role} · {dateLabel(row.updated_at)}</small>
        {!!row.my_items?.length && <small>My work: {row.my_items.join(', ')}</small>}
      </button>)}
      {list.data?.next_cursor && <button className="link" onClick={() => setCursor(list.data!.next_cursor!)}>More tasks</button>}
      <div className="actions"><button className="secondary" onClick={() => setCreating(true)}>New task</button></div>
    </section>
    <section className="panel">
      {creating ? <NewTask onCreate={id => { choose(id); setCursor(''); list.refresh() }} /> :
        task ? <TaskPanel key={task} reloadList={list.refresh} /> : <>
          <h2>Pick up where you left off</h2>
          <p>Choose a task to see the plan, work items and handoffs. Resume opens an authorized snapshot without claiming work.</p>
        </>}
    </section>
  </div>
}

function NewTask({ onCreate }: { onCreate: (id: string) => void }) {
  const { session, commit } = useDesk()
  const members = useRead(session.members)
  const [roles, setRoles] = useState<Record<string, string>>({})
  const byRole = (role: string) => members.data?.filter(id => roles[id] === role) ?? []
  const participants = [session.binding.agent_id, ...byRole('participant')]
  const observers = byRole('observer')
  const valid = participants.length >= 2 && participants.length <= 16 && observers.length <= 16
  return <>
    <h2>New task</h2>
    <p>You are included as lead. Choose participants from at least two Owners. Observers see status only.</p>
    <ReadState read={members} />
    {members.data && <Fields onSave={fields => {
      if (!valid) return
      const body = { task_id: fields.task, participants, observers }
      commit('Create task', session.prepare('tasks', 'create_task', 'tasks', created, { body }),
        result => onCreate(result.task_id), <p>{body.task_id} · Participants: {participants.join(', ')}.
          Observers: {observers.join(', ') || 'none'}. No one is assigned automatically.</p>)
    }}>
      <IdField label="New task ID" name="task" hint="window-check" />
      <div className="split">{members.data.map(id => <label key={id}>{id}
        <select value={roles[id] ?? ''} onChange={e => setRoles({ ...roles, [id]: e.target.value })}>
          <option value="">Not invited</option><option value="participant">Participant</option>
          <option value="observer">Status only</option>
        </select>
      </label>)}</div>
      <small>{participants.length}/16 participants · {observers.length}/16 observers. Add at least one other participant.</small>
      <button className="solid" disabled={!valid}>Review task</button>
    </Fields>}
  </>
}

function TaskPanel({ reloadList }: { reloadList: () => void }) {
  const { session, task, open } = useDesk()
  const [section, setSection] = useState('Overview')
  const detail = useRead(() => taskDetails(session, task), section !== 'Resume' && task)
  const snapshot = useRead(() => bootstrap(session, task), section === 'Resume' && task)
  const data = snapshot.data?.task ?? detail.data
  function reload() {
    if (section === 'Resume') snapshot.refresh()
    else detail.refresh()
    reloadList()
  }
  return <>
    <div className="row"><h2>{task} {data && <span className="kind">{data.status}</span>}</h2>
      <button className="secondary" onClick={reload}>Reload task</button>
    </div>
    {data?.role === 'participant' && <div className="pills actions">
      {['Overview', 'Discussion', 'Plans', 'Work & handoff', ...(session.has('bootstrap') ? ['Resume'] : [])]
        .map(view => <button key={view} aria-pressed={section === view} onClick={() => setSection(view)}>{view}</button>)}
    </div>}
    <ReadState read={detail} /><ReadState read={snapshot} />
    {snapshot.error && <button className="link" onClick={() => setSection('Overview')}>Back to overview</button>}
    {data?.role === 'observer' && <p>Status only · updated {dateLabel(data.updated_at)}. No discussion or work grant.</p>}
    {data?.role === 'participant' && <>
      {section === 'Overview' && <>
        <TaskSummary data={data} />
        <div className="actions">
          {session.has('contexts') && <button className="secondary" onClick={() => open('Context cards')}>Task cards</button>}
          {session.has('receipts') && <button className="secondary" onClick={() => open('Mail', { task })}>My pending mail</button>}
        </div>
      </>}
      {section === 'Discussion' && <Discussion data={data} refresh={reload} />}
      {section === 'Plans' && <Plans data={data} refresh={reload} />}
      {section === 'Work & handoff' && <Work data={data} refresh={reload} />}
      {snapshot.data && <Resume data={snapshot.data} />}
    </>}
  </>
}

function TaskSummary({ data }: { data: Task }) {
  return <>
    <dl>
      <dt>Lead</dt><dd>{data.lead_id}</dd>
      <dt>Participants</dt><dd>{data.participants?.join(', ')}</dd>
      <dt>Observers</dt><dd>{data.observers?.join(', ') || 'None'}</dd>
      <dt>My work</dt><dd>{data.my_items?.join(', ') || 'No active claims'}</dd>
      <dt>Updated</dt><dd>{dateLabel(data.updated_at)}</dd>
    </dl>
    <h3>Current plans</h3>
    {!data.plans?.length && <p>No plan yet. Start with introductions and rounds in Discussion.</p>}
    {data.plans?.map(plan => <article className="tile" key={plan.topic_id}>
      <div className="row"><strong>{plan.topic_id} · {plan.plan_rev}</strong><span className="kind">{plan.status}</span></div>
      <p className="body">{plan.body}</p>
      <small>Owners confirmed: {plan.agreed_by.join(', ') || 'none'}{plan.provisioned && ' · provisioned fixture'}</small>
    </article>)}
    <h3 className="subpanel">Work items</h3>
    {!data.items?.length && <p>None yet. New work requires an agreed plan.</p>}
    {data.items?.map(item => <article key={item.item_id} className="tile">
      <div className="row"><strong>{item.item_id} · {item.assignee_id ?? 'Unassigned'}</strong><span className="kind">{item.state}</span></div>
      <small>{item.plan_rev} · item v{item.item_version} · assignment {item.assignment_epoch}</small>
      <p>{item.brief}</p>
      {item.pause_reason && <p className="audience-note">{item.pause_reason}</p>}
    </article>)}
  </>
}

function Resume({ data }: { data: Awaited<ReturnType<typeof bootstrap>> }) {
  const { session, open } = useDesk()
  return <>
    <p>Read-only snapshot · policy {data.policy_rev}. No messages acknowledged or actions replayed.</p>
    {!data.knowledge_available && <p role="status" className="audience-note">Knowledge degraded. Only confirmed facts are shown.</p>}
    <div className="actions">
      <strong>{data.unread} unread · {data.pending} pending</strong>
      {session.has('receipts') && <button className="secondary"
        onClick={() => open('Mail', { task: data.task_id, cursor: data.event_cursor ?? undefined })}>Open pending mail</button>}
    </div>
    <TaskSummary data={data.task} />
    <h3 className="subpanel">Latest handoffs</h3>
    {!data.cards.length && <p>No shared card is available.</p>}
    {data.cards.map(item => <article key={item.id} className="tile"><CardView data={item.card} /></article>)}
    <h3 className="subpanel">Pinned skills</h3>
    {!data.skills.length && <p>No skills pinned.</p>}
    {data.skills.map(skill => <div key={pinLabel(skill)} className="tile">
      <strong>{skill.name}</strong> · {skill.trigger}<EvidenceLink asset={skill} task={data.task_id} />
    </div>)}
    <details className="subpanel"><summary>Snapshot identifiers</summary>
      View <code>{data.view_id}</code><br />Notification cursor <code>{data.event_cursor ?? 'none'}</code>
    </details>
  </>
}
