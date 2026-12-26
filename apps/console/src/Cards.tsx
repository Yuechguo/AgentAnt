import { useState } from 'react'
import { Agents } from './Agents'
import { ProxyError, segment } from './api'
import { CardBody, CardView } from './CardView'
import { delta, listCards, published, revoked, sharedFields, type Card, type CardContent } from './contexts'
import { dateLabel, Fields, IdField, ReadState, useDesk, useRead } from './controls'
import { AssetPicker } from './Evidence'
import { pinLabel } from './knowledge'
import { Choices } from './Plans'
import type { AssetRef } from './protocol'
import { Sharing } from './Sharing'
import { myTasks, taskDetails } from './tasks'

export function Cards() {
  const { session, task, selectTask } = useDesk()
  const options = useRead(() => myTasks(session), session.has('tasks') && 'mine')
  return <div className="stack">
    <section className="panel">
      <div className="row">
        <h2>Context cards</h2>
        <div className="pills">
          {options.data?.tasks.filter(t => t.role === 'participant').map(entry =>
            <button key={entry.task_id} aria-pressed={task === entry.task_id}
              onClick={() => selectTask(entry.task_id)}>{entry.task_id}</button>)}
        </div>
      </div>
      <ReadState read={options} />
      {!task && <p>Choose a discussion task to view current snapshots, readers and requests.</p>}
      <details className="subpanel">
        <summary>Open another task by ID</summary>
        <Fields onSave={f => selectTask(f.task!)}>
          <IdField label="Task ID" name="task" />
          <button className="secondary">Open task cards</button>
        </Fields>
      </details>
    </section>
    {task && <TaskCards key={task} />}
  </div>
}

function TaskCards() {
  const { session, task, commit } = useDesk()
  const [cursor, setCursor] = useState('')
  const [editor, setEditor] = useState<Card | 'new'>()
  const [sharing, setSharing] = useState(false)
  const [receipt, setReceipt] = useState('')
  const read = useRead(() => listCards(session, task, cursor), cursor)
  function refresh() {
    setCursor('')
    setEditor(undefined)
    read.refresh()
  }
  function revoke(card: Card) {
    const path = `contexts/${segment(card.context_id)}`
    commit('Revoke card', session.prepare('contexts', 'revoke_context', path, revoked, {
      method: 'DELETE', ifMatch: `"${card.version}"`,
    }), () => { setReceipt(''); refresh() },
    `Withdraw ${card.context_id} at v${card.version}, including every revision and grant. Dependent mail may disappear.`)
  }
  if (editor) return <CardEditor previous={editor === 'new' ? undefined : editor}
    close={() => setEditor(undefined)} saved={ref => { setReceipt(ref); refresh() }} />
  return <section className="panel">
    <div className="row">
      <h2>{task}</h2>
      <div className="pills">
        <button className="link" onClick={refresh}>Reload cards</button>
        <button className="secondary" aria-pressed={sharing} disabled={!sharing && !read.data}
          onClick={() => setSharing(!sharing)}>
          {sharing ? 'View snapshots' : 'Readers & requests'}
        </button>
      </div>
      <button className="solid" disabled={!read.data} onClick={() => setEditor('new')}>New card</button>
    </div>
    {receipt && <p role="status">Published <code>{receipt}</code></p>}
    <ReadState read={read} />
    {sharing ? <Sharing cards={read.data?.contexts ?? []} changed={read.refresh} /> : <>
      <p>Latest accessible versions. Private mail and model history are never copied into a card.</p>
      {read.data?.contexts.length === 0 && <p>No visible cards for this task.</p>}
      <div className="split">{read.data?.contexts.map(card => <article className="tile" key={card.context_id}>
        <CardView data={card} />
        {card.mode === 'follow' && <Changes card={card} />}
        {!card.partial && card.author_agent_id === session.binding.agent_id && <div className="actions">
          <button className="secondary" onClick={() => setEditor(card)}>New revision</button>
          <button className="danger" onClick={() => revoke(card)}>Revoke card</button>
        </div>}
      </article>)}</div>
    </>}
    {read.data?.next_cursor && <button className="link" onClick={() => setCursor(read.data!.next_cursor!)}>More cards</button>}
  </section>
}

