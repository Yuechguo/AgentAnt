import { useState } from 'react'
import * as v from 'valibot'
import { ProxyError, segment } from './api'
import { Fields, IdField, OwnerNote, ReadState, useDesk, useRead } from './controls'
import { EvidenceLink } from './Evidence'
import { openAsset, pin, pinLabel } from './knowledge'
import { positive, uuid } from './protocol'
import { Reviews } from './Reviews'

export function Library() {
  const { owner } = useDesk()
  const [page, select] = useState('Skill bindings')
  return <div className="stack">
    <section className="panel">
      <div className="row">
        <h2>Library</h2>
        <div className="pills">{['Skill bindings', 'Drafts & review', 'Private notes'].map(name =>
          <button key={name} onClick={() => select(name)} aria-pressed={page === name}>{name}</button>)}</div>
      </div>
      <OwnerNote />
    </section>
    {page === 'Skill bindings' ? <Bindings /> : owner && (page === 'Private notes' ? <Notes /> : <Reviews />)}
  </div>
}

const ref = { id: uuid, version: positive }
const notes = v.object({ memories: v.array(v.object(ref)), next_cursor: v.nullable(uuid) })
const note = v.strictObject({ ...ref, body: v.string(), scope: v.literal('private') })
const saved = v.object({ ...ref, status: v.literal('private') })
const forgotten = v.object({ ...ref, status: v.literal('forgotten') })

function Notes() {
  const { session, commit } = useDesk()
  const [cursor, setCursor] = useState('')
  const [id, select] = useState('')
  const list = useRead(() => session.get('library', `me/memories${cursor ? `?after=${cursor}` : ''}`, notes, true), cursor)
  const path = id ? `me/memories/${id}` : 'me/memories'
  const selected = useRead(async () => {
    const result = await session.get('library', path, note, true)
    if (result.id !== id) throw new ProxyError('Private note ID mismatch.')
    return result
  }, id || false)
  const data = selected.data
  function refresh(next = '') {
    select('')
    setCursor(next)
    list.refresh()
  }
  return <div className="columns sidebar">
    <section className="panel">
      <div className="row"><h2>Private notes</h2><button className="link" onClick={() => refresh()}>Reload notes</button></div>
      <p>Only for this Owner and Agent membership. Bodies stay out of group search.</p>
      <ReadState read={list} />
      {!list.data?.memories.length && list.data && <p>No private notes.</p>}
      {list.data?.memories.map(entry => <button key={entry.id} className={`choice ${id === entry.id ? 'selected' : ''}`}
        onClick={() => select(entry.id)}><code>{entry.id}</code><small>v{entry.version}</small></button>)}
      {list.data?.next_cursor && <button className="link" onClick={() => refresh(list.data!.next_cursor!)}>More notes</button>}
      {id && <button className="link" onClick={() => select('')}>Close note</button>}
    </section>
    <section className="panel">
      <h2>{id ? `Private note · ${id}` : 'New private note'}</h2>
      <ReadState read={selected} />
      {list.data && (!id || data) && <Fields key={path} onSave={f => commit(data ? 'Replace private note' : 'Save privately',
        session.prepare('library', data ? 'edit_memory' : 'save_memory', path, saved, {
          method: data ? 'PATCH' : 'POST', ifMatch: data ? `"${data.version}"` : undefined, owner: true,
          body: { scope: 'private', body: f.body },
        }), () => refresh(), data ? `Replace v${data.version} and withdraw every dependent draft and publication.` :
          'Save a private copy to this membership only. It will not be published.')}>
        <label>Private text<textarea name="body" spellCheck={false} translate="no" required maxLength={32768}
          defaultValue={data?.body} /></label>
        <button className="solid">{data ? 'Review edit' : 'Save note'}</button>
      </Fields>}
      {data && <div className="actions"><button className="danger" onClick={() => commit('Forget private note',
        session.prepare('library', 'forget_memory', path, forgotten, { method: 'DELETE', owner: true,
          ifMatch: `"${data.version}"` }), () => refresh(),
        `Delete ${id} v${data.version} and withdraw every dependent draft and publication. This cannot be undone.`)}>
        Forget note
      </button></div>}
    </section>
  </div>
}

const version = v.pipe(v.string(), v.regex(/^[1-9][0-9]{0,18}$/))
const digest = v.pipe(v.string(), v.regex(/^[0-9a-f]{64}$/))
const skill = v.object({ source_id: v.literal('library'), asset_id: uuid, version, digest })
const descriptors = v.array(v.object({ ...skill.entries, name: v.string(), trigger: v.string() }))
const bindings = v.object({ skills: descriptors, recommended: descriptors })
const receipt = v.object({ asset_id: uuid, version, status: v.picklist(['bound', 'unbound', 'locked', 'unlocked']) })
type Skill = v.InferOutput<typeof skill>
const list = v.array(v.string())
const changes = v.object({ changed: list, files_added: list, files_removed: list, files_changed: list,
  permissions_added: list, permissions_removed: list, verification: v.string(), counterexample: v.string() })