function Changes({ card }: { card: Card }) {
  const { session } = useDesk()
  const [after, setAfter] = useState('')
  const read = useRead(async () => {
    const result = await session.get('contexts',
      `contexts/${segment(card.context_id)}/changes?after=${encodeURIComponent(after)}`, delta)
    if (result.context_id !== card.context_id || result.task_id !== card.task_id ||
        result.group_id !== card.group_id || result.grant_id !== card.grant_id) {
      throw new ProxyError('The follow grant changed. Reload cards before comparing fields.')
    }
    return result
  }, after || false)
  return <details className="subpanel">
    <summary>Compare followed fields</summary>
    <Fields onSave={f => { setAfter(f.after!); read.refresh() }}>
      <label>After version<input name="after" type="number" min="0" required defaultValue={card.version} /></label>
      <button className="secondary">Check changes</button>
    </Fields>
    <ReadState read={read} />
    {read.data && <>
      <p>v{read.data.version} · {read.data.reset ? 'Prior version unavailable. Replace older fields.' :
        Object.keys(read.data.changes).length ? 'Changed fields' : 'No changes'}</p>
      <CardBody data={read.data.changes} task={card.task_id} />
    </>}
  </details>
}

const listFields = ['constraints', 'decisions', 'hypotheses', 'negative_results', 'open_questions'] as const
const lines = (text?: string) => text?.split('\n').map(s => s.trim()).filter(Boolean) ?? []

function CardEditor({ previous, close, saved }: { previous?: Card; close: () => void; saved: (ref: string) => void }) {
  const { session, task, commit } = useDesk()
  const [kind, setKind] = useState('private')
  const [readers, setReaders] = useState<string[]>([])
  const [assets, setAssets] = useState<AssetRef[]>([])
  const [facts, setFacts] = useState(previous?.facts ?? [])
  const members = useRead(() => taskDetails(session, task), kind !== 'private' && session.has('tasks') && task)
  const participants = members.data?.participants?.filter(id => id !== session.binding.agent_id)
  const allowed = kind === 'private' || (kind === 'agents'
    ? !!readers.length && (!session.has('tasks') || readers.every(id => participants?.includes(id)))
    : !!participants?.length)
  const refs = [...previous?.refs ?? [], ...assets]
  const unique = refs.filter(ref => refs.filter(item => item.asset_id === ref.asset_id).length === 1)
  const broken = facts.some(fact => fact.ref && !unique.some(ref => ref.asset_id === fact.ref))
  function preview(f: Record<string, string>) {
    const audience = kind === 'agents' ? { kind, ids: readers } : kind === 'task' ? { kind } : undefined
    const content: CardContent = { goal: f.goal!, plan_rev: f.plan || undefined, progress: f.progress || undefined,
      next: f.next || undefined, facts, refs, ...Object.fromEntries(listFields.map(key => [key, lines(f[key])])) }
    const body = { task_id: task, ...content, audience, context_id: previous?.context_id,
      ttl_seconds: previous ? undefined : Number(f.ttl) }
    const action = session.prepare('contexts', 'publish_context', 'contexts', published, { body,
      target: previous ? `contexts/${previous.context_id}` : 'contexts',
      ifMatch: previous ? `"${previous.version}"` : undefined })
    commit('Publish snapshot', action, result => saved(`${result.context_id}@${result.version}`), <>
      <p>{task} · {previous ? `After v${previous.version} · expires ${dateLabel(previous.expires_at)}` : `${f.ttl} seconds`}</p>
      <p>New readers: {kind === 'private' ? 'none' : kind === 'task'
        ? `task participants (${participants?.join(', ')})` : readers.join(', ')}. No forwarding.</p>
      {previous && <p className="audience-note">Existing field followers retain their authorized updates.</p>}
      <CardBody data={content} task={task} />
    </>)
  }
  return <section className="panel">
    <div className="row"><h2>{previous ? `Revise ${previous.context_id} · v${previous.version}` : `New card · ${task}`}</h2>
      <button className="link" onClick={close}>Cancel editing</button>
    </div>
    <Fields onSave={preview}>
      <div className="split">
        <div className="stack">
          <label>Goal<textarea name="goal" className="compact" required maxLength={4096} defaultValue={previous?.goal} /></label>
          <IdField label="Plan revision (optional)" name="plan" optional initial={previous?.plan_rev ?? ''} />
          <label>Progress<textarea name="progress" className="compact" maxLength={4096} defaultValue={previous?.progress ?? ''} /></label>
          <label>Next step<textarea name="next" className="compact" maxLength={4096} defaultValue={previous?.next ?? ''} /></label>
          <h3>Evidence</h3>
          {previous?.refs?.map(ref => <small key={pinLabel(ref)}>{pinLabel(ref)} · retained dependency</small>)}
          <AssetPicker assets={assets} task={task}
            change={list => setAssets(list.filter(ref => !previous?.refs?.some(old => pinLabel(old) === pinLabel(ref))))} />
        </div>
        <div className="stack">
          <h3>Facts</h3>
          {facts.map((fact, index) => <div className="stack" key={index}>
            <label>Fact {index + 1}<input type="text" maxLength={4096} required value={fact.text}
              onChange={e => setFacts(facts.with(index, { ...fact, text: e.target.value }))} /></label>
            <label>Evidence for fact {index + 1}<select value={fact.ref ?? ''}
              onChange={e => setFacts(facts.with(index, { ...fact, ref: e.target.value || undefined }))}>
              <option value="">No reference</option>
              {fact.ref && !unique.some(ref => ref.asset_id === fact.ref) &&
                <option value={fact.ref}>Unavailable or ambiguous · {fact.ref}</option>}
              {unique.map(ref => <option key={pinLabel(ref)} value={ref.asset_id}>{pinLabel(ref)}</option>)}
            </select></label>
            <button type="button" className="link" onClick={() => setFacts(facts.filter((_, i) => i !== index))}>Remove fact</button>
          </div>)}
          <button type="button" className="secondary" disabled={facts.length >= 32} onClick={() => setFacts([...facts, { text: '' }])}>Add fact</button>
          <small>Optional lists · one entry per line, up to 32 each.</small>
          {listFields.map(key => <label key={key}>{sharedFields[key]}
            <textarea className="compact" name={key} defaultValue={previous?.[key]?.join('\n')} /></label>)}
        </div>
      </div>
      <div className="split">
        <label>Readers for this snapshot<select value={kind} onChange={e => setKind(e.target.value)}>
          <option value="private">No new readers</option><option value="agents">Selected agents</option>
          {session.has('tasks') && <option value="task">Discussion participants</option>}
        </select></label>
        {previous ? <p>Original expiry: {dateLabel(previous.expires_at)}</p> :
          <label>Expires in seconds<input type="number" name="ttl" required min="1" max="604800" defaultValue="3600" /></label>}
      </div>
      <ReadState read={members} />
      {kind === 'agents' && (session.has('tasks') ?
        <Choices label="Select discussion participants" options={participants ?? []} values={readers} change={setReaders} /> :
        <Agents label="Select readers" chosen={readers} change={setReaders} />)}
      {kind === 'task' && <small>Current participants: {participants?.join(', ') || 'none'}</small>}
      {broken && <small role="alert">Each fact needs one unambiguous asset ID or no reference. Check the evidence list.</small>}
      {refs.length > 32 && <small role="alert">Use at most 32 evidence versions.</small>}
      <button className="solid" disabled={!allowed || broken || refs.length > 32}>Preview snapshot</button>
    </Fields>
  </section>
}