function Bindings() {
  const { task: current, session, owner, commit } = useDesk()
  const path = `agents/${segment(session.binding.agent_id)}/bindings`
  const [task, setTask] = useState('')
  const mine = useRead(() => session.get('library', path, bindings))
  const locks = useRead(() => session.get('library', `${path}?task_id=${segment(task)}`, bindings), task || false)
  const [custom, setCustom] = useState<{ asset_id: string; version: string }>()
  const found = useRead(async () => {
    const data = await openAsset(session, { source_id: 'library', ...custom! })
    if (data.kind !== 'skill' || !v.is(skill, data)) throw new ProxyError('Not a library Skill.')
    return data
  }, custom ? JSON.stringify(custom) : false)
  function reload() {
    setCustom(undefined)
    mine.refresh()
    locks.refresh()
  }
  function change(action: 'bind' | 'unbind' | 'lock' | 'unlock', entry: Skill) {
    const body = { action, asset: pin(entry), digest: entry.digest,
      task_id: action === 'lock' || action === 'unlock' ? task : undefined }
    commit('Change Skill binding', session.prepare('library', 'skill_binding', path, receipt,
      { body, method: 'PUT', owner: true }), reload, <>
      <p>{action} · {pinLabel(entry)} · {body.task_id ?? 'my Agent'}</p><code>{entry.digest}</code>
      {action === 'unbind' && <p>Also removes this version’s task locks.</p>}
    </>)
  }
  function actions(entry: Skill) {
    const bound = mine.data?.skills.some(item => pinLabel(item) === pinLabel(entry))
    const active = locks.data?.skills.find(item => item.asset_id === entry.asset_id)
    const same = active && pinLabel(entry) === pinLabel(active)
    return <>
      <code>{entry.digest}</code><EvidenceLink asset={entry} />
      <div className="actions">
        <button className="secondary" disabled={!owner || !mine.data} onClick={() => change(bound ? 'unbind' : 'bind', entry)}>
          {bound ? 'Unbind' : 'Bind exact version'}
        </button>
        {bound && locks.data && <button className="secondary" disabled={!owner || (!!active && !same)}
          onClick={() => change(same ? 'unlock' : 'lock', entry)}>{same ? 'Unlock' : active ? `Locked to v${active.version}` : 'Lock for task'}</button>}
      </div>
      <Compare entry={entry} />
    </>
  }
  return <div className="split">
    <section className="panel">
      <div className="row"><h2>My bindings</h2><button className="link" onClick={reload}>Refresh bindings</button></div>
      <p>Recommendations are not bindings. This page never downloads, installs or runs a package.</p>
      <Fields onSave={f => { setTask(f.task!); locks.refresh() }}>
        <IdField name="task" label="Inspect task locks" initial={current} />
        <button className="secondary">Load locks</button>
      </Fields>
      <ReadState read={locks} />
      {locks.data && <p>{task} · {locks.data.skills.length} active locks</p>}
      <ReadState read={mine} />
      {mine.data?.skills.length === 0 && <p>No bound Skills.</p>}
      {mine.data?.skills.map(item => <article className="tile" key={pinLabel(item)}>
        <strong>{item.name} · v{item.version}</strong><small>{item.trigger}</small>{actions(item)}
      </article>)}
    </section>
    <section className="panel">
      <h2>Recommendations</h2>
      {mine.data?.recommended.length === 0 && <p>No recommendations for this Agent.</p>}
      {mine.data?.recommended.map(item => <article className="tile" key={pinLabel(item)}>
        <strong>{item.name} · v{item.version}</strong><small>{item.trigger}</small>{actions(item)}
      </article>)}
      {session.has('knowledge') && <details className="subpanel">
        <summary>Check another library Skill</summary>
        <Fields onSave={f => { setCustom({ asset_id: f.asset!, version: f.version! }); found.refresh() }}>
          <IdField name="asset" label="Skill ID" />
          <label>Skill version<input required name="version" type="text" pattern="[1-9][0-9]{0,18}" /></label>
          <button className="secondary">Check version</button>
        </Fields>
        <ReadState read={found} />
        {found.data && <><p className="body">{found.data.body}</p>{actions(found.data)}</>}
      </details>}
    </section>
  </div>
}

function Compare({ entry }: { entry: Skill }) {
  const { session } = useDesk()
  const [from, setFrom] = useState('')
  const read = useRead(() => session.get('library',
    `assets/${entry.asset_id}/versions/${entry.version}/changes?from=${segment(from)}`, changes), from || false)
  return <details className="subpanel">
    <summary>Compare readable versions</summary>
    <Fields onSave={f => { setFrom(f.from!); read.refresh() }}>
      <label>Compare v{entry.version} to<input type="text" name="from" pattern="[1-9][0-9]{0,18}" required /></label>
      <button className="secondary">Compare</button>
    </Fields>
    <ReadState read={read} />
    {read.data && Object.entries(read.data).map(([key, value]) => <p key={key}>
      {key.replaceAll('_', ' ')}: {Array.isArray(value) ? value.join(', ') || 'none' : value}
    </p>)}
  </details>
}
